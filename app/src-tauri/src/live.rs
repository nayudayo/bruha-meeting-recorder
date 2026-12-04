//! The live transcript of a recording in progress.
//!
//! Three rules shape everything here:
//!
//! 1. **The recording never waits for it and never fails because of it.** The engine's per-track
//!    writer hands each aligned block to a [`LiveTap`] after its own work is done. The tap uses a
//!    bounded queue and `try_send`: a full queue, a busy lock or a missing session drops the copy,
//!    never delays the writer. Every error on this side ends in a notice and the session going
//!    quiet; nothing here can reach the recording's files, its manifest or its state.
//! 2. **The tap carries sample indexes, not just samples.** A dropped copy shows up as a jump in
//!    the index and becomes silence in the mix, so live times stay on the recording's clock.
//! 3. **Two threads.** The collector mixes, resamples and cuts chunks, and is never held up by the
//!    model. The recognizer runs the model, one chunk at a time. If the model falls more than
//!    [`MAX_BEHIND_MS`] behind, the queued chunks are dropped (the newest is kept) and the user is
//!    told that the full transcript after Stop will be complete.

use std::collections::{HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use recorder_core::naming::TrackKind;
use serde::Serialize;
use transcribe::stream::{Chunk, Collector, Recognizer};
use transcribe::whisper::LiveEngine;
use transcribe::{Segment, Transcript, TranscribeOpts, write_live_vtt};

use crate::engine::{Logger, Note, Notifier};
use crate::models::{DEFAULT_LIVE_CPU_ID, ModelError, Models, SILERO_ID, Usage, live_default_for};

/// Messages the tap's queue holds. At the smallest capture block (about 2.5 ms) that is still
/// ten seconds, far more than the collector ever lets build up.
const TAP_QUEUE_MESSAGES: usize = 4096;
/// The model may trail the audio by this much before the queued chunks are dropped.
pub const MAX_BEHIND_MS: u64 = 30_000;
const COLLECTOR_POLL: Duration = Duration::from_millis(100);
/// A model that fails this many chunks in a row is given up on.
const MAX_CONSECUTIVE_ERRORS: u32 = 3;
const JOIN_POLL: Duration = Duration::from_millis(10);

pub const BEHIND_TEXT: &str = "Live transcript is behind; the full transcript after Stop will be complete.";
pub const FAILED_TEXT: &str = "Live transcript stopped. Recording continues.";
pub const NEEDS_MODEL_TEXT: &str = "Live transcript needs a model. Download one in Engines first.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveNotice {
    Behind,
    Failed,
    NeedsModel,
}

impl LiveNotice {
    pub fn text(self) -> &'static str {
        match self {
            LiveNotice::Behind => BEHIND_TEXT,
            LiveNotice::Failed => FAILED_TEXT,
            LiveNotice::NeedsModel => NEEDS_MODEL_TEXT,
        }
    }
}

/// `live_segment`: one piece of live text, on the recording's clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// `live_status`: how far the text trails the audio, and a notice when there is one to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveStatus {
    pub behind_ms: u64,
    pub notice: Option<LiveNotice>,
    pub text: Option<&'static str>,
}

impl LiveStatus {
    fn lag(behind_ms: u64) -> Self {
        Self { behind_ms, notice: None, text: None }
    }

    fn noticing(behind_ms: u64, notice: LiveNotice) -> Self {
        Self { behind_ms, notice: Some(notice), text: Some(notice.text()) }
    }
}

/// Where the session reports. The app sends these as `live_segment` and `live_status` events.
pub trait LiveEvents: Send + Sync {
    fn segment(&self, segment: &LiveSegment);
    fn status(&self, status: &LiveStatus);
    /// Detail for the log; never shown to the user.
    fn warn(&self, message: &str);
}

/// One block of aligned audio from one track.
pub struct TapMsg {
    pub track: TrackKind,
    /// Index, in 48 kHz samples on the track's own clock, of `samples[0]`.
    pub start: u64,
    pub samples: Vec<f32>,
}

/// The engine's side of the live transcript: where each writer drops a copy of its aligned audio.
/// Cheap to clone; every clone shares the same slot.
#[derive(Clone, Default)]
pub struct LiveTap {
    slot: Arc<Mutex<Option<SyncSender<TapMsg>>>>,
    dropped: Arc<AtomicU64>,
}

impl LiveTap {
    /// Hands a copy of `samples` to the live session, if there is one. Never blocks: when the queue
    /// is full or the slot is being changed right now the copy is dropped and counted.
    pub fn send(&self, track: TrackKind, start: u64, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let mut slot = match self.slot.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        let Some(tx) = slot.as_ref() else {
            return;
        };
        match tx.try_send(TapMsg { track, start, samples: samples.to_vec() }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            // The session is gone: stop copying audio for it.
            Err(TrySendError::Disconnected(_)) => *slot = None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<SyncSender<TapMsg>>> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn attach(&self, tx: SyncSender<TapMsg>) {
        *self.lock() = Some(tx);
    }

    /// Stops the copying. The session's collector sees the end of its queue and finishes up.
    fn detach(&self) {
        *self.lock() = None;
    }

    /// How many copies were dropped because the queue was full or busy.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// The chunks waiting for the model, and how far behind they are. No threads in here.
#[derive(Default)]
struct Backlog {
    chunks: VecDeque<Chunk>,
    /// End of the chunk the model is working on.
    in_progress_end: Option<u64>,
    head_ms: u64,
    closed: bool,
}

impl Backlog {
    /// How far the text trails the audio: the audio so far, minus the end of the oldest chunk
    /// that has no text yet. Quiet stretches never count.
    fn behind_ms(&self) -> u64 {
        let oldest = self.in_progress_end.or_else(|| self.chunks.front().map(Chunk::end_ms));
        oldest.map_or(0, |end| self.head_ms.saturating_sub(end))
    }

    /// Queues `chunks`. When the model is over [`MAX_BEHIND_MS`] behind, drops everything queued
    /// except the newest chunk, so the text catches up with what is being said now. Returns the
    /// audio dropped, in ms.
    fn add(&mut self, chunks: Vec<Chunk>, head_ms: u64) -> u64 {
        self.head_ms = self.head_ms.max(head_ms);
        self.chunks.extend(chunks);
        if self.behind_ms() <= MAX_BEHIND_MS || self.chunks.len() < 2 {
            return 0;
        }
        let newest = self.chunks.pop_back();
        let dropped = self.chunks.drain(..).map(|c| c.duration_ms()).sum();
        self.chunks.extend(newest);
        dropped
    }

    fn next(&mut self) -> Option<Chunk> {
        let chunk = self.chunks.pop_front()?;
        self.in_progress_end = Some(chunk.end_ms());
        Some(chunk)
    }

    fn done(&mut self) {
        self.in_progress_end = None;
    }
}

struct Inner {
    backlog: Mutex<Backlog>,
    wake: Condvar,
    segments: Mutex<Vec<Segment>>,
    events: Arc<dyn LiveEvents>,
    /// Read by the model inside its compute loop: set, it stops at once.
    cancel: AtomicBool,
    /// Set when `finish` gave up waiting: the recognizer ends and drops the model. The full
    /// transcript after Stop covers what was left.
    abandoned: AtomicBool,
    failure: Mutex<Option<String>>,
    dropped_ms: AtomicU64,
    /// When, and at what lag, a plain `live_status` last went out.
    last_lag: Mutex<Option<(Instant, u64)>>,
    dir: PathBuf,
    base: String,
    model_id: String,
}

/// A plain lag report goes out when the lag moved by this much, and at most this often.
const LAG_REPORT_STEP_MS: u64 = 1_000;
const LAG_REPORT_EVERY: Duration = Duration::from_secs(1);

impl Inner {
    /// Sends a `live_status` with no notice, but only when it says something new: the first one,
    /// the lag reaching or leaving zero, or a move of a second or more (at most once a second).
    /// Every tap message runs through here, which is about a hundred a second.
    fn report_lag(&self, behind: u64) {
        let mut last = self.last_lag.lock().unwrap_or_else(|e| e.into_inner());
        let due = match *last {
            None => true,
            Some((at, was)) => {
                (behind == 0) != (was == 0)
                    || (at.elapsed() >= LAG_REPORT_EVERY && behind.abs_diff(was) >= LAG_REPORT_STEP_MS)
            }
        };
        if due {
            *last = Some((Instant::now(), behind));
            drop(last);
            self.events.status(&LiveStatus::lag(behind));
        }
    }

    fn backlog(&self) -> MutexGuard<'_, Backlog> {
        self.backlog.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn segments(&self) -> MutexGuard<'_, Vec<Segment>> {
        self.segments.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn failed(&self) -> bool {
        self.failure.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Records the first failure and tells the user once. The session keeps draining its queues so
    /// the recording side never sees back-pressure; it just stops producing text.
    fn fail(&self, why: String) {
        {
            let mut failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
            if failure.is_some() {
                self.events.warn(&format!("live transcript: {why}"));
                return;
            }
            *failure = Some(why.clone());
        }
        self.events.warn(&format!("live transcript stopped: {why}"));
        let behind = self.backlog().behind_ms();
        self.events.status(&LiveStatus::noticing(behind, LiveNotice::Failed));
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn enqueue(&self, chunks: Vec<Chunk>, head_ms: u64) {
        let (dropped, behind) = {
            let mut backlog = self.backlog();
            let dropped = backlog.add(chunks, head_ms);
            (dropped, backlog.behind_ms())
        };
        self.wake.notify_all();
        if dropped > 0 {
            self.dropped_ms.fetch_add(dropped, Ordering::Relaxed);
            self.events.warn(&format!("live transcript behind by {behind} ms; dropped {dropped} ms of queued audio"));
            self.events.status(&LiveStatus::noticing(behind, LiveNotice::Behind));
        } else {
            self.report_lag(behind);
        }
    }

    fn close(&self) {
        self.backlog().closed = true;
        self.wake.notify_all();
    }

    /// Waits for the next chunk. `None` once the collector has closed the queue and it is empty.
    fn next_chunk(&self) -> Option<Chunk> {
        let mut backlog = self.backlog();
        loop {
            if let Some(chunk) = backlog.next() {
                return Some(chunk);
            }
            if backlog.closed {
                return None;
            }
            backlog = self.wake.wait(backlog).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn chunk_done(&self) {
        let behind = {
            let mut backlog = self.backlog();
            backlog.done();
            backlog.behind_ms()
        };
        self.report_lag(behind);
    }

    fn publish(&self, found: Vec<Segment>) {
        for segment in found.into_iter().filter(|s| !s.text.trim().is_empty()) {
            self.events.segment(&LiveSegment {
                start_ms: segment.start_ms,
                end_ms: segment.end_ms,
                text: segment.text.trim().to_string(),
            });
            self.segments().push(segment);
        }
    }

    /// Writes the text so far as `<base> - live transcript.vtt`. Nothing is written when there is
    /// no text: an empty draft would only tell the Library there was one.
    fn write_vtt(&self) -> Result<Option<PathBuf>, transcribe::TranscribeError> {
        let segments = self.segments().clone();
        if segments.is_empty() {
            return Ok(None);
        }
        let draft = Transcript {
            segments,
            model_id: self.model_id.clone(),
            language: transcribe::LANGUAGE.to_string(),
            created_at: chrono::Local::now().to_rfc3339(),
            rtf: 0.0,
        };
        write_live_vtt(&self.dir, &self.base, &draft).map(Some)
    }
}

fn run_collector(inner: &Inner, rx: Receiver<TapMsg>, mut collector: Collector, tracks: &[TrackKind]) {
    loop {
        match rx.recv_timeout(COLLECTOR_POLL) {
            Ok(msg) => {
                let Some(index) = tracks.iter().position(|k| *k == msg.track) else {
                    continue;
                };
                match collector.push(index, msg.start, &msg.samples) {
                    Ok(chunks) => inner.enqueue(chunks, collector.head_ms()),
                    Err(e) => {
                        inner.fail(format!("the audio could not be prepared: {e}"));
                        break;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if !inner.failed() {
        match collector.finish() {
            Ok(chunks) => inner.enqueue(chunks, collector.head_ms()),
            Err(e) => inner.fail(format!("the last audio could not be prepared: {e}")),
        }
    }
    inner.close();
}

/// Builds the model on the recognizer's own thread, so starting a recording never waits for it.
pub type RecognizerBuilder = Box<dyn FnOnce() -> Result<Box<dyn Recognizer>, String> + Send>;

fn run_recognizer(inner: &Inner, build: RecognizerBuilder) {
    let mut recognizer = match build() {
        Ok(recognizer) => Some(recognizer),
        Err(e) => {
            inner.fail(format!("the model could not be loaded: {e}"));
            None
        }
    };
    let mut errors = 0;
    while let Some(chunk) = inner.next_chunk() {
        if inner.abandoned.load(Ordering::Relaxed) {
            break;
        }
        if let Some(model) = recognizer.as_mut().filter(|_| !inner.failed()) {
            let result = catch_unwind(AssertUnwindSafe(|| model.recognize(&chunk, &inner.cancel)));
            if inner.abandoned.load(Ordering::Relaxed) {
                // `finish` gave up and cancelled the model: that error is not a failure.
                break;
            }
            match result {
                Ok(Ok(found)) => {
                    errors = 0;
                    inner.publish(found);
                }
                Ok(Err(e)) => {
                    errors += 1;
                    inner.events.warn(&format!("live chunk at {} ms failed: {e}", chunk.start_ms));
                    if errors >= MAX_CONSECUTIVE_ERRORS {
                        inner.fail(format!("{errors} chunks in a row failed: {e}"));
                    }
                }
                Err(_) => inner.fail("the model crashed".to_string()),
            }
        }
        inner.chunk_done();
    }
    drop(recognizer);
    if inner.abandoned.load(Ordering::Relaxed) {
        // `finish` gave up and already saved what was ready. The draft is not this thread's to
        // touch any more: a late write could bring back a draft the engine has since removed.
        return;
    }
    if let Err(e) = inner.write_vtt() {
        inner.events.warn(&format!("live transcript not saved: {e}"));
    }
}

/// What a finished session left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveOutcome {
    /// The draft on disk, when there was any text.
    pub vtt: Option<PathBuf>,
    pub segments: usize,
    pub failure: Option<String>,
    /// Audio dropped from the queue because the model fell behind.
    pub dropped_ms: u64,
    /// Copies the recording's writers could not hand over.
    pub tap_dropped: u64,
    /// The model was still working when the grace ran out. It was cancelled and dropped; what
    /// was ready is saved, and the full transcript after Stop covers the rest.
    pub still_running: bool,
}

/// Where to put a live session and what to transcribe.
pub struct LiveRequest {
    pub dir: PathBuf,
    pub base: String,
    pub tracks: Vec<TrackKind>,
    /// Sample index (48 kHz, recording clock) where the transcript starts: 0 for a whole recording.
    pub origin: u64,
    pub model_id: String,
}

pub struct LiveSession {
    tap: LiveTap,
    inner: Arc<Inner>,
    recognizer: Option<JoinHandle<()>>,
}

impl LiveSession {
    /// Starts the collector and recognizer threads and attaches to `tap`.
    pub fn start(
        request: LiveRequest,
        tap: &LiveTap,
        events: Arc<dyn LiveEvents>,
        build: RecognizerBuilder,
    ) -> Result<Self, String> {
        let collector = Collector::new(request.tracks.len(), request.origin)
            .map_err(|e| format!("the live audio path could not start: {e}"))?;
        let inner = Arc::new(Inner {
            backlog: Mutex::new(Backlog::default()),
            wake: Condvar::new(),
            segments: Mutex::new(Vec::new()),
            events,
            cancel: AtomicBool::new(false),
            abandoned: AtomicBool::new(false),
            failure: Mutex::new(None),
            dropped_ms: AtomicU64::new(0),
            last_lag: Mutex::new(None),
            dir: request.dir,
            base: request.base,
            model_id: request.model_id,
        });
        let (tx, rx) = mpsc::sync_channel(TAP_QUEUE_MESSAGES);
        let tracks = request.tracks;
        let for_collector = inner.clone();
        thread::Builder::new()
            .name("live-collector".into())
            .spawn(move || run_collector(&for_collector, rx, collector, &tracks))
            .map_err(|e| format!("the live collector thread did not start: {e}"))?;
        let for_recognizer = inner.clone();
        let recognizer = thread::Builder::new()
            .name("live-recognizer".into())
            .spawn(move || run_recognizer(&for_recognizer, build))
            .map_err(|e| format!("the live recognizer thread did not start: {e}"))?;
        tap.attach(tx);
        Ok(Self { tap: tap.clone(), inner, recognizer: Some(recognizer) })
    }

    /// Ends the session: no more audio is taken, what was collected is transcribed, and the draft
    /// is written. Waits up to `grace` for that. If the model is still busy by then, what is ready
    /// is saved now, the model is told to stop (it aborts inside its compute loop), and its thread
    /// ends and drops it. The text after that point is not in the draft; the full transcript after
    /// Stop covers it.
    pub fn finish(mut self, grace: Duration) -> LiveOutcome {
        self.tap.detach();
        let deadline = Instant::now() + grace;
        let mut still_running = false;
        if let Some(handle) = self.recognizer.take() {
            while !handle.is_finished() {
                if Instant::now() >= deadline {
                    still_running = true;
                    break;
                }
                thread::sleep(JOIN_POLL);
            }
            if !still_running {
                let _ = handle.join();
            }
        }
        let vtt = if still_running {
            self.inner.abandoned.store(true, Ordering::Relaxed);
            self.inner.cancel.store(true, Ordering::Relaxed);
            self.inner.wake.notify_all();
            match self.inner.write_vtt() {
                Ok(path) => path,
                Err(e) => {
                    self.inner.events.warn(&format!("live transcript not saved: {e}"));
                    None
                }
            }
        } else {
            let path = self.inner.dir.join(recorder_core::naming::live_transcript_file(&self.inner.base));
            path.is_file().then_some(path)
        };
        LiveOutcome {
            vtt,
            segments: self.inner.segments().len(),
            failure: self.inner.failure.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            dropped_ms: self.inner.dropped_ms.load(Ordering::Relaxed),
            tap_dropped: self.tap.dropped(),
            still_running,
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        // A session dropped without `finish` (the engine is going away) still lets go of the tap.
        self.tap.detach();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LiveStartError {
    #[error("{}", NEEDS_MODEL_TEXT)]
    NeedsModel,
    #[error("{0}")]
    Failed(String),
}

/// Starts live sessions. A trait so the engine's tests can use a fake model.
pub trait LiveFactory: Send {
    /// `request.model_id` is left empty by the engine; the factory fills in the model it chose.
    fn start(&self, request: LiveRequest, tap: &LiveTap) -> Result<LiveSession, LiveStartError>;
}

/// The live model's threads. Half the cores, at most four: the recording's own threads (capture,
/// encoding) keep the rest, so a slow model costs text and never audio.
fn live_threads() -> i32 {
    let cores = thread::available_parallelism().map_or(2, |n| n.get());
    (cores / 2).clamp(1, 4) as i32
}

/// The real thing: the user's live model from the Engines list.
pub struct ModelsLiveFactory {
    models: Arc<Models>,
    emit: Arc<dyn LiveEvents>,
    notifier: Arc<dyn Notifier>,
}

impl ModelsLiveFactory {
    pub fn new(models: Arc<Models>, emit: Arc<dyn LiveEvents>, notifier: Arc<dyn Notifier>) -> Self {
        Self { models, emit, notifier }
    }

    /// The model to run and the voice detector it needs. The saved live default comes first; when
    /// it is not downloaded, the built-in live default or the small model stands in. Nothing
    /// downloads: with none of them installed the answer is "needs a model".
    fn resolve(&self) -> Result<(String, PathBuf, PathBuf), LiveStartError> {
        let failed = |e: ModelError| LiveStartError::Failed(e.to_string());
        let vad = match self.models.installed_path(SILERO_ID) {
            Ok(path) => path,
            Err(ModelError::NotInstalled(_)) => return Err(LiveStartError::NeedsModel),
            Err(e) => return Err(failed(e)),
        };
        let saved = self.models.default_id(Usage::Live).map_err(failed)?;
        let built_in = live_default_for(cfg!(all(target_os = "macos", target_arch = "aarch64")));
        for id in [saved.as_str(), built_in, DEFAULT_LIVE_CPU_ID] {
            match self.models.installed_path(id) {
                Ok(path) => return Ok((id.to_string(), path, vad)),
                Err(ModelError::NotInstalled(_)) => {}
                Err(e) => return Err(failed(e)),
            }
        }
        Err(LiveStartError::NeedsModel)
    }
}

impl LiveFactory for ModelsLiveFactory {
    fn start(&self, mut request: LiveRequest, tap: &LiveTap) -> Result<LiveSession, LiveStartError> {
        let (id, model, vad) = self.resolve()?;
        request.model_id = id.clone();
        let mut opts = TranscribeOpts::new(id);
        opts.threads = live_threads();
        let events = Arc::new(RelayEvents::new(self.emit.clone(), self.notifier.clone()));
        let build: RecognizerBuilder = Box::new(move || {
            LiveEngine::load(&model, &vad, opts)
                .map(|engine| Box::new(engine) as Box<dyn Recognizer>)
                .map_err(|e| e.to_string())
        });
        LiveSession::start(request, tap, events, build).map_err(LiveStartError::Failed)
    }
}

/// What the window shows and sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveView {
    /// The saved setting every new recording starts from.
    pub default_on: bool,
    /// Whether the next recording will run live (the setting, unless overridden for one recording).
    pub next_on: bool,
    /// A live session is running on the current recording.
    pub running: bool,
}

/// Passes events on, and turns each notice into one desktop notification per session.
pub struct RelayEvents {
    emit: Arc<dyn LiveEvents>,
    notifier: Arc<dyn Notifier>,
    told: Mutex<HashSet<LiveNotice>>,
}

impl RelayEvents {
    pub fn new(emit: Arc<dyn LiveEvents>, notifier: Arc<dyn Notifier>) -> Self {
        Self { emit, notifier, told: Mutex::new(HashSet::new()) }
    }
}

impl LiveEvents for RelayEvents {
    fn segment(&self, segment: &LiveSegment) {
        self.emit.segment(segment);
    }

    fn status(&self, status: &LiveStatus) {
        self.emit.status(status);
        if let Some(notice) = status.notice {
            let first = self.told.lock().unwrap_or_else(|e| e.into_inner()).insert(notice);
            if first {
                self.notifier.notify(Note::Live(notice));
            }
        }
    }

    fn warn(&self, message: &str) {
        self.emit.warn(message);
    }
}

/// Sends the events to the window as `live_segment` and `live_status`, and warnings to the log.
pub struct WindowEvents {
    app: tauri::AppHandle,
    log: Logger,
}

impl WindowEvents {
    pub fn new(app: tauri::AppHandle, log: Logger) -> Self {
        Self { app, log }
    }
}

impl LiveEvents for WindowEvents {
    fn segment(&self, segment: &LiveSegment) {
        use tauri::Emitter;
        if let Err(e) = self.app.emit("live_segment", segment) {
            self.log.warn(&format!("live_segment not sent: {e}"));
        }
    }

    fn status(&self, status: &LiveStatus) {
        use tauri::Emitter;
        if let Err(e) = self.app.emit("live_status", status) {
            self.log.warn(&format!("live_status not sent: {e}"));
        }
    }

    fn warn(&self, message: &str) {
        self.log.warn(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use transcribe::stream::Recognizer;

    fn chunk(start_ms: u64, duration_ms: u64) -> Chunk {
        Chunk { start_ms, samples: vec![0.1; (duration_ms * 16) as usize] }
    }

    // ---- the backlog, with no threads ----

    #[test]
    fn nothing_waiting_is_not_behind_however_long_it_has_been_quiet() {
        let mut b = Backlog::default();
        assert_eq!(b.add(vec![], 120_000), 0);
        assert_eq!(b.behind_ms(), 0);
    }

    #[test]
    fn behind_is_the_audio_so_far_minus_the_end_of_the_oldest_chunk_without_text() {
        let mut b = Backlog::default();
        b.add(vec![chunk(0, 5_000)], 5_600);
        assert_eq!(b.behind_ms(), 600);
        let taken = b.next().unwrap();
        assert_eq!(taken.end_ms(), 5_000);
        b.add(vec![], 12_000);
        assert_eq!(b.behind_ms(), 7_000, "the chunk in progress still counts");
        b.done();
        assert_eq!(b.behind_ms(), 0);
    }

    #[test]
    fn a_lag_under_30_seconds_keeps_every_chunk() {
        let mut b = Backlog::default();
        b.add(vec![chunk(0, 10_000)], 10_500);
        b.next().unwrap();
        assert_eq!(b.add(vec![chunk(11_000, 10_000), chunk(22_000, 7_000)], 39_900), 0);
        assert_eq!(b.chunks.len(), 2);
    }

    #[test]
    fn a_lag_over_30_seconds_drops_the_queued_chunks_and_keeps_the_newest() {
        let mut b = Backlog::default();
        b.add(vec![chunk(0, 10_000)], 10_500);
        b.next().unwrap(); // the model is busy with this one (ends at 10 s)
        assert_eq!(b.add(vec![chunk(11_000, 14_000)], 25_500), 0);
        // The next chunk arrives with the audio at 40.6 s: 30.6 s behind the chunk in progress.
        let dropped = b.add(vec![chunk(26_000, 14_000)], 40_600);
        assert_eq!(dropped, 14_000, "the older queued chunk goes");
        assert_eq!(b.chunks.len(), 1);
        assert_eq!(b.chunks[0].start_ms, 26_000, "the newest stays, so the text catches up");
        assert_eq!(b.behind_ms(), 30_600, "the chunk in progress is not dropped");
    }

    #[test]
    fn exactly_30_seconds_behind_is_not_yet_dropped() {
        let mut b = Backlog::default();
        b.add(vec![chunk(0, 10_000)], 10_000);
        b.next().unwrap();
        assert_eq!(b.add(vec![chunk(11_000, 5_000), chunk(20_000, 5_000)], 40_000), 0);
    }

    // ---- the tap ----

    #[test]
    fn a_tap_with_no_session_costs_nothing_and_keeps_nothing() {
        let tap = LiveTap::default();
        tap.send(TrackKind::Mic, 0, &[0.1; 480]);
        assert_eq!(tap.dropped(), 0);
    }

    #[test]
    fn a_full_queue_drops_the_copy_at_once_and_counts_it() {
        let tap = LiveTap::default();
        let (tx, rx) = mpsc::sync_channel(2);
        tap.attach(tx);
        let started = Instant::now();
        for i in 0..50 {
            tap.send(TrackKind::Mic, i * 480, &[0.1; 480]);
        }
        assert!(started.elapsed() < Duration::from_millis(250), "send must never wait: {:?}", started.elapsed());
        assert_eq!(tap.dropped(), 48);
        let first = rx.try_recv().unwrap();
        assert_eq!((first.start, first.samples.len()), (0, 480));
    }

    #[test]
    fn a_tap_whose_slot_is_busy_drops_the_copy_instead_of_waiting() {
        let tap = LiveTap::default();
        let (tx, _rx) = mpsc::sync_channel(8);
        tap.attach(tx);
        let held = tap.lock();
        let started = Instant::now();
        tap.send(TrackKind::Mic, 0, &[0.1; 480]);
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(tap.dropped(), 1);
        drop(held);
    }

    #[test]
    fn a_tap_whose_session_is_gone_lets_go() {
        let tap = LiveTap::default();
        let (tx, rx) = mpsc::sync_channel(8);
        tap.attach(tx);
        drop(rx);
        tap.send(TrackKind::Mic, 0, &[0.1; 480]);
        assert!(tap.lock().is_none(), "the dead sender is dropped");
        assert_eq!(tap.dropped(), 0, "a gone session is not a dropped copy");
    }

    // ---- a whole session, with a fake model ----

    #[derive(Default)]
    struct Events {
        segments: Mutex<Vec<LiveSegment>>,
        statuses: Mutex<Vec<LiveStatus>>,
        warnings: Mutex<Vec<String>>,
    }

    impl LiveEvents for Events {
        fn segment(&self, segment: &LiveSegment) {
            self.segments.lock().unwrap().push(segment.clone());
        }
        fn status(&self, status: &LiveStatus) {
            self.statuses.lock().unwrap().push(status.clone());
        }
        fn warn(&self, message: &str) {
            self.warnings.lock().unwrap().push(message.to_string());
        }
    }

    impl Events {
        fn notices(&self) -> Vec<LiveNotice> {
            self.statuses.lock().unwrap().iter().filter_map(|s| s.notice).collect()
        }
    }

    /// Says "chunk N" for the Nth chunk it is given, over the chunk's own span. It can be held
    /// shut until the test opens the gate.
    struct Fake {
        gate: Arc<(Mutex<bool>, Condvar)>,
        calls: u32,
        fail_with: Option<&'static str>,
        panic: bool,
    }

    impl Fake {
        fn open_gate() -> Arc<(Mutex<bool>, Condvar)> {
            Arc::new((Mutex::new(true), Condvar::new()))
        }

        fn shut_gate() -> Arc<(Mutex<bool>, Condvar)> {
            Arc::new((Mutex::new(false), Condvar::new()))
        }

        fn new(gate: &Arc<(Mutex<bool>, Condvar)>) -> Self {
            Self { gate: gate.clone(), calls: 0, fail_with: None, panic: false }
        }

        fn builder(self) -> RecognizerBuilder {
            Box::new(move || Ok(Box::new(self) as Box<dyn Recognizer>))
        }
    }

    fn release(gate: &Arc<(Mutex<bool>, Condvar)>) {
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }

    impl Recognizer for Fake {
        fn recognize(&mut self, chunk: &Chunk, _cancel: &AtomicBool) -> Result<Vec<Segment>, transcribe::TranscribeError> {
            self.calls += 1;
            let mut open = self.gate.0.lock().unwrap();
            while !*open {
                open = self.gate.1.wait(open).unwrap();
            }
            drop(open);
            if self.panic {
                panic!("the fake model crashed");
            }
            if let Some(why) = self.fail_with {
                return Err(transcribe::TranscribeError::Whisper(why.into()));
            }
            Ok(vec![Segment {
                start_ms: chunk.start_ms,
                end_ms: chunk.end_ms(),
                text: format!(" chunk {}", self.calls),
                speaker: None,
            }])
        }
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-live-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn request(dir: &std::path::Path, tracks: Vec<TrackKind>) -> LiveRequest {
        LiveRequest { dir: dir.to_path_buf(), base: "B".into(), tracks, origin: 0, model_id: "fake".into() }
    }

    fn speech48(from_ms: u64, to_ms: u64) -> Vec<f32> {
        (from_ms * 48..to_ms * 48)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let tau = 2.0 * std::f32::consts::PI;
                0.15 * (tau * 180.0 * t).sin() + 0.1 * (tau * 360.0 * t).sin() + 0.05 * (tau * 900.0 * t).sin()
            })
            .collect()
    }

    /// Feeds a single mic track the way the writer does: 20 ms messages carrying their index.
    fn feed(tap: &LiveTap, from_ms: u64, to_ms: u64, loud: bool) {
        let mut ms = from_ms;
        while ms < to_ms {
            let end = (ms + 20).min(to_ms);
            let samples = if loud { speech48(ms, end) } else { vec![0.0; ((end - ms) * 48) as usize] };
            tap.send(TrackKind::Mic, ms * 48, &samples);
            ms = end;
        }
    }

    fn vtt(dir: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(dir.join("B - live transcript.vtt")).ok()
    }

    #[test]
    fn speech_becomes_live_segments_and_the_draft_is_written_on_finish() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        let session =
            LiveSession::start(request(&dir, vec![TrackKind::Mic]), &tap, events.clone(), Fake::new(&Fake::open_gate()).builder())
                .unwrap();
        feed(&tap, 0, 1_000, false);
        feed(&tap, 1_000, 3_000, true);
        feed(&tap, 3_000, 5_000, false);
        let outcome = session.finish(Duration::from_secs(10));

        assert!(!outcome.still_running);
        assert_eq!(outcome.failure, None);
        assert_eq!(outcome.segments, 1);
        let segments = events.segments.lock().unwrap().clone();
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "chunk 1");
        assert!((700..=1_000).contains(&segments[0].start_ms), "{segments:?}");
        assert!((3_000..=3_400).contains(&segments[0].end_ms), "{segments:?}");
        let draft = vtt(&dir).expect("the live draft is written when the session ends");
        assert!(draft.starts_with("WEBVTT"), "{draft}");
        assert!(draft.contains("chunk 1"), "{draft}");
        assert_eq!(outcome.vtt, Some(dir.join("B - live transcript.vtt")));
        assert!(!events.statuses.lock().unwrap().is_empty(), "behind_ms was reported");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_session_that_heard_nothing_writes_no_draft() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        let session =
            LiveSession::start(request(&dir, vec![TrackKind::Mic]), &tap, events, Fake::new(&Fake::open_gate()).builder()).unwrap();
        feed(&tap, 0, 3_000, false);
        let outcome = session.finish(Duration::from_secs(10));
        assert_eq!(outcome.vtt, None);
        assert_eq!(vtt(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_model_over_30_seconds_behind_drops_the_backlog_says_so_once_and_catches_up() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        let gate = Fake::shut_gate();
        let session = LiveSession::start(request(&dir, vec![TrackKind::Mic]), &tap, events.clone(), Fake::new(&gate).builder()).unwrap();
        // Three utterances of 14 s, a second apart. The model is stuck on the first.
        let mut at = 0;
        for _ in 0..3 {
            feed(&tap, at, at + 14_000, true);
            feed(&tap, at + 14_000, at + 15_000, false);
            at += 15_000;
        }
        // Give the collector time to take everything in before the model is let go.
        let deadline = Instant::now() + Duration::from_secs(60);
        while !events.notices().contains(&LiveNotice::Behind) {
            assert!(Instant::now() < deadline, "no behind notice: {:?}", events.statuses.lock().unwrap().last());
            thread::sleep(Duration::from_millis(20));
        }
        release(&gate);
        let outcome = session.finish(Duration::from_secs(60));

        assert!(outcome.dropped_ms >= 13_000, "{outcome:?}");
        assert!(!outcome.still_running);
        let texts: Vec<String> = events.segments.lock().unwrap().iter().map(|s| s.text.clone()).collect();
        assert_eq!(texts, vec!["chunk 1".to_string(), "chunk 2".to_string()], "the middle utterance was dropped, the newest kept");
        let behind: Vec<_> = events.notices().into_iter().filter(|n| *n == LiveNotice::Behind).collect();
        assert_eq!(behind.len(), 1, "one drop, one notice");
        let text = events.statuses.lock().unwrap().iter().find_map(|s| s.text).unwrap();
        assert_eq!(text, "Live transcript is behind; the full transcript after Stop will be complete.");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_model_that_errors_every_time_stops_the_text_with_one_notice_and_nothing_else() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        let mut fake = Fake::new(&Fake::open_gate());
        fake.fail_with = Some("out of memory");
        let session = LiveSession::start(request(&dir, vec![TrackKind::Mic]), &tap, events.clone(), fake.builder()).unwrap();
        for i in 0..5 {
            let at = i * 3_000;
            feed(&tap, at, at + 2_000, true);
            feed(&tap, at + 2_000, at + 3_000, false);
        }
        let outcome = session.finish(Duration::from_secs(30));
        assert!(outcome.failure.as_deref().is_some_and(|f| f.contains("out of memory")), "{outcome:?}");
        assert_eq!(events.notices(), vec![LiveNotice::Failed], "told once");
        assert_eq!(outcome.vtt, None);
        assert!(events.segments.lock().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_model_that_cannot_load_is_one_notice_and_the_session_still_ends_cleanly() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        let builder: RecognizerBuilder = Box::new(|| Err("ggml file is damaged".to_string()));
        let session = LiveSession::start(request(&dir, vec![TrackKind::Mic]), &tap, events.clone(), builder).unwrap();
        feed(&tap, 0, 3_000, true);
        let outcome = session.finish(Duration::from_secs(30));
        assert!(outcome.failure.as_deref().is_some_and(|f| f.contains("damaged")), "{outcome:?}");
        assert_eq!(events.notices(), vec![LiveNotice::Failed]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_model_that_panics_is_contained_and_text_before_it_is_kept() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        // Succeeds on the first chunk and panics on the second.
        struct Crashy(Fake);
        impl Recognizer for Crashy {
            fn recognize(&mut self, chunk: &Chunk, cancel: &AtomicBool) -> Result<Vec<Segment>, transcribe::TranscribeError> {
                self.0.panic = self.0.calls >= 1;
                self.0.recognize(chunk, cancel)
            }
        }
        let crashy = Crashy(Fake::new(&Fake::open_gate()));
        let session = LiveSession::start(
            request(&dir, vec![TrackKind::Mic]),
            &tap,
            events.clone(),
            Box::new(move || Ok(Box::new(crashy) as Box<dyn Recognizer>)),
        )
        .unwrap();
        feed(&tap, 0, 2_000, true);
        feed(&tap, 2_000, 3_500, false);
        feed(&tap, 3_500, 5_500, true);
        feed(&tap, 5_500, 7_000, false);
        let outcome = session.finish(Duration::from_secs(30));
        assert_eq!(outcome.failure.as_deref(), Some("the model crashed"));
        assert_eq!(events.notices(), vec![LiveNotice::Failed]);
        assert!(vtt(&dir).is_some_and(|d| d.contains("chunk 1")), "the first utterance is kept");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finish_with_a_busy_model_saves_what_is_ready_cancels_the_model_and_lets_it_go() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        // The first chunk comes back at once; the second never does, unless it is cancelled.
        let dropped = Arc::new(AtomicBool::new(false));
        // Dropping the model parks the recognizer thread until the test lets it go on, so the test
        // decides when the thread runs its last lines (after the model is gone).
        let release = Arc::new(AtomicBool::new(false));
        struct Slow {
            dropped: Arc<AtomicBool>,
            release: Arc<AtomicBool>,
            n: u32,
        }
        impl Drop for Slow {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(10);
                while !self.release.load(Ordering::SeqCst) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
        impl Recognizer for Slow {
            fn recognize(&mut self, chunk: &Chunk, cancel: &AtomicBool) -> Result<Vec<Segment>, transcribe::TranscribeError> {
                self.n += 1;
                if self.n >= 2 {
                    // Like whisper.cpp's abort callback, the cancel flag is polled while it works.
                    while !cancel.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    return Err(transcribe::TranscribeError::Cancelled);
                }
                Ok(vec![Segment {
                    start_ms: chunk.start_ms,
                    end_ms: chunk.end_ms(),
                    text: format!("chunk {}", self.n),
                    speaker: None,
                }])
            }
        }
        let slow = Slow { dropped: dropped.clone(), release: release.clone(), n: 0 };
        let session = LiveSession::start(
            request(&dir, vec![TrackKind::Mic]),
            &tap,
            events.clone(),
            Box::new(move || Ok(Box::new(slow) as Box<dyn Recognizer>)),
        )
        .unwrap();
        feed(&tap, 0, 2_000, true);
        feed(&tap, 2_000, 3_500, false);
        feed(&tap, 3_500, 5_500, true);
        feed(&tap, 5_500, 7_000, false);
        let deadline = Instant::now() + Duration::from_secs(30);
        while events.segments.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "the first chunk never came back");
            thread::sleep(Duration::from_millis(10));
        }
        let outcome = session.finish(Duration::from_millis(300));
        assert!(outcome.still_running, "{outcome:?}");
        assert!(vtt(&dir).is_some_and(|d| d.contains("chunk 1") && !d.contains("chunk 2")), "what was ready is saved at once");

        let deadline = Instant::now() + Duration::from_secs(10);
        while !dropped.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the cancelled model was never dropped");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(events.notices(), vec![], "a cancel at give-up is not a failure");

        // The recognizer thread is parked in the model's drop. With the draft gone, let it run its
        // last lines: a thread that gave up must not write the draft again. Both threads hold the
        // session's state, which holds `events`, so once this test is the only owner left they
        // have ended and nothing can write into `dir` any more (the dir is not removed under them).
        std::fs::remove_file(dir.join("B - live transcript.vtt")).unwrap();
        release.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Arc::strong_count(&events) > 1 {
            assert!(Instant::now() < deadline, "the session's threads never ended");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(vtt(&dir).is_none(), "a session that gave up writes nothing more");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_second_of_silence_sends_at_most_a_couple_of_statuses_not_one_per_message() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        let session =
            LiveSession::start(request(&dir, vec![TrackKind::Mic]), &tap, events.clone(), Fake::new(&Fake::open_gate()).builder())
                .unwrap();
        feed(&tap, 0, 1_000, false); // 50 messages of 20 ms
        let _ = session.finish(Duration::from_secs(10));
        let sent = events.statuses.lock().unwrap().len();
        assert!((1..=2).contains(&sent), "{sent} statuses for 50 messages");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_lag_that_moves_a_second_or_more_is_reported_and_one_that_stays_is_not() {
        let events = Arc::new(Events::default());
        let inner = Inner {
            backlog: Mutex::new(Backlog::default()),
            wake: Condvar::new(),
            segments: Mutex::new(Vec::new()),
            events: events.clone(),
            cancel: AtomicBool::new(false),
            abandoned: AtomicBool::new(false),
            failure: Mutex::new(None),
            dropped_ms: AtomicU64::new(0),
            last_lag: Mutex::new(None),
            dir: PathBuf::new(),
            base: String::new(),
            model_id: String::new(),
        };
        inner.report_lag(0);
        inner.report_lag(0);
        inner.report_lag(400);
        assert_eq!(events.statuses.lock().unwrap().len(), 2, "the first, then 0 to non-zero");
        inner.report_lag(900);
        inner.report_lag(5_000);
        assert_eq!(events.statuses.lock().unwrap().len(), 2, "a big move inside the same second waits");
        thread::sleep(Duration::from_millis(1_050));
        inner.report_lag(5_000);
        assert_eq!(events.statuses.lock().unwrap().len(), 3, "a second later it goes out");
        inner.report_lag(0);
        assert_eq!(events.statuses.lock().unwrap().len(), 4, "back to zero is always said");
    }

    #[test]
    fn two_tracks_are_mixed_before_they_are_heard() {
        let dir = temp_dir();
        let (tap, events) = (LiveTap::default(), Arc::new(Events::default()));
        let session = LiveSession::start(
            request(&dir, vec![TrackKind::Mic, TrackKind::Meeting]),
            &tap,
            events.clone(),
            Fake::new(&Fake::open_gate()).builder(),
        )
        .unwrap();
        // The speech is only on the meeting track; the mic is silent the whole time.
        let mut ms = 0;
        while ms < 6_000 {
            let loud = (1_000..3_000).contains(&ms);
            let mic = vec![0.0; 960];
            let meeting = if loud { speech48(ms, ms + 20) } else { vec![0.0; 960] };
            tap.send(TrackKind::Mic, ms * 48, &mic);
            tap.send(TrackKind::Meeting, ms * 48, &meeting);
            ms += 20;
        }
        let outcome = session.finish(Duration::from_secs(10));
        assert_eq!(outcome.segments, 1, "{outcome:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_notice_is_one_desktop_notification_per_session_however_often_it_comes() {
        #[derive(Default)]
        struct Notes(Mutex<Vec<Note>>);
        impl Notifier for Notes {
            fn notify(&self, note: Note) {
                self.0.lock().unwrap().push(note);
            }
        }
        let (emit, notes) = (Arc::new(Events::default()), Arc::new(Notes::default()));
        let relay = RelayEvents::new(emit.clone(), notes.clone());
        for _ in 0..3 {
            relay.status(&LiveStatus::noticing(31_000, LiveNotice::Behind));
        }
        relay.status(&LiveStatus::lag(2_000));
        relay.status(&LiveStatus::noticing(0, LiveNotice::Failed));
        assert_eq!(*notes.0.lock().unwrap(), vec![Note::Live(LiveNotice::Behind), Note::Live(LiveNotice::Failed)]);
        assert_eq!(emit.statuses.lock().unwrap().len(), 5, "the window still gets every status");
    }

    #[test]
    fn the_notice_texts_are_the_documented_ones() {
        assert_eq!(
            LiveNotice::Behind.text(),
            "Live transcript is behind; the full transcript after Stop will be complete."
        );
        assert_eq!(LiveNotice::Failed.text(), "Live transcript stopped. Recording continues.");
        assert_eq!(LiveNotice::NeedsModel.text(), "Live transcript needs a model. Download one in Engines first.");
    }
}
