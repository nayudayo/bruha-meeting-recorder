//! In-app updates (Task 12). The app asks the release feed (`latest.json` on the newest GitHub
//! Release) once at launch, and again when the user presses "Check for updates". A newer version is
//! only announced: nothing is downloaded or installed until the user presses Update, and never while
//! a recording runs, is paused or is being saved.
//!
//! The window never talks to the updater plugin itself (its capability file does not grant
//! `updater:*`). It calls the three commands here, so the recording guard sits in Rust where the
//! window cannot skip it. The plugin checks the download against the public key in `tauri.conf.json`
//! before anything is installed.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Error as UpdaterError, Update, UpdaterExt};

use crate::engine::{Logger, StateLabel};
use crate::{SharedState, lock};

/// Sent once when the check at launch finds a newer version.
pub const FOUND_EVENT: &str = "update-found";
/// Sent while an update downloads and installs.
pub const PROGRESS_EVENT: &str = "update-progress";

const BUSY_RECORDING: &str = "Finish the recording to update.";
const ALREADY_INSTALLING: &str = "An update is already installing.";
const NOTHING_TO_INSTALL: &str = "There is no update to install. Check for updates first.";

/// The update the last check found, and whether one is being installed.
#[derive(Default)]
pub struct UpdateState {
    pending: Mutex<Option<Update>>,
    installing: AtomicBool,
}

impl UpdateState {
    fn pending(&self) -> Option<Update> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_pending(&self, update: Option<Update>) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = update;
    }
}

/// A newer version the feed announced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateInfo {
    pub version: String,
}

/// What the window shows: the running version, and the newer one when a check found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateView {
    pub current: String,
    pub available: Option<UpdateInfo>,
}

/// Where an install stands. `phase` is `downloading` or `installing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateProgress {
    pub phase: &'static str,
    pub done: u64,
    pub total: Option<u64>,
}

/// Why an install is refused, if it is. Only a running, paused or saving recording refuses it: the
/// restart that ends an update would cut the recording.
pub fn refuse_install(state: StateLabel) -> Option<&'static str> {
    match state {
        StateLabel::Recording | StateLabel::Paused | StateLabel::Stopping => Some(BUSY_RECORDING),
        StateLabel::SetupNeeded | StateLabel::Idle => None,
    }
}

/// One plain sentence for a failed check or install. The raw error goes to the log.
pub fn describe(error: &UpdaterError) -> &'static str {
    match error {
        UpdaterError::Reqwest(_) | UpdaterError::Network(_) => {
            "The update server did not answer. Check your connection and try again."
        }
        UpdaterError::Minisign(_)
        | UpdaterError::Base64(_)
        | UpdaterError::SignatureUtf8(_)
        | UpdaterError::SignedVersionMismatch { .. }
        | UpdaterError::MissingSignedVersion => {
            "The update did not pass its security check, so it was not installed."
        }
        UpdaterError::ReleaseNotFound => "No update information is published yet. Try again later.",
        UpdaterError::TargetNotFound(_) | UpdaterError::TargetsNotFound(_) => {
            "There is no update for this computer yet."
        }
        _ => "The update could not be installed. Try again later.",
    }
}

fn info_of(update: &Update) -> UpdateInfo {
    UpdateInfo { version: update.version.clone() }
}

/// What stops an install: a recording, or the updater itself.
#[derive(Debug)]
enum InstallFailure {
    Busy(&'static str),
    Updater(UpdaterError),
}

impl InstallFailure {
    fn sentence(&self) -> String {
        match self {
            InstallFailure::Busy(why) => (*why).to_string(),
            InstallFailure::Updater(e) => describe(e).to_string(),
        }
    }
}

/// Downloads `update`, checks its signature (the plugin does both), and hands the verified bytes to
/// `apply`. The recording state is read twice: before the download, and again right before the
/// install, because a download takes a while and a recording can start in the meantime.
async fn run_install(
    update: &Update,
    state_now: impl Fn() -> StateLabel,
    mut progress: impl FnMut(UpdateProgress),
    apply: impl FnOnce(&Update, &[u8]) -> Result<(), UpdaterError>,
) -> Result<(), InstallFailure> {
    if let Some(why) = refuse_install(state_now()) {
        return Err(InstallFailure::Busy(why));
    }
    let mut done = 0_u64;
    let mut last_percent = None;
    let bytes = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                let percent = total.map(|t| done * 100 / t.max(1));
                if percent.is_none() || percent != last_percent {
                    last_percent = percent;
                    progress(UpdateProgress { phase: "downloading", done, total });
                }
            },
            || {},
        )
        .await
        .map_err(InstallFailure::Updater)?;
    if let Some(why) = refuse_install(state_now()) {
        return Err(InstallFailure::Busy(why));
    }
    progress(UpdateProgress { phase: "installing", done, total: Some(done) });
    apply(update, &bytes).map_err(InstallFailure::Updater)
}

fn view_of(app: &AppHandle, updates: &UpdateState) -> UpdateView {
    UpdateView {
        current: app.package_info().version.to_string(),
        available: updates.pending().as_ref().map(info_of),
    }
}

async fn check_now(app: &AppHandle) -> Result<Option<Update>, UpdaterError> {
    app.updater()?.check().await
}

/// The check at launch. Silent: an update raises one event, and "up to date" or "offline" raises
/// nothing (the log has it).
pub fn spawn_launch_check(app: AppHandle, log: Logger) {
    tauri::async_runtime::spawn(async move {
        match check_now(&app).await {
            Ok(Some(update)) => {
                log.info(&format!("update {} is available", update.version));
                let info = info_of(&update);
                if let Some(updates) = app.try_state::<UpdateState>() {
                    updates.set_pending(Some(update));
                }
                if let Err(e) = app.emit(FOUND_EVENT, info) {
                    log.warn(&format!("update-found not sent: {e}"));
                }
            }
            Ok(None) => log.info("launch update check: up to date"),
            Err(e) => log.info(&format!("launch update check failed: {e}")),
        }
    });
}

/// What the last check found, without asking the server.
#[tauri::command]
pub(crate) fn update_status(app: AppHandle, updates: State<'_, UpdateState>) -> UpdateView {
    view_of(&app, &updates)
}

/// "Check for updates". An error is a sentence to show in the window.
#[tauri::command]
pub(crate) async fn update_check(
    app: AppHandle,
    shared: State<'_, SharedState>,
    updates: State<'_, UpdateState>,
) -> Result<UpdateView, String> {
    if updates.installing.load(Ordering::SeqCst) {
        return Err(ALREADY_INSTALLING.to_string());
    }
    match check_now(&app).await {
        Ok(found) => updates.set_pending(found),
        Err(e) => {
            lock(&shared).engine.log().warn(&format!("update check failed: {e}"));
            return Err(describe(&e).to_string());
        }
    }
    Ok(view_of(&app, &updates))
}

struct Installing<'a>(&'a AtomicBool);

impl<'a> Installing<'a> {
    fn start(flag: &'a AtomicBool) -> Result<Self, &'static str> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| Installing(flag))
            .map_err(|_| ALREADY_INSTALLING)
    }
}

impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// "Update". Refuses while a recording runs, downloads with progress, checks the signature,
/// installs, and restarts into the new version. On Windows the installer ends the app itself.
#[tauri::command]
pub(crate) async fn update_install(
    app: AppHandle,
    shared: State<'_, SharedState>,
    updates: State<'_, UpdateState>,
) -> Result<(), String> {
    let _busy = Installing::start(&updates.installing).map_err(str::to_string)?;
    let update = updates.pending().ok_or_else(|| NOTHING_TO_INSTALL.to_string())?;
    let result = run_install(
        &update,
        || lock(&shared).engine.status().state,
        |progress| {
            if let Err(e) = app.emit(PROGRESS_EVENT, progress) {
                eprintln!("update-progress not sent: {e}");
            }
        },
        |update, bytes| update.install(bytes),
    )
    .await;
    if let Err(failure) = result {
        if let InstallFailure::Updater(e) = &failure {
            lock(&shared).engine.log().error(&format!("update not installed: {e}"));
        }
        return Err(failure.sentence());
    }
    lock(&shared).engine.log().info(&format!("update {} installed; restarting", update.version));
    // Runs the app's own exit path (`RunEvent::Exit`), then starts the new version.
    app.restart()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::thread::JoinHandle;

    use base64::Engine as _;
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};
    use tauri_plugin_updater::UpdaterExt;

    use super::*;

    const TEST_PUBKEY: &str = include_str!("../tests/fixtures/updater/test-key.pub");
    const TEST_SIGNATURE: &str = include_str!("../tests/fixtures/updater/artifact.bin.sig");
    const ARTIFACT: &[u8] = include_bytes!("../tests/fixtures/updater/artifact.bin");

    fn conf() -> serde_json::Value {
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap()
    }

    // ---- the guard ---------------------------------------------------------------------------

    #[test]
    fn an_install_is_refused_while_a_recording_runs_is_paused_or_saves() {
        for busy in [StateLabel::Recording, StateLabel::Paused, StateLabel::Stopping] {
            assert_eq!(refuse_install(busy), Some("Finish the recording to update."));
        }
        for free in [StateLabel::Idle, StateLabel::SetupNeeded] {
            assert_eq!(refuse_install(free), None);
        }
    }

    #[test]
    fn a_second_install_cannot_start_while_one_runs() {
        let flag = AtomicBool::new(false);
        let first = Installing::start(&flag).unwrap();
        assert_eq!(Installing::start(&flag).err(), Some(ALREADY_INSTALLING));
        drop(first);
        assert!(Installing::start(&flag).is_ok(), "the flag is released when the install ends");
    }

    // ---- config sanity -----------------------------------------------------------------------

    #[test]
    fn the_config_carries_the_public_key_the_endpoint_and_updater_artifacts() {
        let conf = conf();
        let updater = &conf["plugins"]["updater"];
        assert_eq!(
            updater["endpoints"],
            serde_json::json!(["https://github.com/nayudayo/bruha-meeting-recorder/releases/latest/download/latest.json"])
        );
        assert_eq!(updater["windows"]["installMode"], "passive");
        assert_eq!(conf["bundle"]["createUpdaterArtifacts"], true);
        assert!(updater.get("dangerousInsecureTransportProtocol").is_none(), "https only");
        assert!(updater.get("dangerousAcceptInvalidCerts").is_none());
        assert_eq!(conf["version"], env!("CARGO_PKG_VERSION"), "tauri.conf.json and Cargo.toml agree");
        assert_eq!(conf["version"], "0.2.0");
    }

    #[test]
    fn the_public_key_in_the_config_is_a_well_formed_minisign_key() {
        let key = conf()["plugins"]["updater"]["pubkey"].as_str().unwrap().to_string();
        let text = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(&key).unwrap()).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("untrusted comment: minisign public key: 78BB5C180058DA0E"));
        let key_line = lines.next().unwrap();
        minisign_verify::PublicKey::from_base64(key_line).expect("a minisign public key");
    }

    #[test]
    fn the_window_is_not_granted_the_updater_plugin() {
        for file in [include_str!("../capabilities/main.json"), include_str!("../capabilities/default.json")] {
            assert!(!file.contains("updater"), "{file}");
        }
    }

    // ---- a local release feed ----------------------------------------------------------------

    /// A tiny HTTP server: path -> (status, body). It counts the requests it answers.
    struct Feed {
        addr: SocketAddr,
        hits: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Feed {
        fn serve(routes: Vec<(&'static str, u16, Vec<u8>)>) -> Feed {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let (h, s) = (hits.clone(), stop.clone());
            let thread = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if s.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(mut stream) = stream else { continue };
                    h.fetch_add(1, Ordering::SeqCst);
                    let path = request_path(&mut stream);
                    let (status, body) = routes
                        .iter()
                        .find(|(p, _, _)| *p == path)
                        .map_or((404, b"not found".to_vec()), |(_, status, body)| (*status, body.clone()));
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                }
            });
            Feed { addr, hits, stop, thread: Some(thread) }
        }

        fn url(&self, path: &str) -> url::Url {
            format!("http://{}{path}", self.addr).parse().unwrap()
        }

        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }

    impl Drop for Feed {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(self.addr);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn request_path(stream: &mut TcpStream) -> String {
        let mut seen = Vec::new();
        let mut chunk = [0_u8; 512];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => seen.extend_from_slice(&chunk[..n]),
            }
        }
        let line = String::from_utf8_lossy(&seen);
        line.split_whitespace().nth(1).unwrap_or("/").to_string()
    }

    /// A `latest.json` the way the release workflow writes it, with one platform ("test").
    fn latest_json(version: &str, artifact_url: &url::Url, signature: &str) -> Vec<u8> {
        serde_json::json!({
            "version": version,
            "notes": "test",
            "pub_date": "2026-12-04T09:00:00Z",
            "platforms": { "test": { "url": artifact_url.as_str(), "signature": signature.trim() } }
        })
        .to_string()
        .into_bytes()
    }

    /// An app with the updater plugin, trusting `pubkey`, running as version 0.1.0.
    fn updater_app(pubkey: &str) -> tauri::App<MockRuntime> {
        let mut context = mock_context(noop_assets());
        context
            .config_mut()
            .plugins
            .0
            .insert("updater".into(), serde_json::json!({ "pubkey": pubkey.trim(), "endpoints": [] }));
        mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .expect("a mock app with the updater plugin")
    }

    fn updater_for(app: &tauri::App<MockRuntime>, feed: &Feed) -> tauri_plugin_updater::Updater {
        app.updater_builder()
            .target("test")
            .endpoints(vec![feed.url("/latest.json")])
            .unwrap()
            .build()
            .unwrap()
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tauri::async_runtime::block_on(f)
    }

    /// The error of a check that must fail (`Update` has no `Debug`, so `unwrap_err` is out).
    fn check_error(updater: &tauri_plugin_updater::Updater) -> UpdaterError {
        match block_on(updater.check()) {
            Err(e) => e,
            Ok(_) => panic!("the check should have failed"),
        }
    }

    #[test]
    fn an_older_build_is_offered_the_newer_version_from_the_feed() {
        let artifact = Feed::serve(vec![]);
        let feed = Feed::serve(vec![(
            "/latest.json",
            200,
            latest_json("0.2.0", &artifact.url("/app.tar.gz"), TEST_SIGNATURE),
        )]);
        let app = updater_app(TEST_PUBKEY);
        assert_eq!(app.package_info().version.to_string(), "0.1.0", "the mock app is the older build");
        let update = block_on(updater_for(&app, &feed).check()).unwrap().expect("0.1.0 is offered 0.2.0");
        assert_eq!((update.current_version.as_str(), update.version.as_str()), ("0.1.0", "0.2.0"));
        assert_eq!(info_of(&update), UpdateInfo { version: "0.2.0".into() });
    }

    #[test]
    fn the_same_or_an_older_feed_version_offers_nothing() {
        let artifact = Feed::serve(vec![]);
        for version in ["0.1.0", "0.0.9"] {
            let feed = Feed::serve(vec![(
                "/latest.json",
                200,
                latest_json(version, &artifact.url("/app.tar.gz"), TEST_SIGNATURE),
            )]);
            let app = updater_app(TEST_PUBKEY);
            assert!(block_on(updater_for(&app, &feed).check()).unwrap().is_none(), "{version}");
        }
    }

    #[test]
    fn a_missing_feed_a_down_server_and_a_missing_platform_each_give_one_sentence() {
        let app = updater_app(TEST_PUBKEY);

        let empty = Feed::serve(vec![]);
        let err = check_error(&updater_for(&app, &empty));
        assert_eq!(describe(&err), "No update information is published yet. Try again later.");

        let down = Feed::serve(vec![]);
        let url = down.url("/latest.json");
        drop(down);
        let updater = app.updater_builder().target("test").endpoints(vec![url]).unwrap().build().unwrap();
        let err = check_error(&updater);
        assert_eq!(describe(&err), "The update server did not answer. Check your connection and try again.");

        let other = Feed::serve(vec![(
            "/latest.json",
            200,
            serde_json::json!({
                "version": "0.2.0",
                "platforms": { "other-os": { "url": "http://127.0.0.1:1/x", "signature": TEST_SIGNATURE.trim() } }
            })
            .to_string()
            .into_bytes(),
        )]);
        let err = check_error(&updater_for(&app, &other));
        assert_eq!(describe(&err), "There is no update for this computer yet.");
    }

    // ---- the signature -----------------------------------------------------------------------

    #[test]
    fn the_signed_fixture_kept_its_bytes_in_this_checkout() {
        // A checkout that turns LF into CRLF changes the bytes the signature covers (.gitattributes).
        assert!(!ARTIFACT.contains(&b'\r'), "artifact.bin has CR bytes: check .gitattributes");
    }

    fn tampered() -> Vec<u8> {
        let mut bytes = ARTIFACT.to_vec();
        bytes[10] ^= 0x01;
        bytes
    }

    /// The updater and the app's own model downloader share one `reqwest`, with two TLS back ends
    /// compiled in. This makes the real request, so a missing or ambiguous TLS provider shows up as a
    /// panic here and not on a user's first check. It needs the network, so it is `#[ignore]`d:
    /// `cargo test -p bruha-recorder --lib https -- --ignored`. Before the first release the feed does
    /// not exist (a 404 is the expected answer); after it, the check answers with an update or none.
    #[test]
    #[ignore = "makes a real request to github.com"]
    fn a_real_https_request_to_the_feed_gets_an_answer_and_no_tls_panic() {
        let production: url::Url = conf()["plugins"]["updater"]["endpoints"][0].as_str().unwrap().parse().unwrap();
        let app = updater_app(TEST_PUBKEY);
        let updater = app.updater_builder().endpoints(vec![production]).unwrap().build().unwrap();
        match block_on(updater.check()) {
            Ok(_) => {}
            Err(UpdaterError::ReleaseNotFound) => {}
            Err(other) => panic!("the real feed answered with {other}"),
        }
    }

    #[test]
    fn a_download_signed_by_the_trusted_key_verifies_and_one_changed_byte_does_not() {
        let artifact = Feed::serve(vec![
            ("/good.tar.gz", 200, ARTIFACT.to_vec()),
            ("/bad.tar.gz", 200, tampered()),
        ]);
        let app = updater_app(TEST_PUBKEY);
        let check = |name: &str| {
            let feed = Feed::serve(vec![(
                "/latest.json",
                200,
                latest_json("0.2.0", &artifact.url(name), TEST_SIGNATURE),
            )]);
            block_on(updater_for(&app, &feed).check()).unwrap().unwrap()
        };

        let good = check("/good.tar.gz");
        let bytes = block_on(good.download(|_, _| {}, || {})).expect("a good download verifies");
        assert_eq!(bytes, ARTIFACT);
        good.verify(&bytes).unwrap();
        assert!(good.verify(&tampered()).is_err(), "verify refuses a changed byte");

        let bad = check("/bad.tar.gz");
        let err = block_on(bad.download(|_, _| {}, || {})).expect_err("a changed byte is refused");
        assert!(matches!(err, UpdaterError::Minisign(_)), "{err:?}");
        assert_eq!(describe(&err), "The update did not pass its security check, so it was not installed.");
    }

    #[test]
    fn the_real_public_key_refuses_a_download_signed_by_another_key() {
        let artifact = Feed::serve(vec![("/good.tar.gz", 200, ARTIFACT.to_vec())]);
        let feed = Feed::serve(vec![(
            "/latest.json",
            200,
            latest_json("0.2.0", &artifact.url("/good.tar.gz"), TEST_SIGNATURE),
        )]);
        let production = conf()["plugins"]["updater"]["pubkey"].as_str().unwrap().to_string();
        let app = updater_app(&production);
        let update = block_on(updater_for(&app, &feed).check()).unwrap().unwrap();
        let err = block_on(update.download(|_, _| {}, || {})).expect_err("the test key is not trusted");
        assert!(matches!(err, UpdaterError::Minisign(_)), "{err:?}");
    }

    // ---- the install, with the recording guard ------------------------------------------------

    struct Offer {
        artifact: Feed,
        feed: Feed,
        app: tauri::App<MockRuntime>,
    }

    fn offer(artifact_path: &'static str) -> Offer {
        let artifact = Feed::serve(vec![
            ("/good.tar.gz", 200, ARTIFACT.to_vec()),
            ("/bad.tar.gz", 200, tampered()),
        ]);
        let feed = Feed::serve(vec![(
            "/latest.json",
            200,
            latest_json("0.2.0", &artifact.url(artifact_path), TEST_SIGNATURE),
        )]);
        Offer { artifact, feed, app: updater_app(TEST_PUBKEY) }
    }

    #[test]
    fn an_install_while_a_recording_runs_downloads_nothing_and_installs_nothing() {
        let o = offer("/good.tar.gz");
        let update = block_on(updater_for(&o.app, &o.feed).check()).unwrap().unwrap();
        let before = o.artifact.hits();
        for busy in [StateLabel::Recording, StateLabel::Paused, StateLabel::Stopping] {
            let installed = AtomicBool::new(false);
            let err = block_on(run_install(
                &update,
                || busy,
                |_| {},
                |_, _| {
                    installed.store(true, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap_err();
            assert_eq!(err.sentence(), "Finish the recording to update.");
            assert!(!installed.load(Ordering::SeqCst), "{busy:?}");
        }
        assert_eq!(o.artifact.hits(), before, "no download was started");
    }

    #[test]
    fn a_recording_that_starts_during_the_download_stops_the_install() {
        let o = offer("/good.tar.gz");
        let update = block_on(updater_for(&o.app, &o.feed).check()).unwrap().unwrap();
        let reads = AtomicUsize::new(0);
        let installed = AtomicBool::new(false);
        let err = block_on(run_install(
            &update,
            // Idle at the first read, recording at the second (right before the install).
            || if reads.fetch_add(1, Ordering::SeqCst) == 0 { StateLabel::Idle } else { StateLabel::Recording },
            |_| {},
            |_, _| {
                installed.store(true, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap_err();
        assert_eq!(err.sentence(), "Finish the recording to update.");
        assert!(!installed.load(Ordering::SeqCst));
    }

    #[test]
    fn an_idle_install_reports_progress_to_the_end_and_hands_over_the_verified_bytes() {
        let o = offer("/good.tar.gz");
        let update = block_on(updater_for(&o.app, &o.feed).check()).unwrap().unwrap();
        let mut events = Vec::new();
        let mut handed = None;
        block_on(run_install(&update, || StateLabel::Idle, |p| events.push(p), |_, bytes| {
            handed = Some(bytes.to_vec());
            Ok(())
        }))
        .unwrap();
        assert_eq!(handed.as_deref(), Some(ARTIFACT));
        let last_download = events.iter().rev().find(|p| p.phase == "downloading").expect("download progress");
        assert_eq!((last_download.done, last_download.total), (ARTIFACT.len() as u64, Some(ARTIFACT.len() as u64)));
        assert_eq!(events.last().map(|p| p.phase), Some("installing"));
    }

    #[test]
    fn a_tampered_download_is_never_installed() {
        let o = offer("/bad.tar.gz");
        let update = block_on(updater_for(&o.app, &o.feed).check()).unwrap().unwrap();
        let installed = AtomicBool::new(false);
        let err = block_on(run_install(&update, || StateLabel::Idle, |_| {}, |_, _| {
            installed.store(true, Ordering::SeqCst);
            Ok(())
        }))
        .unwrap_err();
        assert_eq!(err.sentence(), "The update did not pass its security check, so it was not installed.");
        assert!(!installed.load(Ordering::SeqCst));
    }
}
