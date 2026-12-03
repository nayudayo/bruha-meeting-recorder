//! Transcribing a finished recording on this computer: a queue with one worker, progress events
//! and cancel. A job makes sure the recording has its mixed file, runs the file model on it
//! (`::transcribe`), writes `<base> - transcript.txt/.vtt/.json` beside the recording, stores the
//! measured speed in the Engines list, and then, when upload is on and bruhaOS already holds the
//! recording, hands the VTT to the upload worker ([`Wake::Transcript`]).
//!
//! The window sends a folder; [`Transcriber::request`] checks it with
//! [`recorder_core::library::resolve_folder`], so only a recording folder directly inside the
//! recordings folder is ever read or written. The app and the model files sit behind [`Env`] and
//! [`Backend`] so the tests run without either.
//!
//! Window side: the command `transcribe(folder)`, `transcribe_cancel(folder)` and
//! `transcribe_state()`, and the event `transcribe_status` ([`TranscribeStatus`]).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use recorder_core::library::{self, LibraryError};
use recorder_core::naming;
use recorder_core::sidecar;
use recorder_core::upload::{self, MSG_TRANSCRIPT_LOCAL};
use serde::Serialize;
use tauri::State as AppState;
use ::transcribe::{TranscribeError, TranscribeOpts, Transcript, write_outputs};

use crate::engine::Logger;
use crate::models::{DEFAULT_FILES_ID, ModelError, Models, SILERO_ID, Usage};
use crate::uploader::Wake;

/// The event the window listens to.
pub const STATUS_EVENT: &str = "transcribe_status";
/// How many folders' last results are kept for `transcribe_state`.
const KEPT: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    /// Waiting for the worker.
    Queued,
    /// Making the mixed file, if the recording has none.
    Preparing,
    Transcribing { percent: u8 },
    Done { upload: UploadNote },
    Failed { message: String },
    Cancelled,
}

impl Phase {
    fn is_final(&self) -> bool {
        matches!(self, Phase::Done { .. } | Phase::Failed { .. } | Phase::Cancelled)
    }
}

/// What happened to the transcript's trip to bruhaOS when the transcript was written.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum UploadNote {
    /// Handed to the upload worker.
    Queued,
    /// "Upload after recording" is off.
    UploadOff,
    /// bruhaOS never gave this recording an id (an older upload, or none): the transcript stays here.
    LocalOnly,
    /// The transcript is saved, but could not be handed to the upload worker.
    NotQueued(String),
}

impl UploadNote {
    /// The sentence the window shows under the transcript.
    pub fn text(&self) -> String {
        match self {
            UploadNote::Queued => "Uploading the transcript to bruhaOS".to_string(),
            UploadNote::UploadOff => format!("{MSG_TRANSCRIPT_LOCAL} (upload is off)"),
            UploadNote::LocalOnly => MSG_TRANSCRIPT_LOCAL.to_string(),
            UploadNote::NotQueued(why) => format!("{MSG_TRANSCRIPT_LOCAL}: {why}"),
        }
    }
}

/// One recording's progress, as the window gets it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TranscribeStatus {
    pub folder: PathBuf,
    #[serde(flatten)]
    pub phase: Phase,
}

/// What the transcriber needs from the app.
pub trait Env: Send + Sync {
    fn upload_enabled(&self) -> bool;
    /// The folder the app is recording into now, which is never transcribed.
    fn recording_folder(&self) -> Option<PathBuf>;
    fn queue_upload(&self, wake: Wake) -> Result<(), String>;
    fn emit(&self, status: &TranscribeStatus);
    fn log(&self) -> &Logger;
}

/// The files of the model a job runs with.
#[derive(Debug, Clone)]
pub struct ModelFiles {
    pub id: String,
    pub model: PathBuf,
    pub vad: PathBuf,
}

/// The model and the engine.
pub trait Backend: Send + Sync {
    /// The file model and the voice detector, or a sentence saying what to download.
    fn model_files(&self) -> Result<ModelFiles, String>;
    /// Stores the measured real-time factor for the Engines list.
    fn record_rtf(&self, id: &str, rtf: f32) -> Result<(), String>;
    fn run(
        &self,
        parts: &[PathBuf],
        speakers: Option<&Path>,
        files: &ModelFiles,
        progress: &dyn Fn(f32),
        cancel: &AtomicBool,
    ) -> Result<Transcript, TranscribeError>;
}

/// The real thing: the user's file model from the Engines list, run by whisper.cpp.
pub struct ModelsBackend(pub Arc<Models>);

impl ModelsBackend {
    fn installed(&self, id: &str) -> Result<Option<PathBuf>, String> {
        match self.0.installed_path(id) {
            Ok(path) => Ok(Some(path)),
            Err(ModelError::NotInstalled(_)) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
}

const NEEDS_MODEL: &str = "Download a transcription model first (Engines).";

impl Backend for ModelsBackend {
    fn model_files(&self) -> Result<ModelFiles, String> {
        let Some(vad) = self.installed(SILERO_ID)? else {
            return Err(NEEDS_MODEL.to_string());
        };
        let saved = self.0.default_id(Usage::Files).map_err(|e| e.to_string())?;
        for id in [saved.as_str(), DEFAULT_FILES_ID] {
            if let Some(model) = self.installed(id)? {
                return Ok(ModelFiles { id: id.to_string(), model, vad });
            }
        }
        Err(NEEDS_MODEL.to_string())
    }

    fn record_rtf(&self, id: &str, rtf: f32) -> Result<(), String> {
        self.0.record_rtf(id, rtf).map_err(|e| e.to_string())
    }

    fn run(
        &self,
        parts: &[PathBuf],
        speakers: Option<&Path>,
        files: &ModelFiles,
        progress: &dyn Fn(f32),
        cancel: &AtomicBool,
    ) -> Result<Transcript, TranscribeError> {
        let opts = TranscribeOpts::new(files.id.clone());
        ::transcribe::transcribe_file(parts, speakers, &files.model, &files.vad, &opts, progress, cancel)
    }
}

#[derive(Debug)]
enum JobError {
    Cancelled,
    Failed(String),
}

struct Running {
    folder: PathBuf,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    queue: VecDeque<PathBuf>,
    running: Option<Running>,
    /// The latest status of each folder, oldest first.
    last: Vec<TranscribeStatus>,
    stop: bool,
}

pub struct Transcriber {
    env: Arc<dyn Env>,
    backend: Arc<dyn Backend>,
    root: PathBuf,
    state: Mutex<State>,
    wake: Condvar,
}

impl Transcriber {
    pub fn new(env: Arc<dyn Env>, backend: Arc<dyn Backend>, root: PathBuf) -> Arc<Self> {
        Arc::new(Self { env, backend, root, state: Mutex::new(State::default()), wake: Condvar::new() })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records and announces a folder's new status.
    fn set(&self, folder: &Path, phase: Phase) {
        let status = TranscribeStatus { folder: folder.to_path_buf(), phase };
        {
            let mut state = self.state();
            state.last.retain(|s| s.folder != status.folder);
            state.last.push(status.clone());
            while state.last.len() > KEPT {
                match state.last.iter().position(|s| s.phase.is_final()) {
                    Some(oldest) => {
                        state.last.remove(oldest);
                    }
                    None => break,
                }
            }
        }
        self.env.emit(&status);
    }

    /// Queues `folder` for transcription. The folder must be a recording folder directly inside the
    /// recordings folder, and not the one being recorded into. A folder that is already waiting or
    /// running stays as it is. Returns the real path the job runs on.
    pub fn request(&self, folder: &Path) -> Result<PathBuf, String> {
        let dir = library::resolve_folder(&self.root, folder).map_err(|e| e.to_string())?;
        if self.is_live(&dir) {
            return Err(LibraryError::StillRecording.to_string());
        }
        {
            let mut state = self.state();
            let busy = state.running.as_ref().is_some_and(|r| r.folder == dir) || state.queue.contains(&dir);
            if busy {
                return Ok(dir);
            }
            state.queue.push_back(dir.clone());
        }
        self.set(&dir, Phase::Queued);
        self.wake.notify_one();
        Ok(dir)
    }

    fn is_live(&self, dir: &Path) -> bool {
        let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        self.env
            .recording_folder()
            .is_some_and(|live| std::fs::canonicalize(&live).unwrap_or(live) == real)
    }

    /// Stops `folder`'s transcription: a waiting job is removed, the running one stops at its next
    /// check. A folder that is neither is left alone.
    pub fn cancel(&self, folder: &Path) -> Result<(), String> {
        let dir = library::resolve_folder(&self.root, folder).map_err(|e| e.to_string())?;
        let removed = {
            let mut state = self.state();
            if let Some(running) = state.running.as_ref().filter(|r| r.folder == dir) {
                running.cancel.store(true, Ordering::Relaxed);
                false
            } else if let Some(at) = state.queue.iter().position(|q| *q == dir) {
                state.queue.remove(at);
                true
            } else {
                false
            }
        };
        if removed {
            self.set(&dir, Phase::Cancelled);
        }
        Ok(())
    }

    /// The latest status of every folder the window asked about this run, oldest first.
    pub fn statuses(&self) -> Vec<TranscribeStatus> {
        self.state().last.clone()
    }

    /// Stops the worker thread after the job it is on; that job is cancelled.
    pub fn shutdown(&self) {
        let mut state = self.state();
        state.stop = true;
        if let Some(running) = &state.running {
            running.cancel.store(true, Ordering::Relaxed);
        }
        drop(state);
        self.wake.notify_all();
    }

    /// Runs the next waiting job, if any, to its end. `false` when nothing was waiting.
    pub fn process_next(&self) -> bool {
        let Some((dir, cancel)) = self.take_next() else {
            return false;
        };
        self.finish(&dir, &cancel);
        true
    }

    fn take_next(&self) -> Option<(PathBuf, Arc<AtomicBool>)> {
        let mut state = self.state();
        let dir = state.queue.pop_front()?;
        let cancel = Arc::new(AtomicBool::new(false));
        state.running = Some(Running { folder: dir.clone(), cancel: cancel.clone() });
        Some((dir, cancel))
    }

    fn finish(&self, dir: &Path, cancel: &AtomicBool) {
        let outcome = catch_unwind(AssertUnwindSafe(|| self.execute(dir, cancel)))
            .unwrap_or_else(|_| Err(JobError::Failed("The transcription stopped unexpectedly.".into())));
        self.state().running = None;
        let phase = match outcome {
            Ok(upload) => Phase::Done { upload },
            Err(JobError::Cancelled) => Phase::Cancelled,
            Err(JobError::Failed(message)) => {
                self.env.log().error(&format!("transcribe_failed folder={} reason={message}", dir.display()));
                Phase::Failed { message }
            }
        };
        self.set(dir, phase);
    }

    fn execute(&self, dir: &Path, cancel: &AtomicBool) -> Result<UploadNote, JobError> {
        let log = self.env.log();
        self.set(dir, Phase::Preparing);
        let live = self.env.recording_folder();
        let parts = crate::library::mix(&self.root, dir, live.as_deref(), log).map_err(JobError::Failed)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(JobError::Cancelled);
        }

        let manifest_path =
            library::find_manifest(dir).ok_or_else(|| JobError::Failed("This folder has no recording in it.".into()))?;
        let base = library::base_of(&manifest_path);
        let files = self.backend.model_files().map_err(JobError::Failed)?;
        let speakers = Some(dir.join(sidecar::jsonl_file(&base))).filter(|p| p.is_file());

        self.set(dir, Phase::Transcribing { percent: 0 });
        let last_percent = Mutex::new(0u8);
        let progress = |fraction: f32| {
            let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
            let mut last = last_percent.lock().unwrap_or_else(|e| e.into_inner());
            if percent != *last {
                *last = percent;
                drop(last);
                self.set(dir, Phase::Transcribing { percent });
            }
        };
        let transcript = self
            .backend
            .run(&parts, speakers.as_deref(), &files, &progress, cancel)
            .map_err(|e| match e {
                TranscribeError::Cancelled => JobError::Cancelled,
                other => JobError::Failed(format!("The transcript could not be made: {other}")),
            })?;
        write_outputs(dir, &base, &transcript)
            .map_err(|e| JobError::Failed(format!("The transcript could not be saved: {e}")))?;
        if let Err(e) = self.backend.record_rtf(&files.id, transcript.rtf as f32) {
            log.warn(&format!("the speed of {} was not stored: {e}", files.id));
        }
        Ok(self.hand_to_uploader(dir, manifest_path, &base))
    }

    /// Queues the VTT for bruhaOS when upload is on and the recording has a server id; otherwise
    /// says why it stays on this computer.
    fn hand_to_uploader(&self, dir: &Path, manifest_path: PathBuf, base: &str) -> UploadNote {
        if !self.env.upload_enabled() {
            return UploadNote::UploadOff;
        }
        let Some(server_recording_id) = upload::read_server_id(dir, base) else {
            return UploadNote::LocalOnly;
        };
        let filename = naming::transcript_file(base, "vtt");
        match self.env.queue_upload(Wake::Transcript { manifest_path, server_recording_id, filename }) {
            Ok(()) => UploadNote::Queued,
            Err(e) => {
                self.env.log().error(&format!("transcript upload not queued: {e}"));
                UploadNote::NotQueued(e)
            }
        }
    }

    /// Runs jobs, one after another, until [`shutdown`](Self::shutdown).
    pub fn spawn(self: &Arc<Self>) -> JoinHandle<()> {
        let this = Arc::clone(self);
        std::thread::spawn(move || loop {
            {
                let mut state = this.state();
                while state.queue.is_empty() && !state.stop {
                    state = this.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                if state.stop {
                    return;
                }
            }
            this.process_next();
        })
    }
}

/// Queues a folder from the window. An error is a sentence to show.
#[tauri::command]
pub(crate) fn transcribe(transcriber: AppState<'_, Arc<Transcriber>>, folder: PathBuf) -> Result<(), String> {
    transcriber.request(&folder).map(|_| ())
}

#[tauri::command]
pub(crate) fn transcribe_cancel(transcriber: AppState<'_, Arc<Transcriber>>, folder: PathBuf) -> Result<(), String> {
    transcriber.cancel(&folder)
}

/// The latest status of every folder asked about this run, for a window that opens late.
#[tauri::command]
pub(crate) fn transcribe_state(transcriber: AppState<'_, Arc<Transcriber>>) -> Vec<TranscribeStatus> {
    transcriber.statuses()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use recorder_core::encoder::{EncoderOpts, PartRoller};
    use recorder_core::manifest::{
        self, ManifestStatus, RecordingManifest, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry,
    };
    use recorder_core::naming::TrackKind;
    use uuid::Uuid;

    use super::*;

    const BASE: &str = "2026-12-01 14.30 Weekly";

    struct Root(PathBuf);

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn root() -> Root {
        let dir = std::env::temp_dir().join(format!("rc-transcriber-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Root(dir)
    }

    /// A finished recording folder named `name` with one second of real Opus on each track.
    fn recording(root: &Root, name: &str) -> PathBuf {
        let dir = root.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let mut tracks = Vec::new();
        for kind in [TrackKind::Mic, TrackKind::Meeting] {
            let tone: Vec<f32> = (0..48_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
            let mut roller = PartRoller::new(&dir, BASE, kind, EncoderOpts::default());
            roller.write(&tone).unwrap();
            roller.finish().unwrap();
            tracks.push(TrackEntry { kind, part: 1, filename: naming::track_file(BASE, kind, 1), bytes: 1, duration_ms: 1000 });
        }
        let m = RecordingManifest {
            schema_version: SCHEMA_VERSION,
            client_recording_id: Uuid::new_v4(),
            title: "Weekly".into(),
            source: Source::Manual,
            meet_session: None,
            started_at: "2026-12-01T14:30:05+08:00".into(),
            ended_at: Some("2026-12-01T14:30:06+08:00".into()),
            duration_ms: 1000,
            pauses: vec![],
            tracks,
            mixed: vec![],
            mic_gaps: vec![],
            speaker_source: SpeakerSource::None,
            warnings: vec![],
            status: ManifestStatus::Complete,
        };
        manifest::write_atomic(&dir.join(naming::manifest_file(BASE)), &m).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    struct FakeEnv {
        upload: bool,
        live: Mutex<Option<PathBuf>>,
        wakes: Mutex<Vec<Wake>>,
        statuses: Mutex<Vec<TranscribeStatus>>,
        queue_fails: bool,
        log: Logger,
    }

    impl FakeEnv {
        fn new(upload: bool) -> Arc<Self> {
            Arc::new(Self {
                upload,
                live: Mutex::new(None),
                wakes: Mutex::new(Vec::new()),
                statuses: Mutex::new(Vec::new()),
                queue_fails: false,
                log: Logger::default(),
            })
        }

        fn phases(&self, folder: &Path) -> Vec<Phase> {
            self.statuses.lock().unwrap().iter().filter(|s| s.folder == folder).map(|s| s.phase.clone()).collect()
        }
    }

    impl Env for FakeEnv {
        fn upload_enabled(&self) -> bool {
            self.upload
        }
        fn recording_folder(&self) -> Option<PathBuf> {
            self.live.lock().unwrap().clone()
        }
        fn queue_upload(&self, wake: Wake) -> Result<(), String> {
            if self.queue_fails {
                return Err("the upload worker is gone".into());
            }
            self.wakes.lock().unwrap().push(wake);
            Ok(())
        }
        fn emit(&self, status: &TranscribeStatus) {
            self.statuses.lock().unwrap().push(status.clone());
        }
        fn log(&self) -> &Logger {
            &self.log
        }
    }

    enum Mode {
        Succeed,
        Fail,
        /// Waits until cancelled.
        Block,
        NoModel,
    }

    struct FakeBackend {
        mode: Mode,
        ran: AtomicUsize,
        rtf: Mutex<Vec<(String, f32)>>,
        seen_parts: Mutex<Vec<Vec<PathBuf>>>,
    }

    impl FakeBackend {
        fn new(mode: Mode) -> Arc<Self> {
            Arc::new(Self { mode, ran: AtomicUsize::new(0), rtf: Mutex::new(Vec::new()), seen_parts: Mutex::new(Vec::new()) })
        }
    }

    impl Backend for FakeBackend {
        fn model_files(&self) -> Result<ModelFiles, String> {
            match self.mode {
                Mode::NoModel => Err(NEEDS_MODEL.to_string()),
                _ => Ok(ModelFiles { id: "fake-model".into(), model: "m.bin".into(), vad: "v.bin".into() }),
            }
        }
        fn record_rtf(&self, id: &str, rtf: f32) -> Result<(), String> {
            self.rtf.lock().unwrap().push((id.to_string(), rtf));
            Ok(())
        }
        fn run(
            &self,
            parts: &[PathBuf],
            _speakers: Option<&Path>,
            files: &ModelFiles,
            progress: &dyn Fn(f32),
            cancel: &AtomicBool,
        ) -> Result<Transcript, TranscribeError> {
            self.ran.fetch_add(1, Ordering::SeqCst);
            self.seen_parts.lock().unwrap().push(parts.to_vec());
            progress(0.5);
            match self.mode {
                Mode::Fail => Err(TranscribeError::Whisper("the model refused".into())),
                Mode::Block => {
                    let deadline = Instant::now() + Duration::from_secs(20);
                    while !cancel.load(Ordering::Relaxed) {
                        assert!(Instant::now() < deadline, "never cancelled");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(TranscribeError::Cancelled)
                }
                _ => {
                    progress(1.0);
                    Ok(Transcript {
                        segments: vec![::transcribe::Segment {
                            start_ms: 0,
                            end_ms: 900,
                            text: "Kumusta na tayo".into(),
                            speaker: None,
                        }],
                        model_id: files.id.clone(),
                        language: "tl".into(),
                        created_at: "2026-12-04T09:00:00+08:00".into(),
                        rtf: 0.25,
                    })
                }
            }
        }
    }

    fn rig(root: &Root, upload: bool, mode: Mode) -> (Arc<Transcriber>, Arc<FakeEnv>, Arc<FakeBackend>) {
        let env = FakeEnv::new(upload);
        let backend = FakeBackend::new(mode);
        (Transcriber::new(env.clone(), backend.clone(), root.0.clone()), env, backend)
    }

    fn real(dir: &Path) -> PathBuf {
        std::fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn a_job_mixes_transcribes_writes_the_three_files_records_the_speed_and_hands_the_vtt_to_the_uploader() {
        let root = root();
        let dir = recording(&root, "weekly");
        let server_id = Uuid::new_v4();
        upload::save_server_id(&dir, BASE, server_id).unwrap();
        let (t, env, backend) = rig(&root, true, Mode::Succeed);

        t.request(&dir).unwrap();
        assert!(t.process_next());
        assert!(!t.process_next(), "nothing else waits");

        for ext in ["txt", "vtt", "json"] {
            assert!(dir.join(naming::transcript_file(BASE, ext)).is_file(), "{ext}");
        }
        let parts = backend.seen_parts.lock().unwrap()[0].clone();
        assert_eq!(parts, vec![dir.join(naming::mixed_file(BASE, 1))], "it transcribes the mixed file");
        assert_eq!(*backend.rtf.lock().unwrap(), vec![("fake-model".to_string(), 0.25)]);

        let phases = env.phases(&real(&dir));
        assert_eq!(phases.first(), Some(&Phase::Queued));
        assert!(phases.contains(&Phase::Preparing));
        assert!(phases.contains(&Phase::Transcribing { percent: 50 }));
        assert_eq!(phases.last(), Some(&Phase::Done { upload: UploadNote::Queued }));
        let wakes = env.wakes.lock().unwrap();
        assert_eq!(wakes.len(), 1);
        match &wakes[0] {
            Wake::Transcript { manifest_path, server_recording_id, filename } => {
                assert_eq!(manifest_path, &dir.join(naming::manifest_file(BASE)));
                assert_eq!(*server_recording_id, server_id);
                assert_eq!(filename, "2026-12-01 14.30 Weekly - transcript.vtt");
                assert!(dir.join(filename).is_file(), "the queued file exists");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_recording_with_no_server_id_keeps_its_transcript_here_and_says_so() {
        let root = root();
        let dir = recording(&root, "older");
        let (t, env, _) = rig(&root, true, Mode::Succeed);
        t.request(&dir).unwrap();
        t.process_next();
        assert!(dir.join(naming::transcript_file(BASE, "vtt")).is_file());
        assert!(env.wakes.lock().unwrap().is_empty());
        let last = t.statuses().pop().unwrap().phase;
        assert_eq!(last, Phase::Done { upload: UploadNote::LocalOnly });
        let Phase::Done { upload } = last else { unreachable!() };
        assert_eq!(upload.text(), "Transcript saved on this computer");
    }

    #[test]
    fn with_upload_off_a_transcript_is_never_queued_even_for_an_uploaded_recording() {
        let root = root();
        let dir = recording(&root, "weekly");
        upload::save_server_id(&dir, BASE, Uuid::new_v4()).unwrap();
        let (t, env, _) = rig(&root, false, Mode::Succeed);
        t.request(&dir).unwrap();
        t.process_next();
        assert!(env.wakes.lock().unwrap().is_empty());
        assert_eq!(t.statuses()[0].phase, Phase::Done { upload: UploadNote::UploadOff });
        assert!(dir.join(naming::transcript_file(BASE, "vtt")).is_file(), "still saved locally");
    }

    #[test]
    fn a_failed_hand_off_to_the_uploader_is_reported_and_the_transcript_stays() {
        let root = root();
        let dir = recording(&root, "weekly");
        upload::save_server_id(&dir, BASE, Uuid::new_v4()).unwrap();
        let env = Arc::new(FakeEnv {
            upload: true,
            live: Mutex::new(None),
            wakes: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
            queue_fails: true,
            log: Logger::default(),
        });
        let t = Transcriber::new(env, FakeBackend::new(Mode::Succeed), root.0.clone());
        t.request(&dir).unwrap();
        t.process_next();
        assert!(matches!(&t.statuses()[0].phase, Phase::Done { upload: UploadNote::NotQueued(why) } if why.contains("gone")));
    }

    #[test]
    fn a_folder_outside_the_recordings_folder_is_refused_and_nothing_is_written() {
        let root = root();
        let outside = self::root();
        let elsewhere = recording(&outside, "elsewhere");
        let (t, env, backend) = rig(&root, true, Mode::Succeed);
        let inside = recording(&root, "inside");
        for bad in [
            elsewhere.clone(),
            root.0.clone(),
            inside.join(".."),
            inside.join("nested"),
            inside.join(naming::manifest_file(BASE)),
            PathBuf::from("/"),
            root.0.join("missing"),
        ] {
            assert!(t.request(&bad).is_err(), "{bad:?}");
            assert!(t.cancel(&bad).is_err(), "{bad:?}");
        }
        assert!(!t.process_next());
        assert_eq!(backend.ran.load(Ordering::SeqCst), 0);
        assert!(env.statuses.lock().unwrap().is_empty());
        assert!(!elsewhere.join(naming::transcript_file(BASE, "vtt")).exists());
    }

    #[test]
    fn a_link_that_leads_out_of_the_recordings_folder_is_refused() {
        let root = root();
        let outside = self::root();
        let elsewhere = recording(&outside, "elsewhere");
        #[cfg(unix)]
        {
            let link = root.0.join("link");
            std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
            let (t, _, _) = rig(&root, true, Mode::Succeed);
            assert!(t.request(&link).is_err());
        }
        #[cfg(not(unix))]
        let _ = elsewhere;
    }

    #[test]
    fn the_folder_being_recorded_into_is_refused() {
        let root = root();
        let dir = recording(&root, "live");
        let (t, env, _) = rig(&root, true, Mode::Succeed);
        *env.live.lock().unwrap() = Some(dir.clone());
        let err = t.request(&dir).unwrap_err();
        assert!(err.contains("in progress"), "{err}");
        assert!(!t.process_next());
    }

    #[test]
    fn asking_twice_for_a_waiting_folder_queues_it_once() {
        let root = root();
        let dir = recording(&root, "weekly");
        let (t, _, backend) = rig(&root, false, Mode::Succeed);
        t.request(&dir).unwrap();
        t.request(&dir).unwrap();
        assert!(t.process_next());
        assert!(!t.process_next());
        assert_eq!(backend.ran.load(Ordering::SeqCst), 1);
        // A finished folder can be transcribed again.
        t.request(&dir).unwrap();
        assert!(t.process_next());
        assert_eq!(backend.ran.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_waiting_job_is_cancelled_without_ever_running() {
        let root = root();
        let (first, second) = (recording(&root, "first"), recording(&root, "second"));
        let (t, env, backend) = rig(&root, false, Mode::Succeed);
        t.request(&first).unwrap();
        t.request(&second).unwrap();
        t.cancel(&second).unwrap();
        assert!(t.process_next());
        assert!(!t.process_next());
        assert_eq!(backend.ran.load(Ordering::SeqCst), 1);
        assert_eq!(env.phases(&real(&second)), vec![Phase::Queued, Phase::Cancelled]);
        assert!(!second.join(naming::transcript_file(BASE, "vtt")).exists());
    }

    #[test]
    fn the_running_job_stops_when_cancelled_and_leaves_no_transcript_or_upload() {
        let root = root();
        let dir = recording(&root, "weekly");
        upload::save_server_id(&dir, BASE, Uuid::new_v4()).unwrap();
        let (t, env, backend) = rig(&root, true, Mode::Block);
        t.request(&dir).unwrap();
        let worker = t.spawn();
        let deadline = Instant::now() + Duration::from_secs(20);
        while backend.ran.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the job never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        t.cancel(&dir).unwrap();
        while !t.statuses().iter().any(|s| s.phase == Phase::Cancelled) {
            assert!(Instant::now() < deadline, "the job never stopped");
            std::thread::sleep(Duration::from_millis(5));
        }
        t.shutdown();
        worker.join().unwrap();
        for ext in ["txt", "vtt", "json"] {
            assert!(!dir.join(naming::transcript_file(BASE, ext)).exists(), "{ext}");
        }
        assert!(env.wakes.lock().unwrap().is_empty());
        assert!(backend.rtf.lock().unwrap().is_empty());
    }

    #[test]
    fn a_missing_model_says_what_to_download_and_runs_nothing() {
        let root = root();
        let dir = recording(&root, "weekly");
        let (t, _, backend) = rig(&root, true, Mode::NoModel);
        t.request(&dir).unwrap();
        t.process_next();
        assert_eq!(t.statuses()[0].phase, Phase::Failed { message: NEEDS_MODEL.to_string() });
        assert_eq!(backend.ran.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_engine_error_is_a_failed_status_with_no_files_and_the_next_job_still_runs() {
        let root = root();
        let (first, second) = (recording(&root, "first"), recording(&root, "second"));
        let (t, _, backend) = rig(&root, true, Mode::Fail);
        t.request(&first).unwrap();
        t.request(&second).unwrap();
        assert!(t.process_next());
        assert!(t.process_next(), "one failure does not stop the queue");
        assert_eq!(backend.ran.load(Ordering::SeqCst), 2);
        for status in t.statuses() {
            assert!(matches!(&status.phase, Phase::Failed { message } if message.contains("the model refused")), "{status:?}");
        }
        assert!(!first.join(naming::transcript_file(BASE, "vtt")).exists());
    }

    #[test]
    fn the_worker_thread_runs_requests_one_after_another_and_stops_on_shutdown() {
        let root = root();
        let (first, second) = (recording(&root, "first"), recording(&root, "second"));
        let (t, _, backend) = rig(&root, false, Mode::Succeed);
        let worker = t.spawn();
        t.request(&first).unwrap();
        t.request(&second).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while t.statuses().iter().filter(|s| s.phase.is_final()).count() < 2 {
            assert!(Instant::now() < deadline, "{:?}", t.statuses());
            std::thread::sleep(Duration::from_millis(10));
        }
        t.shutdown();
        worker.join().unwrap();
        assert_eq!(backend.ran.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn statuses_serialize_flat_for_the_window() {
        let status = TranscribeStatus {
            folder: PathBuf::from("/r/x"),
            phase: Phase::Done { upload: UploadNote::LocalOnly },
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({"folder": "/r/x", "phase": "done", "upload": {"state": "local_only"}})
        );
        let running = TranscribeStatus { folder: PathBuf::from("/r/x"), phase: Phase::Transcribing { percent: 42 } };
        assert_eq!(
            serde_json::to_value(&running).unwrap(),
            serde_json::json!({"folder": "/r/x", "phase": "transcribing", "percent": 42})
        );
    }
}
