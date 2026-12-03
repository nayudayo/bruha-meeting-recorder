//! The tray / menu-bar menu. `menu_entries` is a pure function from the engine's status to the
//! menu the Output Artifact draws; the Tauri part below only turns those entries into a native
//! menu and swaps the icon. Every action is in the menu: the Linux tray sends no click events.

use tauri::image::Image;
use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Wry};

use crate::engine::{
    Alert, SpeakerNames, StateLabel, TrayStatus, UploadFailure, UploadPhase, UploadProgress,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(target_os = "windows") {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    FinishSetup,
    StartRecording,
    Pause,
    Resume,
    StopAndSave,
    ToggleAutoStart,
    OpenApp,
    OpenRecordings,
    OpenSettings,
    OpenLogs,
    RetryUpload,
    Quit,
}

impl MenuAction {
    const ALL: [MenuAction; 12] = [
        MenuAction::FinishSetup,
        MenuAction::StartRecording,
        MenuAction::Pause,
        MenuAction::Resume,
        MenuAction::StopAndSave,
        MenuAction::ToggleAutoStart,
        MenuAction::OpenApp,
        MenuAction::OpenRecordings,
        MenuAction::OpenSettings,
        MenuAction::OpenLogs,
        MenuAction::RetryUpload,
        MenuAction::Quit,
    ];

    pub fn id(self) -> &'static str {
        match self {
            MenuAction::FinishSetup => "finish-setup",
            MenuAction::StartRecording => "start",
            MenuAction::Pause => "pause",
            MenuAction::Resume => "resume",
            MenuAction::StopAndSave => "stop",
            MenuAction::ToggleAutoStart => "toggle-auto-start",
            MenuAction::OpenApp => "open-app",
            MenuAction::OpenRecordings => "open-recordings",
            MenuAction::OpenSettings => "open-settings",
            MenuAction::OpenLogs => "open-logs",
            MenuAction::RetryUpload => "retry-upload",
            MenuAction::Quit => "quit",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A disabled line: the title, the reason, the speaker-names note.
    Label(String),
    Item { action: MenuAction, text: String, enabled: bool },
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Idle,
    Recording,
    Paused,
    Uploading,
    Warning,
}

pub fn format_elapsed(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn mb(bytes: u64) -> u64 {
    bytes / 1_000_000
}

fn label(text: impl Into<String>) -> Entry {
    Entry::Label(text.into())
}

fn item(action: MenuAction, text: &str) -> Entry {
    Entry::Item { action, text: text.to_string(), enabled: true }
}

/// The item that opens the app window, in every menu except the first-run and saving ones.
const OPEN_APP_TEXT: &str = "Open Bruha Recorder";

/// The items every idle menu ends with, minus the one a reason line already offers as its action.
fn footer(skip: Option<MenuAction>) -> Vec<Entry> {
    [
        (MenuAction::StartRecording, "Start recording"),
        (MenuAction::OpenApp, OPEN_APP_TEXT),
        (MenuAction::OpenRecordings, "Open recordings folder"),
        (MenuAction::OpenSettings, "Settings…"),
        (MenuAction::Quit, "Quit"),
    ]
    .into_iter()
    .filter(|(a, _)| Some(*a) != skip)
    .map(|(a, t)| item(a, t))
    .collect()
}

/// Title, reason, one action, a separator, then the normal items without that action.
fn problem(title: String, reason: &str, action: Option<(MenuAction, &str)>) -> Vec<Entry> {
    let mut entries = vec![label(title), label(reason)];
    if let Some((a, text)) = action {
        entries.push(item(a, text));
    }
    entries.push(Entry::Separator);
    entries.extend(footer(action.map(|(a, _)| a)));
    entries
}

fn desktop_reason(os: Os) -> &'static str {
    match os {
        Os::Mac => "Allow Desktop access in System Settings › Privacy & Security › Files and Folders",
        Os::Windows => "Allow Desktop access in Windows Settings › Privacy",
        Os::Linux => "Check that you can write to your Desktop folder.",
    }
}

fn silent_reason(os: Os) -> &'static str {
    match os {
        Os::Mac => "Allow System Audio Recording in System Settings.",
        Os::Windows => "Allow audio access in Windows Settings › Privacy.",
        Os::Linux => "Check that sound is playing and that recording is allowed.",
    }
}

fn upload_entries(upload: &UploadProgress) -> Vec<Entry> {
    let t = &upload.title;
    match &upload.phase {
        UploadPhase::Uploading { file, of, done_bytes, total_bytes } => {
            let mut v = vec![label(format!(
                "Uploading {file} of {of} — {t} ({} MB of {} MB)",
                mb(*done_bytes),
                mb(*total_bytes)
            ))];
            v.push(Entry::Separator);
            v.extend(footer(None));
            v
        }
        UploadPhase::WaitingForAddress => problem(
            format!("Upload waiting — {t}"),
            "Set the bruhaOS address in Settings",
            Some((MenuAction::OpenSettings, "Settings…")),
        ),
        UploadPhase::WaitingForKey => problem(
            format!("Upload waiting — {t}"),
            "Add a recorder key in Settings",
            Some((MenuAction::OpenSettings, "Settings…")),
        ),
        UploadPhase::KeyUnreadable => problem(
            format!("⚠ Upload waiting — {t}"),
            "Couldn't read the recorder key — open Settings",
            Some((MenuAction::OpenSettings, "Settings…")),
        ),
        UploadPhase::QueueNotSaved => problem(
            format!("⚠ Upload list not saved — {t}"),
            "Couldn't write the upload list — check free disk space",
            Some((MenuAction::OpenLogs, "Open logs folder")),
        ),
        UploadPhase::Failed(why) => {
            let title = format!("⚠ Upload failed — {t}");
            match why {
                UploadFailure::Offline { retry_at } => problem(
                    title,
                    &format!("No connection. Retrying at {retry_at}."),
                    Some((MenuAction::RetryUpload, "Retry upload")),
                ),
                UploadFailure::KeyRejected => problem(
                    title,
                    "Key not accepted — replace it in Settings",
                    Some((MenuAction::OpenSettings, "Settings…")),
                ),
                UploadFailure::DailyLimit => problem(
                    title,
                    "Daily upload limit reached — use Retry upload tomorrow",
                    Some((MenuAction::RetryUpload, "Retry upload")),
                ),
                UploadFailure::FileMissing => problem(
                    title,
                    "A file was moved or deleted",
                    Some((MenuAction::OpenRecordings, "Open recordings folder")),
                ),
                UploadFailure::Other(reason) => {
                    problem(title, reason, Some((MenuAction::RetryUpload, "Retry upload")))
                }
            }
        }
        UploadPhase::Dropped => problem(
            format!("Not uploaded — {t}"),
            "Deleted on bruhaOS — not uploaded again",
            Some((MenuAction::OpenRecordings, "Open recordings folder")),
        ),
    }
}

fn idle_entries(status: &TrayStatus, os: Os) -> Vec<Entry> {
    match status.alert {
        Some(Alert::DesktopDenied) => {
            return problem("⚠ Can't save to the Desktop".into(), desktop_reason(os), Some((MenuAction::OpenLogs, "Open logs folder")));
        }
        Some(Alert::SaveIncomplete) => {
            return problem(
                "⚠ Recording not finished saving".into(),
                "It will finish the next time Bruha Recorder starts.",
                Some((MenuAction::OpenRecordings, "Open recordings folder")),
            );
        }
        Some(Alert::MeetingSilent) => {
            return problem("⚠ Meeting audio is silent".into(), silent_reason(os), Some((MenuAction::OpenLogs, "Open logs folder")));
        }
        _ => {}
    }
    if let Some(upload) = &status.upload {
        return upload_entries(upload);
    }
    if status.alert == Some(Alert::DetectorBroken) {
        return problem("⚠ Meet detection not working".into(), "Use Start recording.", None);
    }
    let auto = if status.auto_start { "Meet auto-start: On ✓" } else { "Meet auto-start: Off" };
    vec![
        label("Bruha Recorder — ready"),
        Entry::Separator,
        item(MenuAction::StartRecording, "Start recording"),
        item(MenuAction::ToggleAutoStart, auto),
        Entry::Separator,
        item(MenuAction::OpenApp, OPEN_APP_TEXT),
        item(MenuAction::OpenRecordings, "Open recordings folder"),
        item(MenuAction::OpenSettings, "Settings…"),
        item(MenuAction::Quit, "Quit"),
    ]
}

/// Shown under the title of a recording while its mic is down. The meeting track keeps going.
const MIC_LOST_LINE: &str = "⚠ Mic disconnected, still recording";

fn recording_footer(quit_text: &str) -> Vec<Entry> {
    vec![
        Entry::Separator,
        item(MenuAction::OpenApp, OPEN_APP_TEXT),
        item(MenuAction::OpenRecordings, "Open recordings folder"),
        item(MenuAction::OpenSettings, "Settings…"),
        item(MenuAction::Quit, quit_text),
    ]
}

/// The whole menu for `status`. The first entry is always the disabled title line.
pub fn menu_entries(status: &TrayStatus, os: Os) -> Vec<Entry> {
    match status.state {
        StateLabel::SetupNeeded => vec![
            label("Bruha Recorder — finish setup"),
            Entry::Separator,
            item(MenuAction::FinishSetup, "Finish setup…"),
            Entry::Item { action: MenuAction::StartRecording, text: "Start recording".into(), enabled: false },
            Entry::Separator,
            item(MenuAction::Quit, "Quit"),
        ],
        StateLabel::Idle => idle_entries(status, os),
        StateLabel::Recording => {
            let mut v = vec![label(format!("● Recording {} — {}", format_elapsed(status.elapsed_ms), status.title))];
            if status.mic_lost {
                v.push(label(MIC_LOST_LINE));
            }
            match status.speaker_names {
                SpeakerNames::FromCaptions => v.push(label("Speaker names: from captions ✓")),
                SpeakerNames::TurnOnCaptions => v.push(label("Speaker names: turn on captions in Meet")),
                SpeakerNames::NotApplicable => {}
            }
            v.push(Entry::Separator);
            v.push(item(MenuAction::Pause, "Pause"));
            v.push(item(MenuAction::StopAndSave, "Stop and save"));
            v.extend(recording_footer("Quit (stops and saves)"));
            v
        }
        StateLabel::Paused => {
            let mut v = vec![label(format!("❚❚ Paused {} — {}", format_elapsed(status.elapsed_ms), status.title))];
            if status.mic_lost {
                v.push(label(MIC_LOST_LINE));
            }
            v.extend([
                Entry::Separator,
                item(MenuAction::Resume, "Resume"),
                item(MenuAction::StopAndSave, "Stop and save"),
            ]);
            v.extend(recording_footer("Quit (stops and saves)"));
            v
        }
        StateLabel::Stopping => vec![
            label(format!("Saving — {}", status.title)),
            Entry::Separator,
            item(MenuAction::Quit, "Quit"),
        ],
    }
}

pub fn icon_kind(status: &TrayStatus) -> IconKind {
    match status.state {
        StateLabel::Recording => IconKind::Recording,
        StateLabel::Paused => IconKind::Paused,
        StateLabel::SetupNeeded => IconKind::Idle,
        StateLabel::Stopping => IconKind::Uploading,
        StateLabel::Idle => {
            let uploading = status.upload.as_ref().is_some_and(|u| matches!(u.phase, UploadPhase::Uploading { .. }));
            let problem = status.upload.is_some() && !uploading;
            if matches!(
                status.alert,
                Some(Alert::DesktopDenied | Alert::MeetingSilent | Alert::SaveIncomplete)
            ) || problem
            {
                IconKind::Warning
            } else if uploading {
                IconKind::Uploading
            } else if status.alert == Some(Alert::DetectorBroken) {
                IconKind::Warning
            } else {
                IconKind::Idle
            }
        }
    }
}

/// macOS draws a monochrome template glyph; Windows and Linux get a dark tile with a white glyph,
/// which reads on both light and dark trays. Only the recording icon carries colour (red).
fn icon_image(kind: IconKind) -> Image<'static> {
    let mac = cfg!(target_os = "macos");
    let bytes: &[u8] = match (kind, mac) {
        (IconKind::Idle, true) => include_bytes!("../icons/tray-idle-template.png"),
        (IconKind::Recording, true) => include_bytes!("../icons/tray-recording-template.png"),
        (IconKind::Paused, true) => include_bytes!("../icons/tray-paused-template.png"),
        (IconKind::Uploading, true) => include_bytes!("../icons/tray-uploading-template.png"),
        (IconKind::Warning, true) => include_bytes!("../icons/tray-warning-template.png"),
        (IconKind::Idle, false) => include_bytes!("../icons/tray-idle-tile.png"),
        (IconKind::Recording, false) => include_bytes!("../icons/tray-recording-tile.png"),
        (IconKind::Paused, false) => include_bytes!("../icons/tray-paused-tile.png"),
        (IconKind::Uploading, false) => include_bytes!("../icons/tray-uploading-tile.png"),
        (IconKind::Warning, false) => include_bytes!("../icons/tray-warning-tile.png"),
    };
    Image::from_bytes(bytes).expect("tray icons are valid PNG files").to_owned()
}

type NativeMenu = (Menu<Wry>, Option<MenuItem<Wry>>);

fn native_menu(app: &AppHandle, entries: &[Entry]) -> tauri::Result<NativeMenu> {
    let mut built: Vec<Box<dyn IsMenuItem<Wry>>> = Vec::new();
    let mut title: Option<MenuItem<Wry>> = None;
    for (i, entry) in entries.iter().enumerate() {
        match entry {
            Entry::Label(text) => {
                let it = MenuItem::with_id(app, format!("label-{i}"), text, false, None::<&str>)?;
                if i == 0 {
                    title = Some(it.clone());
                }
                built.push(Box::new(it));
            }
            Entry::Item { action, text, enabled } => {
                built.push(Box::new(MenuItem::with_id(app, action.id(), text, *enabled, None::<&str>)?));
            }
            Entry::Separator => built.push(Box::new(PredefinedMenuItem::separator(app)?)),
        }
    }
    let refs: Vec<&dyn IsMenuItem<Wry>> = built.iter().map(|b| b.as_ref()).collect();
    Ok((Menu::with_items(app, &refs)?, title))
}

/// Owns the native tray icon and keeps it in step with the engine's status.
pub struct TrayController {
    tray: TrayIcon<Wry>,
    title: Option<MenuItem<Wry>>,
    last: Vec<Entry>,
    last_icon: IconKind,
}

impl TrayController {
    pub fn new(app: &AppHandle, status: &TrayStatus, os: Os) -> tauri::Result<Self> {
        let entries = menu_entries(status, os);
        let kind = icon_kind(status);
        let (menu, title) = native_menu(app, &entries)?;
        let builder = TrayIconBuilder::with_id("recorder");
        let builder = if kind == IconKind::Recording {
            builder.icon(icon_image(kind))
        } else {
            builder.icon_templated(icon_image(kind))
        };
        let tray = builder
            .tooltip("Bruha Recorder")
            .menu(&menu)
            .show_menu_on_left_click(true)
            .build(app)?;
        Ok(Self { tray, title, last: entries, last_icon: kind })
    }

    /// Updates the icon and menu. When only the title line changed (the elapsed clock), the one
    /// item's text is rewritten so an open menu does not close.
    pub fn refresh(&mut self, app: &AppHandle, status: &TrayStatus, os: Os) -> tauri::Result<()> {
        let entries = menu_entries(status, os);
        let kind = icon_kind(status);
        if kind != self.last_icon {
            // The red recording icon keeps its colour; the others are macOS template glyphs.
            if kind == IconKind::Recording {
                self.tray.set_icon(Some(icon_image(kind)))?;
            } else {
                self.tray.set_icon_templated(Some(icon_image(kind)))?;
            }
            self.last_icon = kind;
        }
        if entries == self.last {
            return Ok(());
        }
        let title_only = entries.len() == self.last.len() && entries[1..] == self.last[1..];
        match (&entries[0], &self.title) {
            (Entry::Label(text), Some(item)) if title_only => item.set_text(text)?,
            _ => {
                let (menu, title) = native_menu(app, &entries)?;
                self.tray.set_menu(Some(menu))?;
                self.title = title;
            }
        }
        self.last = entries;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: StateLabel) -> TrayStatus {
        TrayStatus {
            state,
            elapsed_ms: 724_000,
            title: "Weekly sync".into(),
            upload: None,
            warning: None,
            alert: None,
            speaker_names: SpeakerNames::NotApplicable,
            auto_start: false,
            mic_lost: false,
        }
    }

    fn texts(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Label(t) => t.clone(),
                Entry::Item { text, enabled, .. } => if *enabled { text.clone() } else { format!("({text})") },
                Entry::Separator => "---".into(),
            })
            .collect()
    }

    fn with_upload(phase: UploadPhase) -> TrayStatus {
        TrayStatus { upload: Some(UploadProgress { title: "Weekly sync".into(), phase }), ..status(StateLabel::Idle) }
    }

    fn with_alert(alert: Alert) -> TrayStatus {
        TrayStatus { alert: Some(alert), ..status(StateLabel::Idle) }
    }

    #[test]
    fn idle_menu_matches_the_artifact_in_both_auto_start_states() {
        let off = texts(&menu_entries(&status(StateLabel::Idle), Os::Mac));
        assert_eq!(
            off,
            vec![
                "Bruha Recorder — ready", "---", "Start recording", "Meet auto-start: Off", "---",
                "Open Bruha Recorder", "Open recordings folder", "Settings…", "Quit"
            ]
        );
        let on = TrayStatus { auto_start: true, ..status(StateLabel::Idle) };
        assert!(texts(&menu_entries(&on, Os::Mac)).contains(&"Meet auto-start: On ✓".to_string()));
    }

    #[test]
    fn setup_menu_offers_finish_setup_and_disables_start() {
        let v = texts(&menu_entries(&status(StateLabel::SetupNeeded), Os::Mac));
        assert_eq!(
            v,
            vec!["Bruha Recorder — finish setup", "---", "Finish setup…", "(Start recording)", "---", "Quit"]
        );
    }

    #[test]
    fn recording_menu_shows_the_clock_title_and_the_speaker_names_note() {
        let mut s = status(StateLabel::Recording);
        s.speaker_names = SpeakerNames::FromCaptions;
        let v = texts(&menu_entries(&s, Os::Mac));
        assert_eq!(v[0], "● Recording 12:04 — Weekly sync");
        assert_eq!(v[1], "Speaker names: from captions ✓");
        assert_eq!(&v[3..5], ["Pause", "Stop and save"]);
        assert_eq!(v.last().unwrap(), "Quit (stops and saves)");

        s.speaker_names = SpeakerNames::TurnOnCaptions;
        assert_eq!(texts(&menu_entries(&s, Os::Mac))[1], "Speaker names: turn on captions in Meet");

        s.speaker_names = SpeakerNames::NotApplicable;
        assert_eq!(texts(&menu_entries(&s, Os::Mac))[1], "---");
    }

    #[test]
    fn a_down_mic_gets_one_line_under_the_title_while_it_lasts_and_the_buttons_stay() {
        for state in [StateLabel::Recording, StateLabel::Paused] {
            let up = texts(&menu_entries(&status(state), Os::Mac));
            assert!(!up.iter().any(|t| t.contains("Mic")), "{up:?}");

            let down = texts(&menu_entries(&TrayStatus { mic_lost: true, ..status(state) }, Os::Mac));
            assert_eq!(down[1], "⚠ Mic disconnected, still recording");
            assert_eq!(down.iter().filter(|t| t.contains("Mic")).count(), 1);
            assert_eq!(down.len(), up.len() + 1, "only the one line is added");
            assert!(down.contains(&"Stop and save".to_string()));
        }
    }

    #[test]
    fn paused_menu_swaps_pause_for_resume_in_place() {
        let v = texts(&menu_entries(&status(StateLabel::Paused), Os::Mac));
        assert_eq!(v[0], "❚❚ Paused 12:04 — Weekly sync");
        assert_eq!(&v[2..4], ["Resume", "Stop and save"]);
    }

    #[test]
    fn the_clock_rolls_over_to_hours() {
        assert_eq!(format_elapsed(59_999), "00:59");
        assert_eq!(format_elapsed(3_725_000), "1:02:05");
    }

    #[test]
    fn uploading_menu_shows_files_and_megabytes_and_keeps_start_enabled() {
        let v = texts(&menu_entries(
            &with_upload(UploadPhase::Uploading { file: 1, of: 2, done_bytes: 14_300_000, total_bytes: 29_100_000 }),
            Os::Mac,
        ));
        assert_eq!(v[0], "Uploading 1 of 2 — Weekly sync (14 MB of 29 MB)");
        assert_eq!(
            &v[2..],
            ["Start recording", "Open Bruha Recorder", "Open recordings folder", "Settings…", "Quit"]
        );
    }

    #[test]
    fn the_app_window_is_one_click_from_every_menu_except_setup_and_saving() {
        let open = |s: &TrayStatus| texts(&menu_entries(s, Os::Mac)).contains(&"Open Bruha Recorder".to_string());
        for state in [StateLabel::Idle, StateLabel::Recording, StateLabel::Paused] {
            assert!(open(&status(state)), "{state:?}");
        }
        assert!(open(&with_alert(Alert::DesktopDenied)));
        assert!(open(&with_upload(UploadPhase::WaitingForKey)));
        assert!(open(&with_alert(Alert::DetectorBroken)));
        assert!(!open(&status(StateLabel::SetupNeeded)));
        assert!(!open(&status(StateLabel::Stopping)));
    }

    #[test]
    fn waiting_menus_offer_settings_once_and_drop_it_from_the_footer() {
        let v = texts(&menu_entries(&with_upload(UploadPhase::WaitingForAddress), Os::Mac));
        assert_eq!(
            v,
            vec![
                "Upload waiting — Weekly sync", "Set the bruhaOS address in Settings", "Settings…", "---",
                "Start recording", "Open Bruha Recorder", "Open recordings folder", "Quit"
            ]
        );
        let v = texts(&menu_entries(&with_upload(UploadPhase::WaitingForKey), Os::Mac));
        assert_eq!(v[1], "Add a recorder key in Settings");
    }

    #[test]
    fn an_unreadable_key_and_an_unsaved_queue_each_have_their_own_line_and_a_warning_icon() {
        let s = with_upload(UploadPhase::KeyUnreadable);
        let v = texts(&menu_entries(&s, Os::Mac));
        assert_eq!(v[0], "⚠ Upload waiting — Weekly sync");
        assert_eq!(v[1], "Couldn't read the recorder key — open Settings");
        assert_eq!(v[2], "Settings…");
        assert_eq!(v.iter().filter(|t| t.as_str() == "Settings…").count(), 1, "{v:?}");
        assert_eq!(icon_kind(&s), IconKind::Warning);

        let s = with_upload(UploadPhase::QueueNotSaved);
        let v = texts(&menu_entries(&s, Os::Mac));
        assert_eq!(v[0], "⚠ Upload list not saved — Weekly sync");
        assert!(v[1].contains("upload list"), "{}", v[1]);
        assert_eq!(v[2], "Open logs folder");
        assert!(!v.iter().any(|t| t.contains("Upload failed")), "{v:?}");
        assert_eq!(icon_kind(&s), IconKind::Warning);
    }

    #[test]
    fn every_upload_error_has_its_reason_and_its_one_action() {
        let cases = [
            (UploadFailure::Offline { retry_at: "14:52".into() }, "No connection. Retrying at 14:52.", "Retry upload"),
            (UploadFailure::KeyRejected, "Key not accepted — replace it in Settings", "Settings…"),
            (
                UploadFailure::DailyLimit,
                "Daily upload limit reached — use Retry upload tomorrow",
                "Retry upload",
            ),
            (UploadFailure::FileMissing, "A file was moved or deleted", "Open recordings folder"),
            (
                UploadFailure::Other("bruhaOS did not answer properly (503). Retrying at 14:52.".into()),
                "bruhaOS did not answer properly (503). Retrying at 14:52.",
                "Retry upload",
            ),
        ];
        for (failure, reason, action) in cases {
            let v = texts(&menu_entries(&with_upload(UploadPhase::Failed(failure)), Os::Mac));
            assert_eq!(v[0], "⚠ Upload failed — Weekly sync");
            assert_eq!(v[1], reason);
            assert_eq!(v[2], action);
            assert_eq!(v.iter().filter(|t| t.as_str() == action).count(), 1, "{v:?}");
        }
    }

    #[test]
    fn a_deleted_recording_is_informational_and_points_at_the_folder() {
        let v = texts(&menu_entries(&with_upload(UploadPhase::Dropped), Os::Mac));
        assert_eq!(v[0], "Not uploaded — Weekly sync");
        assert_eq!(v[1], "Deleted on bruhaOS — not uploaded again");
        assert_eq!(v[2], "Open recordings folder");
    }

    #[test]
    fn the_desktop_and_silence_errors_name_each_operating_systems_setting() {
        let mac = texts(&menu_entries(&with_alert(Alert::DesktopDenied), Os::Mac));
        assert_eq!(mac[0], "⚠ Can't save to the Desktop");
        assert_eq!(mac[1], "Allow Desktop access in System Settings › Privacy & Security › Files and Folders");
        assert_eq!(mac[2], "Open logs folder");
        let win = texts(&menu_entries(&with_alert(Alert::DesktopDenied), Os::Windows));
        assert!(win[1].contains("Windows Settings › Privacy"), "{}", win[1]);

        let silent = texts(&menu_entries(&with_alert(Alert::MeetingSilent), Os::Mac));
        assert_eq!(silent[0], "⚠ Meeting audio is silent");
        assert_eq!(silent[1], "Allow System Audio Recording in System Settings.");
        let silent_win = texts(&menu_entries(&with_alert(Alert::MeetingSilent), Os::Windows));
        assert!(silent_win[1].contains("Windows Settings › Privacy"), "{}", silent_win[1]);
    }

    #[test]
    fn an_unfinished_save_says_when_it_will_finish_and_points_at_the_folder() {
        let s = with_alert(Alert::SaveIncomplete);
        let v = texts(&menu_entries(&s, Os::Mac));
        assert_eq!(v[0], "⚠ Recording not finished saving");
        assert_eq!(v[1], "It will finish the next time Bruha Recorder starts.");
        assert_eq!(v[2], "Open recordings folder");
        assert_eq!(icon_kind(&s), IconKind::Warning);
    }

    #[test]
    fn detector_trouble_has_no_action_line_because_start_recording_is_the_way_on() {
        let v = texts(&menu_entries(&with_alert(Alert::DetectorBroken), Os::Mac));
        assert_eq!(
            v,
            vec![
                "⚠ Meet detection not working", "Use Start recording.", "---", "Start recording",
                "Open Bruha Recorder", "Open recordings folder", "Settings…", "Quit"
            ]
        );
    }

    #[test]
    fn the_icon_follows_the_state() {
        assert_eq!(icon_kind(&status(StateLabel::Idle)), IconKind::Idle);
        assert_eq!(icon_kind(&status(StateLabel::Recording)), IconKind::Recording);
        assert_eq!(icon_kind(&status(StateLabel::Paused)), IconKind::Paused);
        assert_eq!(
            icon_kind(&with_upload(UploadPhase::Uploading { file: 1, of: 1, done_bytes: 0, total_bytes: 1 })),
            IconKind::Uploading
        );
        assert_eq!(icon_kind(&with_upload(UploadPhase::WaitingForKey)), IconKind::Warning);
        assert_eq!(icon_kind(&with_alert(Alert::MeetingSilent)), IconKind::Warning);
    }

    #[test]
    fn action_ids_round_trip() {
        for action in MenuAction::ALL {
            assert_eq!(MenuAction::from_id(action.id()), Some(action));
        }
        assert_eq!(MenuAction::from_id("nope"), None);
    }
}
