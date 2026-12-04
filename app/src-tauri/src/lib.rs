//! Bruha Recorder: a tray / menu-bar app. The recording logic lives in `recorder-core` and
//! [`engine`]; this file wires it to the tray, the two windows (first-run consent and settings)
//! and the OS.

pub mod engine;
pub mod ipc;
pub mod keystore;
pub mod library;
pub mod live;
pub mod models;
pub mod recovery;
pub mod settings;
pub mod transcriber;
pub mod tray;
pub mod updates;
pub mod uploader;
pub mod window;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use native_host::install::{EXTENSION_ID, ensure_host_manifest, host_path_beside, prepare_host};
use recorder_core::state::Event;
use recorder_core::upload::UploadQueue;
use serde::Serialize;
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;

use crate::engine::{DeviceSources, Engine, Logger, Note, Notifier, UploadProgress};
use crate::ipc::{Bridge, ConnEvent, Reply};
use crate::keystore::Keystore;
use crate::live::{LiveView, ModelsLiveFactory, WindowEvents};
use crate::settings::{Settings, resolve_server_url};
use crate::transcriber::{ModelsBackend, TranscribeStatus, Transcriber};
use crate::tray::{MenuAction, Os, TrayController};
use crate::uploader::{MixNotices, Snapshot, UploadEnv, Uploader, Wake};

const CONSENT_WINDOW: &str = "consent";
const SETTINGS_WINDOW: &str = "settings";
const REFRESH_EVERY: Duration = Duration::from_secs(1);

struct Shared {
    engine: Engine,
    settings_path: PathBuf,
    keystore: Keystore,
    log_dir: PathBuf,
    recordings_dir: PathBuf,
    /// The upload queue file the upload worker keeps; the Library reads it, never writes it.
    queue_path: PathBuf,
    /// True while a native host (Chrome with the extension) is connected; the Settings window
    /// shows it.
    extension_connected: bool,
    bridge: Bridge,
    /// Wakes the upload worker ("Retry upload", a saved recording).
    uploads: Sender<Wake>,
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

/// What the upload worker reads from, and shows through, the app's shared state.
struct AppUploadEnv {
    shared: SharedState,
    notifier: Arc<TauriNotifier>,
    log: Logger,
}

impl UploadEnv for AppUploadEnv {
    fn snapshot(&self) -> Snapshot {
        let guard = lock(&self.shared);
        let settings = guard.engine.settings();
        Snapshot {
            upload_enabled: settings.upload_enabled,
            server_url: settings.server_url.clone(),
        }
    }

    fn key(&self) -> Result<Option<String>, String> {
        lock(&self.shared).keystore.load_key().map_err(|e| e.to_string())
    }

    fn show(&self, status: Option<UploadProgress>) {
        lock(&self.shared).engine.set_upload(status);
    }

    fn notify(&self, note: Note) {
        self.notifier.notify(note);
    }

    fn count(&self, counter: &str, n: u64) {
        lock(&self.shared).engine.usage.record(counter, n);
    }

    fn log(&self) -> &Logger {
        &self.log
    }
}

/// What the transcriber reads from, and tells, the app: settings and the live folder from the
/// shared state, the upload worker through its wake channel, the window through an event.
struct AppTranscribeEnv {
    shared: SharedState,
    app: AppHandle,
    log: Logger,
}

impl transcriber::Env for AppTranscribeEnv {
    fn upload_enabled(&self) -> bool {
        lock(&self.shared).engine.settings().upload_enabled
    }

    fn recording_folder(&self) -> Option<PathBuf> {
        lock(&self.shared).engine.recording_folder()
    }

    fn queue_upload(&self, wake: Wake) -> Result<(), String> {
        lock(&self.shared).uploads.send(wake).map_err(|e| e.to_string())
    }

    fn emit(&self, status: &TranscribeStatus) {
        use tauri::Emitter;
        if let Err(e) = self.app.emit(transcriber::STATUS_EVENT, status) {
            self.log.warn(&format!("transcribe_status not sent: {e}"));
        }
    }

    fn log(&self) -> &Logger {
        &self.log
    }
}

#[derive(Debug, Serialize)]
struct SettingsView {
    server_url: Option<String>,
    meet_auto_start: bool,
    upload_enabled: bool,
    consent_acknowledged: bool,
    live_transcript: bool,
    has_key: bool,
    /// Set when the stored key could not be read. Only the key row shows it; every other setting
    /// still loads.
    key_error: Option<String>,
    extension_connected: bool,
}

/// The settings window's view. A keystore that cannot be read costs the key row, not the window.
fn settings_view(settings: &Settings, keystore: &Keystore, extension_connected: bool) -> SettingsView {
    let (has_key, key_error) = match keystore.load_key() {
        Ok(key) => (key.is_some(), None),
        Err(e) => (false, Some(format!("The saved key could not be read: {e}"))),
    };
    SettingsView {
        server_url: settings.server_url.clone(),
        meet_auto_start: settings.meet_auto_start,
        upload_enabled: settings.upload_enabled,
        consent_acknowledged: settings.consent_acknowledged,
        live_transcript: settings.live_transcript,
        has_key,
        key_error,
        extension_connected,
    }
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

/// Opens or focuses the window the user belongs in: the main window once consent is given,
/// the consent window before that. Used by a second launch and by a click on the Dock icon.
fn open_front(app: &AppHandle) {
    let consented = app
        .try_state::<SharedState>()
        .is_none_or(|s| lock(&s).engine.settings().consent_acknowledged);
    if consented {
        window::open_main(app);
    } else {
        open_consent(app);
    }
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

fn handle_menu(app: &AppHandle, shared: &SharedState, tray: &TraySlot, action: MenuAction) {
    match action {
        MenuAction::FinishSetup => open_consent(app),
        MenuAction::OpenSettings => open_settings(app),
        MenuAction::OpenApp => window::open_main(app),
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
                        if let Err(e) = guard.uploads.send(Wake::Retry) {
                            guard.engine.log().error(&format!("retry upload not delivered: {e}"));
                        }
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
    Ok(settings_view(guard.engine.settings(), &guard.keystore, guard.extension_connected))
}

/// Saves the address and the two switches. The consent flag is never taken from the window: only
/// `ack_consent` sets it, and the live transcript default only `live_set_default`.
#[tauri::command]
fn save_settings(
    app: AppHandle,
    shared: State<'_, SharedState>,
    tray: State<'_, TraySlot>,
    settings: Settings,
) -> Result<(), String> {
    let server_url =
        Some(resolve_server_url(settings.server_url.as_deref()).map_err(|e| e.to_string())?);
    {
        let mut guard = lock(&shared);
        let consent = guard.engine.settings().consent_acknowledged;
        let live = guard.engine.settings().live_transcript;
        persist(
            &mut guard,
            Settings { server_url, consent_acknowledged: consent, live_transcript: live, ..settings },
        )?;
    }
    request_refresh(&app, &shared, &tray);
    Ok(())
}

/// What the Record view shows about the live transcript.
#[tauri::command]
fn live_get(shared: State<'_, SharedState>) -> LiveView {
    lock(&shared).engine.live_view()
}

/// The Record view's switch. Before a recording it sets the choice for the next one only; during
/// one it starts or ends the live transcript now. An error is a sentence to show next to the switch.
#[tauri::command]
fn live_set(shared: State<'_, SharedState>, enabled: bool) -> Result<LiveView, String> {
    let mut guard = lock(&shared);
    guard.engine.set_live(enabled)?;
    Ok(guard.engine.live_view())
}

/// Whether every new recording starts with a live transcript.
#[tauri::command]
fn live_set_default(shared: State<'_, SharedState>, enabled: bool) -> Result<LiveView, String> {
    let mut guard = lock(&shared);
    let next = Settings { live_transcript: enabled, ..guard.engine.settings().clone() };
    persist(&mut guard, next)?;
    Ok(guard.engine.live_view())
}

#[tauri::command]
fn set_key(shared: State<'_, SharedState>, key: String) -> Result<(), String> {
    let guard = lock(&shared);
    guard.keystore.store_key(&key).map_err(|e| e.to_string())?;
    // A recording the old key failed can try again with this one.
    guard.uploads.send(Wake::KeyChanged).map_err(|e| e.to_string())
}

/// `async` on purpose: a sync command runs on the main thread, and building a window from there can
/// deadlock on Windows. An async command runs on the async runtime, off the main thread.
#[tauri::command]
async fn ack_consent(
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
    window::open_main(&app);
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
    let bundled = match std::env::current_exe() {
        Ok(exe) => host_path_beside(&exe),
        Err(e) => {
            log.warn(&format!("native host manifest not installed: {e}"));
            return;
        }
    };
    // An empty file is the build-time stand-in for a debug build that never ran build-host.mjs.
    let built = std::fs::metadata(&bundled).is_ok_and(|m| m.len() > 0);
    if !built {
        log.warn(&format!(
            "native host missing or empty at {}; Chrome cannot reach the app",
            bundled.display()
        ));
        return;
    }
    // An AppImage runs from a temporary mount that is gone once the app quits, and Chrome starts
    // the registered path with the app down: register a stable per-user copy instead.
    let appimage = std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty());
    let host = match prepare_host(&bundled, appimage) {
        Ok(host) => host,
        Err(e) => {
            log.warn(&format!("native host manifest not installed: {e}"));
            return;
        }
    };
    match ensure_host_manifest(EXTENSION_ID, &host) {
        Ok(manifest) => log.info(&format!("native host manifest at {}", manifest.display())),
        Err(e) => log.warn(&format!("native host manifest not installed: {e}")),
    }
}

fn spawn_refresh_loop(app: AppHandle, shared: SharedState, tray: TraySlot) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(REFRESH_EVERY);
            lock(&shared).engine.tick();
            refresh_tray(&app, &shared, &tray);
        }
    });
}

/// Loads the upload queue. A queue file that cannot be read is moved aside (never silently
/// emptied in place) and the app starts with an empty queue; the recordings stay on the Desktop.
fn load_upload_queue(path: &Path, log: &Logger) -> UploadQueue {
    match UploadQueue::load(path) {
        Ok(mut queue) => {
            let n = queue.requeue_exhausted();
            if n > 0 {
                log.info(&format!("launch: {n} recording(s) that ran out of retries queued again"));
                if let Err(e) = queue.save() {
                    log.error(&format!("upload queue not saved: {e}"));
                }
            }
            queue
        }
        Err(e) => {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".unreadable");
            log.error(&format!(
                "upload queue {} could not be read ({e}); keeping it as {}",
                path.display(),
                PathBuf::from(&aside).display()
            ));
            if let Err(e) = std::fs::rename(path, &aside) {
                log.error(&format!("upload queue could not be moved aside: {e}"));
            }
            UploadQueue::new(path.to_path_buf())
        }
    }
}

/// What happens when a recording is saved (a Stop, or a recovery after a crash): its path goes to
/// the mixer, whether or not upload is on, and to the upload worker. Sending is all this does, so
/// the engine lock is never held for the mix.
fn saved_hook(mix: Sender<PathBuf>, uploads: Sender<Wake>) -> Box<dyn Fn(PathBuf) + Send> {
    Box::new(move |path| {
        if let Err(e) = mix.send(path.clone()) {
            eprintln!("saved recording not queued for mixing: {e}");
        }
        if let Err(e) = uploads.send(Wake::Saved(path)) {
            eprintln!("saved recording not queued: {e}");
        }
    })
}

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| open_front(app)))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            set_key,
            ack_consent,
            live_get,
            live_set,
            live_set_default,
            library::library_list,
            library::library_reveal,
            library::ensure_mixed,
            models::models_list,
            models::model_download,
            models::model_cancel,
            models::model_delete,
            models::model_set_default,
            transcriber::transcribe,
            transcriber::transcribe_cancel,
            transcriber::transcribe_state,
            window::record_status,
            window::record_start,
            window::record_pause,
            window::record_resume,
            window::record_stop,
            window::window_open_settings,
            window::transcript_get,
            window::transcript_open,
            updates::update_status,
            updates::update_check,
            updates::update_install
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Regular);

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
            let (wake_tx, wake_rx) = channel::<Wake>();
            let mut engine = Engine::new(
                recordings_dir.clone(),
                settings.clone(),
                Box::new(DeviceSources),
                Arc::new(TauriNotifier(handle.clone())),
                log.clone(),
            )
            .with_usage_file(data_dir.join("usage.json"));
            let models = Arc::new(models::Models::new(
                data_dir.join("models"),
                data_dir.join("models.json"),
                log.clone(),
            ));
            engine.set_live_factory(Box::new(ModelsLiveFactory::new(
                models.clone(),
                Arc::new(WindowEvents::new(handle.clone(), log.clone())),
                Arc::new(TauriNotifier(handle.clone())),
            )));
            let (mix_tx, mix_rx) = channel::<PathBuf>();
            engine.on_stopped = saved_hook(mix_tx, wake_tx.clone());
            let queue_path = data_dir.join("upload-queue.json");
            let upload_queue = load_upload_queue(&queue_path, &log);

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
                queue_path,
                extension_connected: false,
                bridge: Bridge::new(),
                uploads: wake_tx,
            }));
            let upload_env = Arc::new(AppUploadEnv {
                shared: shared.clone(),
                notifier: Arc::new(TauriNotifier(handle.clone())),
                log: log.clone(),
            });
            let mix_notices = MixNotices::default();
            uploader::spawn_mixer(upload_env.clone(), mix_notices.clone(), mix_rx);
            uploader::spawn(
                upload_env,
                Uploader::new(upload_queue).with_mix_notices(mix_notices),
                wake_rx,
            );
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
            let transcriber = Transcriber::new(
                Arc::new(AppTranscribeEnv { shared: shared.clone(), app: handle.clone(), log: log.clone() }),
                Arc::new(ModelsBackend(models.clone())),
                lock(&shared).recordings_dir.clone(),
            );
            transcriber.spawn();
            app.manage(shared.clone());
            app.manage(tray_slot.clone());
            app.manage(models);
            app.manage(transcriber);
            app.manage(updates::UpdateState::default());
            updates::spawn_launch_check(handle.clone(), log.clone());
            spawn_refresh_loop(handle.clone(), shared.clone(), tray_slot);
            // The window reads recordings through the asset protocol, from the recordings folder only.
            let recordings_dir = lock(&shared).recordings_dir.clone();
            window::allow_recordings(&handle, &recordings_dir);
            if settings.consent_acknowledged {
                window::open_main(&handle);
            } else {
                open_consent(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the Bruha Recorder app failed to build");

    app.run(|handle, event| match event {
        // Closing the last window must not quit a tray app.
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        // A click on the Dock icon brings the app back, also after its window was closed.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => open_front(handle),
        RunEvent::Exit => {
            if let Some(transcriber) = handle.try_state::<Arc<Transcriber>>() {
                transcriber.shutdown();
            }
            if let Some(shared) = handle.try_state::<SharedState>() {
                lock(&shared).engine.shutdown();
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-app-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn some_settings() -> Settings {
        Settings {
            server_url: Some("https://os.example.com".into()),
            meet_auto_start: true,
            upload_enabled: true,
            consent_acknowledged: true,
            live_transcript: false,
        }
    }

    #[test]
    fn a_keystore_that_cannot_be_read_costs_only_the_key_row() {
        let dir = temp_dir();
        // A directory where the key file should be: reading it fails with something other than
        // "not found".
        let keystore = Keystore::file_only(dir.clone());
        assert!(keystore.load_key().is_err());

        let view = settings_view(&some_settings(), &keystore, true);
        assert_eq!(view.server_url.as_deref(), Some("https://os.example.com"));
        assert!(view.meet_auto_start && view.upload_enabled && view.consent_acknowledged);
        assert!(view.extension_connected);
        assert!(!view.has_key);
        let why = view.key_error.expect("the key row carries the error");
        assert!(why.starts_with("The saved key could not be read"), "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_readable_keystore_reports_whether_a_key_is_stored_and_no_error() {
        let dir = temp_dir();
        let keystore = Keystore::file_only(dir.join("recorder-key"));
        let none = settings_view(&some_settings(), &keystore, false);
        assert!(!none.has_key && none.key_error.is_none());
        keystore.store_key("bos_rec_0123456789abcdefghijklmnopqrstuvwxyzABCDEFG").unwrap();
        let stored = settings_view(&some_settings(), &keystore, false);
        assert!(stored.has_key && stored.key_error.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_saved_recording_goes_to_the_mixer_and_to_the_upload_worker() {
        let (mix_tx, mix_rx) = channel::<PathBuf>();
        let (wake_tx, wake_rx) = channel::<Wake>();
        let hook = saved_hook(mix_tx, wake_tx);
        let path = PathBuf::from("/recordings/x/x - recording.json");
        hook(path.clone());
        assert_eq!(mix_rx.try_recv().unwrap(), path);
        assert!(matches!(wake_rx.try_recv().unwrap(), Wake::Saved(p) if p == path));
    }

    #[test]
    fn a_saved_recording_still_reaches_the_upload_worker_when_the_mixer_is_gone() {
        let (mix_tx, mix_rx) = channel::<PathBuf>();
        let (wake_tx, wake_rx) = channel::<Wake>();
        drop(mix_rx);
        saved_hook(mix_tx, wake_tx)(PathBuf::from("a - recording.json"));
        assert!(matches!(wake_rx.try_recv().unwrap(), Wake::Saved(_)));
    }

    #[test]
    fn an_unreadable_upload_queue_is_kept_aside_and_the_app_starts_empty() {
        let dir = temp_dir();
        let path = dir.join("upload-queue.json");
        std::fs::write(&path, b"{ not json").unwrap();
        let queue = load_upload_queue(&path, &Logger::default());
        assert!(queue.items().is_empty());
        assert!(!path.exists());
        assert_eq!(std::fs::read(dir.join("upload-queue.json.unreadable")).unwrap(), b"{ not json");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
