//! The upload worker's retry contract against the real local bruhaOS stack (Task 18). Compiled only
//! with `--features contract-test`, which adds the hook that rewrites a `PUT` before it is sent.
//!
//! Every test is `#[ignore]`: it runs only with `--ignored`, and then needs
//!
//! - `BRUHA_E2E_SERVER`: the bruhaOS address, `os.localhost` or `127.0.0.1` only;
//! - `BRUHA_E2E_ENV_FILE`: a file of `KEY=value` lines with `BRUHA_E2E_KEY_A`…`_E` and
//!   `BRUHA_E2E_DELETED_CLIENT_ID` (`node web/playwright/recordingsSeed.mjs --contract > file`).
//!
//! Each case has its own key and its own client recording id, so the cases are independent and run
//! in parallel. The keys are never printed.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use chrono::{Duration as ChronoDuration, Local, SecondsFormat};
use recorder_core::manifest::{
    ManifestStatus, RecordingManifest, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry,
    write_atomic,
};
use recorder_core::naming::TrackKind;
use recorder_core::upload::{
    ERR_KEY_REJECTED, ItemState, MSG_DELETED, PutRequest, PutTransform, RunOutcome, Timeouts,
    UploadQueue, WorkerSettings, create_body, files_on_disk, http_client, run_once_with,
};
use uuid::Uuid;

const MIC_BYTES: usize = 4_000;
const MEETING_BYTES: usize = 6_000;
const TRUNCATE_BY: usize = 1_024;
/// Retry waits longer than this are not waited out: the case fails instead of hanging.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const MAX_RUNS: usize = 5;

struct Env {
    server: String,
    values: HashMap<String, String>,
}

/// The server address and the seeded values, read once. Fails loudly when anything is missing or
/// the server is not local.
fn env() -> &'static Env {
    static ENV: OnceLock<Env> = OnceLock::new();
    ENV.get_or_init(|| {
        let server = std::env::var("BRUHA_E2E_SERVER")
            .expect("set BRUHA_E2E_SERVER, for example http://os.localhost:3201");
        let file = std::env::var("BRUHA_E2E_ENV_FILE")
            .expect("set BRUHA_E2E_ENV_FILE to the output of recordingsSeed.mjs --contract");
        let url = reqwest::Url::parse(&server).expect("BRUHA_E2E_SERVER is not a web address");
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        assert!(
            host == "os.localhost" || host == "127.0.0.1",
            "refusing {host}: the contract pass talks to the local stack only"
        );
        let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("cannot read {file}: {e}"));
        let values = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        Env { server: server.trim_end_matches('/').to_string(), values }
    })
}

fn value(name: &str) -> String {
    env()
        .values
        .get(name)
        .cloned()
        .unwrap_or_else(|| panic!("{name} is missing from BRUHA_E2E_ENV_FILE"))
}

struct Rec {
    dir: PathBuf,
    manifest_path: PathBuf,
    manifest: RecordingManifest,
}

impl Drop for Rec {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// One fresh synthetic folder: two audio tracks and `recording.json`, no speaker files. The audio
/// is filler bytes, which is all the server checks (names and sizes).
fn recording(case: &str, client_recording_id: Uuid) -> Rec {
    let base = format!("2026-12-02 10.00 contract {case} {}", &Uuid::new_v4().to_string()[..8]);
    let dir = std::env::temp_dir().join(format!("rc-contract-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let mic = format!("{base} - mic.ogg");
    let meeting = format!("{base} - meeting.ogg");
    fs::write(dir.join(&mic), vec![1u8; MIC_BYTES]).unwrap();
    fs::write(dir.join(&meeting), vec![2u8; MEETING_BYTES]).unwrap();
    let ended = Local::now().fixed_offset();
    let started = ended - ChronoDuration::seconds(60);
    let track = |kind, filename: &str, bytes: usize| TrackEntry {
        kind,
        part: 1,
        filename: filename.to_string(),
        bytes: bytes as u64,
        duration_ms: 60_000,
    };
    let manifest = RecordingManifest {
        schema_version: SCHEMA_VERSION,
        client_recording_id,
        title: format!("E2E contract {case}"),
        source: Source::Manual,
        meet_session: None,
        started_at: started.to_rfc3339_opts(SecondsFormat::Secs, false),
        ended_at: Some(ended.to_rfc3339_opts(SecondsFormat::Secs, false)),
        duration_ms: 60_000,
        pauses: vec![],
        tracks: vec![
            track(TrackKind::Mic, &mic, MIC_BYTES),
            track(TrackKind::Meeting, &meeting, MEETING_BYTES),
        ],
        mixed: vec![],
        mic_gaps: vec![],
        speaker_source: SpeakerSource::None,
        warnings: vec![],
        status: ManifestStatus::Complete,
    };
    let manifest_path = dir.join(format!("{base} - recording.json"));
    write_atomic(&manifest_path, &manifest).unwrap();
    Rec { dir, manifest_path, manifest }
}

/// What the `PUT` hook saw: the failed-tries count on each call, in order.
#[derive(Clone, Default)]
struct PutLog(Arc<Mutex<Vec<u32>>>);

impl PutLog {
    fn record(&self, request: &PutRequest) {
        self.0.lock().unwrap().push(request.attempt);
    }

    fn attempts(&self) -> Vec<u32> {
        self.0.lock().unwrap().clone()
    }
}

/// Drives the shared worker until the recording reaches a terminal state: `Uploaded`, `Dropped`,
/// or a `Failed` that waits for a manual retry. A retry wait longer than [`LONGEST_WAIT`] fails the
/// case.
fn drive(rec: &Rec, key: &str, mut transform: PutTransform) -> (RunOutcome, UploadQueue) {
    let queue_path = rec.dir.join("upload-queue.json");
    let mut queue = UploadQueue::new(queue_path);
    queue.enqueue(rec.manifest_path.clone());
    let client = http_client(Timeouts::default());
    let settings =
        WorkerSettings { server_url: Some(env().server.clone()), key: Some(key.to_string()) };
    for _ in 0..MAX_RUNS {
        let outcome = run_once_with(
            &mut queue,
            &client,
            &settings,
            SystemTime::now(),
            &mut |_| {},
            Some(&mut transform),
        );
        let wait = queue.items().iter().find_map(|item| match &item.state {
            ItemState::Failed { next_at: Some(at), .. } => {
                Some(at.duration_since(SystemTime::now()).unwrap_or_default())
            }
            _ => None,
        });
        match (&outcome, wait) {
            (RunOutcome::Failed(..), Some(wait)) => {
                assert!(wait <= LONGEST_WAIT, "{outcome:?}: the worker wants to wait {wait:?}");
                std::thread::sleep(wait);
            }
            _ => return (outcome, queue),
        }
    }
    panic!("no terminal state after {MAX_RUNS} runs");
}

/// Repeats `create` for the same recording and returns `(status, uploads still to send)`. A
/// finished recording answers 200 with nothing left to send, which is how the server's state is
/// read without a database connection.
fn create_again(rec: &Rec, key: &str) -> (u16, usize) {
    let files = files_on_disk(&rec.dir, &rec.manifest).expect("the folder is intact");
    let body = create_body(&rec.manifest, &files);
    let client = http_client(Timeouts::default());
    let response = client
        .post(format!("{}/api/recordings", env().server))
        .bearer_auth(key)
        .json(&body)
        .send()
        .expect("the local server answers");
    let status = response.status().as_u16();
    let answer: serde_json::Value = response.json().expect("create answers JSON");
    let left = answer["uploads"].as_array().map_or(usize::MAX, Vec::len);
    (status, left)
}

fn assert_uploaded(outcome: &RunOutcome, rec: &Rec) {
    assert_eq!(
        outcome,
        &RunOutcome::Uploaded(rec.manifest.client_recording_id),
        "the recording ends Uploaded"
    );
}

/// Changes one character in the middle of the first URL's `token`, so Storage rejects the `PUT`.
fn tamper_token(url: &mut String) {
    let start = url.find("token=").expect("the signed URL carries a token") + "token=".len();
    let end = url[start..].find('&').map_or(url.len(), |n| start + n);
    assert!(end - start > 20, "the token is too short to tamper with");
    let mut at = start + (end - start) / 2;
    while url.as_bytes()[at] == b'.' {
        at += 1;
    }
    let replacement = if url.as_bytes()[at] == b'A' { "B" } else { "A" };
    url.replace_range(at..=at, replacement);
}

#[test]
#[ignore = "needs the local stack: see the file header"]
fn a_plain_recording_uploads_and_the_server_holds_it_ready() {
    let rec = recording("a", Uuid::new_v4());
    let key = value("BRUHA_E2E_KEY_A");
    let puts = PutLog::default();
    let log = puts.clone();
    let (outcome, _) = drive(&rec, &key, Box::new(move |r| log.record(r)));
    assert_uploaded(&outcome, &rec);
    assert_eq!(puts.attempts(), vec![0, 0, 0], "mic, meeting, recording.json: one PUT each");
    let (status, left) = create_again(&rec, &key);
    assert_eq!((status, left), (200, 0), "the server holds every file as ready");
}

#[test]
#[ignore = "needs the local stack: see the file header"]
fn a_rejected_put_url_is_refreshed_and_the_second_pass_uploads() {
    let rec = recording("b", Uuid::new_v4());
    let key = value("BRUHA_E2E_KEY_B");
    let puts = PutLog::default();
    let log = puts.clone();
    let mut first = true;
    let (outcome, _) = drive(
        &rec,
        &key,
        Box::new(move |r| {
            log.record(r);
            if std::mem::take(&mut first) {
                tamper_token(&mut r.url);
            }
        }),
    );
    assert_uploaded(&outcome, &rec);
    let attempts = puts.attempts();
    assert_eq!(attempts[0], 0, "the tampered PUT is the first try");
    assert!(attempts.len() >= 4, "one rejected PUT, then every file again: {attempts:?}");
    assert!(attempts[1..].iter().all(|a| *a == 1), "exactly one refresh: {attempts:?}");
    assert_eq!(create_again(&rec, &key), (200, 0));
}

#[test]
#[ignore = "needs the local stack: see the file header"]
fn a_short_put_is_a_size_mismatch_and_the_repeat_uploads_the_full_file() {
    let rec = recording("c", Uuid::new_v4());
    let key = value("BRUHA_E2E_KEY_C");
    let puts = PutLog::default();
    let log = puts.clone();
    // The first PUT big enough to lose 1 KB: recording.json is smaller than that and may go first.
    let mut cut = false;
    let (outcome, _) = drive(
        &rec,
        &key,
        Box::new(move |r| {
            log.record(r);
            if !cut && r.body.len() > TRUNCATE_BY {
                cut = true;
                let keep = r.body.len() - TRUNCATE_BY;
                r.body.truncate(keep);
            }
        }),
    );
    assert_uploaded(&outcome, &rec);
    let attempts = puts.attempts();
    assert_eq!(attempts.iter().max(), Some(&1), "exactly one repeat create: {attempts:?}");
    assert!(attempts.windows(2).all(|w| w[0] <= w[1]), "the repeat comes after the cut: {attempts:?}");
    // The server's own size check passed on the repeat, so every file is ready at its full size.
    assert_eq!(create_again(&rec, &key), (200, 0));
}

#[test]
#[ignore = "needs the local stack: see the file header"]
fn a_revoked_key_fails_with_the_replace_it_message_and_sends_nothing() {
    let rec = recording("d", Uuid::new_v4());
    let key = value("BRUHA_E2E_KEY_D");
    let puts = PutLog::default();
    let log = puts.clone();
    let (outcome, queue) = drive(&rec, &key, Box::new(move |r| log.record(r)));
    assert_eq!(
        outcome,
        RunOutcome::Failed(rec.manifest.client_recording_id, ERR_KEY_REJECTED.to_string())
    );
    assert!(puts.attempts().is_empty(), "no PUT is sent for a key the server refused");
    assert!(
        matches!(queue.items()[0].state, ItemState::Failed { next_at: None, .. }),
        "a refused key waits for the user, not for a timer"
    );
    // No row was made: a repeat create with the same revoked key is refused again.
    let files = files_on_disk(&rec.dir, &rec.manifest).unwrap();
    let status = http_client(Timeouts::default())
        .post(format!("{}/api/recordings", env().server))
        .bearer_auth(&key)
        .json(&create_body(&rec.manifest, &files))
        .send()
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 401);
}

#[test]
#[ignore = "needs the local stack: see the file header"]
fn a_deleted_recording_is_dropped_and_nothing_is_sent() {
    let deleted: Uuid = value("BRUHA_E2E_DELETED_CLIENT_ID").parse().expect("a UUID");
    let rec = recording("e", deleted);
    let key = value("BRUHA_E2E_KEY_E");
    let puts = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&puts);
    let (outcome, queue) = drive(
        &rec,
        &key,
        Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );
    assert_eq!(outcome, RunOutcome::Dropped(deleted, MSG_DELETED.to_string()));
    assert_eq!(puts.load(Ordering::SeqCst), 0, "no PUT is sent for a deleted recording");
    assert!(matches!(queue.items()[0].state, ItemState::Dropped { .. }));
}
