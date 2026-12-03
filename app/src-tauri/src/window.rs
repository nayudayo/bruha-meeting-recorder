//! The main window's own commands: what the Record view needs to start, pause and stop a
//! recording, what the Transcript view reads, and the window itself (opened from the tray, closed
//! without quitting). They are thin: every one calls what the tray already calls on the engine, or
//! reads a file the transcriber wrote.
//!
//! Every command that takes a folder from the window checks it with
//! [`recorder_core::library::resolve_folder`], so a path from the window can never reach anywhere
//! but a recording folder directly inside the recordings folder.

use std::path::{Path, PathBuf};

use recorder_core::library;
use recorder_core::naming;
use recorder_core::state::Event;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindowBuilder, WindowEvent};

use crate::engine::{Alert, StateLabel, TrayStatus};
use crate::{SharedState, TraySlot, lock, open_settings, request_refresh};

pub const MAIN_WINDOW: &str = "main";

const NEEDS_SETUP: &str = "Finish setup before recording.";
const ALREADY_RECORDING: &str = "A recording is already running.";
const NO_TRANSCRIPT: &str = "No transcript yet.";

/// What the Record view and the sidebar show about the recording, polled about once a second.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordView {
    /// `setup_needed`, `idle`, `recording`, `paused` or `stopping`.
    pub state: &'static str,
    pub elapsed_ms: u64,
    pub title: String,
    pub mic_lost: bool,
    /// `desktop_denied`, `meeting_silent`, `save_incomplete` or `detector_broken`; the window
    /// words each one.
    pub alert: Option<&'static str>,
}

pub fn record_view(status: &TrayStatus) -> RecordView {
    RecordView {
        state: match status.state {
            StateLabel::SetupNeeded => "setup_needed",
            StateLabel::Idle => "idle",
            StateLabel::Recording => "recording",
            StateLabel::Paused => "paused",
            StateLabel::Stopping => "stopping",
        },
        elapsed_ms: status.elapsed_ms,
        title: status.title.clone(),
        mic_lost: status.mic_lost,
        alert: status.alert.map(|a| match a {
            Alert::DesktopDenied => "desktop_denied",
            Alert::MeetingSilent => "meeting_silent",
            Alert::SaveIncomplete => "save_incomplete",
            Alert::DetectorBroken => "detector_broken",
        }),
    }
}

/// The title the user typed: trimmed and cut to the length a folder name allows. A blank box means
/// "take the title from the open Meet call, else Meeting", as the tray's Start does.
pub fn start_title(typed: Option<&str>) -> Option<String> {
    let text = typed?.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(naming::MAX_TITLE_CHARS).collect())
}

/// Why a Start from the window is refused, if it is.
pub fn refuse_start(state: StateLabel) -> Option<&'static str> {
    match state {
        StateLabel::SetupNeeded => Some(NEEDS_SETUP),
        StateLabel::Idle => None,
        StateLabel::Recording | StateLabel::Paused | StateLabel::Stopping => Some(ALREADY_RECORDING),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// The window goes; the app stays in the tray.
    Close,
    /// A recording is running or being saved: the window only hides, and keeps what it shows.
    Hide,
}

/// Closing the window never quits the app. While a recording runs it hides instead of closing, so
/// the Record view (the live transcript, the clock) is still there when the window is opened again.
pub fn close_action(state: StateLabel) -> CloseAction {
    match state {
        StateLabel::Recording | StateLabel::Paused | StateLabel::Stopping => CloseAction::Hide,
        StateLabel::SetupNeeded | StateLabel::Idle => CloseAction::Close,
    }
}

/// Opens the main window, or brings it to the front. Its size and title come from
/// `tauri.conf.json` (the window is declared there with `create: false`).
pub fn open_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let Some(config) = app.config().app.windows.iter().find(|w| w.label == MAIN_WINDOW).cloned() else {
        eprintln!("the main window is not declared in tauri.conf.json");
        return;
    };
    match WebviewWindowBuilder::from_config(app, &config).and_then(|builder| builder.build()) {
        Ok(window) => {
            let shared = app.try_state::<SharedState>().map(|s| s.inner().clone());
            let handle = window.clone();
            window.on_window_event(move |event| {
                let WindowEvent::CloseRequested { api, .. } = event else {
                    return;
                };
                let state = shared.as_ref().map(|s| lock(s).engine.status().state);
                if state.map(close_action) == Some(CloseAction::Hide) {
                    api.prevent_close();
                    let _ = handle.hide();
                }
            });
        }
        Err(e) => eprintln!("could not open the main window: {e}"),
    }
}

/// Lets the window's `<audio>` read recordings from the recordings folder, and nowhere else.
pub fn allow_recordings(app: &AppHandle, recordings_dir: &Path) {
    if let Err(e) = app.asset_protocol_scope().allow_directory(recordings_dir, true) {
        eprintln!("recordings not readable by the window: {e}");
    }
}

#[tauri::command]
pub(crate) fn record_status(shared: State<'_, SharedState>) -> RecordView {
    record_view(&lock(&shared).engine.status())
}

/// Starts a recording from the window. A typed title names it; a blank box falls back to what the
/// tray's Start does.
#[tauri::command]
pub(crate) fn record_start(
    app: AppHandle,
    shared: State<'_, SharedState>,
    tray: State<'_, TraySlot>,
    title: Option<String>,
) -> Result<RecordView, String> {
    let view = {
        let mut guard = lock(&shared);
        if let Some(why) = refuse_start(guard.engine.status().state) {
            return Err(why.to_string());
        }
        match start_title(title.as_deref()) {
            Some(title) => guard.engine.handle(Event::ManualStart { title }),
            None => guard.engine.manual_start(),
        };
        record_view(&guard.engine.status())
    };
    request_refresh(&app, &shared, &tray);
    Ok(view)
}

fn send(app: &AppHandle, shared: &SharedState, tray: &TraySlot, event: Event) -> RecordView {
    let view = {
        let mut guard = lock(shared);
        guard.engine.handle(event);
        record_view(&guard.engine.status())
    };
    request_refresh(app, shared, tray);
    view
}

#[tauri::command]
pub(crate) fn record_pause(app: AppHandle, shared: State<'_, SharedState>, tray: State<'_, TraySlot>) -> RecordView {
    send(&app, &shared, &tray, Event::Pause)
}

#[tauri::command]
pub(crate) fn record_resume(app: AppHandle, shared: State<'_, SharedState>, tray: State<'_, TraySlot>) -> RecordView {
    send(&app, &shared, &tray, Event::Resume)
}

#[tauri::command]
pub(crate) fn record_stop(app: AppHandle, shared: State<'_, SharedState>, tray: State<'_, TraySlot>) -> RecordView {
    send(&app, &shared, &tray, Event::Stop)
}

/// The Settings window, from the main window's sidebar.
/// `async` on purpose: this builds a window, which a sync command (run on the main thread) can
/// deadlock on Windows.
#[tauri::command]
pub(crate) async fn window_open_settings(app: AppHandle) {
    open_settings(&app);
}

#[derive(Debug, Deserialize)]
struct StoredSegment {
    start_ms: u64,
    end_ms: u64,
    text: String,
    speaker: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StoredTranscript {
    model_id: String,
    language: String,
    created_at: String,
    rtf: f64,
    segments: Vec<StoredSegment>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct SegmentView {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub speaker: Option<String>,
}

/// What the Transcript view shows: the segments the transcriber wrote and where they came from.
#[derive(Debug, PartialEq, Serialize)]
pub struct TranscriptView {
    pub model_id: String,
    pub language: String,
    pub created_at: String,
    pub rtf: f64,
    pub segments: Vec<SegmentView>,
}

fn recording_base(dir: &Path) -> Result<String, String> {
    let manifest = library::find_manifest(dir).ok_or_else(|| "This folder has no recording in it.".to_string())?;
    Ok(library::base_of(&manifest))
}

/// The transcript of the recording in `folder`: its `<base> - transcript.json`.
pub fn read_transcript(root: &Path, folder: &Path) -> Result<TranscriptView, String> {
    let dir = library::resolve_folder(root, folder).map_err(|e| e.to_string())?;
    let file = dir.join(naming::transcript_file(&recording_base(&dir)?, "json"));
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NO_TRANSCRIPT.to_string()),
        Err(e) => return Err(format!("The transcript could not be read: {e}")),
    };
    let stored: StoredTranscript =
        serde_json::from_slice(&bytes).map_err(|e| format!("The transcript file is damaged: {e}"))?;
    Ok(TranscriptView {
        model_id: stored.model_id,
        language: stored.language,
        created_at: stored.created_at,
        rtf: stored.rtf,
        segments: stored
            .segments
            .into_iter()
            .filter(|s| !s.text.trim().is_empty())
            .map(|s| SegmentView { start_ms: s.start_ms, end_ms: s.end_ms, text: s.text, speaker: s.speaker })
            .collect(),
    })
}

/// The `.txt` transcript of the recording in `folder`, when it exists.
pub fn transcript_text_path(root: &Path, folder: &Path) -> Result<PathBuf, String> {
    let dir = library::resolve_folder(root, folder).map_err(|e| e.to_string())?;
    let file = dir.join(naming::transcript_file(&recording_base(&dir)?, "txt"));
    if file.is_file() { Ok(file) } else { Err(NO_TRANSCRIPT.to_string()) }
}

/// Opens a file with the operating system's default program.
fn open_file(path: &Path) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("The file could not be opened: {e}"))
}

#[tauri::command]
pub(crate) fn transcript_get(shared: State<'_, SharedState>, folder: PathBuf) -> Result<TranscriptView, String> {
    let root = lock(&shared).recordings_dir.clone();
    read_transcript(&root, &folder)
}

#[tauri::command]
pub(crate) fn transcript_open(shared: State<'_, SharedState>, folder: PathBuf) -> Result<(), String> {
    let root = lock(&shared).recordings_dir.clone();
    open_file(&transcript_text_path(&root, &folder)?)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::engine::{SpeakerNames, UploadPhase, UploadProgress};

    fn status(state: StateLabel) -> TrayStatus {
        TrayStatus {
            state,
            elapsed_ms: 61_000,
            title: "Weekly sync".into(),
            upload: Some(UploadProgress { title: "x".into(), phase: UploadPhase::WaitingForKey }),
            warning: None,
            alert: None,
            speaker_names: SpeakerNames::NotApplicable,
            auto_start: false,
            mic_lost: false,
        }
    }

    struct Root(PathBuf);

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn root() -> Root {
        let dir = std::env::temp_dir().join(format!("rc-window-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Root(dir)
    }

    /// A recording folder with a manifest file (its content is not read here) and, when given, a
    /// transcript JSON.
    fn recording(root: &Root, transcript: Option<&str>) -> PathBuf {
        let dir = root.0.join("2026-12-01 14.30 Older");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("2026-12-01 14.30 Older - recording.json"), b"{}").unwrap();
        if let Some(json) = transcript {
            std::fs::write(dir.join("2026-12-01 14.30 Older - transcript.json"), json).unwrap();
            std::fs::write(dir.join("2026-12-01 14.30 Older - transcript.txt"), "[00:00:01] hi\n").unwrap();
        }
        dir
    }

    const TRANSCRIPT: &str = r#"{
      "model_id": "large-v3-turbo-q8_0", "language": "tl", "created_at": "2026-12-04T10:00:00+08:00", "rtf": 0.31,
      "segments": [
        {"start_ms": 1000, "end_ms": 4000, "text": "Kumusta, let's start.", "speaker": "Ana"},
        {"start_ms": 4000, "end_ms": 5000, "text": "   ", "speaker": null},
        {"start_ms": 5000, "end_ms": 9000, "text": "Sige, okay.", "speaker": null}
      ]
    }"#;

    #[test]
    fn the_record_view_names_each_state_and_each_alert() {
        let states = [
            (StateLabel::SetupNeeded, "setup_needed"),
            (StateLabel::Idle, "idle"),
            (StateLabel::Recording, "recording"),
            (StateLabel::Paused, "paused"),
            (StateLabel::Stopping, "stopping"),
        ];
        for (state, name) in states {
            let view = record_view(&status(state));
            assert_eq!(view.state, name);
            assert_eq!((view.elapsed_ms, view.title.as_str(), view.mic_lost, view.alert), (61_000, "Weekly sync", false, None));
        }
        let alerts = [
            (Alert::DesktopDenied, "desktop_denied"),
            (Alert::MeetingSilent, "meeting_silent"),
            (Alert::SaveIncomplete, "save_incomplete"),
            (Alert::DetectorBroken, "detector_broken"),
        ];
        for (alert, name) in alerts {
            let view = record_view(&TrayStatus { alert: Some(alert), mic_lost: true, ..status(StateLabel::Recording) });
            assert_eq!((view.alert, view.mic_lost), (Some(name), true));
        }
    }

    #[test]
    fn a_typed_title_is_trimmed_and_cut_and_a_blank_one_means_no_title() {
        assert_eq!(start_title(None), None);
        assert_eq!(start_title(Some("")), None);
        assert_eq!(start_title(Some("   \t")), None);
        assert_eq!(start_title(Some("  Weekly sync ")).as_deref(), Some("Weekly sync"));
        let long = "ñ".repeat(naming::MAX_TITLE_CHARS + 20);
        assert_eq!(start_title(Some(&long)).unwrap().chars().count(), naming::MAX_TITLE_CHARS);
    }

    #[test]
    fn start_is_refused_before_setup_and_while_a_recording_runs() {
        assert_eq!(refuse_start(StateLabel::Idle), None);
        assert_eq!(refuse_start(StateLabel::SetupNeeded), Some("Finish setup before recording."));
        for busy in [StateLabel::Recording, StateLabel::Paused, StateLabel::Stopping] {
            assert_eq!(refuse_start(busy), Some("A recording is already running."));
        }
    }

    #[test]
    fn closing_the_window_hides_it_only_while_a_recording_is_running() {
        for idle in [StateLabel::Idle, StateLabel::SetupNeeded] {
            assert_eq!(close_action(idle), CloseAction::Close);
        }
        for busy in [StateLabel::Recording, StateLabel::Paused, StateLabel::Stopping] {
            assert_eq!(close_action(busy), CloseAction::Hide);
        }
    }

    #[test]
    fn the_transcript_comes_from_the_json_beside_the_recording_without_its_empty_segments() {
        let root = root();
        let dir = recording(&root, Some(TRANSCRIPT));
        let view = read_transcript(&root.0, &dir).unwrap();
        assert_eq!((view.model_id.as_str(), view.language.as_str(), view.rtf), ("large-v3-turbo-q8_0", "tl", 0.31));
        assert_eq!(view.segments.len(), 2);
        assert_eq!(view.segments[0].speaker.as_deref(), Some("Ana"));
        assert_eq!(view.segments[1].text, "Sige, okay.");
        assert_eq!(view.segments[1].speaker, None);
    }

    #[test]
    fn a_missing_a_damaged_and_a_foreign_transcript_each_give_a_sentence() {
        let root = root();
        let dir = recording(&root, None);
        assert_eq!(read_transcript(&root.0, &dir).unwrap_err(), "No transcript yet.");
        assert_eq!(transcript_text_path(&root.0, &dir).unwrap_err(), "No transcript yet.");

        let outside = self::root();
        let foreign = recording(&outside, Some(TRANSCRIPT));
        assert!(read_transcript(&root.0, &foreign).is_err(), "a folder outside the library is refused");

        std::fs::write(dir.join("2026-12-01 14.30 Older - transcript.json"), "{ nope").unwrap();
        let err = read_transcript(&root.0, &dir).unwrap_err();
        assert!(err.starts_with("The transcript file is damaged"), "{err}");

        let empty = root.0.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(read_transcript(&root.0, &empty).unwrap_err(), "This folder has no recording in it.");
    }

    #[test]
    fn only_a_recording_folder_inside_the_library_gives_a_transcript_path() {
        let root = root();
        let dir = recording(&root, Some(TRANSCRIPT));
        let path = transcript_text_path(&root.0, &dir).unwrap();
        assert_eq!(path, dir.join("2026-12-01 14.30 Older - transcript.txt"));
        for bad in [root.0.clone(), dir.join(".."), PathBuf::from("/"), dir.join("nope")] {
            assert!(transcript_text_path(&root.0, &bad).is_err(), "{bad:?}");
            assert!(read_transcript(&root.0, &bad).is_err(), "{bad:?}");
        }
    }

    fn json(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn the_asset_protocol_is_on_and_its_static_scope_is_empty() {
        let conf = json(include_str!("../tauri.conf.json"));
        let asset = &conf["app"]["security"]["assetProtocol"];
        assert_eq!(asset["enable"], true);
        // Nothing is readable through `asset:` until the app allows the recordings folder at start-up.
        assert_eq!(asset["scope"], serde_json::json!([]));
        let csp = conf["app"]["security"]["csp"].as_str().unwrap();
        assert!(csp.contains("media-src 'self' asset: http://asset.localhost"), "{csp}");
        assert!(!csp.contains("img-src 'self' data: asset:"), "the asset scheme is for audio only: {csp}");
    }

    #[test]
    fn the_main_window_is_declared_but_not_created_at_launch_and_has_its_own_capability() {
        let conf = json(include_str!("../tauri.conf.json"));
        let windows = conf["app"]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        let main = &windows[0];
        assert_eq!((main["label"].as_str(), main["url"].as_str(), main["create"].as_bool()), (Some("main"), Some("main.html"), Some(false)));
        assert_eq!((main["width"].as_u64(), main["height"].as_u64()), (Some(1100), Some(720)));
        assert!(main["minWidth"].as_u64().unwrap() <= 800 && main["minHeight"].as_u64().unwrap() <= 600);

        let cap = json(include_str!("../capabilities/main.json"));
        assert_eq!(cap["windows"], serde_json::json!(["main"]));
        assert_eq!(cap["permissions"], serde_json::json!(["core:default"]));
        let default = json(include_str!("../capabilities/default.json"));
        assert!(!default["windows"].as_array().unwrap().iter().any(|w| w == "main"));
    }
}
