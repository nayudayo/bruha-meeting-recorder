//! Bruha Recorder: a tray / menu-bar app. The recording logic lives in `recorder-core` and
//! [`engine`]; this file wires it to the tray, the two windows (first-run consent and settings)
//! and the OS.

pub mod engine;
pub mod ipc;
pub mod keystore;
pub mod recovery;
pub mod settings;
pub mod tray;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use native_host::install::{EXTENSION_ID, ensure_host_manifest, host_path_beside};
use recorder_core::manifest::RecordingManifest;
use recorder_core::state::Event;
use serde::Serialize;
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;

use crate::engine::{
    DeviceSources, Engine, Logger, Note, Notifier, UploadProgress, waiting_phase,
};
use crate::ipc::{Bridge, ConnEvent, Reply};
use crate::keystore::Keystore;
use crate::settings::{Settings, normalize_server_url};
use crate::tray::{MenuAction, Os, TrayController};

const CONSENT_WINDOW: &str = "consent";
const SETTINGS_WINDOW: &str = "settings";
const REFRESH_EVERY: Duration = Duration::from_secs(1);

struct Shared {
    engine: Engine,
    settings_path: PathBuf,
    keystore: Keystore,
    log_dir: PathBuf,
    recordings_dir: PathBuf,
    /// True while a native host (Chrome with the extension) is connected; the Settings window
    /// shows it.
    extension_connected: bool,
    bridge: Bridge,
}

type SharedState = Arc<Mutex<Shared>>;
/// The native tray lives behind its own lock. Its `set_text` and `set_menu` calls wait for the
/// main thread, and the main thread takes the `Shared` lock in menu and command handlers, so the
/// tray call must never run while `Shared` is held.
type TraySlot = Arc<Mutex<Option<TrayController>>>;

fn lock(shared: &SharedState) -> MutexGuard<'_, Shared> {
    // A poisoned lock means a thread panicked mid-update; the data is still the best we have.
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

struct TauriNotifier(AppHandle);

impl Notifier for TauriNotifier {
    fn notify(&self, note: Note) {
        let sent = self
            .0
            .notification()
            .builder()
            .title("Bruha Recorder")
            .body(note.text())
            .show();
        if let Err(e) = sent {
            eprintln!("notification not shown: {e}");
        }
    }
}

#[derive(Serialize)]
struct SettingsView {
    server_url: Option<String>,
    meet_auto_start: bool,
    upload_enabled: bool,
    consent_acknowledged: bool,
    has_key: bool,
    extension_connected: bool,
}

fn desktop_recordings_dir() -> PathBuf {
    dirs::desktop_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Desktop")))
        .unwrap_or_else(|| PathBuf::from("Desktop"))
        .join("Meeting Recordings")
}

fn open_folder(path: &Path) {
    if let Err(e) = std::fs::create_dir_all(path) {
        eprintln!("could not create {}: {e}", path.display());
        return;
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(opener).arg(path).spawn() {
        eprintln!("could not open {}: {e}", path.display());
    }
}

fn open_window(app: &AppHandle, label: &str, page: &str, title: &str) {
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title(title)
        .inner_size(420.0, 560.0)
        .resizable(false)
        .maximizable(false)
        .center()
        .build();
    if let Err(e) = built {
        eprintln!("could not open the {label} window: {e}");
    }
}

fn open_consent(app: &AppHandle) {
    open_window(app, CONSENT_WINDOW, "consent.html", "Bruha Recorder");
}

fn open_settings(app: &AppHandle) {
    open_window(app, SETTINGS_WINDOW, "index.html", "Bruha Recorder Settings");
}

/// Never call this from the main thread: the native menu calls wait for it. Handlers use
/// [`request_refresh`].
fn refresh_tray(app: &AppHandle, shared: &SharedState, tray: &TraySlot) {
    let status = lock(shared).engine.status();
    let mut slot = tray.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tray) = slot.as_mut() {
        if let Err(e) = tray.refresh(app, &status, Os::current()) {
            lock(shared).engine.log().warn(&format!("tray not updated: {e}"));
        }
    }
}

/// Refreshes the tray on a short-lived thread, so a handler on the main thread never waits on it.
fn request_refresh(app: &AppHandle, shared: &SharedState, tray: &TraySlot) {
    let (app, shared, tray) = (app.clone(), shared.clone(), tray.clone());
    std::thread::spawn(move || refresh_tray(&app, &shared, &tray));
}

fn persist(shared: &mut Shared, settings: Settings) -> Result<(), String> {
    settings::save(&shared.settings_path, &settings).map_err(|e| e.to_string())?;
    shared.engine.set_settings(settings);
    Ok(())
}

/// A saved recording with nowhere to go yet: tell the tray why (Task 16 replaces this with the
/// real upload queue).
fn note_waiting(shared: &mut Shared, manifest_path: &Path) {
    let title = std::fs::read(manifest_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<RecordingManifest>(&b).ok())
        .map_or_else(|| "Meeting".to_string(), |m| m.title);
    let has_key = shared.keystore.load_key().ok().flatten().is_some();
    let phase = waiting_phase(shared.engine.settings(), has_key);
    shared.engine.set_upload(phase.map(|phase| UploadProgress { title, phase }));
}

fn handle_menu(app: &AppHandle, shared: &SharedState, tray: &TraySlot, action: MenuAction) {
    match action {
        MenuAction::FinishSetup => open_consent(app),
        MenuAction::OpenSettings => open_settings(app),
        MenuAction::OpenRecordings => {
            let dir = lock(shared).recordings_dir.clone();
            open_folder(&dir);
        }
        MenuAction::OpenLogs => {
            let dir = lock(shared).log_dir.clone();
            open_folder(&dir);
        }
        MenuAction::Quit => {
            lock(shared).engine.shutdown();
            app.exit(0);
        }
        other => {
            {
                let mut guard = lock(shared);
                match other {
                    MenuAction::StartRecording => {
                        guard.engine.manual_start();
                    }
                    MenuAction::Pause => {
                        guard.engine.handle(Event::Pause);
                    }
                    MenuAction::Resume => {
                        guard.engine.handle(Event::Resume);
                    }
                    MenuAction::StopAndSave => {
                        guard.engine.handle(Event::Stop);
                    }
                    MenuAction::ToggleAutoStart => {
                        let mut next = guard.engine.settings().clone();
                        next.meet_auto_start = !next.meet_auto_start;
                        if let Err(e) = persist(&mut guard, next) {
                            guard.engine.log().error(&format!("settings not saved: {e}"));
                        }
                    }
                    MenuAction::RetryUpload => {
                        guard.engine.log().info("retry upload requested (the upload worker arrives in a later task)");
                    }
                    _ => {}
                }
            }
            request_refresh(app, shared, tray);
        }
    }
}

#[tauri::command]
fn get_settings(shared: State<'_, SharedState>) -> Result<SettingsView, String> {
    let guard = lock(&shared);
    let s = guard.engine.settings();
    let has_key = guard.keystore.load_key().map_err(|e| e.to_string())?.is_some();
    Ok(SettingsView {
        server_url: s.server_url.clone(),
        meet_auto_start: s.meet_auto_start,
        upload_enabled: s.upload_enabled,
        consent_acknowledged: s.consent_acknowledged,
        has_key,
        extension_connected: guard.extension_connected,
    })
}

/// Saves the address and the two switches. The consent flag is never taken from the window: only
/// `ack_consent` sets it.
#[tauri::command]
fn save_settings(
    app: AppHandle,
    shared: State<'_, SharedState>,
    tray: State<'_, TraySlot>,
    settings: Settings,
) -> Result<(), String> {
    let server_url = normalize_server_url(settings.server_url.as_deref()).map_err(|e| e.to_string())?;
    {
        let mut guard = lock(&shared);
        let consent = guard.engine.settings().consent_acknowledged;
        persist(
            &mut guard,
            Settings { server_url, consent_acknowledged: consent, ..settings },
        )?;
    }
    request_refresh(&app, &shared, &tray);
    Ok(())
}

#[tauri::command]
fn set_key(shared: State<'_, SharedState>, key: String) -> Result<(), String> {
    lock(&shared).keystore.store_key(&key).map_err(|e| e.to_string())
}

#[tauri::command]
fn ack_consent(
    app: AppHandle,
    shared: State<'_, SharedState>,
    tray: State<'_, TraySlot>,
) -> Result<(), String> {
    {
        let mut guard = lock(&shared);
        let next = Settings { consent_acknowledged: true, ..guard.engine.settings().clone() };
        persist(&mut guard, next)?;
    }
    if let Some(window) = app.get_webview_window(CONSENT_WINDOW) {
        let _ = window.close();
    }
    request_refresh(&app, &shared, &tray);
    Ok(())
}

/// Runs one host-connection event through the bridge with the app state locked. The tray is not
/// refreshed here (this may run on the main thread's lock path); the 1 s refresh loop shows the
/// result.
fn handle_conn_event(shared: &SharedState, event: ConnEvent) -> Reply {
    let mut guard = lock(shared);
    let Shared { engine, bridge, extension_connected, .. } = &mut *guard;
    let reply = match event {
        ConnEvent::Opened(conn) => {
            bridge.opened(conn);
            Reply::Ok
        }
        ConnEvent::Line { conn, line, receipt } => bridge.line(engine, conn, &line, receipt),
        ConnEvent::Unreadable { why, .. } => bridge.invalid(engine, &why),
        ConnEvent::Closed(conn) => {
            bridge.closed(engine, conn, Instant::now());
            Reply::Ok
        }
    };
    *extension_connected = bridge.connected();
    reply
}

/// Opens the socket the native host connects to, and starts the timer that ends a Meet recording
/// whose Chrome has been gone for the grace period.
fn start_bridge(shared: &SharedState) {
    match native_host::socket::listen() {
        Ok(listener) => {
            let for_events = shared.clone();
            ipc::serve(listener, Arc::new(move |event| handle_conn_event(&for_events, event)));
            let for_timer = shared.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(ipc::LIVENESS_POLL);
                    let mut guard = lock(&for_timer);
                    let Shared { engine, bridge, .. } = &mut *guard;
                    bridge.poll_due(engine, Instant::now());
                }
            });
        }
        Err(e) => {
            let mut guard = lock(shared);
            guard.engine.log().error(&format!("could not open the Chrome bridge socket: {e}"));
            // Without the socket the extension cannot reach the app, so auto-start cannot work.
            guard.engine.set_detector_broken(true);
        }
    }
}

/// Points Chrome at the host binary that ships beside this executable. Runs on every launch, so
/// the manifest follows the app if it moves.
fn install_host_manifest(log: &Logger) {
    let host = match std::env::current_exe() {
        Ok(exe) => host_path_beside(&exe),
        Err(e) => {
            log.warn(&format!("native host manifest not installed: {e}"));
            return;
        }
    };
    // An empty file is the build-time stand-in for a debug build that never ran build-host.mjs.
    let built = std::fs::metadata(&host).is_ok_and(|m| m.len() > 0);
    if !built {
        log.warn(&format!(
            "native host missing or empty at {}; Chrome cannot reach the app",
            host.display()
        ));
        return;
    }
    match ensure_host_manifest(EXTENSION_ID, &host) {
        Ok(manifest) => log.info(&format!("native host manifest at {}", manifest.display())),
        Err(e) => log.warn(&format!("native host manifest not installed: {e}")),
    }
}

fn spawn_refresh_loop(
    app: AppHandle,
    shared: SharedState,
    tray: TraySlot,
    stopped: Receiver<PathBuf>,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(REFRESH_EVERY);
            {
                let mut guard = lock(&shared);
                while let Ok(path) = stopped.try_recv() {
                    note_waiting(&mut guard, &path);
                }
                guard.engine.tick();
            }
            refresh_tray(&app, &shared, &tray);
        }
    });
}

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // Before consent the consent window is the only window.
            let consented = app
                .try_state::<SharedState>()
                .is_none_or(|s| lock(&s).engine.settings().consent_acknowledged);
            if consented {
                open_settings(app);
            } else {
                open_consent(app);
            }
        }))
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![get_settings, save_settings, set_key, ack_consent])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let handle = app.handle().clone();
            let config_dir = handle.path().app_config_dir()?;
            let log_dir = handle.path().app_log_dir()?;
            let data_dir = handle.path().app_data_dir()?;
            for dir in [&config_dir, &log_dir, &data_dir] {
                std::fs::create_dir_all(dir)?;
            }
            let log = Logger::to_dir(&log_dir);
            let settings_path = config_dir.join("settings.json");
            let settings = settings::load(&settings_path).map_err(|e| {
                log.error(&format!("{e}"));
                e
            })?;

            let recordings_dir = desktop_recordings_dir();
            let (stopped_tx, stopped_rx) = channel::<PathBuf>();
            let mut engine = Engine::new(
                recordings_dir.clone(),
                settings.clone(),
                Box::new(DeviceSources),
                Arc::new(TauriNotifier(handle.clone())),
                log.clone(),
            )
            .with_usage_file(data_dir.join("usage.json"));
            let hook = stopped_tx.clone();
            engine.on_stopped = Box::new(move |path| {
                if let Err(e) = hook.send(path) {
                    eprintln!("saved recording not queued: {e}");
                }
            });

            // Recordings a crash left half-written become ordinary finished ones.
            for recovered in recovery::scan(&recordings_dir, &log) {
                log.warn(&format!(
                    "recovered {} after a crash",
                    recovered.manifest_path.display()
                ));
                (engine.on_stopped)(recovered.manifest_path);
            }

            let shared: SharedState = Arc::new(Mutex::new(Shared {
                engine,
                settings_path,
                keystore: Keystore::new(config_dir.join("recorder-key")),
                log_dir,
                recordings_dir,
                extension_connected: false,
                bridge: Bridge::new(),
            }));
            install_host_manifest(&log);
            start_bridge(&shared);
            let status = lock(&shared).engine.status();
            let controller = TrayController::new(&handle, &status, Os::current())?;
            let tray_slot: TraySlot = Arc::new(Mutex::new(Some(controller)));
            let (for_menu, for_tray) = (shared.clone(), tray_slot.clone());
            let menu_app = handle.clone();
            if let Some(tray) = handle.tray_by_id("recorder") {
                tray.on_menu_event(move |_app, event| {
                    if let Some(action) = MenuAction::from_id(event.id().as_ref()) {
                        handle_menu(&menu_app, &for_menu, &for_tray, action);
                    }
                });
            }
            app.manage(shared.clone());
            app.manage(tray_slot.clone());
            spawn_refresh_loop(handle.clone(), shared.clone(), tray_slot, stopped_rx);
            if !settings.consent_acknowledged {
                open_consent(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the Bruha Recorder app failed to build");

    app.run(|handle, event| match event {
        // Closing the last window must not quit a tray app.
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        RunEvent::Exit => {
            if let Some(shared) = handle.try_state::<SharedState>() {
                lock(&shared).engine.shutdown();
            }
        }
        _ => {}
    });
}
