//! The recording engine: wires the pure state machine in `recorder-core` to real audio sources,
//! the encoders, the speaker log and the manifest. It knows nothing about Tauri, so the tests
//! drive it with fake sources.
//!
//! One recording at a time. `handle` runs an event through `state::step` and applies the effects;
//! capture only ever starts from `Effect::StartCapture`, which the state machine emits only after
//! consent (and, for Meet, only when the user turned auto-start on).

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use capture::align::TrackAligner;
use capture::silence::{DEFAULT_THRESHOLD_DBFS, DEFAULT_WINDOW_MS, SilenceDetector};
use capture::{AudioBlock, AudioSource, BlockSink, Counters, Receiver, RecvTimeoutError};
use chrono::{DateTime, FixedOffset, Local, SecondsFormat};
use recorder_core::clock::RecordingClock;
use recorder_core::encoder::{EncoderOpts, FinishedFile, PartRoller};
use recorder_core::manifest::{
    self, ManifestStatus, RecordingManifest, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry,
};
use recorder_core::messages::{ExtensionMessage, MsgKind};
use recorder_core::naming::{self, TrackKind};
use recorder_core::sidecar::SpeakerLog;
use recorder_core::state::{
    ActiveMeets, Effect, Event, NotifyKind, Reason, Session, State, accept_speaker_event, step,
};
use recorder_core::usage::Usage;

use crate::live::{LiveFactory, LiveNotice, LiveRequest, LiveSession, LiveStartError, LiveTap, LiveView};
use crate::settings::Settings;

const FALLBACK_TITLE: &str = "Meeting";
/// How long a consumer waits for a block before checking whether the run is over.
const POLL: Duration = Duration::from_millis(50);
/// `TrackRun::done` holds this until the run ends.
const NOT_DONE: u64 = u64::MAX;
/// Blocks a source's queue holds. `capture::SINK_CAPACITY_BLOCKS` (200) is 2 s only for 10 ms
/// blocks; a small cpal callback can be a few milliseconds, so the engine sizes the queue for
/// 2.5 ms blocks (Task 11 review note: size the queue by duration).
const SINK_BLOCKS: usize = 1000;
/// Quit and OS logout stop the recording within this long (plan: Shutdown drain).
pub const SHUTDOWN_BUDGET: Duration = Duration::from_secs(5);
const USAGE_FLUSH_EVERY: Duration = Duration::from_secs(60);
/// How long Stop waits for the live transcript to finish its last chunk. After that the draft is
/// saved as it stands and the model is cancelled.
const LIVE_FINISH_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("could not write to the Desktop folder: {0}")]
    Desktop(String),
    #[error("no audio source could start: {0}")]
    Capture(String),
}

/// A desktop notification, by meaning. The app turns it into text and shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Started,
    FinishSetup,
    SecondCallIgnored,
    DesktopWriteFailed,
    CaptureFailed,
    Saved { folder: String },
    MeetingSilent,
    SaveIncomplete,
    ChromeClosed,
    Uploaded,
    /// Once per recording: the two tracks could not be mixed, so they upload as they are.
    MixFailed,
    /// Once per recording. `retrying` is false when the upload waits for the user.
    UploadFailed { retrying: bool },
    /// Once per mic gap, when it opens. The retries inside the gap say nothing.
    MicLost,
    /// Once per mic gap, when the mic is back. `at` is the local time of day, `hh:mm`.
    MicBack { device: Option<String>, at: String },
    /// The live transcript fell behind, stopped, or has no model to run. The recording is untouched.
    Live(LiveNotice),
}

impl Note {
    pub fn text(&self) -> String {
        match self {
            Note::Started => "Recording started — tell the people in the call.".into(),
            Note::FinishSetup => "Finish setup first.".into(),
            Note::SecondCallIgnored => {
                "Already recording another call. This one is not being recorded.".into()
            }
            Note::DesktopWriteFailed => {
                "Couldn't save to the Desktop. Recording did not start.".into()
            }
            Note::CaptureFailed => {
                "Couldn't open the microphone or the meeting audio. Recording did not start.".into()
            }
            Note::Saved { folder } => {
                format!("Saved to Desktop › Meeting Recordings › {folder}. Uploading…")
            }
            Note::MeetingSilent => {
                "Meeting audio is silent — check System Audio Recording permission.".into()
            }
            Note::SaveIncomplete => "Saving took too long. Your files are on the Desktop and \
                will be finished the next time Bruha Recorder starts."
                .into(),
            Note::ChromeClosed => "Chrome closed — recording stopped and saved.".into(),
            Note::Uploaded => "Uploaded to bruhaOS Recordings.".into(),
            Note::MixFailed => "Couldn't mix the audio. Uploading the two tracks instead.".into(),
            Note::UploadFailed { retrying: true } => {
                "Upload failed. Your files are safe on the Desktop. Retrying.".into()
            }
            Note::UploadFailed { retrying: false } => "Upload failed. Your files are safe on the \
                Desktop. Open the Bruha Recorder menu to see why."
                .into(),
            Note::MicLost => "Mic disconnected. Recording continues.".into(),
            Note::MicBack { device: Some(device), at } => format!("Mic back ({device}) at {at}."),
            Note::MicBack { device: None, at } => format!("Mic back at {at}."),
            Note::Live(notice) => notice.text().into(),
        }
    }
}

pub trait Notifier: Send + Sync {
    fn notify(&self, note: Note);
}

/// Opens the audio devices. A trait so the tests can use fakes.
pub trait SourceFactory: Send {
    fn mic(&self) -> Result<Box<dyn AudioSource>, String>;
    fn system(&self) -> Result<Box<dyn AudioSource>, String>;
}

/// The real devices.
pub struct DeviceSources;

impl SourceFactory for DeviceSources {
    fn mic(&self) -> Result<Box<dyn AudioSource>, String> {
        capture::mic::MicSource::default_device()
            .map(|s| Box::new(s) as Box<dyn AudioSource>)
            .map_err(|e| e.to_string())
    }

    fn system(&self) -> Result<Box<dyn AudioSource>, String> {
        capture::default_system_source().map_err(|e| e.to_string())
    }
}

/// Appends timestamped lines to `<dir>/recorder.log` and mirrors them to stderr.
#[derive(Debug, Clone, Default)]
pub struct Logger {
    path: Option<PathBuf>,
}

impl Logger {
    pub fn to_dir(dir: &Path) -> Self {
        Self { path: Some(dir.join("recorder.log")) }
    }

    pub fn error(&self, message: &str) {
        self.write("ERROR", message);
    }

    pub fn warn(&self, message: &str) {
        self.write("WARN", message);
    }

    pub fn info(&self, message: &str) {
        self.write("INFO", message);
    }

    fn write(&self, level: &str, message: &str) {
        let line = format!("{} {level} {message}\n", Local::now().to_rfc3339());
        eprint!("{line}");
        if let Some(path) = &self.path {
            let opened = OpenOptions::new().create(true).append(true).open(path);
            if let Ok(mut file) = opened {
                // A log that cannot be written must never stop a recording.
                let _ = file.write_all(line.as_bytes());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateLabel {
    SetupNeeded,
    Idle,
    Recording,
    Paused,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakerNames {
    /// Not a Meet-bound recording: the menu says nothing about names.
    NotApplicable,
    FromCaptions,
    TurnOnCaptions,
}

/// Something the user should fix, shown as the reason line of an idle menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alert {
    DesktopDenied,
    MeetingSilent,
    DetectorBroken,
    /// A writer missed the stop budget; the next launch finishes the recording.
    SaveIncomplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadFailure {
    Offline { retry_at: String },
    KeyRejected,
    DailyLimit,
    FileMissing,
    /// Any other reason, already a sentence for the menu (a refused recording, a server error).
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadPhase {
    Uploading { file: u32, of: u32, done_bytes: u64, total_bytes: u64 },
    WaitingForAddress,
    WaitingForKey,
    /// A key may be stored, but the system credential store could not be read.
    KeyUnreadable,
    /// The upload list could not be written to disk (not an upload failure).
    QueueNotSaved,
    Failed(UploadFailure),
    /// Deleted on bruhaOS: the Desktop copy stays and is never uploaded again.
    Dropped,
}

/// What the uploader reports for the newest recording that needs attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadProgress {
    pub title: String,
    pub phase: UploadPhase,
}

/// Why a finished recording is not uploading yet, from the settings alone.
pub fn waiting_phase(settings: &Settings, has_key: bool) -> Option<UploadPhase> {
    if !settings.upload_enabled {
        None
    } else if settings.server_url.is_none() {
        Some(UploadPhase::WaitingForAddress)
    } else if !has_key {
        Some(UploadPhase::WaitingForKey)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayStatus {
    pub state: StateLabel,
    pub elapsed_ms: u64,
    pub title: String,
    pub upload: Option<UploadProgress>,
    /// The alert as a sentence for logs; the tray renders `alert` itself.
    pub warning: Option<String>,
    pub alert: Option<Alert>,
    pub speaker_names: SpeakerNames,
    pub auto_start: bool,
    /// The mic is down right now. The recording carries on without it and the tray says so.
    pub mic_lost: bool,
}

struct TrackRun {
    kind: TrackKind,
    source: Box<dyn AudioSource>,
    aligner: Arc<Mutex<TrackAligner>>,
    counters: Arc<Counters>,
    done: Arc<AtomicU64>,
    consumer: JoinHandle<(Vec<FinishedFile>, Option<String>)>,
}

struct Active {
    manifest_path: PathBuf,
    base: String,
    manifest: RecordingManifest,
    clock: RecordingClock,
    t0: Instant,
    tracks: Vec<TrackRun>,
    speakers: SpeakerLog,
    speaker_events: usize,
    silence: Arc<AtomicBool>,
    silence_reported: bool,
    /// Wall-clock start, to turn a gap's offset into the time of day shown in a notice.
    started: DateTime<FixedOffset>,
    /// Mic gaps already announced as lost / as back, so each is said once however often the mic
    /// source retries.
    mic_lost_told: usize,
    mic_back_told: usize,
    /// Where each writer copies its aligned audio for the live transcript, when one runs.
    tap: LiveTap,
    live: Option<LiveSession>,
    /// A live session already ran (or tried to) on this recording; a second one would overwrite
    /// the first one's draft.
    live_used: bool,
}

impl Active {
    fn mic_counters(&self) -> Option<&Arc<Counters>> {
        self.tracks.iter().find(|r| r.kind == TrackKind::Mic).map(|r| &r.counters)
    }
}

fn track_name(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Mic => "mic",
        TrackKind::Meeting => "meeting",
    }
}

fn rfc3339(t: DateTime<FixedOffset>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn track_entries(kind: TrackKind, files: &[FinishedFile]) -> Vec<TrackEntry> {
    files
        .iter()
        .enumerate()
        .map(|(i, f)| TrackEntry {
            kind,
            part: i as u32 + 1,
            filename: f
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            bytes: f.bytes,
            duration_ms: f.duration_ms,
        })
        .collect()
}

struct ConsumerArgs {
    kind: TrackKind,
    rx: Receiver<AudioBlock>,
    dir: PathBuf,
    base: String,
    t0: Instant,
    aligner: Arc<Mutex<TrackAligner>>,
    done: Arc<AtomicU64>,
    counters: Arc<Counters>,
    silence_flag: Arc<AtomicBool>,
    silence_window_ms: u64,
    tap: LiveTap,
}

fn spawn_consumer(args: ConsumerArgs) -> JoinHandle<(Vec<FinishedFile>, Option<String>)> {
    let ConsumerArgs { kind, rx, dir, base, t0, aligner, done, counters, silence_flag, silence_window_ms, tap } = args;
    let mut roller = PartRoller::new(&dir, &base, kind, EncoderOpts::default());
    let mut detector = (kind == TrackKind::Meeting)
        .then(|| SilenceDetector::new(DEFAULT_THRESHOLD_DBFS, silence_window_ms));
    thread::spawn(move || {
        let mut failure: Option<String> = None;
        let mut write = |samples: &[f32], failure: &mut Option<String>| {
            if samples.is_empty() || failure.is_some() {
                return;
            }
            if let Some(alert) = detector.as_mut().and_then(|d| d.feed(samples)) {
                counters.note(format!("meeting audio was silent for {} s", alert.silent_ms / 1000));
                silence_flag.store(true, Ordering::SeqCst);
            }
            if let Err(e) = roller.write(samples) {
                *failure = Some(format!("{} track could not be written: {e}", track_name(kind)));
            }
        };
        // The live transcript gets the same aligned samples the file gets, so a mic gap arrives as
        // silence and a pause as no samples. The tap never blocks (see `LiveTap::send`): a full
        // queue or a busy lock drops the copy, so it cannot slow this writer.
        let push = |block: AudioBlock| {
            let (samples, end) = {
                let mut aligner = aligner.lock().expect("aligner lock poisoned");
                let samples = aligner.push(block);
                (samples, aligner.written_samples())
            };
            tap.send(kind, end - samples.len() as u64, &samples);
            samples
        };
        loop {
            match rx.recv_timeout(POLL) {
                Ok(block) => write(&push(block), &mut failure),
                Err(RecvTimeoutError::Timeout) => {
                    if done.load(Ordering::SeqCst) != NOT_DONE {
                        break;
                    }
                }
                // The source ended on its own; its track still runs to the end of the recording.
                Err(RecvTimeoutError::Disconnected) => {
                    if done.load(Ordering::SeqCst) != NOT_DONE {
                        break;
                    }
                    thread::sleep(POLL);
                }
            }
        }
        while let Ok(block) = rx.try_recv() {
            write(&push(block), &mut failure);
        }
        if failure.is_none() {
            let stop = t0 + Duration::from_nanos(done.load(Ordering::SeqCst));
            let (tail, end) = {
                let mut aligner = aligner.lock().expect("aligner lock poisoned");
                let tail = aligner.finish(stop);
                (tail, aligner.written_samples())
            };
            tap.send(kind, end - tail.len() as u64, &tail);
            write(&tail, &mut failure);
        }
        match roller.finish() {
            Ok(files) => (files, failure),
            Err(e) => (
                Vec::new(),
                failure.or_else(|| Some(format!("{} track could not be finished: {e}", track_name(kind)))),
            ),
        }
    })
}

/// Ends a live session and logs what it left. The manifest is never touched: a live problem is a
/// log line and a notice, not a mark on the recording.
fn finish_live(log: &Logger, id: uuid::Uuid, session: LiveSession, grace: Duration) {
    let outcome = session.finish(grace);
    log.info(&format!(
        "recording={id} live transcript ended: {} segment(s){}{}",
        outcome.segments,
        if outcome.still_running { ", the model was cancelled at the grace limit" } else { "" },
        outcome.vtt.as_ref().map(|p| format!(", saved to {}", p.display())).unwrap_or_default(),
    ));
    if let Some(failure) = &outcome.failure {
        log.warn(&format!("recording={id} live transcript failed: {failure}"));
    }
    if outcome.dropped_ms > 0 || outcome.tap_dropped > 0 {
        log.warn(&format!(
            "recording={id} live transcript lost audio: {} ms dropped while behind, {} copies not handed over",
            outcome.dropped_ms, outcome.tap_dropped
        ));
    }
}

/// Waits for a thread to finish, giving up at `limit`. A thread that misses the limit is left to
/// finish on its own.
fn join_bounded<T>(handle: JoinHandle<T>, limit: Instant) -> Option<T> {
    while !handle.is_finished() {
        if Instant::now() >= limit {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
    handle.join().ok()
}

pub struct Engine {
    settings: Settings,
    output_root: PathBuf,
    factory: Box<dyn SourceFactory>,
    notifier: Arc<dyn Notifier>,
    log: Logger,
    /// The Meet calls the extension reports as open (Task 14 feeds it).
    pub meets: ActiveMeets,
    state: State,
    active: Option<Active>,
    upload: Option<UploadProgress>,
    alert: Option<Alert>,
    /// The Chrome bridge itself is down (set by the app, not by any call).
    detector_broken: bool,
    /// Calls whose extension detector reports itself broken.
    broken_calls: HashSet<String>,
    /// Notices already shown for a call. The extension re-announces an open call every few
    /// seconds, so each of these is said once per call until the condition behind it changes.
    told: Vec<(String, NotifyKind)>,
    pub usage: Usage,
    usage_path: Option<PathBuf>,
    last_flush: Instant,
    stop_reason: &'static str,
    silence_window_ms: u64,
    /// Starts live transcripts. Without one, asking for a live transcript says it is not available.
    live_factory: Option<Box<dyn LiveFactory>>,
    /// The Record view's choice for the next recording only; the saved setting applies when unset.
    live_next: Option<bool>,
    /// Called with the manifest path once a recording is saved; the app queues its upload.
    pub on_stopped: Box<dyn Fn(PathBuf) + Send>,
}

impl Engine {
    pub fn new(
        output_root: PathBuf,
        settings: Settings,
        factory: Box<dyn SourceFactory>,
        notifier: Arc<dyn Notifier>,
        log: Logger,
    ) -> Self {
        Self {
            settings,
            output_root,
            factory,
            notifier,
            log,
            meets: ActiveMeets::new(),
            state: State::Idle,
            active: None,
            upload: None,
            alert: None,
            detector_broken: false,
            broken_calls: HashSet::new(),
            told: Vec::new(),
            usage: Usage::default(),
            usage_path: None,
            last_flush: Instant::now(),
            stop_reason: "manual",
            silence_window_ms: DEFAULT_WINDOW_MS,
            live_factory: None,
            live_next: None,
            on_stopped: Box::new(|_| {}),
        }
    }

    pub fn set_live_factory(&mut self, factory: Box<dyn LiveFactory>) {
        self.live_factory = Some(factory);
    }

    /// What the Record view shows about the live transcript.
    pub fn live_view(&self) -> LiveView {
        LiveView {
            default_on: self.settings.live_transcript,
            next_on: self.live_next.unwrap_or(self.settings.live_transcript),
            running: self.active.as_ref().is_some_and(|a| a.live.is_some()),
        }
    }

    /// Turns the live transcript on or off.
    ///
    /// With no recording running this is the choice for the next recording only. During a
    /// recording, on starts a session from now (its text is timed on the recording's clock) and
    /// off ends it and saves the draft. A recording gets one session: after it ends, on is refused.
    /// An error is a sentence for the window; the recording is never touched.
    pub fn set_live(&mut self, enabled: bool) -> Result<(), String> {
        let Some(active) = self.active.as_ref() else {
            self.live_next = Some(enabled);
            return Ok(());
        };
        if enabled {
            if active.live.is_some() {
                return Ok(());
            }
            if active.live_used {
                return Err("Live transcript already ended for this recording.".into());
            }
            let origin = active
                .tracks
                .iter()
                .map(|t| t.aligner.lock().expect("aligner lock poisoned").written_samples())
                .max()
                .unwrap_or(0);
            return self.begin_live(origin).map_err(|e| e.to_string());
        }
        self.end_live_in_background();
        Ok(())
    }

    /// Starts a live session on the recording in progress. Never fails the recording.
    fn begin_live(&mut self, origin: u64) -> Result<(), LiveStartError> {
        let Some(active) = self.active.as_mut() else {
            return Err(LiveStartError::Failed("no recording is running".into()));
        };
        active.live_used = true;
        let Some(factory) = self.live_factory.as_ref() else {
            return Err(LiveStartError::Failed("live transcript is not available in this build".into()));
        };
        let request = LiveRequest {
            dir: active.manifest_path.parent().map(Path::to_path_buf).unwrap_or_default(),
            base: active.base.clone(),
            tracks: active.tracks.iter().map(|t| t.kind).collect(),
            origin,
            model_id: String::new(),
        };
        let session = factory.start(request, &active.tap)?;
        self.log.info(&format!("recording={} live transcript started", active.manifest.client_recording_id));
        active.live = Some(session);
        Ok(())
    }

    /// Detaches the live session from the recording and lets a short-lived thread finish it, so
    /// the caller (a window command holding the app's lock) returns at once. The draft is saved by
    /// that thread within [`LIVE_FINISH_GRACE`].
    fn end_live_in_background(&mut self) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let Some(session) = active.live.take() else {
            return;
        };
        let (log, id) = (self.log.clone(), active.manifest.client_recording_id);
        // The session moves into the closure; a spawn that fails hands it back through this slot
        // so it can be finished inline with no wait (the model is cancelled at once).
        let slot = Arc::new(Mutex::new(Some(session)));
        let for_thread = slot.clone();
        let log_for_thread = log.clone();
        let spawned = thread::Builder::new().name("live-finish".into()).spawn(move || {
            let taken = for_thread.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(session) = taken {
                finish_live(&log_for_thread, id, session, LIVE_FINISH_GRACE);
            }
        });
        if let Err(e) = spawned {
            log.warn(&format!("recording={id} live transcript finish thread did not start: {e}"));
            let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(session) = taken {
                finish_live(&log, id, session, Duration::ZERO);
            }
        }
    }

    /// Loads the usage counters from `path` and keeps writing them there.
    pub fn with_usage_file(mut self, path: PathBuf) -> Self {
        match Usage::load(&path) {
            Ok(usage) => self.usage = usage,
            Err(e) => self.log.warn(&format!("usage file could not be read, starting empty: {e}")),
        }
        self.usage_path = Some(path);
        self
    }

    /// A settings change can change why a call could not start, so the setup notice is due again.
    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
        self.told.retain(|(_, kind)| *kind != NotifyKind::FinishSetup);
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// The folder the engine is recording into right now, nothing when no recording runs. A
    /// recording stopped by `stop_and_save` is no longer active once the lock is free again.
    pub fn recording_folder(&self) -> Option<PathBuf> {
        self.active.as_ref().and_then(|a| a.manifest_path.parent().map(Path::to_path_buf))
    }

    pub fn set_upload(&mut self, upload: Option<UploadProgress>) {
        self.upload = upload;
    }

    /// The bridge itself is down or up again.
    pub fn set_detector_broken(&mut self, broken: bool) {
        self.detector_broken = broken;
    }

    /// One call's detector health. The tray warning shows while the bridge is down or any call
    /// reports broken; a call only ever changes its own flag.
    pub fn set_call_detector_broken(&mut self, meet_session: &str, broken: bool) {
        if broken {
            self.broken_calls.insert(meet_session.to_string());
        } else {
            self.broken_calls.remove(meet_session);
        }
    }

    fn detector_is_broken(&self) -> bool {
        self.detector_broken || !self.broken_calls.is_empty()
    }

    pub fn log(&self) -> &Logger {
        &self.log
    }

    /// Takes the title from the newest open Meet call, else "Meeting"; there is no text entry.
    pub fn manual_start(&mut self) -> Vec<Effect> {
        let title = self.meets.latest_title().unwrap_or_else(|| FALLBACK_TITLE.to_string());
        self.handle(Event::ManualStart { title })
    }

    /// Runs `event` through the state machine and applies what it asks for. Returns the effects
    /// the state machine produced.
    pub fn handle(&mut self, event: Event) -> Vec<Effect> {
        let reason = match &event {
            Event::MeetEnded { .. } => "call_ended",
            _ => "manual",
        };
        self.handle_for(event, reason)
    }

    /// The native host for `meet_session` stayed gone past its grace period (Chrome quit or
    /// crashed). Stops a recording bound to that call and records why.
    pub fn handle_host_gone(&mut self, meet_session: String) -> Vec<Effect> {
        self.handle_for(Event::MeetEnded { meet_session }, "host_gone")
    }

    /// Tells the user a Meet recording was saved because Chrome went away, and counts it.
    pub fn chrome_closed(&mut self) {
        self.usage.record("auto_stops.host_gone", 1);
        self.notifier.notify(Note::ChromeClosed);
    }

    fn handle_for(&mut self, event: Event, reason: &'static str) -> Vec<Effect> {
        // The extension re-announces an open call every few seconds. A recording the user stopped
        // must not restart from that, so a Stop marks the call it was bound to, and a later
        // MeetStarted for a marked call is ignored until the call really ends.
        match &event {
            Event::Stop => {
                if let State::Recording { session } | State::Paused { session } = &self.state {
                    if let Some(code) = session.meet_session.clone() {
                        self.meets.stop_by_user(&code);
                    }
                }
            }
            Event::MeetStarted { meet_session, .. } if self.meets.is_stopped_by_user(meet_session) => {
                return vec![Effect::Ignore(Reason::StoppedByUser)];
            }
            Event::MeetEnded { meet_session } => {
                self.told.retain(|(code, _)| code != meet_session);
            }
            _ => {}
        }
        let announced_call = match &event {
            Event::MeetStarted { meet_session, .. } => Some(meet_session.clone()),
            _ => None,
        };
        self.stop_reason = reason;
        let consent = self.settings.to_state();
        let (next, effects) = step(&self.state, event, &consent);
        self.state = next;
        let mut start_failed = false;
        for effect in &effects {
            match effect {
                Effect::StartCapture => {
                    if let Err(e) = self.start_recording() {
                        start_failed = true;
                        self.log.error(&format!("start refused: {e}"));
                        self.state = State::Idle;
                        let note = match e {
                            StartError::Desktop(_) => {
                                self.alert = Some(Alert::DesktopDenied);
                                Note::DesktopWriteFailed
                            }
                            StartError::Capture(_) => Note::CaptureFailed,
                        };
                        self.notifier.notify(note);
                    }
                }
                Effect::Notify(kind) => {
                    if start_failed && *kind == NotifyKind::Started {
                        continue;
                    }
                    if let Some(call) = &announced_call {
                        if *kind != NotifyKind::Started && self.already_told(call, *kind) {
                            continue;
                        }
                    }
                    self.notifier.notify(match kind {
                        NotifyKind::Started => Note::Started,
                        NotifyKind::SecondCallIgnored => Note::SecondCallIgnored,
                        NotifyKind::FinishSetup => Note::FinishSetup,
                    });
                }
                Effect::PauseCapture => self.pause_capture(),
                Effect::ResumeCapture => self.resume_capture(),
                Effect::BindSession(code) => self.bind_session(code),
                Effect::StopAndSave => self.stop_and_save(SHUTDOWN_BUDGET),
                Effect::Ignore(_) => {}
            }
        }
        if matches!(self.state, State::Idle) {
            self.told.retain(|(_, kind)| *kind != NotifyKind::SecondCallIgnored);
        }
        effects
    }

    /// True when `kind` was already said for `call`; otherwise remembers it and returns false.
    fn already_told(&mut self, call: &str, kind: NotifyKind) -> bool {
        if self.told.iter().any(|(c, k)| c == call && *k == kind) {
            return true;
        }
        self.told.push((call.to_string(), kind));
        false
    }

    /// Quit or OS logout: stops and saves a recording in progress, bounded by [`SHUTDOWN_BUDGET`].
    pub fn shutdown(&mut self) {
        if matches!(self.state, State::Recording { .. } | State::Paused { .. }) {
            let consent = self.settings.to_state();
            self.state = step(&self.state, Event::Stop, &consent).0;
            self.stop_reason = "quit";
            self.stop_and_save(SHUTDOWN_BUDGET);
        }
        self.flush_usage();
    }

    /// Writes a speaker event to the sidecar at the recorded time of its receipt, only while audio
    /// is being recorded for the bound call.
    pub fn push_speaker(&mut self, msg: &ExtensionMessage, receipt: Instant) {
        if !accept_speaker_event(&self.state, &msg.meet_session) {
            return;
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let Some(name) = msg.name.as_deref().filter(|n| !n.trim().is_empty()) else {
            return;
        };
        let t_ms = active.clock.elapsed_ms(receipt);
        let logged = match msg.kind {
            MsgKind::SpeakerChanged => active.speakers.speaker_changed(t_ms, name),
            MsgKind::CaptionBlock => {
                active.speakers.caption_block(t_ms, msg.duration_ms.unwrap_or_default(), name, None)
            }
            _ => return,
        };
        match logged {
            Ok(()) => active.speaker_events += 1,
            Err(e) => self.log.error(&format!(
                "recording={} speaker event not written: {e}",
                active.manifest.client_recording_id
            )),
        }
    }

    /// Call about once a second: reports a silent meeting track once per recording and writes the
    /// usage counters every 60 s.
    pub fn tick(&mut self) {
        let mut silent_id = None;
        if let Some(active) = self.active.as_mut() {
            if active.silence.load(Ordering::SeqCst) && !active.silence_reported {
                active.silence_reported = true;
                active
                    .manifest
                    .warnings
                    .push("meeting audio was silent for 30 s; check the system audio permission".into());
                if let Err(e) = manifest::write_atomic(&active.manifest_path, &active.manifest) {
                    self.log.error(&format!("manifest not updated: {e}"));
                }
                silent_id = Some(active.manifest.client_recording_id);
            }
        }
        if let Some(id) = silent_id {
            self.alert = Some(Alert::MeetingSilent);
            self.log.warn(&format!("recording={id} meeting audio is silent"));
            self.notifier.notify(Note::MeetingSilent);
        }
        self.check_mic();
        if self.last_flush.elapsed() >= USAGE_FLUSH_EVERY {
            self.flush_usage();
        }
    }

    /// Says each mic gap once when it opens and once when the mic is back, and keeps the gaps in
    /// `recording.json` as they happen (so a crash still leaves them). The mic source retries on
    /// its own thread; nothing it does between the two moments reaches here.
    fn check_mic(&mut self) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        // Why each reopen attempt failed goes to the log, a line per new reason and not one per retry.
        let id = active.manifest.client_recording_id;
        for run in &active.tracks {
            for why in run.counters.take_retry_log() {
                self.log.warn(&format!("recording={id} {} could not be reopened: {why}", track_name(run.kind)));
            }
        }
        let Some(counters) = active.mic_counters() else {
            return;
        };
        let gaps = counters.gaps();
        let reason_changed = gaps.last().map(|g| &g.last_reason) != active.manifest.mic_gaps.last().map(|g| &g.last_reason)
            && !gaps.is_empty();
        let mut notes = Vec::new();
        for (i, gap) in gaps.iter().enumerate() {
            if i >= active.mic_lost_told {
                active.mic_lost_told = i + 1;
                notes.push(Note::MicLost);
            }
            if let Some(end) = gap.end.filter(|_| i >= active.mic_back_told) {
                active.mic_back_told = i + 1;
                let ms = end.saturating_duration_since(active.t0).as_millis() as i64;
                let at = (active.started + chrono::Duration::milliseconds(ms)).format("%H:%M").to_string();
                notes.push(Note::MicBack { device: gap.to_device.clone(), at });
            }
        }
        if notes.is_empty() && !reason_changed {
            return;
        }
        active.manifest.mic_gaps = capture::manifest_gaps(&gaps, active.t0, Instant::now());
        if let Err(e) = manifest::write_atomic(&active.manifest_path, &active.manifest) {
            self.log.error(&format!("manifest not updated: {e}"));
        }
        for note in notes {
            self.log.warn(&format!("recording={id} {}", note.text()));
            self.notifier.notify(note);
        }
    }

    pub fn status(&self) -> TrayStatus {
        let session = self.state.session();
        let state = match &self.state {
            State::Idle if !self.settings.consent_acknowledged => StateLabel::SetupNeeded,
            State::Idle => StateLabel::Idle,
            State::Recording { .. } => StateLabel::Recording,
            State::Paused { .. } => StateLabel::Paused,
            State::Stopping { .. } => StateLabel::Stopping,
        };
        let speaker_names = match (&self.active, session) {
            (Some(active), Some(s)) if s.meet_session.is_some() => {
                if active.speaker_events > 0 {
                    SpeakerNames::FromCaptions
                } else {
                    SpeakerNames::TurnOnCaptions
                }
            }
            _ => SpeakerNames::NotApplicable,
        };
        let alert = match self.alert {
            None if self.detector_is_broken() => Some(Alert::DetectorBroken),
            other => other,
        };
        TrayStatus {
            state,
            elapsed_ms: self
                .active
                .as_ref()
                .map_or(0, |a| a.clock.elapsed_ms(Instant::now())),
            title: session.map(|s| s.title.clone()).unwrap_or_default(),
            upload: self.upload.clone(),
            warning: alert.map(|a| format!("{a:?}")),
            alert,
            speaker_names,
            auto_start: self.settings.meet_auto_start,
            mic_lost: self
                .active
                .as_ref()
                .and_then(Active::mic_counters)
                .is_some_and(|c| c.gaps().last().is_some_and(|g| g.end.is_none())),
        }
    }

    fn flush_usage(&mut self) {
        self.last_flush = Instant::now();
        let Some(path) = self.usage_path.clone() else {
            return;
        };
        if self.usage.is_dirty() {
            if let Err(e) = self.usage.save(&path) {
                self.log.warn(&format!("usage not written: {e}"));
            }
        }
    }

    fn start_recording(&mut self) -> Result<(), StartError> {
        let Some(session) = self.state.session().cloned() else {
            return Err(StartError::Desktop("no session".into()));
        };
        let started = Local::now().fixed_offset();
        let t0 = Instant::now();
        let title = naming::sanitize_title(&session.title, FALLBACK_TITLE);

        // 1. The folder and the first manifest. A refusal here means nothing is captured.
        fs::create_dir_all(&self.output_root)
            .map_err(|e| StartError::Desktop(format!("{}: {e}", self.output_root.display())))?;
        let dir = naming::unique_dir(&self.output_root, &naming::folder_name(started, &title));
        fs::create_dir(&dir).map_err(|e| StartError::Desktop(format!("{}: {e}", dir.display())))?;
        let base = dir
            .file_name()
            .expect("unique_dir returns a named directory")
            .to_string_lossy()
            .into_owned();
        let (bound, warning) = if session.source == Source::Manual {
            self.meets.bind_for_manual()
        } else {
            (session.meet_session.clone(), None)
        };
        let manifest_path = dir.join(naming::manifest_file(&base));
        let mut manifest = RecordingManifest {
            schema_version: SCHEMA_VERSION,
            client_recording_id: session.client_recording_id,
            title,
            source: session.source,
            meet_session: bound.clone(),
            started_at: rfc3339(started),
            ended_at: None,
            duration_ms: 0,
            pauses: vec![],
            tracks: vec![],
            mixed: vec![],
            mic_gaps: vec![],
            speaker_source: SpeakerSource::None,
            warnings: warning.into_iter().collect(),
            status: ManifestStatus::Recording,
        };
        if let Err(e) = manifest::write_atomic(&manifest_path, &manifest) {
            let _ = fs::remove_dir_all(&dir);
            return Err(StartError::Desktop(e.to_string()));
        }
        if session.meet_session != bound {
            self.rebind_state(bound);
        }

        // 2. Only now the audio sources, each into its own queue and aligner.
        let silence = Arc::new(AtomicBool::new(false));
        let tap = LiveTap::default();
        let mut tracks = Vec::new();
        let mut failures = Vec::new();
        let opened = [
            (TrackKind::Mic, self.factory.mic()),
            (TrackKind::Meeting, self.factory.system()),
        ];
        for (kind, opened) in opened {
            let mut source = match opened {
                Ok(source) => source,
                Err(e) => {
                    failures.push(format!("{} could not open: {e}", track_name(kind)));
                    continue;
                }
            };
            let (sink, rx) = BlockSink::bounded(SINK_BLOCKS);
            let counters = sink.counters().clone();
            if let Err(e) = source.start(sink) {
                failures.push(format!("{} could not start: {e}", track_name(kind)));
                continue;
            }
            let aligner = Arc::new(Mutex::new(TrackAligner::new(t0)));
            let done = Arc::new(AtomicU64::new(NOT_DONE));
            let consumer = spawn_consumer(ConsumerArgs {
                kind,
                rx,
                dir: dir.clone(),
                base: base.clone(),
                t0,
                aligner: aligner.clone(),
                done: done.clone(),
                counters: counters.clone(),
                silence_flag: silence.clone(),
                silence_window_ms: self.silence_window_ms,
                tap: tap.clone(),
            });
            tracks.push(TrackRun { kind, source, aligner, counters, done, consumer });
        }
        if tracks.is_empty() {
            let _ = fs::remove_dir_all(&dir);
            return Err(StartError::Capture(failures.join("; ")));
        }
        manifest.warnings.extend(failures);
        if let Err(e) = manifest::write_atomic(&manifest_path, &manifest) {
            self.log.warn(&format!("manifest not updated after capture started: {e}"));
        }

        self.alert = None;
        self.log.info(&format!(
            "recording={} started source={:?} dir={}",
            manifest.client_recording_id,
            manifest.source,
            dir.display()
        ));
        self.usage.record(
            match manifest.source {
                Source::Meet => "recordings_started.meet",
                Source::Manual => "recordings_started.manual",
            },
            1,
        );
        let speakers = SpeakerLog::create(&dir, &base);
        self.active = Some(Active {
            manifest_path,
            base,
            manifest,
            clock: RecordingClock::start(t0),
            t0,
            tracks,
            speakers,
            speaker_events: 0,
            silence,
            silence_reported: false,
            started,
            mic_lost_told: 0,
            mic_back_told: 0,
            tap,
            live: None,
            live_used: false,
        });
        // Live transcript: the Record view's choice for this recording, else the saved setting.
        // Whatever goes wrong here is a notice; the recording is already running.
        if self.live_next.take().unwrap_or(self.settings.live_transcript) {
            if let Err(e) = self.begin_live(0) {
                self.log.warn(&format!("live transcript not started: {e}"));
                self.notifier.notify(Note::Live(match e {
                    LiveStartError::NeedsModel => LiveNotice::NeedsModel,
                    LiveStartError::Failed(_) => LiveNotice::Failed,
                }));
            }
        }
        Ok(())
    }

    /// Records which Meet call a manual recording takes names from, in the state machine's session.
    fn rebind_state(&mut self, bound: Option<String>) {
        let rebind = |s: &Session| Session { meet_session: bound.clone(), ..s.clone() };
        self.state = match &self.state {
            State::Recording { session } => State::Recording { session: rebind(session) },
            State::Paused { session } => State::Paused { session: rebind(session) },
            other => other.clone(),
        };
    }

    fn bind_session(&mut self, code: &str) {
        if let Some(active) = self.active.as_mut() {
            active.manifest.meet_session = Some(code.to_string());
            if let Err(e) = manifest::write_atomic(&active.manifest_path, &active.manifest) {
                self.log.error(&format!("manifest not updated: {e}"));
            }
        }
    }

    fn rewrite_manifest(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.manifest.pauses = active.clock.pauses();
            if let Err(e) = manifest::write_atomic(&active.manifest_path, &active.manifest) {
                self.log.error(&format!(
                    "recording={} manifest not written: {e}",
                    active.manifest.client_recording_id
                ));
            }
        }
    }

    fn pause_capture(&mut self) {
        let now = Instant::now();
        if let Some(active) = self.active.as_mut() {
            active.clock.pause(now);
            for run in &active.tracks {
                run.aligner.lock().expect("aligner lock poisoned").pause(now);
            }
        }
        self.rewrite_manifest();
    }

    fn resume_capture(&mut self) {
        let now = Instant::now();
        if let Some(active) = self.active.as_mut() {
            active.clock.resume(now);
            for run in &active.tracks {
                run.aligner.lock().expect("aligner lock poisoned").resume(now);
            }
        }
        self.rewrite_manifest();
    }

    /// Stops the sources, finishes the files, writes the manifest `Complete` and hands it to
    /// `on_stopped`. A writer that does not finish within `budget` leaves the manifest
    /// `Interrupted` with a warning.
    fn stop_and_save(&mut self, budget: Duration) {
        let Some(mut active) = self.active.take() else {
            self.state = step(&self.state, Event::Saved, &self.settings.to_state()).0;
            return;
        };
        let stop_at = Instant::now();
        active.clock.resume(stop_at);
        let track_end = stop_at.saturating_duration_since(active.t0).as_nanos() as u64;
        let mut warnings = Vec::new();
        for run in &mut active.tracks {
            if let Err(e) = run.source.stop() {
                warnings.push(format!("{} source did not stop cleanly: {e}", track_name(run.kind)));
            }
            run.done.store(track_end, Ordering::SeqCst);
        }

        let limit = Instant::now() + budget;
        let mut mic = Vec::new();
        let mut meeting = Vec::new();
        let mut failures = Vec::new();
        let mut mic_gaps = Vec::new();
        let mut timed_out = false;
        for run in active.tracks {
            let name = track_name(run.kind);
            let overruns = run.counters.overruns.load(Ordering::SeqCst);
            // A gap still open now ends at the stop time.
            let gaps = capture::manifest_gaps(&run.counters.gaps(), active.t0, stop_at);
            match run.kind {
                TrackKind::Mic => mic_gaps = gaps,
                TrackKind::Meeting => warnings.extend(gaps.iter().map(|g| {
                    format!(
                        "meeting audio device was unavailable from {} ms to {} ms; the gap is silence",
                        g.start_ms, g.end_ms
                    )
                })),
            }
            match join_bounded(run.consumer, limit) {
                Some((files, failure)) => {
                    failures.extend(failure);
                    match run.kind {
                        TrackKind::Mic => mic = files,
                        TrackKind::Meeting => meeting = files,
                    }
                }
                None => {
                    timed_out = true;
                    failures.push(format!(
                        "{name} writer did not finish in time; the file may be cut short"
                    ));
                }
            }
            warnings.extend(run.counters.take_notes());
            if overruns > 0 {
                warnings.push(format!(
                    "{name}: {overruns} audio block(s) were dropped because the writer fell behind; the gaps are silence"
                ));
                self.usage.record(&format!("capture_overruns.{name}"), overruns);
            }
            if run.counters.failed() {
                warnings.push(format!("{name} track failed during the recording; it is silent from that point"));
            }
        }

        // Every writer has finished, so the live transcript has all the audio. It saves its draft
        // here; a model still busy at the grace limit is cancelled (see `LiveSession::finish`).
        if let Some(session) = active.live.take() {
            let grace = LIVE_FINISH_GRACE.min(limit.saturating_duration_since(Instant::now()));
            finish_live(&self.log, active.manifest.client_recording_id, session, grace);
        }

        let total = |files: &[FinishedFile]| files.iter().map(|f| f.duration_ms).sum::<u64>();
        let speaker_files = match active.speakers.finish() {
            Ok(files) => files,
            Err(e) => {
                failures.push(format!("speaker names could not be written: {e}"));
                None
            }
        };
        let mut manifest = active.manifest;
        manifest.duration_ms = total(&mic).max(total(&meeting));
        manifest.tracks = [
            track_entries(TrackKind::Mic, &mic),
            track_entries(TrackKind::Meeting, &meeting),
        ]
        .concat();
        manifest.pauses = active.clock.pauses();
        manifest.mic_gaps = mic_gaps;
        manifest.warnings.extend(warnings);
        manifest.warnings.extend(failures.iter().cloned());
        manifest.speaker_source = if speaker_files.is_some() {
            SpeakerSource::Captions
        } else {
            SpeakerSource::None
        };
        manifest.ended_at = Some(rfc3339(Local::now().fixed_offset()));
        // A writer that missed the budget may still be writing. Its manifest stays `Recording`, so
        // the next launch's recovery scan repairs the files and queues it; it is not handed on.
        manifest.status = if timed_out {
            ManifestStatus::Recording
        } else if failures.is_empty() {
            ManifestStatus::Complete
        } else {
            ManifestStatus::Interrupted
        };
        for failure in &failures {
            self.log.error(&format!("recording={} {failure}", manifest.client_recording_id));
        }
        if let Err(e) = manifest::write_atomic(&active.manifest_path, &manifest) {
            self.log.error(&format!(
                "recording={} final manifest not written: {e}",
                manifest.client_recording_id
            ));
        }
        self.log.info(&format!(
            "recording={} stopped duration_ms={}",
            manifest.client_recording_id, manifest.duration_ms
        ));
        let reason = self.stop_reason;
        self.usage.record(&format!("recordings_stopped.{reason}"), 1);

        // The silence alert belongs to the recording that raised it; leaving it would hide the
        // upload states behind it in the idle menu.
        if self.alert == Some(Alert::MeetingSilent) {
            self.alert = None;
        }
        self.state = step(&self.state, Event::Saved, &self.settings.to_state()).0;
        self.flush_usage();
        if timed_out {
            self.alert = Some(Alert::SaveIncomplete);
            self.notifier.notify(Note::SaveIncomplete);
            return;
        }
        (self.on_stopped)(active.manifest_path.clone());
        self.notifier.notify(Note::Saved { folder: active.base });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture::CaptureError;
    use capture::recover::{Backend, Device as RecoverDevice, Policy, StreamEvent, SupervisedSource};
    use recorder_core::messages::parse_line;
    use recorder_core::mix::{self, PartsDecoder};
    use uuid::Uuid;

    #[derive(Default)]
    struct Notes(Mutex<Vec<Note>>);

    impl Notifier for Notes {
        fn notify(&self, note: Note) {
            self.0.lock().unwrap().push(note);
        }
    }

    impl Notes {
        fn all(&self) -> Vec<Note> {
            self.0.lock().unwrap().clone()
        }
    }

    /// Streams a 20 ms block every 20 ms until stopped; `level` 0.0 is digital silence.
    struct Fake {
        kind: TrackKind,
        level: f32,
        run: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
        starts: Arc<AtomicU64>,
    }

    impl Fake {
        fn boxed(kind: TrackKind, level: f32, starts: &Arc<AtomicU64>) -> Box<dyn AudioSource> {
            Box::new(Self {
                kind,
                level,
                run: Arc::new(AtomicBool::new(false)),
                worker: None,
                starts: starts.clone(),
            })
        }
    }

    impl AudioSource for Fake {
        fn start(&mut self, sink: BlockSink) -> capture::Result<()> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            self.run.store(true, Ordering::SeqCst);
            let run = self.run.clone();
            let level = self.level;
            self.worker = Some(thread::spawn(move || {
                while run.load(Ordering::SeqCst) {
                    sink.send(AudioBlock { samples: vec![level; 960], captured_at: Instant::now() });
                    thread::sleep(Duration::from_millis(20));
                }
            }));
            Ok(())
        }

        fn stop(&mut self) -> capture::Result<()> {
            self.run.store(false, Ordering::SeqCst);
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
            Ok(())
        }

        fn track(&self) -> TrackKind {
            self.kind
        }
    }

    /// A 440 Hz tone in 20 ms blocks, until dropped. A tone (not a constant) so the Opus encoder
    /// keeps it and a test can tell sound from the silence of a gap.
    struct ToneStream {
        run: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }

    impl ToneStream {
        fn start(sink: BlockSink, delivered_ms: Arc<AtomicU64>) -> Self {
            let run = Arc::new(AtomicBool::new(true));
            let flag = run.clone();
            let worker = thread::spawn(move || {
                let mut n: usize = 0;
                while flag.load(Ordering::SeqCst) {
                    let samples = (0..960)
                        .map(|i| 0.3 * ((n + i) as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin())
                        .collect();
                    n += 960;
                    sink.send(AudioBlock { samples, captured_at: Instant::now() });
                    delivered_ms.fetch_add(20, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(20));
                }
            });
            Self { run, worker: Some(worker) }
        }
    }

    impl Drop for ToneStream {
        fn drop(&mut self) {
            self.run.store(false, Ordering::SeqCst);
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
        }
    }

    fn mic_device(name: &str) -> RecoverDevice {
        RecoverDevice { id: format!("id-{name}"), name: name.into() }
    }

    /// What a test does to the mic while the recording runs: unplug it, plug another in, make its
    /// stream fail.
    #[derive(Clone)]
    struct MicHandle {
        default: Arc<Mutex<Option<RecoverDevice>>>,
        events: Arc<Mutex<Option<capture::Sender<StreamEvent>>>>,
        /// When set, opening the mic fails with this message.
        refuse: Arc<Mutex<Option<String>>>,
        /// Milliseconds of tone the mic has handed to the recorder, across every stream it opened.
        delivered_ms: Arc<AtomicU64>,
    }

    impl MicHandle {
        fn new(name: &str) -> Self {
            Self {
                default: Arc::new(Mutex::new(Some(mic_device(name)))),
                events: Arc::new(Mutex::new(None)),
                refuse: Arc::new(Mutex::new(None)),
                delivered_ms: Arc::new(AtomicU64::new(0)),
            }
        }

        fn delivered_ms(&self) -> u64 {
            self.delivered_ms.load(Ordering::SeqCst)
        }

        /// The default input from now on; `None` is no microphone at all.
        fn plug(&self, name: Option<&str>) {
            *self.default.lock().unwrap() = name.map(mic_device);
        }

        fn fail(&self, reason: &str) {
            let tx = self.events.lock().unwrap().clone().expect("the mic stream was opened");
            tx.send(StreamEvent::Fatal(reason.into())).unwrap();
        }
    }

    /// A tone source for `kind`. The mic one is steered by the test; the meeting one never fails.
    struct TestMic(MicHandle, TrackKind);

    impl Backend for TestMic {
        type Stream = ToneStream;

        fn noun(&self) -> &'static str {
            "microphone"
        }

        fn track(&self) -> TrackKind {
            self.1
        }

        fn open(
            &mut self,
            sink: &BlockSink,
            events: &capture::Sender<StreamEvent>,
        ) -> capture::Result<(ToneStream, Option<RecoverDevice>)> {
            if let Some(why) = self.0.refuse.lock().unwrap().clone() {
                return Err(CaptureError::Device(why));
            }
            let Some(device) = self.0.default.lock().unwrap().clone() else {
                return Err(CaptureError::NoMicrophone);
            };
            *self.0.events.lock().unwrap() = Some(events.clone());
            Ok((ToneStream::start(sink.clone(), self.0.delivered_ms.clone()), Some(device)))
        }

        fn default_device(&mut self) -> Option<RecoverDevice> {
            self.0.default.lock().unwrap().clone()
        }
    }

    const FAST_MIC: Policy = Policy {
        first_retry: Duration::from_millis(10),
        max_retry: Duration::from_millis(40),
        poll_every: Duration::from_millis(30),
    };

    struct Fakes {
        system_level: f32,
        starts: Arc<AtomicU64>,
        mic_fails: bool,
        system_fails: bool,
        /// A mic that goes through the real recovery worker, steered by the test.
        mic: Option<MicHandle>,
    }

    impl SourceFactory for Fakes {
        fn mic(&self) -> Result<Box<dyn AudioSource>, String> {
            if self.mic_fails {
                return Err(CaptureError::NoMicrophone.to_string());
            }
            if let Some(handle) = &self.mic {
                return Ok(Box::new(SupervisedSource::with_policy(TestMic(handle.clone(), TrackKind::Mic), FAST_MIC)));
            }
            Ok(Fake::boxed(TrackKind::Mic, 0.2, &self.starts))
        }

        fn system(&self) -> Result<Box<dyn AudioSource>, String> {
            if self.system_fails {
                return Err("no sound server".into());
            }
            if self.mic.is_some() {
                // Tests that steer the mic also want a meeting track whose sound survives the codec.
                let speakers = TestMic(MicHandle::new("Speakers"), TrackKind::Meeting);
                return Ok(Box::new(SupervisedSource::with_policy(speakers, FAST_MIC)));
            }
            Ok(Fake::boxed(TrackKind::Meeting, self.system_level, &self.starts))
        }
    }

    struct Rig {
        engine: Engine,
        notes: Arc<Notes>,
        root: PathBuf,
        starts: Arc<AtomicU64>,
        stopped: Arc<Mutex<Vec<PathBuf>>>,
    }

    fn consented() -> Settings {
        Settings { consent_acknowledged: true, ..Settings::default() }
    }

    fn rig_with(settings: Settings, tweak: impl FnOnce(&mut Fakes)) -> Rig {
        let root = std::env::temp_dir()
            .join(format!("rc-engine-{}", Uuid::new_v4()))
            .join("Meeting Recordings");
        let starts = Arc::new(AtomicU64::new(0));
        let mut fakes =
            Fakes { system_level: 0.2, starts: starts.clone(), mic_fails: false, system_fails: false, mic: None };
        tweak(&mut fakes);
        let notes = Arc::new(Notes::default());
        let mut engine = Engine::new(root.clone(), settings, Box::new(fakes), notes.clone(), Logger::default());
        let stopped = Arc::new(Mutex::new(Vec::new()));
        let sink = stopped.clone();
        engine.on_stopped = Box::new(move |p| sink.lock().unwrap().push(p));
        Rig { engine, notes, root, starts, stopped }
    }

    fn rig() -> Rig {
        rig_with(consented(), |_| {})
    }

    fn only_folder(root: &Path) -> PathBuf {
        let mut dirs: Vec<_> = fs::read_dir(root).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(dirs.len(), 1, "{dirs:?}");
        dirs.remove(0)
    }

    fn read_manifest(dir: &Path) -> RecordingManifest {
        let path = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().ends_with("recording.json"))
            .expect("a manifest");
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    fn cleanup(rig: &Rig) {
        let _ = fs::remove_dir_all(rig.root.parent().unwrap());
    }

    fn speaker(kind: &str, session: &str, extra: &str) -> ExtensionMessage {
        parse_line(&format!(
            r#"{{"v":1,"kind":"{kind}","meet_session":"{session}","at":0,"name":"Ana"{extra}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn start_pause_resume_stop_write_both_tracks_and_a_complete_manifest() {
        let mut rig = rig();
        let began = Instant::now();
        rig.engine.manual_start();
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        thread::sleep(Duration::from_millis(400));
        let before_pause = Instant::now();
        rig.engine.handle(Event::Pause);
        assert_eq!(rig.engine.status().state, StateLabel::Paused);
        thread::sleep(Duration::from_millis(300));
        rig.engine.handle(Event::Resume);
        let pause_wall_ms = before_pause.elapsed().as_millis() as u64;
        thread::sleep(Duration::from_millis(300));
        rig.engine.handle(Event::Stop);
        let wall_ms = began.elapsed().as_millis() as u64;

        assert_eq!(rig.engine.state(), &State::Idle);
        let dir = only_folder(&rig.root);
        let files = names(&dir);
        assert!(files.iter().any(|f| f.ends_with("- mic.ogg")), "{files:?}");
        assert!(files.iter().any(|f| f.ends_with("- meeting.ogg")), "{files:?}");
        let m = read_manifest(&dir);
        assert_eq!(m.status, ManifestStatus::Complete);
        assert_eq!(m.tracks.len(), 2);
        assert_eq!(m.pauses.len(), 1);
        let paused = m.pauses[0].end_ms - m.pauses[0].start_ms;
        // A stalled runner stretches a sleep and the manifest write inside Pause and Resume, so the
        // pause has no fixed upper bound. The recorded pause lies inside the span the test itself
        // measured around the two calls, and lasts at least the sleep between them.
        assert!((200..=pause_wall_ms + 50).contains(&paused), "paused {paused} ms, test saw {pause_wall_ms} ms: {:?}", m.pauses);
        // Recorded time is wall time minus the pause, whatever the stalls added to either.
        assert!(m.duration_ms >= 300, "{}", m.duration_ms);
        assert!(m.duration_ms + paused <= wall_ms + 100, "recorded {} ms + paused {paused} ms > wall {wall_ms} ms", m.duration_ms);
        assert_eq!(rig.stopped.lock().unwrap().len(), 1);
        assert!(rig.notes.all().contains(&Note::Started));
        cleanup(&rig);
    }

    #[test]
    fn the_recording_folder_is_the_live_folder_while_recording_and_nothing_before_or_after() {
        let mut rig = rig();
        assert_eq!(rig.engine.recording_folder(), None);
        rig.engine.manual_start();
        let live = rig.engine.recording_folder().expect("a live folder");
        assert_eq!(live, only_folder(&rig.root));
        rig.engine.handle(Event::Stop);
        assert_eq!(rig.engine.recording_folder(), None);
        cleanup(&rig);
    }

    #[test]
    fn a_gone_host_stops_a_meet_recording_and_is_counted_under_its_own_reason() {
        let mut rig = rig_with(Settings { meet_auto_start: true, ..consented() }, |_| {});
        rig.engine.handle(Event::MeetStarted {
            meet_session: "abc-defg-hij".into(),
            title: "Weekly sync".into(),
        });
        thread::sleep(Duration::from_millis(100));
        let effects = rig.engine.handle_host_gone("abc-defg-hij".into());
        assert!(effects.contains(&Effect::StopAndSave), "{effects:?}");
        rig.engine.chrome_closed();

        assert_eq!(rig.engine.state(), &State::Idle);
        assert_eq!(rig.engine.usage.total("recordings_stopped.host_gone"), 1);
        assert_eq!(rig.engine.usage.total("auto_stops.host_gone"), 1);
        assert!(rig.notes.all().contains(&Note::ChromeClosed));
        assert_eq!(Note::ChromeClosed.text(), "Chrome closed — recording stopped and saved.");
        cleanup(&rig);
    }

    #[test]
    fn a_gone_host_leaves_a_manual_recording_running() {
        let mut rig = rig();
        rig.engine.meets.started("abc-defg-hij", Some("Weekly sync"), Instant::now());
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(100));
        let effects = rig.engine.handle_host_gone("abc-defg-hij".into());
        assert!(!effects.contains(&Effect::StopAndSave), "{effects:?}");
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        rig.engine.handle(Event::Stop);
        cleanup(&rig);
    }

    #[test]
    fn a_manual_recording_with_no_speaker_events_writes_no_speakers_files() {
        let mut rig = rig();
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(200));
        rig.engine.handle(Event::Stop);
        let dir = only_folder(&rig.root);
        assert!(names(&dir).iter().all(|f| !f.contains("speakers")), "{:?}", names(&dir));
        assert_eq!(read_manifest(&dir).speaker_source, SpeakerSource::None);
        cleanup(&rig);
    }

    #[test]
    fn manual_start_names_the_folder_after_the_open_meet_title_else_meeting() {
        let mut with_title = rig();
        with_title.engine.meets.started("abc-defg-hij", Some("Weekly sync"), Instant::now());
        with_title.engine.manual_start();
        thread::sleep(Duration::from_millis(100));
        with_title.engine.handle(Event::Stop);
        let dir = only_folder(&with_title.root);
        assert!(dir.file_name().unwrap().to_string_lossy().ends_with("Weekly sync"), "{dir:?}");
        assert_eq!(read_manifest(&dir).meet_session.as_deref(), Some("abc-defg-hij"));
        cleanup(&with_title);

        let mut plain = rig();
        plain.engine.manual_start();
        thread::sleep(Duration::from_millis(100));
        plain.engine.handle(Event::Stop);
        let dir = only_folder(&plain.root);
        assert!(dir.file_name().unwrap().to_string_lossy().ends_with("Meeting"), "{dir:?}");
        cleanup(&plain);
    }

    #[test]
    fn speaker_names_from_the_bound_call_land_in_the_sidecar_and_never_while_paused() {
        let mut rig = rig();
        rig.engine.meets.started("abc-defg-hij", Some("Weekly sync"), Instant::now());
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(100));
        rig.engine.push_speaker(&speaker("speaker_changed", "abc-defg-hij", ""), Instant::now());
        rig.engine.push_speaker(&speaker("speaker_changed", "other-call", ""), Instant::now());
        assert_eq!(rig.engine.status().speaker_names, SpeakerNames::FromCaptions);
        rig.engine.handle(Event::Pause);
        rig.engine.push_speaker(&speaker("speaker_changed", "abc-defg-hij", ""), Instant::now());
        rig.engine.handle(Event::Resume);
        thread::sleep(Duration::from_millis(100));
        rig.engine.push_speaker(
            &speaker("caption_block", "abc-defg-hij", r#","duration_ms":50"#),
            Instant::now(),
        );
        rig.engine.handle(Event::Stop);

        let dir = only_folder(&rig.root);
        let jsonl = names(&dir).into_iter().find(|f| f.ends_with("speakers.jsonl")).unwrap();
        let lines = fs::read_to_string(dir.join(jsonl)).unwrap();
        assert_eq!(lines.lines().count(), 2, "{lines}");
        assert_eq!(read_manifest(&dir).speaker_source, SpeakerSource::Captions);
        cleanup(&rig);
    }

    #[test]
    fn nothing_starts_before_consent_and_the_user_is_told_to_finish_setup() {
        let mut rig = rig_with(Settings::default(), |_| {});
        assert_eq!(rig.engine.status().state, StateLabel::SetupNeeded);
        rig.engine.manual_start();
        assert_eq!(rig.engine.state(), &State::Idle);
        assert_eq!(rig.starts.load(Ordering::SeqCst), 0);
        assert!(!rig.root.exists(), "no folder is made");
        assert_eq!(rig.notes.all(), vec![Note::FinishSetup]);
        cleanup(&rig);
    }

    #[test]
    fn a_meet_call_starts_a_recording_only_when_auto_start_is_on() {
        let call = Event::MeetStarted { meet_session: "abc-defg-hij".into(), title: "Weekly sync".into() };
        let mut off = rig();
        off.engine.handle(call.clone());
        assert_eq!(off.engine.state(), &State::Idle);
        assert_eq!(off.starts.load(Ordering::SeqCst), 0);
        cleanup(&off);

        let mut on = rig_with(Settings { meet_auto_start: true, ..consented() }, |_| {});
        on.engine.handle(call);
        assert!(matches!(on.engine.state(), State::Recording { .. }));
        thread::sleep(Duration::from_millis(150));
        on.engine.handle(Event::MeetEnded { meet_session: "abc-defg-hij".into() });
        assert_eq!(on.engine.state(), &State::Idle);
        let m = read_manifest(&only_folder(&on.root));
        assert_eq!(m.source, Source::Meet);
        assert_eq!(on.engine.usage.total("recordings_stopped.call_ended"), 1);
        cleanup(&on);
    }

    #[test]
    fn a_recording_the_user_stopped_does_not_restart_from_the_calls_heartbeat() {
        let call = |code: &str| Event::MeetStarted {
            meet_session: code.into(),
            title: "Weekly sync".into(),
        };
        let mut rig = rig_with(Settings { meet_auto_start: true, ..consented() }, |_| {});
        rig.engine.handle(call("abc-defg-hij"));
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::Stop);
        assert_eq!(rig.engine.state(), &State::Idle);
        let starts = rig.starts.load(Ordering::SeqCst);

        // The extension re-sends call_started while the call stays open.
        for _ in 0..3 {
            let effects = rig.engine.handle(call("abc-defg-hij"));
            assert_eq!(effects, vec![Effect::Ignore(Reason::StoppedByUser)]);
        }
        assert_eq!(rig.engine.state(), &State::Idle);
        assert_eq!(rig.starts.load(Ordering::SeqCst), starts, "no capture was opened");

        // Another call is not affected.
        rig.engine.handle(call("zzz-yyyy-xxx"));
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::MeetEnded { meet_session: "zzz-yyyy-xxx".into() });
        assert_eq!(rig.engine.state(), &State::Idle);

        // A manual start still works while the call is suppressed.
        rig.engine.manual_start();
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::Stop);
        assert_eq!(rig.engine.state(), &State::Idle);

        // A dropped connection is not the end of the call; only call_ended is.
        rig.engine.meets.ended("abc-defg-hij");
        rig.engine.handle(call("abc-defg-hij"));
        assert_eq!(rig.engine.state(), &State::Idle);
        rig.engine.meets.call_ended("abc-defg-hij");
        rig.engine.handle(call("abc-defg-hij"));
        assert!(matches!(rig.engine.state(), State::Recording { .. }), "the same code records again after the call ended");
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::MeetEnded { meet_session: "abc-defg-hij".into() });
        cleanup(&rig);
    }

    #[test]
    fn an_auto_stop_does_not_mark_the_call() {
        let call = Event::MeetStarted { meet_session: "abc-defg-hij".into(), title: "Weekly sync".into() };
        let mut rig = rig_with(Settings { meet_auto_start: true, ..consented() }, |_| {});
        rig.engine.handle(call.clone());
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle_host_gone("abc-defg-hij".into());
        assert_eq!(rig.engine.state(), &State::Idle);
        assert!(!rig.engine.meets.is_stopped_by_user("abc-defg-hij"));
        cleanup(&rig);
    }

    fn heartbeat(code: &str) -> Event {
        Event::MeetStarted { meet_session: code.into(), title: "Weekly sync".into() }
    }

    fn count_of(rig: &Rig, note: Note) -> usize {
        rig.notes.all().iter().filter(|n| **n == note).count()
    }

    #[test]
    fn finish_setup_is_said_once_per_call_not_on_every_heartbeat() {
        let mut rig = rig_with(Settings { meet_auto_start: true, ..Settings::default() }, |_| {});
        for _ in 0..3 {
            rig.engine.handle(heartbeat("abc-defg-hij"));
        }
        assert_eq!(count_of(&rig, Note::FinishSetup), 1);

        // Another call is its own notice.
        rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        assert_eq!(count_of(&rig, Note::FinishSetup), 2);

        // After the call ends, the same code is told again.
        rig.engine.handle(Event::MeetEnded { meet_session: "abc-defg-hij".into() });
        rig.engine.handle(heartbeat("abc-defg-hij"));
        assert_eq!(count_of(&rig, Note::FinishSetup), 3);

        // A manual start is the user asking, so it always answers.
        rig.engine.manual_start();
        rig.engine.manual_start();
        assert_eq!(count_of(&rig, Note::FinishSetup), 5);
        cleanup(&rig);
    }

    #[test]
    fn finish_setup_is_said_again_once_the_setup_changes() {
        let mut rig = rig_with(Settings { meet_auto_start: true, ..Settings::default() }, |_| {});
        rig.engine.handle(heartbeat("abc-defg-hij"));
        rig.engine.handle(heartbeat("abc-defg-hij"));
        assert_eq!(count_of(&rig, Note::FinishSetup), 1);

        // The condition changed (consent given, then withdrawn): the call is told again, once.
        rig.engine.set_settings(Settings { meet_auto_start: true, ..consented() });
        rig.engine.set_settings(Settings { meet_auto_start: true, ..Settings::default() });
        rig.engine.handle(heartbeat("abc-defg-hij"));
        rig.engine.handle(heartbeat("abc-defg-hij"));
        assert_eq!(count_of(&rig, Note::FinishSetup), 2);

        rig.engine.set_settings(Settings { meet_auto_start: true, ..consented() });
        rig.engine.handle(heartbeat("abc-defg-hij"));
        assert!(matches!(rig.engine.state(), State::Recording { .. }), "consent given: the call records");
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::MeetEnded { meet_session: "abc-defg-hij".into() });
        cleanup(&rig);
    }

    #[test]
    fn a_second_open_call_is_said_once_not_on_every_heartbeat() {
        let mut rig = rig_with(Settings { meet_auto_start: true, ..consented() }, |_| {});
        rig.engine.handle(heartbeat("abc-defg-hij"));
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        for _ in 0..3 {
            rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        }
        assert_eq!(count_of(&rig, Note::SecondCallIgnored), 1);

        // A third call is its own notice.
        rig.engine.handle(heartbeat("qqq-rrrr-sss"));
        assert_eq!(count_of(&rig, Note::SecondCallIgnored), 2);

        // The second call ends and joins again while the first still records: told again.
        rig.engine.handle(Event::MeetEnded { meet_session: "zzz-yyyy-xxx".into() });
        rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        assert_eq!(count_of(&rig, Note::SecondCallIgnored), 3);

        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::MeetEnded { meet_session: "abc-defg-hij".into() });
        cleanup(&rig);
    }

    #[test]
    fn a_second_open_call_is_said_again_after_the_recording_stops_and_another_starts() {
        let mut rig = rig_with(Settings { meet_auto_start: true, ..consented() }, |_| {});
        rig.engine.handle(heartbeat("abc-defg-hij"));
        rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        assert_eq!(count_of(&rig, Note::SecondCallIgnored), 1);
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::Stop);
        assert_eq!(rig.engine.state(), &State::Idle);

        rig.engine.handle(heartbeat("qqq-rrrr-sss"));
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        assert_eq!(count_of(&rig, Note::SecondCallIgnored), 2, "a new recording, a new notice");
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::Stop);
        cleanup(&rig);
    }

    #[test]
    fn a_stopped_call_stays_silent_while_another_call_records() {
        let mut rig = rig_with(Settings { meet_auto_start: true, ..consented() }, |_| {});
        rig.engine.handle(heartbeat("abc-defg-hij"));
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::Stop);
        rig.engine.handle(heartbeat("zzz-yyyy-xxx"));
        assert!(matches!(rig.engine.state(), State::Recording { .. }));

        for _ in 0..3 {
            let effects = rig.engine.handle(heartbeat("abc-defg-hij"));
            assert_eq!(effects, vec![Effect::Ignore(Reason::StoppedByUser)]);
        }
        assert_eq!(count_of(&rig, Note::SecondCallIgnored), 0);
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::MeetEnded { meet_session: "zzz-yyyy-xxx".into() });
        cleanup(&rig);
    }

    #[test]
    fn the_detector_warning_stays_while_any_open_call_reports_broken() {
        let mut rig = rig();
        assert_eq!(rig.engine.status().alert, None);
        rig.engine.set_call_detector_broken("abc-defg-hij", true);
        rig.engine.set_call_detector_broken("zzz-yyyy-xxx", true);
        assert_eq!(rig.engine.status().alert, Some(Alert::DetectorBroken));

        rig.engine.set_call_detector_broken("zzz-yyyy-xxx", false);
        assert_eq!(rig.engine.status().alert, Some(Alert::DetectorBroken), "the other call still reports it");

        rig.engine.set_call_detector_broken("abc-defg-hij", false);
        assert_eq!(rig.engine.status().alert, None);

        rig.engine.set_detector_broken(true);
        rig.engine.set_call_detector_broken("abc-defg-hij", false);
        assert_eq!(rig.engine.status().alert, Some(Alert::DetectorBroken), "a call cannot clear the bridge failure");
        cleanup(&rig);
    }

    #[test]
    fn an_unwritable_output_root_refuses_the_start_and_captures_nothing() {
        let mut rig = rig();
        let blocker = std::env::temp_dir().join(format!("rc-blocker-{}", Uuid::new_v4()));
        fs::write(&blocker, b"a file, not a folder").unwrap();
        rig.engine.output_root = blocker.join("Meeting Recordings");
        rig.engine.manual_start();

        assert_eq!(rig.engine.state(), &State::Idle);
        assert_eq!(rig.starts.load(Ordering::SeqCst), 0, "no source was opened");
        assert_eq!(rig.notes.all(), vec![Note::DesktopWriteFailed]);
        assert_eq!(rig.engine.status().alert, Some(Alert::DesktopDenied));
        fs::remove_file(&blocker).unwrap();
        cleanup(&rig);
    }

    #[test]
    fn a_second_start_while_recording_is_ignored() {
        let mut rig = rig();
        rig.engine.manual_start();
        rig.engine.manual_start();
        assert_eq!(rig.starts.load(Ordering::SeqCst), 2, "one mic and one system source");
        rig.engine.handle(Event::Stop);
        assert_eq!(fs::read_dir(&rig.root).unwrap().count(), 1);
        cleanup(&rig);
    }

    #[test]
    fn quitting_while_recording_saves_the_files() {
        let mut rig = rig();
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(300));
        rig.engine.shutdown();
        assert_eq!(rig.engine.state(), &State::Idle);
        let m = read_manifest(&only_folder(&rig.root));
        assert_eq!(m.status, ManifestStatus::Complete);
        assert_eq!(m.tracks.len(), 2);
        assert_eq!(rig.stopped.lock().unwrap().len(), 1);
        assert_eq!(rig.engine.usage.total("recordings_stopped.quit"), 1);
        cleanup(&rig);
    }

    #[test]
    fn one_source_failing_keeps_the_other_track_and_says_so_in_the_manifest() {
        let mut rig = rig_with(consented(), |f| f.mic_fails = true);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(200));
        rig.engine.handle(Event::Stop);
        let m = read_manifest(&only_folder(&rig.root));
        assert_eq!(m.tracks.len(), 1);
        assert_eq!(m.tracks[0].kind, TrackKind::Meeting);
        assert!(m.warnings.iter().any(|w| w.contains("mic could not open")), "{:?}", m.warnings);
        cleanup(&rig);
    }

    #[test]
    fn both_sources_failing_refuses_the_start_and_leaves_no_folder() {
        let mut rig = rig_with(consented(), |f| {
            f.mic_fails = true;
            f.system_fails = true;
        });
        rig.engine.manual_start();
        assert_eq!(rig.engine.state(), &State::Idle);
        assert_eq!(rig.notes.all(), vec![Note::CaptureFailed]);
        assert_eq!(fs::read_dir(&rig.root).unwrap().count(), 0);
        cleanup(&rig);
    }

    #[test]
    fn a_silent_meeting_track_is_reported_once_per_recording() {
        let mut rig = rig_with(consented(), |f| f.system_level = 0.0);
        rig.engine.silence_window_ms = 300;
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(900));
        rig.engine.tick();
        rig.engine.tick();
        let silent = rig.notes.all().iter().filter(|n| **n == Note::MeetingSilent).count();
        assert_eq!(silent, 1);
        assert_eq!(rig.engine.status().alert, Some(Alert::MeetingSilent));
        rig.engine.handle(Event::Stop);
        let m = read_manifest(&only_folder(&rig.root));
        assert!(m.warnings.iter().any(|w| w.contains("silent")), "{:?}", m.warnings);
        cleanup(&rig);
    }

    #[test]
    fn the_silence_alert_ends_with_its_recording_so_upload_states_show_again() {
        let mut rig = rig_with(consented(), |f| f.system_level = 0.0);
        rig.engine.silence_window_ms = 300;
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(900));
        rig.engine.tick();
        assert_eq!(rig.engine.status().alert, Some(Alert::MeetingSilent));
        rig.engine.handle(Event::Stop);
        assert_eq!(rig.engine.status().alert, None);
        cleanup(&rig);
    }

    #[test]
    fn stopping_writes_the_usage_counters_to_disk_at_once() {
        let mut rig = rig();
        let usage = rig.root.parent().unwrap().join("usage.json");
        rig.engine = rig.engine.with_usage_file(usage.clone());
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(100));
        rig.engine.handle(Event::Stop);
        let on_disk = Usage::load(&usage).unwrap();
        assert_eq!(on_disk.total("recordings_stopped.manual"), 1);
        cleanup(&rig);
    }

    // ---- mic failure and mic-switch recovery -------------------------------------------------

    /// Ticks the engine (as the app does about once a second) until `ok` holds.
    fn until_ticking(rig: &mut Rig, what: &str, ok: impl Fn(&Rig) -> bool) {
        let limit = Instant::now() + Duration::from_secs(15);
        loop {
            rig.engine.tick();
            if ok(rig) {
                return;
            }
            assert!(Instant::now() < limit, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn tick_for(rig: &mut Rig, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            rig.engine.tick();
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ticks until the mic has handed over `ms` more of tone. Waiting on the audio itself, not on
    /// the clock: a slow runner starts a stream late, and a fixed sleep then records silence.
    fn until_mic_delivers(rig: &mut Rig, mic: &MicHandle, ms: u64) {
        let target = mic.delivered_ms() + ms;
        until_ticking(rig, "the mic's audio", |_| mic.delivered_ms() >= target);
    }

    fn is_back(n: &Note) -> bool {
        matches!(n, Note::MicBack { .. })
    }

    fn count(rig: &Rig, pick: impl Fn(&Note) -> bool) -> usize {
        rig.notes.all().iter().filter(|n| pick(n)).count()
    }

    /// Every sample of a track's parts, as the mixer decodes them.
    fn decode_parts(parts: &[PathBuf]) -> Vec<f32> {
        let mut decoder = PartsDecoder::new(parts);
        let mut all = Vec::new();
        loop {
            let block = decoder.next_block(48_000).unwrap();
            if block.is_empty() {
                return all;
            }
            all.extend(block);
        }
    }

    fn rms(pcm: &[f32], from_ms: u64, to_ms: u64) -> f32 {
        let (from, to) = ((from_ms * 48) as usize, ((to_ms * 48) as usize).min(pcm.len()));
        assert!(from < to, "empty window {from_ms}..{to_ms} ms of {} samples", pcm.len());
        (pcm[from..to].iter().map(|s| s * s).sum::<f32>() / (to - from) as f32).sqrt()
    }

    fn track_parts(dir: &Path, m: &RecordingManifest, kind: TrackKind) -> Vec<PathBuf> {
        m.tracks.iter().filter(|t| t.kind == kind).map(|t| dir.join(&t.filename)).collect()
    }

    #[test]
    fn a_mic_that_fails_and_returns_keeps_the_recording_complete_and_the_gap_is_silence() {
        let mic = MicHandle::new("USB mic");
        let mut rig = rig_with(consented(), |f| f.mic = Some(mic.clone()));
        rig.engine.manual_start();
        until_mic_delivers(&mut rig, &mic, 500);

        mic.plug(None);
        mic.fail("device unplugged");
        until_ticking(&mut rig, "the lost notice", |r| r.notes.all().contains(&Note::MicLost));
        assert!(rig.engine.status().mic_lost, "the tray line shows the open gap");
        tick_for(&mut rig, 700);

        mic.plug(Some("Headset"));
        until_ticking(&mut rig, "the back notice", |r| r.notes.all().iter().any(is_back));
        assert!(!rig.engine.status().mic_lost, "and goes when the mic is back");
        until_mic_delivers(&mut rig, &mic, 500);
        rig.engine.handle(Event::Stop);

        let dir = only_folder(&rig.root);
        let m = read_manifest(&dir);
        assert_eq!(m.status, ManifestStatus::Complete, "{:?}", m.warnings);
        assert!(!m.warnings.iter().any(|w| w.contains("failed") || w.contains("stopped after")), "{:?}", m.warnings);
        assert_eq!(m.mic_gaps.len(), 1, "{:?}", m.mic_gaps);
        let gap = &m.mic_gaps[0];
        assert_eq!(gap.from_device.as_deref(), Some("USB mic"));
        assert_eq!(gap.to_device.as_deref(), Some("Headset"));
        assert_eq!(gap.reason, "device unplugged");
        assert!(gap.end_ms >= gap.start_ms + 600, "{gap:?}");
        assert!(gap.end_ms <= m.duration_ms + 25, "no gap ends after the recording: {gap:?} vs {}", m.duration_ms);

        let mic_pcm = decode_parts(&track_parts(&dir, &m, TrackKind::Mic));
        let meeting_pcm = decode_parts(&track_parts(&dir, &m, TrackKind::Meeting));
        let near = |a: usize, b: usize| a.abs_diff(b) <= 4_800;
        assert!(near(mic_pcm.len(), meeting_pcm.len()), "{} vs {}", mic_pcm.len(), meeting_pcm.len());
        // The mic had delivered 500 ms before it failed, so the 300 ms ending 100 ms before the gap
        // is sound however late its first block came.
        assert!(rms(&mic_pcm, gap.start_ms - 400, gap.start_ms - 100) > 0.1, "the mic before the gap is sound");
        assert!(rms(&mic_pcm, gap.start_ms + 150, gap.end_ms - 150) < 0.001, "the gap is silence");
        assert!(rms(&mic_pcm, gap.end_ms + 150, m.duration_ms - 100) > 0.1, "the mic after it is sound");
        assert!(rms(&meeting_pcm, gap.start_ms + 150, gap.end_ms - 150) > 0.1, "the meeting never stopped");

        let base = dir.file_name().unwrap().to_string_lossy().into_owned();
        let manifest_path = dir.join(naming::manifest_file(&base));
        recorder_core::upload::mix_recording(&manifest_path, &mut |_| {}).unwrap();
        let mixed = decode_parts(&mix::complete_parts(&dir, &base).expect("a mixed file"));
        assert!(near(mixed.len(), meeting_pcm.len()), "mixed {} vs meeting {}", mixed.len(), meeting_pcm.len());
        cleanup(&rig);
    }

    #[test]
    fn a_device_change_mid_recording_reopens_on_the_new_default_without_ending_anything() {
        let mic = MicHandle::new("USB mic");
        let mut rig = rig_with(consented(), |f| f.mic = Some(mic.clone()));
        rig.engine.manual_start();
        tick_for(&mut rig, 300);

        mic.plug(Some("Headset"));
        until_ticking(&mut rig, "the back notice", |r| r.notes.all().iter().any(is_back));
        tick_for(&mut rig, 300);
        rig.engine.handle(Event::Stop);

        let m = read_manifest(&only_folder(&rig.root));
        assert_eq!(m.status, ManifestStatus::Complete);
        assert_eq!(m.mic_gaps.len(), 1);
        assert_eq!(m.mic_gaps[0].from_device.as_deref(), Some("USB mic"));
        assert_eq!(m.mic_gaps[0].to_device.as_deref(), Some("Headset"));
        assert!(m.mic_gaps[0].reason.contains("Headset"), "{:?}", m.mic_gaps[0]);
        let backs: Vec<Note> = rig.notes.all().into_iter().filter(is_back).collect();
        assert!(matches!(&backs[0], Note::MicBack { device: Some(d), .. } if d == "Headset"), "{backs:?}");
        cleanup(&rig);
    }

    #[test]
    fn no_mic_back_before_stop_completes_the_recording_with_the_gap_closed_at_the_stop_time() {
        let mic = MicHandle::new("USB mic");
        let mut rig = rig_with(consented(), |f| f.mic = Some(mic.clone()));
        rig.engine.manual_start();
        tick_for(&mut rig, 400);
        mic.plug(None);
        mic.fail("device unplugged");
        until_ticking(&mut rig, "the lost notice", |r| r.notes.all().contains(&Note::MicLost));
        tick_for(&mut rig, 600);
        rig.engine.handle(Event::Stop);

        let dir = only_folder(&rig.root);
        let m = read_manifest(&dir);
        assert_eq!(m.status, ManifestStatus::Complete, "{:?}", m.warnings);
        assert_eq!(m.mic_gaps.len(), 1);
        let gap = &m.mic_gaps[0];
        assert_eq!(gap.to_device, None, "it never came back");
        assert!(gap.end_ms >= m.duration_ms.saturating_sub(100), "{gap:?} vs duration {}", m.duration_ms);
        assert!(gap.end_ms > gap.start_ms);
        assert_eq!(count(&rig, is_back), 0);

        let mic_pcm = decode_parts(&track_parts(&dir, &m, TrackKind::Mic));
        let meeting_pcm = decode_parts(&track_parts(&dir, &m, TrackKind::Meeting));
        assert!(mic_pcm.len().abs_diff(meeting_pcm.len()) <= 4_800, "the mic track runs to the stop");
        assert!(rms(&mic_pcm, gap.start_ms + 150, gap.end_ms.min(m.duration_ms) - 50) < 0.001);
        cleanup(&rig);
    }

    #[test]
    fn each_gap_is_said_once_however_many_times_the_mic_retries_and_each_return_once() {
        let mic = MicHandle::new("USB mic");
        let mut rig = rig_with(consented(), |f| f.mic = Some(mic.clone()));
        rig.engine.manual_start();
        tick_for(&mut rig, 300);

        mic.plug(None);
        mic.fail("first");
        until_ticking(&mut rig, "the first lost notice", |r| count(r, |n| *n == Note::MicLost) == 1);
        // The source retries every 10-40 ms for a second, and the engine ticks all along.
        tick_for(&mut rig, 1_000);
        assert_eq!(count(&rig, |n| *n == Note::MicLost), 1, "no notice per retry");
        assert_eq!(count(&rig, is_back), 0);

        mic.plug(Some("USB mic"));
        until_ticking(&mut rig, "the first back notice", |r| count(r, is_back) == 1);
        tick_for(&mut rig, 300);
        assert_eq!(count(&rig, is_back), 1);

        mic.fail("second");
        until_ticking(&mut rig, "the second gap to close", |r| count(r, is_back) == 2);
        tick_for(&mut rig, 300);
        assert_eq!(count(&rig, |n| *n == Note::MicLost), 2, "a new gap, a new notice");
        assert_eq!(count(&rig, is_back), 2);
        rig.engine.handle(Event::Stop);

        let m = read_manifest(&only_folder(&rig.root));
        assert_eq!(m.mic_gaps.len(), 2);
        assert_eq!(m.mic_gaps.iter().map(|g| g.reason.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        assert_eq!(m.status, ManifestStatus::Complete);
        cleanup(&rig);
    }

    #[test]
    fn a_gap_that_goes_on_for_another_reason_keeps_both_in_the_manifest_with_one_notice() {
        let mic = MicHandle::new("USB mic");
        let mut rig = rig_with(consented(), |f| f.mic = Some(mic.clone()));
        rig.engine.manual_start();
        tick_for(&mut rig, 300);
        mic.plug(None);
        mic.fail("device unplugged");
        until_ticking(&mut rig, "the lost notice", |r| r.notes.all().contains(&Note::MicLost));

        *mic.refuse.lock().unwrap() = Some("microphone access denied".into());
        mic.plug(Some("USB mic"));
        until_ticking(&mut rig, "the new reason in recording.json", |r| {
            let live = read_manifest(&only_folder(&r.root));
            live.mic_gaps.first().and_then(|g| g.last_reason.as_deref()) == Some("microphone access denied")
        });
        tick_for(&mut rig, 300);
        assert_eq!(count(&rig, |n| *n == Note::MicLost), 1, "no notice for the new reason");
        rig.engine.handle(Event::Stop);

        let m = read_manifest(&only_folder(&rig.root));
        assert_eq!(m.status, ManifestStatus::Complete);
        assert_eq!(m.mic_gaps.len(), 1);
        assert_eq!(m.mic_gaps[0].reason, "device unplugged");
        assert_eq!(m.mic_gaps[0].last_reason.as_deref(), Some("microphone access denied"));
        assert_eq!(m.mic_gaps[0].to_device, None);
        cleanup(&rig);
    }

    #[test]
    fn a_gap_that_opens_and_closes_is_in_the_manifest_before_the_recording_stops() {
        let mic = MicHandle::new("USB mic");
        let mut rig = rig_with(consented(), |f| f.mic = Some(mic.clone()));
        rig.engine.manual_start();
        tick_for(&mut rig, 300);
        mic.fail("blip");
        until_ticking(&mut rig, "the back notice", |r| r.notes.all().iter().any(is_back));
        // A crash now would leave this file behind: the gap must already be in it.
        let live = read_manifest(&only_folder(&rig.root));
        assert_eq!(live.status, ManifestStatus::Recording);
        assert_eq!(live.mic_gaps.len(), 1);
        assert_eq!(live.mic_gaps[0].reason, "blip");
        rig.engine.handle(Event::Stop);
        cleanup(&rig);
    }

    #[test]
    fn a_recording_with_a_healthy_mic_has_no_gaps_and_no_mic_notices() {
        let mic = MicHandle::new("USB mic");
        let mut rig = rig_with(consented(), |f| f.mic = Some(mic.clone()));
        rig.engine.manual_start();
        tick_for(&mut rig, 400);
        assert!(!rig.engine.status().mic_lost);
        rig.engine.handle(Event::Stop);
        let m = read_manifest(&only_folder(&rig.root));
        assert!(m.mic_gaps.is_empty());
        assert_eq!(count(&rig, |n| *n == Note::MicLost || is_back(n)), 0);
        let json = fs::read_to_string(
            fs::read_dir(only_folder(&rig.root))
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.to_string_lossy().ends_with("recording.json"))
                .unwrap(),
        )
        .unwrap();
        assert!(!json.contains("mic_gaps"), "an ordinary recording.json is unchanged");
        cleanup(&rig);
    }

    #[test]
    fn the_mic_notices_use_the_documented_texts() {
        assert_eq!(Note::MicLost.text(), "Mic disconnected. Recording continues.");
        assert_eq!(
            Note::MicBack { device: Some("MacBook Pro Microphone".into()), at: "12:04".into() }.text(),
            "Mic back (MacBook Pro Microphone) at 12:04."
        );
        assert_eq!(Note::MicBack { device: None, at: "12:04".into() }.text(), "Mic back at 12:04.");
    }

    #[test]
    fn waiting_phase_names_what_is_missing() {
        let mut s = Settings::default();
        assert_eq!(waiting_phase(&s, false), Some(UploadPhase::WaitingForKey), "the default address is set");
        s.server_url = None;
        assert_eq!(waiting_phase(&s, false), Some(UploadPhase::WaitingForAddress));
        s.server_url = Some("https://os.example.com".into());
        assert_eq!(waiting_phase(&s, false), Some(UploadPhase::WaitingForKey));
        assert_eq!(waiting_phase(&s, true), None);
        s.upload_enabled = false;
        assert_eq!(waiting_phase(&s, false), None);
    }

    #[test]
    fn upload_notes_use_the_documented_texts() {
        assert_eq!(Note::Uploaded.text(), "Uploaded to bruhaOS Recordings.");
        assert_eq!(
            Note::UploadFailed { retrying: true }.text(),
            "Upload failed. Your files are safe on the Desktop. Retrying."
        );
        assert!(!Note::UploadFailed { retrying: false }.text().contains("Retrying"));
        assert_eq!(
            Note::MixFailed.text(),
            "Couldn't mix the audio. Uploading the two tracks instead."
        );
    }

    // ---- live transcript (Task 4) ----

    use crate::live::{LiveEvents, LiveSegment, LiveStatus, RecognizerBuilder, RelayEvents};
    use std::sync::Condvar;
    use transcribe::stream::{Chunk, Recognizer};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Model {
        Hears,
        Errors,
        Panics,
        /// Waits for the probe's gate before answering a chunk.
        Stuck,
        /// The model file cannot be loaded.
        WontLoad,
        /// No live model is downloaded.
        Missing,
    }

    /// What a test can see and do on the fake live model.
    #[derive(Clone)]
    struct LiveProbe {
        starts: Arc<AtomicU64>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        /// `(start_ms, end_ms)` of every chunk the model was given.
        chunks: Arc<Mutex<Vec<(u64, u64)>>>,
        /// Set when the model is dropped, as a real one is when its thread ends.
        dropped: Arc<AtomicBool>,
    }

    struct SilentEvents;

    impl LiveEvents for SilentEvents {
        fn segment(&self, _: &LiveSegment) {}
        fn status(&self, _: &LiveStatus) {}
        fn warn(&self, _: &str) {}
    }

    /// A live "model" that says `live words` for every chunk, or fails in one of the ways a real
    /// one can.
    struct FakeLive {
        model: Model,
        notifier: Arc<Notes>,
        probe: LiveProbe,
    }

    struct Hears {
        model: Model,
        probe: LiveProbe,
    }

    impl Drop for Hears {
        fn drop(&mut self) {
            self.probe.dropped.store(true, Ordering::SeqCst);
        }
    }

    impl Recognizer for Hears {
        fn recognize(&mut self, chunk: &Chunk, cancel: &AtomicBool) -> Result<Vec<transcribe::Segment>, transcribe::TranscribeError> {
            self.probe.chunks.lock().unwrap().push((chunk.start_ms, chunk.end_ms()));
            match self.model {
                Model::Errors => Err(transcribe::TranscribeError::Whisper("out of memory".into())),
                Model::Panics => panic!("the live model crashed"),
                _ => {
                    let mut open = self.probe.gate.0.lock().unwrap();
                    // A stuck model checks the cancel flag as whisper.cpp's abort callback does.
                    while self.model == Model::Stuck && !*open {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(transcribe::TranscribeError::Cancelled);
                        }
                        open = self.probe.gate.1.wait_timeout(open, Duration::from_millis(20)).unwrap().0;
                    }
                    Ok(vec![transcribe::Segment {
                        start_ms: chunk.start_ms,
                        end_ms: chunk.end_ms(),
                        text: "live words".into(),
                        speaker: None,
                    }])
                }
            }
        }
    }

    impl LiveFactory for FakeLive {
        fn start(&self, mut request: LiveRequest, tap: &LiveTap) -> Result<LiveSession, LiveStartError> {
            self.probe.starts.fetch_add(1, Ordering::SeqCst);
            if self.model == Model::Missing {
                return Err(LiveStartError::NeedsModel);
            }
            request.model_id = "fake".into();
            let events = Arc::new(RelayEvents::new(Arc::new(SilentEvents), self.notifier.clone()));
            let (model, probe) = (self.model, self.probe.clone());
            let build: RecognizerBuilder = Box::new(move || {
                if model == Model::WontLoad {
                    return Err("ggml file is damaged".to_string());
                }
                Ok(Box::new(Hears { model, probe }) as Box<dyn Recognizer>)
            });
            LiveSession::start(request, tap, events, build).map_err(LiveStartError::Failed)
        }
    }

    fn live_rig(model: Model, live_default: bool) -> (Rig, Arc<AtomicU64>, LiveProbe) {
        let mut rig = rig_with(Settings { live_transcript: live_default, ..consented() }, |_| {});
        let probe = LiveProbe {
            starts: Arc::new(AtomicU64::new(0)),
            gate: Arc::new((Mutex::new(false), Condvar::new())),
            chunks: Arc::new(Mutex::new(Vec::new())),
            dropped: Arc::new(AtomicBool::new(false)),
        };
        rig.engine.set_live_factory(Box::new(FakeLive { model, notifier: rig.notes.clone(), probe: probe.clone() }));
        (rig, probe.starts.clone(), probe)
    }

    fn live_file(dir: &Path) -> PathBuf {
        let base = dir.file_name().unwrap().to_string_lossy().into_owned();
        dir.join(naming::live_transcript_file(&base))
    }

    fn live_notes(rig: &Rig) -> Vec<LiveNotice> {
        rig.notes
            .all()
            .into_iter()
            .filter_map(|n| match n {
                Note::Live(notice) => Some(notice),
                _ => None,
            })
            .collect()
    }

    fn the_recording_is_whole(dir: &Path) {
        let m = read_manifest(dir);
        assert_eq!(m.status, ManifestStatus::Complete);
        assert_eq!(m.tracks.len(), 2);
        let files = names(dir);
        assert!(files.iter().any(|f| f.ends_with("- mic.ogg")), "{files:?}");
        assert!(files.iter().any(|f| f.ends_with("- meeting.ogg")), "{files:?}");
    }

    #[test]
    fn a_live_transcript_that_is_on_saves_its_draft_beside_the_recording_and_changes_nothing_else() {
        let (mut rig, starts, _) = live_rig(Model::Hears, true);
        rig.engine.manual_start();
        assert!(rig.engine.live_view().running);
        thread::sleep(Duration::from_millis(1_200));
        rig.engine.handle(Event::Stop);

        let dir = only_folder(&rig.root);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        let draft = fs::read_to_string(live_file(&dir)).expect("the live draft is on disk when Stop returns");
        assert!(draft.starts_with("WEBVTT") && draft.contains("live words"), "{draft}");
        the_recording_is_whole(&dir);
        let base = dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut kinds: Vec<String> = names(&dir).into_iter().map(|n| n.replace(&base, "")).collect();
        kinds.sort();
        assert_eq!(
            kinds,
            vec![" - live transcript.vtt", " - meeting.ogg", " - mic.ogg", " - recording.json"],
            "the draft is the only file live adds"
        );
        assert_eq!(live_notes(&rig), vec![], "a healthy live transcript says nothing");
        cleanup(&rig);
    }

    #[test]
    fn live_is_off_unless_asked_and_then_nothing_starts() {
        let (mut rig, starts, _) = live_rig(Model::Hears, false);
        assert!(!rig.engine.live_view().next_on);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(500));
        rig.engine.handle(Event::Stop);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        let dir = only_folder(&rig.root);
        assert!(!live_file(&dir).exists());
        the_recording_is_whole(&dir);
        cleanup(&rig);
    }

    #[test]
    fn the_record_views_choice_covers_one_recording_and_the_setting_covers_the_next() {
        let (mut rig, starts, _) = live_rig(Model::Hears, false);
        rig.engine.set_live(true).unwrap();
        let view = rig.engine.live_view();
        assert!(view.next_on && !view.default_on && !view.running);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_000));
        rig.engine.handle(Event::Stop);
        assert_eq!(starts.load(Ordering::SeqCst), 1);

        assert!(!rig.engine.live_view().next_on, "the choice was for one recording");
        thread::sleep(Duration::from_millis(1_100)); // the folder name carries the second
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(500));
        rig.engine.handle(Event::Stop);
        assert_eq!(starts.load(Ordering::SeqCst), 1, "the second recording followed the setting (off)");
        cleanup(&rig);
    }

    #[test]
    fn a_recording_can_turn_live_on_mid_way_and_its_text_is_timed_from_then() {
        let (mut rig, starts, _) = live_rig(Model::Hears, false);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_000));
        rig.engine.set_live(true).unwrap();
        assert!(rig.engine.live_view().running);
        thread::sleep(Duration::from_millis(1_200));
        rig.engine.handle(Event::Stop);

        assert_eq!(starts.load(Ordering::SeqCst), 1);
        let dir = only_folder(&rig.root);
        let draft = fs::read_to_string(live_file(&dir)).unwrap();
        let first_cue = draft.lines().find(|l| l.contains(" --> ")).expect("a cue");
        let start = first_cue.split(" --> ").next().unwrap();
        let seconds: f64 = start.rsplit(':').next().unwrap().parse().unwrap();
        let minutes: f64 = start.split(':').nth(1).unwrap().parse().unwrap();
        assert!(minutes * 60.0 + seconds >= 0.8, "the draft starts where live was switched on, not at 0: {first_cue}");
        the_recording_is_whole(&dir);
        cleanup(&rig);
    }

    #[test]
    fn turning_live_off_mid_way_saves_the_draft_and_it_cannot_be_turned_on_again_for_that_recording() {
        let (mut rig, starts, _) = live_rig(Model::Hears, true);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_200));
        rig.engine.set_live(false).unwrap();
        assert!(!rig.engine.live_view().running);
        let dir = rig.engine.recording_folder().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !live_file(&dir).exists() {
            assert!(Instant::now() < deadline, "the draft was not saved after live was switched off");
            thread::sleep(Duration::from_millis(20));
        }

        let refused = rig.engine.set_live(true).unwrap_err();
        assert_eq!(refused, "Live transcript already ended for this recording.");
        assert_eq!(starts.load(Ordering::SeqCst), 1, "a second session would have overwritten the first draft");
        rig.engine.handle(Event::Stop);
        the_recording_is_whole(&dir);
        cleanup(&rig);
    }

    #[test]
    fn a_live_model_that_fails_a_chunk_costs_that_chunk_and_leaves_no_mark_on_the_recording() {
        let (mut rig, _, probe) = live_rig(Model::Errors, true);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_500));
        assert!(matches!(rig.engine.state(), State::Recording { .. }), "still recording");
        rig.engine.handle(Event::Stop);

        let dir = only_folder(&rig.root);
        the_recording_is_whole(&dir);
        assert_eq!(probe.chunks.lock().unwrap().len(), 1, "the model was asked, and failed, once");
        assert!(!live_file(&dir).exists(), "no text, no draft");
        let m = read_manifest(&dir);
        assert!(m.warnings.is_empty(), "a live problem is not a mark on the recording: {:?}", m.warnings);
        assert_eq!(live_notes(&rig), vec![], "one failed chunk is not worth a notice");
        cleanup(&rig);
    }

    #[test]
    fn a_live_model_that_cannot_load_gives_one_notice_and_the_recording_carries_on() {
        let (mut rig, _, _) = live_rig(Model::WontLoad, true);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(800));
        assert!(matches!(rig.engine.state(), State::Recording { .. }), "still recording");
        rig.engine.handle(Event::Stop);
        let dir = only_folder(&rig.root);
        the_recording_is_whole(&dir);
        assert!(!live_file(&dir).exists());
        assert_eq!(live_notes(&rig), vec![LiveNotice::Failed]);
        assert_eq!(Note::Live(LiveNotice::Failed).text(), "Live transcript stopped. Recording continues.");
        cleanup(&rig);
    }

    #[test]
    fn a_live_model_that_panics_is_contained_and_the_recording_is_whole() {
        let (mut rig, _, _) = live_rig(Model::Panics, true);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_200));
        rig.engine.handle(Event::Stop);
        let dir = only_folder(&rig.root);
        the_recording_is_whole(&dir);
        assert_eq!(rig.engine.state(), &State::Idle);
        assert_eq!(live_notes(&rig), vec![LiveNotice::Failed], "told once: Live transcript stopped. Recording continues.");
        cleanup(&rig);
    }

    #[test]
    fn with_no_live_model_installed_the_user_is_told_once_and_the_recording_starts_normally() {
        let (mut rig, starts, _) = live_rig(Model::Missing, true);
        rig.engine.manual_start();
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        assert!(!rig.engine.live_view().running);
        thread::sleep(Duration::from_millis(500));
        rig.engine.handle(Event::Stop);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(live_notes(&rig), vec![LiveNotice::NeedsModel]);
        assert_eq!(
            Note::Live(LiveNotice::NeedsModel).text(),
            "Live transcript needs a model. Download one in Engines first."
        );
        let dir = only_folder(&rig.root);
        the_recording_is_whole(&dir);
        assert!(!live_file(&dir).exists());
        cleanup(&rig);
    }

    #[test]
    fn turning_live_on_mid_recording_with_no_model_is_an_error_for_the_window_and_changes_nothing() {
        let (mut rig, _, _) = live_rig(Model::Missing, false);
        rig.engine.manual_start();
        let error = rig.engine.set_live(true).unwrap_err();
        assert_eq!(error, "Live transcript needs a model. Download one in Engines first.");
        assert!(matches!(rig.engine.state(), State::Recording { .. }));
        rig.engine.handle(Event::Stop);
        the_recording_is_whole(&only_folder(&rig.root));
        cleanup(&rig);
    }

    #[test]
    fn a_build_with_no_live_factory_says_live_is_unavailable_and_records_normally() {
        let mut rig = rig_with(Settings { live_transcript: true, ..consented() }, |_| {});
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(400));
        rig.engine.handle(Event::Stop);
        assert_eq!(live_notes(&rig), vec![LiveNotice::Failed]);
        the_recording_is_whole(&only_folder(&rig.root));
        cleanup(&rig);
    }

    #[test]
    fn a_live_model_that_never_answers_cannot_hold_stop_past_its_grace() {
        let (mut rig, _, probe) = live_rig(Model::Stuck, true);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_200));
        let stopping = Instant::now();
        rig.engine.handle(Event::Stop);
        let took = stopping.elapsed();
        assert!(took < Duration::from_secs(8), "Stop took {took:?}");
        let dir = only_folder(&rig.root);
        the_recording_is_whole(&dir);
        // Stop gave up on the model and cancelled it: its thread ends and the model is dropped,
        // with nobody releasing it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !probe.dropped.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the stuck model was never cancelled and dropped");
            thread::sleep(Duration::from_millis(20));
        }
        cleanup(&rig);
    }

    #[test]
    fn turning_live_off_returns_at_once_even_with_a_stuck_model_and_the_model_is_let_go() {
        let (mut rig, _, probe) = live_rig(Model::Stuck, true);
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_200));
        let started = Instant::now();
        rig.engine.set_live(false).unwrap();
        assert!(started.elapsed() < Duration::from_millis(500), "set_live(false) waited: {:?}", started.elapsed());
        assert!(!rig.engine.live_view().running);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !probe.dropped.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the stuck model was never cancelled and dropped");
            thread::sleep(Duration::from_millis(20));
        }
        rig.engine.handle(Event::Stop);
        the_recording_is_whole(&only_folder(&rig.root));
        cleanup(&rig);
    }

    #[test]
    fn live_hears_the_recording_on_the_files_clock_so_a_pause_is_cut_out_of_it_too() {
        let (mut rig, _, probe) = live_rig(Model::Hears, true);
        let began = Instant::now();
        rig.engine.manual_start();
        thread::sleep(Duration::from_millis(1_000));
        rig.engine.handle(Event::Pause);
        thread::sleep(Duration::from_millis(1_500));
        rig.engine.handle(Event::Resume);
        thread::sleep(Duration::from_millis(1_000));
        rig.engine.handle(Event::Stop);
        let wall_ms = began.elapsed().as_millis() as u64;

        let dir = only_folder(&rig.root);
        let recorded = read_manifest(&dir).duration_ms;
        let heard: u64 = probe.chunks.lock().unwrap().iter().map(|(start, end)| end - start).sum();
        // A stalled runner stretches the sleeps, so there is no fixed upper bound on `recorded`.
        // The 1.5 s pause is cut out when recorded time is at least 1.5 s short of the wall time
        // the test measured from start to stop (100 ms for rounding).
        assert!(recorded >= 1_500, "recorded only {recorded} ms");
        assert!(
            recorded + 1_500 <= wall_ms + 100,
            "the 1.5 s pause is not in the recording: {recorded} ms recorded of {wall_ms} ms wall"
        );
        assert!(
            heard.abs_diff(recorded) <= 300,
            "live heard {heard} ms of a {recorded} ms recording: it must follow the file's clock, pauses cut out"
        );
        cleanup(&rig);
    }
}
