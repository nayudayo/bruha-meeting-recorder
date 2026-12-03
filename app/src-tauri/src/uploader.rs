//! The app's side of the upload worker. The worker itself (the queue, the retries, every HTTP call)
//! is in `recorder-core::upload`; this file runs it on a thread every few seconds and turns what
//! it reports into the tray lines, notifications and usage counters. It holds no HTTP code.
//!
//! The same file also runs the post-Stop mix ([`spawn_mixer`]): every saved or recovered recording
//! gets its mixed file whether or not upload is on, on a thread of its own so neither the engine
//! lock nor the tray waits for it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local};
use recorder_core::manifest::RecordingManifest;
use recorder_core::upload::{
    self, ERR_DAILY_LIMIT, ERR_FILE_MISSING, ERR_KEY_REJECTED, ERR_MIX_REMAKE, ERR_NO_CONNECTION,
    HttpClient,
    ItemState, QueueItem, RunOutcome, Timeouts, UploadEvent, UploadQueue, WorkerSettings,
};
use uuid::Uuid;

use crate::engine::{
    Logger, Note, UploadFailure, UploadPhase, UploadProgress, waiting_phase,
};
use crate::settings::Settings;

/// How often the worker looks for something to upload.
pub const TICK: Duration = Duration::from_secs(5);
/// How long the "Not uploaded — deleted on bruhaOS" line stays in the menu.
const DROPPED_NOTICE: Duration = Duration::from_secs(3600);
/// The key is read from the credential store at most this often while uploads wait.
const KEY_RECHECK: Duration = Duration::from_secs(60);

/// The recordings whose failed mix was already announced this run. The post-Stop mixer and the
/// upload worker share one, so a mix that fails in both shows one notice, not two.
pub type MixNotices = Arc<Mutex<HashSet<Uuid>>>;

/// Logs what happened while a recording's audio was prepared. A failed mix shows one notice per
/// recording (`noted` remembers which), however many times the mix or the upload is tried again.
fn on_upload_event(env: &dyn UploadEnv, noted: &MixNotices, event: UploadEvent) {
    let log = env.log();
    match event {
        UploadEvent::Mixing(id) => log.info(&format!("mixing the two tracks of recording {id}")),
        UploadEvent::MixFailed { recording, error } => {
            log.error(&format!("mix_failed recording={recording} reason={error}"));
            env.count("mix_failures", 1);
            let first = noted.lock().unwrap_or_else(|e| e.into_inner()).insert(recording);
            if first {
                env.notify(Note::MixFailed);
            }
        }
        UploadEvent::MixWorkFolderLeft { recording, path } => log.warn(&format!(
            "mix work folder of recording {recording} could not be removed: {}",
            path.display()
        )),
        UploadEvent::MicTrackDamaged { recording, issue } => log.warn(&format!(
            "mic_track_damaged recording={recording} the mix has silence for the rest of the mic: {issue}"
        )),
        UploadEvent::ServerIdNotSaved { recording, error } => {
            log.error(&format!(
                "server_id_not_saved recording={recording} a transcript of it will stay on this computer: {error}"
            ));
            env.count("server_id_save_failures", 1);
        }
    }
}

/// Something that wakes the worker before its next tick.
#[derive(Debug)]
pub enum Wake {
    /// A recording was saved (or recovered after a crash): queue its upload.
    Saved(PathBuf),
    /// "Retry upload": queue every failed recording again.
    Retry,
    /// The Settings window saved a new key: queue the recordings the old one failed.
    KeyChanged,
    /// A transcript was written for a recording bruhaOS already holds: queue its VTT (`filename`,
    /// in the recording's folder) for upload to `server_recording_id`.
    Transcript { manifest_path: PathBuf, server_recording_id: Uuid, filename: String },
}

/// The settings the worker reads from the app each tick.
pub struct Snapshot {
    pub upload_enabled: bool,
    pub server_url: Option<String>,
}

/// What the worker needs from the app. The app implements it over its shared state; the tests use
/// a fake. Every method takes the app lock for as short a time as it can, and none of them
/// refreshes the tray (the app's 1 s loop does that).
pub trait UploadEnv: Send + Sync {
    fn snapshot(&self) -> Snapshot;
    /// The stored key, nothing when none is stored, or the keystore's error text. Asked only
    /// while a recording is waiting, so an idle app never opens the system credential store.
    fn key(&self) -> Result<Option<String>, String>;
    fn show(&self, status: Option<UploadProgress>);
    fn notify(&self, note: Note);
    fn count(&self, counter: &str, n: u64);
    fn log(&self) -> &Logger;
}

fn hhmm(at: SystemTime) -> String {
    DateTime::<Local>::from(at).format("%H:%M").to_string()
}

/// The tray's failure for a recording that stopped with `last_error`.
pub fn failure_for(last_error: &str, next_at: Option<SystemTime>) -> UploadFailure {
    if last_error == ERR_KEY_REJECTED {
        UploadFailure::KeyRejected
    } else if last_error == ERR_DAILY_LIMIT {
        UploadFailure::DailyLimit
    } else if last_error == ERR_FILE_MISSING {
        UploadFailure::FileMissing
    } else if last_error == ERR_MIX_REMAKE {
        UploadFailure::Other(last_error.to_string())
    } else if last_error.starts_with(ERR_NO_CONNECTION) {
        match next_at {
            Some(at) => UploadFailure::Offline { retry_at: hhmm(at) },
            None => UploadFailure::Other(format!("{ERR_NO_CONNECTION} — use Retry upload")),
        }
    } else {
        UploadFailure::Other(match next_at {
            Some(at) => format!("{last_error}. Retrying at {}.", hhmm(at)),
            None => format!("{last_error} — use Retry upload"),
        })
    }
}

fn title_from(manifest_path: &Path) -> String {
    let from_manifest = std::fs::read(manifest_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<RecordingManifest>(&b).ok())
        .map(|m| m.title);
    from_manifest.unwrap_or_else(|| "Meeting".to_string())
}

pub struct Uploader {
    queue: UploadQueue,
    client: HttpClient,
    titles: HashMap<Uuid, String>,
    /// Recordings whose failure was already announced this run.
    announced: HashSet<Uuid>,
    /// Recordings whose failed mix was already announced this run.
    mix_noted: MixNotices,
    key_cache: Option<(Option<String>, SystemTime)>,
    /// The last key read failed (a locked or damaged credential store), as opposed to no key.
    key_unreadable: bool,
    dropped: Option<(Uuid, SystemTime)>,
    /// A recording's new state could not be written to the queue file; kept until a save works.
    save_failed: Option<Uuid>,
}

impl Uploader {
    pub fn new(queue: UploadQueue) -> Self {
        Self::with_client(queue, upload::http_client(Timeouts::default()))
    }

    pub fn with_client(queue: UploadQueue, client: HttpClient) -> Self {
        Self {
            queue,
            client,
            titles: HashMap::new(),
            announced: HashSet::new(),
            mix_noted: MixNotices::default(),
            key_cache: None,
            key_unreadable: false,
            dropped: None,
            save_failed: None,
        }
    }

    /// Shares the failed-mix notices with the post-Stop mixer ([`spawn_mixer`]).
    pub fn with_mix_notices(mut self, notices: MixNotices) -> Self {
        self.mix_noted = notices;
        self
    }

    pub fn queue(&self) -> &UploadQueue {
        &self.queue
    }

    fn title(&mut self, item: &QueueItem) -> String {
        self.titles
            .entry(item.id)
            .or_insert_with(|| {
                let title = title_from(&item.manifest_path);
                if item.is_transcript() { format!("{title} (transcript)") } else { title }
            })
            .clone()
    }

    /// The stored key, re-read at most once a minute (the system credential store can be slow)
    /// and at once after the Settings window saves a new one.
    fn key(&mut self, env: &dyn UploadEnv, now: SystemTime) -> Option<String> {
        if let Some((key, read_at)) = &self.key_cache {
            if now < *read_at + KEY_RECHECK {
                return key.clone();
            }
        }
        let key = match env.key() {
            Ok(key) => {
                self.key_unreadable = false;
                key
            }
            Err(e) => {
                env.log().error(&format!("recorder key could not be read: {e}"));
                self.key_unreadable = true;
                None
            }
        };
        self.key_cache = Some((key.clone(), now));
        key
    }

    /// "No key stored" and "the stored key could not be read" are different lines in the tray.
    fn key_phase(&self, waiting: Option<UploadPhase>) -> Option<UploadPhase> {
        match waiting {
            Some(UploadPhase::WaitingForKey) if self.key_unreadable => Some(UploadPhase::KeyUnreadable),
            other => other,
        }
    }

    fn save(&mut self, log: &Logger) {
        match self.queue.save() {
            Ok(()) => self.save_failed = None,
            Err(e) => log.error(&format!("upload queue not saved: {e}")),
        }
    }

    pub fn wake(&mut self, wake: Wake, log: &Logger) {
        match wake {
            Wake::Saved(path) => {
                log.info(&format!("queued {} for upload", path.display()));
                self.queue.enqueue(path);
            }
            Wake::Retry => {
                let n = self.queue.retry_failed();
                log.info(&format!("retry upload requested: {n} recording(s) queued again"));
            }
            Wake::KeyChanged => {
                self.key_cache = None;
                let n = self.queue.retry_failed_with(ERR_KEY_REJECTED);
                log.info(&format!("a new key was saved: {n} recording(s) queued again"));
            }
            Wake::Transcript { manifest_path, server_recording_id, filename } => {
                log.info(&format!("queued transcript {filename} of {server_recording_id} for upload"));
                self.queue.enqueue_transcript(manifest_path, server_recording_id, filename);
            }
        }
        self.save(log);
    }

    /// The line the tray shows: a failure first, then a reason an upload is waiting, then (for an
    /// hour) a note that a recording was deleted on bruhaOS.
    fn status(&mut self, waiting: Option<UploadPhase>, now: SystemTime) -> Option<UploadProgress> {
        if let Some(id) = self.save_failed {
            let title = self.titles.get(&id).cloned().unwrap_or_else(|| "Meeting".into());
            return Some(UploadProgress { title, phase: UploadPhase::QueueNotSaved });
        }
        let failed = self.queue.items().iter().rev().find_map(|i| match &i.state {
            ItemState::Failed { last_error, next_at, .. } => {
                Some((i.clone(), failure_for(last_error, *next_at)))
            }
            _ => None,
        });
        if let Some((item, failure)) = failed {
            let title = self.title(&item);
            return Some(UploadProgress { title, phase: UploadPhase::Failed(failure) });
        }
        let queued = self.queue.items().iter().rev().find(|i| i.state == ItemState::Queued).cloned();
        if let (Some(item), Some(phase)) = (queued, waiting) {
            let title = self.title(&item);
            return Some(UploadProgress { title, phase });
        }
        match self.dropped {
            Some((id, until)) if until > now => {
                let title = self.titles.get(&id).cloned().unwrap_or_else(|| "Meeting".into());
                Some(UploadProgress { title, phase: UploadPhase::Dropped })
            }
            _ => None,
        }
    }

    /// One look at the queue: uploads what is due (one recording after another), then tells the
    /// app how it went.
    pub fn tick(&mut self, env: &dyn UploadEnv, now: SystemTime) {
        // A queue file that could not be written is tried again each tick, quietly: the failure
        // was logged once when it happened.
        if self.save_failed.is_some() && self.queue.save().is_ok() {
            env.log().info("upload queue saved again");
            self.save_failed = None;
        }
        let snapshot = env.snapshot();
        if !snapshot.upload_enabled {
            env.show(None);
            return;
        }
        // Nothing due (idle, a retry still waiting, or a failure waiting for the user): no key
        // read, no request.
        if self.queue.next_due(now).is_none() {
            env.show(self.status(None, now));
            return;
        }
        if snapshot.server_url.is_none() {
            env.show(self.status(Some(UploadPhase::WaitingForAddress), now));
            return;
        }
        let key = self.key(env, now);
        let settings = Settings {
            server_url: snapshot.server_url.clone(),
            upload_enabled: snapshot.upload_enabled,
            ..Settings::default()
        };
        let worker = WorkerSettings { server_url: snapshot.server_url, key: key.clone() };
        let mut waiting = waiting_phase(&settings, key.is_some());
        loop {
            let current = self.queue.next_due(now);
            let title = current.as_ref().map(|item| self.title(item)).unwrap_or_default();
            let bytes = std::cell::Cell::new(0u64);
            // The mix runs here, on the worker's own thread: the app lock is never held for it.
            let noted = &self.mix_noted;
            let outcome = upload::run_once_observed(
                &mut self.queue,
                &self.client,
                &worker,
                now,
                &mut |p| {
                    bytes.set(p.bytes_total);
                    env.show(Some(UploadProgress {
                        title: title.clone(),
                        phase: UploadPhase::Uploading {
                            file: p.file_index as u32,
                            of: p.file_count as u32,
                            done_bytes: p.bytes_sent,
                            total_bytes: p.bytes_total,
                        },
                    }));
                },
                &mut |event| on_upload_event(env, noted, event),
            );
            let again = matches!(outcome, RunOutcome::Uploaded(_));
            self.report(env, outcome, bytes.get(), &mut waiting, now);
            if !again {
                break;
            }
        }
        let waiting = self.key_phase(waiting);
        env.show(self.status(waiting, now));
    }

    fn is_transcript(&self, id: Uuid) -> bool {
        self.queue.items().iter().any(|i| i.id == id && i.is_transcript())
    }

    fn report(
        &mut self,
        env: &dyn UploadEnv,
        outcome: RunOutcome,
        bytes: u64,
        waiting: &mut Option<UploadPhase>,
        now: SystemTime,
    ) {
        let log = env.log();
        match outcome {
            RunOutcome::Idle => {}
            RunOutcome::WaitingForServer => *waiting = Some(UploadPhase::WaitingForAddress),
            RunOutcome::WaitingForKey => *waiting = Some(UploadPhase::WaitingForKey),
            RunOutcome::QueueNotSaved(id, why) => {
                log.error(&format!("queue_not_saved recording={id} reason={why}"));
                env.count("queue_save_failures", 1);
                self.save_failed = Some(id);
            }
            RunOutcome::Uploaded(id) => {
                self.save_failed = None;
                self.announced.remove(&id);
                if self.is_transcript(id) {
                    // The user asked for the transcript; the file arriving needs no desktop notice.
                    log.info(&format!("uploaded transcript {id}"));
                    env.count("transcript_uploads", 1);
                    return;
                }
                log.info(&format!("uploaded recording {id}"));
                env.count("upload_attempts.uploaded", 1);
                env.count("upload_bytes", bytes);
                env.notify(Note::Uploaded);
            }
            RunOutcome::Failed(id, why) => {
                self.save_failed = None;
                let transcript = self.is_transcript(id);
                env.count(if transcript { "transcript_upload_failures" } else { "upload_attempts.failed" }, 1);
                let item = self.queue.items().iter().find(|i| i.id == id).cloned();
                let (attempts, retry_at) = match item.as_ref().map(|i| &i.state) {
                    Some(ItemState::Failed { attempts, next_at, .. }) => (*attempts, *next_at),
                    _ => (0, None),
                };
                if retry_at.is_none() {
                    let file = item.and_then(|i| i.failed_file).unwrap_or_else(|| "none".into());
                    log.error(&format!(
                        "upload_failed recording={id} file={file} attempts={attempts} reason={why}"
                    ));
                    env.count("upload_failures", 1);
                } else {
                    log.warn(&format!("upload of recording {id} failed, will retry: {why}"));
                }
                // A failed transcript shows in the tray line and the Library, not as a desktop notice.
                if !transcript && self.announced.insert(id) {
                    env.notify(Note::UploadFailed { retrying: retry_at.is_some() });
                }
            }
            RunOutcome::Dropped(id, why) => {
                self.save_failed = None;
                log.info(&format!("recording {id} is not uploaded again: {why}"));
                env.count("upload_attempts.dropped", 1);
                self.dropped = Some((id, now + DROPPED_NOTICE));
            }
        }
    }
}

/// Runs the worker until the sender side of `wake` is gone: a tick every [`TICK`], and at once
/// when something wakes it.
pub fn spawn(env: Arc<dyn UploadEnv>, mut uploader: Uploader, wake: Receiver<Wake>) {
    std::thread::spawn(move || {
        loop {
            match wake.recv_timeout(TICK) {
                Ok(first) => {
                    uploader.wake(first, env.log());
                    while let Ok(next) = wake.try_recv() {
                        uploader.wake(next, env.log());
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            uploader.tick(env.as_ref(), SystemTime::now());
        }
    });
}

/// Mixes one saved or recovered recording's tracks, upload on or off. A finished mix is reused, so
/// whichever of this and the upload worker gets to a recording first does the one mix. A failed
/// mix is logged, counted and announced once; the two tracks stay, and the Library offers the mix
/// again when the user plays or transcribes the recording.
pub fn mix_saved(env: &dyn UploadEnv, noted: &MixNotices, manifest_path: &Path) {
    let result = upload::mix_recording(manifest_path, &mut |event| on_upload_event(env, noted, event));
    if let Err(e) = result {
        env.log().error(&format!("mix_failed manifest={} reason={e}", manifest_path.display()));
        env.count("mix_failures", 1);
    }
}

/// Runs the post-Stop mix for each recording sent on `saved`, one after another, until the sender
/// side is gone. Never touches the app lock beyond what [`UploadEnv`] does for a counter.
pub fn spawn_mixer(env: Arc<dyn UploadEnv>, noted: MixNotices, saved: Receiver<PathBuf>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        for manifest_path in saved {
            mix_saved(env.as_ref(), &noted, &manifest_path);
        }
    })
}

#[cfg(test)]
mod tests {
    use recorder_core::encoder::{EncoderOpts, PartRoller};
    use recorder_core::manifest::{ManifestStatus, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry};
    use recorder_core::naming::TrackKind;

    use super::*;

    struct FakeEnv {
        upload_enabled: bool,
        server_url: Mutex<Option<String>>,
        key: Mutex<Result<Option<String>, String>>,
        shown: Mutex<Vec<Option<UploadProgress>>>,
        notes: Mutex<Vec<Note>>,
        counts: Mutex<Vec<String>>,
        key_reads: std::sync::atomic::AtomicUsize,
        log: Logger,
    }

    impl FakeEnv {
        fn new(server_url: Option<&str>, key: Option<&str>) -> Self {
            Self {
                upload_enabled: true,
                server_url: Mutex::new(server_url.map(str::to_string)),
                key: Mutex::new(Ok(key.map(str::to_string))),
                shown: Mutex::new(Vec::new()),
                notes: Mutex::new(Vec::new()),
                counts: Mutex::new(Vec::new()),
                key_reads: std::sync::atomic::AtomicUsize::new(0),
                log: Logger::default(),
            }
        }

        fn last_shown(&self) -> Option<UploadProgress> {
            self.shown.lock().unwrap().last().cloned().flatten()
        }
    }

    impl UploadEnv for FakeEnv {
        fn snapshot(&self) -> Snapshot {
            Snapshot {
                upload_enabled: self.upload_enabled,
                server_url: self.server_url.lock().unwrap().clone(),
            }
        }
        fn key(&self) -> Result<Option<String>, String> {
            self.key_reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.key.lock().unwrap().clone()
        }
        fn show(&self, status: Option<UploadProgress>) {
            self.shown.lock().unwrap().push(status);
        }
        fn notify(&self, note: Note) {
            self.notes.lock().unwrap().push(note);
        }
        fn count(&self, counter: &str, _n: u64) {
            self.counts.lock().unwrap().push(counter.to_string());
        }
        fn log(&self) -> &Logger {
            &self.log
        }
    }

    const KEY: &str = "bos_rec_0123456789abcdefghijklmnopqrstuvwxyzABCDEFG";

    struct Saved {
        dir: PathBuf,
        manifest: PathBuf,
    }

    impl Drop for Saved {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A finished recording folder with the two audio tracks (one second of real Opus each) and
    /// its manifest.
    fn saved(title: &str) -> Saved {
        saved_audio(title, true)
    }

    /// `real_audio: false` writes bytes the mixer cannot decode.
    fn saved_audio(title: &str, real_audio: bool) -> Saved {
        let dir = std::env::temp_dir().join(format!("rc-uploader-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = format!("2026-12-01 14.30 {title}");
        let track = |kind, name: String| {
            if real_audio {
                let tone: Vec<f32> = (0..48_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
                let mut roller = PartRoller::new(&dir, &base, kind, EncoderOpts::default());
                roller.write(&tone).unwrap();
                roller.finish().unwrap();
            } else {
                std::fs::write(dir.join(&name), vec![7u8; 100]).unwrap();
            }
            TrackEntry { kind, part: 1, filename: name, bytes: 100, duration_ms: 1000 }
        };
        let manifest = RecordingManifest {
            schema_version: SCHEMA_VERSION,
            client_recording_id: Uuid::new_v4(),
            title: title.to_string(),
            source: Source::Manual,
            meet_session: None,
            started_at: "2026-12-01T14:30:05+08:00".into(),
            ended_at: Some("2026-12-01T14:40:05+08:00".into()),
            duration_ms: 600_000,
            pauses: vec![],
            tracks: vec![
                track(TrackKind::Mic, format!("{base} - mic.ogg")),
                track(TrackKind::Meeting, format!("{base} - meeting.ogg")),
            ],
            mixed: vec![],
            mic_gaps: vec![],
            speaker_source: SpeakerSource::None,
            warnings: vec![],
            status: ManifestStatus::Complete,
        };
        let path = dir.join(format!("{base} - recording.json"));
        recorder_core::manifest::write_atomic(&path, &manifest).unwrap();
        Saved { dir, manifest: path }
    }

    fn uploader_for(saved: &Saved) -> Uploader {
        let mut u = Uploader::new(UploadQueue::new(saved.dir.join("queue").join("q.json")));
        u.wake(Wake::Saved(saved.manifest.clone()), &Logger::default());
        u
    }

    /// An address nothing listens on, so a request fails at once with "connection refused".
    fn closed_address() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        format!("http://127.0.0.1:{port}")
    }

    #[test]
    fn upload_failure_text_maps_each_known_reason_to_its_tray_failure() {
        let at = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(failure_for(ERR_KEY_REJECTED, None), UploadFailure::KeyRejected);
        assert_eq!(failure_for(ERR_DAILY_LIMIT, None), UploadFailure::DailyLimit);
        assert_eq!(failure_for(ERR_FILE_MISSING, None), UploadFailure::FileMissing);
        assert_eq!(
            failure_for("No connection: dns error", Some(at)),
            UploadFailure::Offline { retry_at: hhmm(at) }
        );
    }

    #[test]
    fn upload_a_remake_failure_offers_no_retry_but_an_ordinary_failure_still_does() {
        assert_eq!(
            failure_for(ERR_MIX_REMAKE, None),
            UploadFailure::Other(ERR_MIX_REMAKE.to_string())
        );
        assert!(!ERR_MIX_REMAKE.contains("Retry"));
        assert_eq!(
            failure_for("bruhaOS refused the recording (title)", None),
            UploadFailure::Other("bruhaOS refused the recording (title) — use Retry upload".into())
        );
    }

    #[test]
    fn upload_failure_text_for_other_reasons_names_the_retry_time_or_the_manual_retry() {
        let at = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(
            failure_for("bruhaOS did not answer properly (503)", Some(at)),
            UploadFailure::Other(format!("bruhaOS did not answer properly (503). Retrying at {}.", hhmm(at)))
        );
        assert_eq!(
            failure_for("bruhaOS refused the recording (title)", None),
            UploadFailure::Other("bruhaOS refused the recording (title) — use Retry upload".into())
        );
        assert_eq!(
            failure_for("No connection: timed out", None),
            UploadFailure::Other("No connection — use Retry upload".into())
        );
    }

    #[test]
    fn upload_with_no_address_waits_and_the_tray_says_where_to_set_it() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(None, Some(KEY));
        u.tick(&env, SystemTime::now());
        assert_eq!(
            env.last_shown(),
            Some(UploadProgress { title: "Weekly sync".into(), phase: UploadPhase::WaitingForAddress })
        );
        assert!(env.notes.lock().unwrap().is_empty());
        assert_eq!(u.queue().items()[0].state, ItemState::Queued);
    }

    #[test]
    fn upload_with_an_address_but_no_key_waits_for_a_key() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(Some("https://os.example.com"), None);
        u.tick(&env, SystemTime::now());
        assert_eq!(env.last_shown().map(|s| s.phase), Some(UploadPhase::WaitingForKey));
    }

    #[test]
    fn upload_a_keystore_error_shows_its_own_tray_line_not_no_key() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(Some("https://os.example.com"), None);
        *env.key.lock().unwrap() = Err("keychain locked".into());
        u.tick(&env, SystemTime::now());
        assert_eq!(env.last_shown().map(|s| s.phase), Some(UploadPhase::KeyUnreadable));
        // Once the store can be read again (and holds nothing) the line is the plain "no key".
        *env.key.lock().unwrap() = Ok(None);
        u.wake(Wake::KeyChanged, &Logger::default());
        u.tick(&env, SystemTime::now());
        assert_eq!(env.last_shown().map(|s| s.phase), Some(UploadPhase::WaitingForKey));
    }

    #[test]
    fn upload_a_queue_that_cannot_be_saved_shows_a_save_line_and_is_not_an_upload_failure() {
        let rec = saved("Weekly sync");
        let blocker = rec.dir.join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        let mut u = Uploader::new(UploadQueue::new(blocker.join("q.json")));
        u.wake(Wake::Saved(rec.manifest.clone()), &Logger::default());
        let env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        u.tick(&env, SystemTime::now());
        assert_eq!(env.last_shown().map(|s| s.phase), Some(UploadPhase::QueueNotSaved));
        assert!(env.notes.lock().unwrap().is_empty(), "no upload-failed notification");
        let counts = env.counts.lock().unwrap().clone();
        assert_eq!(counts, vec!["queue_save_failures".to_string()]);

        // The line stays while the file cannot be written and clears once it can.
        u.tick(&env, SystemTime::now());
        assert_eq!(env.last_shown().map(|s| s.phase), Some(UploadPhase::QueueNotSaved));
        std::fs::remove_file(&blocker).unwrap();
        u.tick(&env, SystemTime::now());
        assert_ne!(env.last_shown().map(|s| s.phase), Some(UploadPhase::QueueNotSaved));
    }

    #[test]
    fn upload_an_empty_queue_never_opens_the_key_store() {
        let mut u = Uploader::new(UploadQueue::new(std::env::temp_dir().join("never-saved.json")));
        let env = FakeEnv::new(Some("https://os.example.com"), Some(KEY));
        u.tick(&env, SystemTime::now());
        assert_eq!(env.key_reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(env.last_shown(), None);
    }

    #[test]
    fn upload_turned_off_clears_the_tray_line_and_sends_nothing() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let mut env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        env.upload_enabled = false;
        u.tick(&env, SystemTime::now());
        assert_eq!(env.last_shown(), None);
        assert_eq!(u.queue().items()[0].state, ItemState::Queued);
    }

    #[test]
    fn upload_a_refused_connection_shows_the_offline_line_and_notifies_once() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        let now = SystemTime::now();
        u.tick(&env, now);
        let shown = env.last_shown().expect("a failure line");
        assert_eq!(shown.title, "Weekly sync");
        assert!(matches!(shown.phase, UploadPhase::Failed(UploadFailure::Offline { .. })), "{shown:?}");
        assert_eq!(*env.notes.lock().unwrap(), vec![Note::UploadFailed { retrying: true }]);
        assert_eq!(*env.counts.lock().unwrap(), vec!["upload_attempts.failed".to_string()]);

        // The retry fails again (the time has come): the line stays, no second notification.
        let ItemState::Failed { next_at: Some(at), .. } = u.queue().items()[0].state.clone() else {
            panic!("no retry time");
        };
        u.tick(&env, at);
        assert_eq!(env.notes.lock().unwrap().len(), 1);
        assert_eq!(env.counts.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_transcript_wake_queues_the_vtt_and_its_failure_is_a_tray_line_without_a_notice() {
        let rec = saved("Weekly sync");
        let vtt = "2026-12-01 14.30 Weekly sync - transcript.vtt";
        std::fs::write(rec.dir.join(vtt), b"WEBVTT\n").unwrap();
        let mut u = Uploader::new(UploadQueue::new(rec.dir.join("queue").join("q.json")));
        u.wake(
            Wake::Transcript {
                manifest_path: rec.manifest.clone(),
                server_recording_id: Uuid::new_v4(),
                filename: vtt.to_string(),
            },
            &Logger::default(),
        );
        assert_eq!(u.queue().items().len(), 1);
        assert!(u.queue().items()[0].is_transcript());
        let on_disk = UploadQueue::load(&rec.dir.join("queue").join("q.json")).unwrap();
        assert!(on_disk.items()[0].is_transcript(), "the wake saved the queue");

        let env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        u.tick(&env, SystemTime::now());
        let shown = env.last_shown().expect("a failure line");
        assert_eq!(shown.title, "Weekly sync (transcript)");
        assert!(matches!(shown.phase, UploadPhase::Failed(UploadFailure::Offline { .. })), "{shown:?}");
        assert!(env.notes.lock().unwrap().is_empty(), "no desktop notice for a transcript");
        assert_eq!(*env.counts.lock().unwrap(), vec!["transcript_upload_failures".to_string()]);
    }

    #[test]
    fn upload_mixes_the_tracks_before_the_first_request_and_keeps_them_on_the_computer() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        u.tick(&env, SystemTime::now());
        let base = "2026-12-01 14.30 Weekly sync";
        assert!(recorder_core::mix::complete_parts(&rec.dir, base).is_some(), "the mix is in place");
        assert!(rec.dir.join(format!("{base} - mic.ogg")).exists());
        assert!(rec.dir.join(format!("{base} - meeting.ogg")).exists());
        let on_disk: RecordingManifest =
            serde_json::from_slice(&std::fs::read(&rec.manifest).unwrap()).unwrap();
        assert_eq!(on_disk.mixed.len(), 1, "recording.json names the mixed file");
        // The mix worked, so the only notice is the failed connection.
        assert_eq!(*env.notes.lock().unwrap(), vec![Note::UploadFailed { retrying: true }]);
    }

    #[test]
    fn upload_a_failed_mix_shows_one_notice_per_recording_and_the_tracks_still_go() {
        let rec = saved_audio("Weekly sync", false);
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        u.tick(&env, SystemTime::now());
        assert_eq!(
            *env.notes.lock().unwrap(),
            vec![Note::MixFailed, Note::UploadFailed { retrying: true }]
        );
        assert!(env.counts.lock().unwrap().contains(&"mix_failures".to_string()));
        // The upload went on after the failed mix: the failure is the dead connection.
        let ItemState::Failed { last_error, next_at: Some(at), .. } = u.queue().items()[0].state.clone() else {
            panic!("no retry time");
        };
        assert!(last_error.starts_with(ERR_NO_CONNECTION), "{last_error}");

        // The retry tries the mix again, but the notice does not come back.
        u.tick(&env, at);
        assert_eq!(env.notes.lock().unwrap().iter().filter(|n| **n == Note::MixFailed).count(), 1);
    }

    const SYNC_BASE: &str = "2026-12-01 14.30 Weekly sync";

    fn mixed_part(rec: &Saved) -> PathBuf {
        rec.dir.join(recorder_core::naming::mixed_file(SYNC_BASE, 1))
    }

    #[test]
    fn post_stop_mix_with_upload_off_still_makes_the_mix() {
        let rec = saved("Weekly sync");
        let mut env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        env.upload_enabled = false;
        mix_saved(&env, &MixNotices::default(), &rec.manifest);
        assert!(recorder_core::mix::complete_parts(&rec.dir, SYNC_BASE).is_some(), "the mix is in place");
        let on_disk: RecordingManifest = serde_json::from_slice(&std::fs::read(&rec.manifest).unwrap()).unwrap();
        assert_eq!(on_disk.mixed.len(), 1, "recording.json names the mixed file");
        assert!(rec.dir.join(format!("{SYNC_BASE} - mic.ogg")).exists(), "the two tracks stay");
        assert!(env.notes.lock().unwrap().is_empty());
        assert!(env.counts.lock().unwrap().is_empty());
    }

    #[test]
    fn post_stop_mixer_thread_mixes_each_path_it_is_sent_and_stops_when_the_sender_is_gone() {
        let one = saved("Weekly sync");
        let two = saved("Weekly sync");
        let env = Arc::new(FakeEnv::new(None, None));
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = spawn_mixer(env.clone(), MixNotices::default(), rx);
        tx.send(one.manifest.clone()).unwrap();
        tx.send(two.manifest.clone()).unwrap();
        drop(tx);
        worker.join().unwrap();
        for rec in [&one, &two] {
            assert!(recorder_core::mix::complete_parts(&rec.dir, SYNC_BASE).is_some());
        }
    }

    #[test]
    fn upload_reuses_the_post_stop_mix_and_does_not_mix_again() {
        let rec = saved("Weekly sync");
        let env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        let notices = MixNotices::default();
        mix_saved(&env, &notices, &rec.manifest);
        let part = mixed_part(&rec);
        let before = (std::fs::metadata(&part).unwrap().modified().unwrap(), std::fs::metadata(&part).unwrap().len());
        let marker = rec.dir.join(recorder_core::naming::mixed_marker_file(SYNC_BASE));
        let marker_before = std::fs::metadata(&marker).unwrap().modified().unwrap();

        let mut u = uploader_for(&rec).with_mix_notices(notices);
        u.tick(&env, SystemTime::now());

        let after = (std::fs::metadata(&part).unwrap().modified().unwrap(), std::fs::metadata(&part).unwrap().len());
        assert_eq!(before, after, "the mixed file was not rewritten");
        assert_eq!(std::fs::metadata(&marker).unwrap().modified().unwrap(), marker_before);
        assert_eq!(*env.notes.lock().unwrap(), vec![Note::UploadFailed { retrying: true }]);
        assert_eq!(u.queue().items()[0].audio_set, Some(upload::AudioSet::Mixed), "the first create lists the mix");
    }

    #[test]
    fn a_mix_that_fails_after_stop_and_again_in_the_upload_shows_one_notice() {
        let rec = saved_audio("Weekly sync", false);
        let env = FakeEnv::new(Some(closed_address().as_str()), Some(KEY));
        let notices = MixNotices::default();
        mix_saved(&env, &notices, &rec.manifest);
        assert_eq!(*env.notes.lock().unwrap(), vec![Note::MixFailed]);

        let mut u = uploader_for(&rec).with_mix_notices(notices);
        u.tick(&env, SystemTime::now());
        assert_eq!(
            env.notes.lock().unwrap().iter().filter(|n| **n == Note::MixFailed).count(),
            1,
            "the upload's own mix attempt did not announce it again"
        );
        assert!(env.notes.lock().unwrap().contains(&Note::UploadFailed { retrying: true }), "the tracks still go");
    }

    #[test]
    fn a_post_stop_mix_that_cannot_read_the_manifest_is_logged_and_counted_not_swallowed() {
        let env = FakeEnv::new(None, None);
        let gone = std::env::temp_dir().join(format!("rc-gone-{}", Uuid::new_v4())).join("x - recording.json");
        mix_saved(&env, &MixNotices::default(), &gone);
        assert_eq!(*env.counts.lock().unwrap(), vec!["mix_failures".to_string()]);
        assert!(env.notes.lock().unwrap().is_empty(), "nothing to tell the user about a folder that is gone");
    }

    #[test]
    fn upload_retry_upload_queues_failures_again_and_saves_the_queue() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let id = u.queue().items()[0].id;
        u.queue.mark(
            id,
            ItemState::Failed { attempts: 8, last_error: ERR_DAILY_LIMIT.into(), next_at: None },
        );
        u.wake(Wake::Retry, &Logger::default());
        assert_eq!(u.queue().items()[0].state, ItemState::Queued);
        let on_disk = UploadQueue::load(&rec.dir.join("queue").join("q.json")).unwrap();
        assert_eq!(on_disk.items()[0].state, ItemState::Queued);
    }

    #[test]
    fn upload_a_new_key_queues_the_recordings_the_old_key_failed() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(None, Some(KEY));
        let id = u.queue().items()[0].id;
        u.queue.mark(
            id,
            ItemState::Failed { attempts: 1, last_error: ERR_KEY_REJECTED.into(), next_at: None },
        );
        // Ticking alone changes nothing; the Settings window saving a key does.
        u.tick(&env, SystemTime::now());
        assert!(matches!(u.queue().items()[0].state, ItemState::Failed { .. }));
        u.wake(Wake::KeyChanged, &Logger::default());
        assert_eq!(u.queue().items()[0].state, ItemState::Queued);
        u.tick(&env, SystemTime::now());
        assert_eq!(env.last_shown().map(|s| s.phase), Some(UploadPhase::WaitingForAddress));
    }

    #[test]
    fn upload_a_failure_waiting_for_the_user_never_opens_the_key_store() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let id = u.queue().items()[0].id;
        u.queue.mark(
            id,
            ItemState::Failed { attempts: 8, last_error: ERR_DAILY_LIMIT.into(), next_at: None },
        );
        let env = FakeEnv::new(Some("https://os.example.com"), Some(KEY));
        for _ in 0..3 {
            u.tick(&env, SystemTime::now());
        }
        assert_eq!(env.key_reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(env.last_shown().map(|s| s.phase), Some(UploadPhase::Failed(UploadFailure::DailyLimit)));
    }

    #[test]
    fn upload_the_key_is_read_at_most_once_a_minute_while_a_recording_waits() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(Some("https://os.example.com"), None);
        let now = SystemTime::now();
        u.tick(&env, now);
        u.tick(&env, now + Duration::from_secs(5));
        assert_eq!(env.key_reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        u.tick(&env, now + Duration::from_secs(61));
        assert_eq!(env.key_reads.load(std::sync::atomic::Ordering::SeqCst), 2);
        u.wake(Wake::KeyChanged, &Logger::default());
        u.tick(&env, now + Duration::from_secs(62));
        assert_eq!(env.key_reads.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn upload_waiting_for_an_address_never_opens_the_key_store() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let env = FakeEnv::new(None, Some(KEY));
        u.tick(&env, SystemTime::now());
        assert_eq!(env.key_reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn upload_a_key_failure_shows_the_settings_line_and_does_not_promise_a_retry() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let id = u.queue().items()[0].id;
        u.queue.mark(
            id,
            ItemState::Failed { attempts: 1, last_error: ERR_KEY_REJECTED.into(), next_at: None },
        );
        let status = u.status(None, SystemTime::now()).unwrap();
        assert_eq!(status.phase, UploadPhase::Failed(UploadFailure::KeyRejected));
    }

    #[test]
    fn upload_a_dropped_recording_shows_its_note_for_an_hour_then_clears() {
        let rec = saved("Weekly sync");
        let mut u = uploader_for(&rec);
        let id = u.queue().items()[0].id;
        let now = SystemTime::now();
        let item = u.queue().items()[0].clone();
        u.title(&item);
        u.queue.mark(id, ItemState::Dropped { reason: "gone".into() });
        u.dropped = Some((id, now + DROPPED_NOTICE));
        assert_eq!(
            u.status(None, now),
            Some(UploadProgress { title: "Weekly sync".into(), phase: UploadPhase::Dropped })
        );
        assert_eq!(u.status(None, now + DROPPED_NOTICE + Duration::from_secs(1)), None);
    }
}
