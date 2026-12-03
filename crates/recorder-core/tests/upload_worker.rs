//! The upload worker against a local fake HTTP server: the whole `create → PUT → confirm →
//! complete` exchange, the retry and refresh paths, and the files the worker lists.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use recorder_core::manifest::{
    ManifestStatus, RecordingManifest, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry,
    write_atomic,
};
use recorder_core::encoder::{EncoderOpts, PartRoller};
use recorder_core::naming::TrackKind;
use recorder_core::upload::{
    AudioSet, ERR_DAILY_LIMIT, ERR_FILE_MISSING, ERR_KEY_REJECTED, ItemJob, ItemState, MSG_DELETED,
    MSG_NOT_ON_SERVER, MSG_TOO_MANY_TRANSCRIPTS, MSG_TRANSCRIPT_RECORDING_GONE, MSG_TRANSCRIPT_TOO_LARGE, MissingFile, RunOutcome,
    Timeouts, UploadEvent, UploadProgress, UploadQueue, WorkerSettings, create_body,
    files_on_disk, http_client, read_server_id, run_once, run_once_observed,
};
use uuid::Uuid;

const KEY: &str = "bos_rec_0123456789abcdefghijklmnopqrstuvwxyzABCDEFG";
const PUT_REAL_400: &str =
    r#"{"statusCode":"400","error":"InvalidJWT","message":"signature verification failed","code":"InvalidJWT"}"#;

// ---------------------------------------------------------------------------------------------
// A fake bruhaOS and Storage
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    /// The path with every UUID segment shown as `:id`, and no query.
    route: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

#[derive(Clone)]
struct Reply {
    status: u16,
    body: String,
    headers: Vec<(String, String)>,
    /// How long the server waits before it answers.
    delay: Duration,
}

fn reply(status: u16, body: &str) -> Reply {
    Reply { status, body: body.to_string(), headers: Vec::new(), delay: Duration::ZERO }
}

struct FakeServer {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    script: Arc<Mutex<HashMap<String, VecDeque<Reply>>>>,
    stop: Arc<AtomicBool>,
}

impl FakeServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let script: Arc<Mutex<HashMap<String, VecDeque<Reply>>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (seen_t, script_t, stop_t) = (seen.clone(), script.clone(), stop.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_t.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                serve(stream, &seen_t, &script_t);
            }
        });
        Self { port, seen, script, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Queues answers for one route (`"POST /api/recordings"`, `"PUT /put/1"`).
    fn on(&self, route: &str, replies: Vec<Reply>) {
        self.script.lock().unwrap().entry(route.to_string()).or_default().extend(replies);
    }

    /// A `create` answer that hands out one signed URL per `(kind, part)`, numbered from `first`.
    fn created(&self, uploads: &[(&str, u32)], first: usize) -> Reply {
        let list: Vec<String> = uploads
            .iter()
            .enumerate()
            .map(|(i, (kind, part))| {
                format!(
                    r#"{{"fileId":"{}","kind":"{kind}","part":{part},"signedUrl":"http://127.0.0.1:{}/put/{}?token=t"}}"#,
                    Uuid::new_v4(),
                    self.port,
                    first + i
                )
            })
            .collect();
        reply(201, &format!(r#"{{"recordingId":"{}","uploads":[{}]}}"#, Uuid::new_v4(), list.join(",")))
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn count(&self, route: &str) -> usize {
        self.seen().iter().filter(|s| format!("{} {}", s.method, s.route) == route).count()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn serve(
    mut stream: TcpStream,
    seen: &Mutex<Vec<Seen>>,
    script: &Mutex<HashMap<String, VecDeque<Reply>>>,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).unwrap();

    let path = target.split('?').next().unwrap_or("");
    let route: Vec<String> = path
        .split('/')
        .map(|s| if Uuid::parse_str(s).is_ok() { ":id".to_string() } else { s.to_string() })
        .collect();
    let route = route.join("/");
    seen.lock().unwrap().push(Seen { method: method.clone(), route: route.clone(), headers, body });
    let answer = script
        .lock()
        .unwrap()
        .get_mut(&format!("{method} {route}"))
        .and_then(VecDeque::pop_front)
        .unwrap_or_else(|| reply(599, r#"{"error":"unscripted"}"#));
    std::thread::sleep(answer.delay);
    let mut out = format!(
        "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n",
        answer.status,
        answer.body.len()
    );
    for (k, v) in &answer.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(answer.body.as_bytes());
}

// ---------------------------------------------------------------------------------------------
// A recording on disk
// ---------------------------------------------------------------------------------------------

struct Rec {
    dir: PathBuf,
    manifest_path: PathBuf,
    manifest: RecordingManifest,
}

const BASE: &str = "2026-12-01 14.30 Weekly sync";

fn track(kind: TrackKind, part: u32, filename: &str, bytes: u64) -> TrackEntry {
    TrackEntry { kind, part, filename: filename.to_string(), bytes, duration_ms: 5_000 }
}

fn recording(speakers: bool) -> Rec {
    let dir = std::env::temp_dir().join(format!("rc-upload-it-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let mic = format!("{BASE} - mic.ogg");
    let meeting = format!("{BASE} - meeting.ogg");
    fs::write(dir.join(&mic), vec![1u8; 4_000]).unwrap();
    fs::write(dir.join(&meeting), vec![2u8; 6_000]).unwrap();
    if speakers {
        fs::write(dir.join(format!("{BASE} - speakers.vtt")), b"WEBVTT\n").unwrap();
        fs::write(dir.join(format!("{BASE} - speakers.jsonl")), b"{}\n").unwrap();
    }
    let manifest = RecordingManifest {
        schema_version: SCHEMA_VERSION,
        client_recording_id: Uuid::new_v4(),
        title: "Weekly sync".into(),
        source: if speakers { Source::Meet } else { Source::Manual },
        meet_session: speakers.then(|| "abc-defg-hij".to_string()),
        started_at: "2026-12-01T14:30:05+08:00".into(),
        ended_at: Some("2026-12-01T15:22:10+08:00".into()),
        duration_ms: 3_125_000,
        pauses: vec![],
        tracks: vec![track(TrackKind::Mic, 1, &mic, 4_000), track(TrackKind::Meeting, 1, &meeting, 6_000)],
        mixed: vec![],
        mic_gaps: vec![],
        speaker_source: if speakers { SpeakerSource::Captions } else { SpeakerSource::None },
        warnings: vec![],
        status: ManifestStatus::Complete,
    };
    let manifest_path = dir.join(format!("{BASE} - recording.json"));
    write_atomic(&manifest_path, &manifest).unwrap();
    Rec { dir, manifest_path, manifest }
}

impl Drop for Rec {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Rig {
    server: FakeServer,
    rec: Rec,
    queue: UploadQueue,
    queue_path: PathBuf,
    settings: WorkerSettings,
}

fn rig(speakers: bool) -> Rig {
    let server = FakeServer::start();
    let rec = recording(speakers);
    let queue_path = rec.dir.join("queue").join("upload-queue.json");
    let mut queue = UploadQueue::new(queue_path.clone());
    queue.enqueue(rec.manifest_path.clone());
    let settings = WorkerSettings { server_url: Some(server.url()), key: Some(KEY.to_string()) };
    Rig { server, rec, queue, queue_path, settings }
}

impl Rig {
    fn run_at(&mut self, now: SystemTime) -> RunOutcome {
        let client = http_client(Timeouts { connect: Duration::from_secs(5), overall: Duration::from_secs(20) });
        run_once(&mut self.queue, &client, &self.settings, now, &mut |_| {})
    }

    fn run(&mut self) -> RunOutcome {
        self.run_at(SystemTime::now())
    }

    fn state(&self) -> ItemState {
        self.queue.items()[0].state.clone()
    }

    fn ok_tail(&self, puts: &[usize]) {
        for n in puts {
            self.server.on(&format!("PUT /put/{n}"), vec![reply(200, r#"{"Key":"x"}"#)]);
            self.server.on(
                "POST /api/recordings/:id/files/:id/confirm",
                vec![reply(200, r#"{"status":"ready"}"#)],
            );
        }
        self.server.on("POST /api/recordings/:id/complete", vec![reply(200, r#"{"status":"ready"}"#)]);
    }
}

const THREE: [(&str, u32); 3] = [("mic", 1), ("meeting", 1), ("manifest", 1)];

// ---------------------------------------------------------------------------------------------
// What is listed
// ---------------------------------------------------------------------------------------------

#[test]
fn upload_create_body_for_a_manual_recording_lists_mic_meeting_and_manifest_only() {
    let rec = recording(false);
    let files = files_on_disk(&rec.dir, &rec.manifest).unwrap();
    let body = create_body(&rec.manifest, &files);
    let kinds: Vec<&str> = body["files"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["mic", "meeting", "manifest"]);
    assert_eq!(body["source"], "manual");
    assert!(body.get("meetCode").is_none());
    assert_eq!(body["files"][0]["contentType"], "audio/ogg");
    assert_eq!(body["files"][2]["contentType"], "application/json");
    assert_eq!(body["files"][0]["sizeBytes"], 4_000);
}

#[test]
fn upload_create_body_for_a_meet_recording_adds_the_speaker_files_and_the_meet_code() {
    let rec = recording(true);
    let files = files_on_disk(&rec.dir, &rec.manifest).unwrap();
    let body = create_body(&rec.manifest, &files);
    let kinds: Vec<&str> = body["files"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["mic", "meeting", "speakers_vtt", "speakers_jsonl", "manifest"]);
    assert_eq!(body["meetCode"], "abc-defg-hij");
    assert_eq!(body["source"], "meet");
    assert_eq!(body["clientRecordingId"], rec.manifest.client_recording_id.to_string());
    assert_eq!(body["startedAt"], "2026-12-01T14:30:05+08:00");
    assert_eq!(body["endedAt"], "2026-12-01T15:22:10+08:00");
    assert_eq!(body["durationMs"], 3_125_000);
}

#[test]
fn upload_create_body_skips_a_zero_byte_file() {
    let rec = recording(true);
    fs::write(rec.dir.join(format!("{BASE} - speakers.vtt")), b"").unwrap();
    let files = files_on_disk(&rec.dir, &rec.manifest).unwrap();
    assert!(files.iter().any(|f| f.kind == "speakers_vtt" && f.size_bytes == 0));
    let body = create_body(&rec.manifest, &files);
    let kinds: Vec<&str> = body["files"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap()).collect();
    assert!(!kinds.contains(&"speakers_vtt"), "{kinds:?}");
    assert!(kinds.contains(&"speakers_jsonl"));
}

#[test]
fn upload_files_on_disk_reports_a_deleted_track_part() {
    let rec = recording(false);
    fs::remove_file(rec.dir.join(format!("{BASE} - meeting.ogg"))).unwrap();
    assert_eq!(
        files_on_disk(&rec.dir, &rec.manifest),
        Err(MissingFile { name: format!("{BASE} - meeting.ogg") })
    );
}

#[test]
fn upload_files_on_disk_reports_a_missing_manifest_file_and_never_follows_a_path_out_of_the_folder() {
    let rec = recording(false);
    fs::remove_file(&rec.manifest_path).unwrap();
    assert!(files_on_disk(&rec.dir, &rec.manifest).is_err());

    let mut sneaky = rec.manifest.clone();
    sneaky.tracks[0].filename = "../../etc/passwd".into();
    assert!(files_on_disk(&rec.dir, &sneaky).is_err());
}

#[test]
fn upload_files_on_disk_finds_a_second_part_by_its_manifest_name() {
    let mut rec = recording(false);
    let part2 = format!("{BASE} - mic part 2.ogg");
    fs::write(rec.dir.join(&part2), vec![3u8; 100]).unwrap();
    rec.manifest.tracks.push(track(TrackKind::Mic, 2, &part2, 100));
    let files = files_on_disk(&rec.dir, &rec.manifest).unwrap();
    assert!(files.iter().any(|f| f.kind == "mic" && f.part == 2 && f.filename == part2));
}

// ---------------------------------------------------------------------------------------------
// The exchange
// ---------------------------------------------------------------------------------------------

#[test]
fn upload_sends_every_file_confirms_each_and_completes() {
    let mut rig = rig(false);
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2, 3]);
    let id = rig.queue.items()[0].id;
    assert_eq!(id, rig.rec.manifest.client_recording_id);

    let client = http_client(Timeouts::default());
    let mut reports: Vec<UploadProgress> = Vec::new();
    let out = run_once(&mut rig.queue, &client, &rig.settings, SystemTime::now(), &mut |p| reports.push(p));
    assert_eq!(out, RunOutcome::Uploaded(id));
    assert_eq!(rig.state(), ItemState::Done);

    // The queue file on disk shows Done.
    let on_disk = UploadQueue::load(&rig.queue_path).unwrap();
    assert_eq!(on_disk.items()[0].state, ItemState::Done);

    let seen = rig.server.seen();
    let order: Vec<String> = seen.iter().map(|s| format!("{} {}", s.method, s.route)).collect();
    assert_eq!(
        order,
        vec![
            "POST /api/recordings",
            "PUT /put/1",
            "POST /api/recordings/:id/files/:id/confirm",
            "PUT /put/2",
            "POST /api/recordings/:id/files/:id/confirm",
            "PUT /put/3",
            "POST /api/recordings/:id/files/:id/confirm",
            "POST /api/recordings/:id/complete",
        ]
    );
    // The key goes to bruhaOS and nowhere else; the file bytes go to the signed URL as sent.
    let key_header = format!("Bearer {KEY}");
    for s in &seen {
        let authorised = s.headers.get("authorization") == Some(&key_header);
        assert_eq!(authorised, s.method == "POST", "{} {}", s.method, s.route);
    }
    assert_eq!(seen[1].body, vec![1u8; 4_000]);
    assert_eq!(seen[1].headers["content-type"], "audio/ogg");
    assert_eq!(seen[3].body, vec![2u8; 6_000]);
    assert_eq!(seen[5].headers["content-type"], "application/json");
    let create: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(create["files"].as_array().unwrap().len(), 3);

    // Progress counts files from 1, and bytes only go up.
    assert!(reports.iter().any(|r| r.file_index == 1 && r.bytes_sent == 0));
    assert_eq!(reports.last().map(|r| (r.file_index, r.file_count)), Some((3, 3)));
    let last = reports.last().unwrap();
    assert_eq!(last.bytes_sent, last.bytes_total);
    assert!(reports.windows(2).all(|w| w[0].bytes_sent <= w[1].bytes_sent));
    assert!(reports.iter().all(|r| r.recording == id));
}

#[test]
fn upload_a_503_ends_the_run_and_waits_for_the_backoff_then_succeeds() {
    let mut rig = rig(false);
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![reply(503, r#"{"error":"storage_unavailable"}"#), created]);
    rig.ok_tail(&[1, 2, 3]);
    let now = SystemTime::now();

    let first = rig.run_at(now);
    assert!(matches!(first, RunOutcome::Failed(_, ref why) if why.contains("503")), "{first:?}");
    let ItemState::Failed { attempts, next_at, .. } = rig.state() else { panic!("not failed") };
    assert_eq!(attempts, 1);
    let next_at = next_at.expect("a retry time");
    assert!(next_at >= now && next_at <= now + Duration::from_secs(31));

    // Not due yet: nothing is sent.
    let before = rig.server.seen().len();
    let early = now - Duration::from_secs(1);
    assert_eq!(rig.run_at(early), RunOutcome::Idle);
    assert_eq!(rig.server.seen().len(), before);

    let id = rig.queue.items()[0].id;
    assert_eq!(rig.run_at(next_at), RunOutcome::Uploaded(id));
    assert_eq!(rig.state(), ItemState::Done);
}

#[test]
fn upload_a_401_is_not_retried_and_asks_for_a_new_key() {
    let mut rig = rig(false);
    rig.server.on("POST /api/recordings", vec![reply(401, r#"{"error":"unauthorized"}"#)]);
    let out = rig.run();
    assert!(matches!(out, RunOutcome::Failed(_, ref why) if why == ERR_KEY_REJECTED), "{out:?}");
    assert!(matches!(
        rig.state(),
        ItemState::Failed { ref last_error, next_at: None, .. } if last_error == ERR_KEY_REJECTED
    ));
    let sent = rig.server.seen().len();
    assert_eq!(rig.run_at(SystemTime::now() + Duration::from_secs(86_400)), RunOutcome::Idle);
    assert_eq!(rig.server.seen().len(), sent, "no request for a failure that needs the user");

    // A manual retry (the app does this after a new key is saved) queues it again.
    assert_eq!(rig.queue.retry_failed_with(ERR_KEY_REJECTED), 1);
    assert_eq!(rig.state(), ItemState::Queued);
}

#[test]
fn upload_a_daily_limit_on_create_fails_with_its_reason_and_waits_for_a_manual_retry() {
    let mut rig = rig(false);
    rig.server.on("POST /api/recordings", vec![reply(413, r#"{"error":"over_budget"}"#)]);
    let out = rig.run();
    assert!(matches!(out, RunOutcome::Failed(_, ref why) if why == ERR_DAILY_LIMIT), "{out:?}");
    assert!(matches!(rig.state(), ItemState::Failed { next_at: None, .. }));
}

#[test]
fn upload_a_put_400_from_an_expired_url_creates_again_and_puts_to_the_new_url() {
    let mut rig = rig(false);
    let first = rig.server.created(&THREE, 1);
    let second = rig.server.created(&THREE, 11);
    rig.server.on("POST /api/recordings", vec![first, second]);
    rig.server.on("PUT /put/1", vec![reply(400, PUT_REAL_400)]);
    rig.ok_tail(&[11, 12, 13]);
    let id = rig.queue.items()[0].id;
    assert_eq!(rig.run(), RunOutcome::Uploaded(id));
    assert_eq!(rig.server.count("POST /api/recordings"), 2);
    assert_eq!(rig.server.count("PUT /put/1"), 1, "never a second PUT to one URL");
    assert_eq!(rig.server.count("PUT /put/11"), 1);
}

#[test]
fn upload_a_confirm_size_mismatch_creates_again_and_puts_to_the_new_url() {
    let mut rig = rig(false);
    let first = rig.server.created(&THREE, 1);
    let second = rig.server.created(&THREE, 21);
    rig.server.on("POST /api/recordings", vec![first, second]);
    rig.server.on("PUT /put/1", vec![reply(200, "{}")]);
    rig.server.on(
        "POST /api/recordings/:id/files/:id/confirm",
        vec![reply(409, r#"{"error":"size_mismatch"}"#)],
    );
    rig.ok_tail(&[21, 22, 23]);
    let id = rig.queue.items()[0].id;
    assert_eq!(rig.run(), RunOutcome::Uploaded(id));
    assert_eq!(rig.server.count("PUT /put/1"), 1);
    assert_eq!(rig.server.count("PUT /put/21"), 1);
}

#[test]
fn upload_a_410_deleted_drops_the_recording_at_create_confirm_and_complete() {
    for stage in ["create", "confirm", "complete"] {
        let mut rig = rig(false);
        let gone = reply(410, r#"{"error":"deleted"}"#);
        match stage {
            "create" => rig.server.on("POST /api/recordings", vec![gone]),
            "confirm" => {
                let created = rig.server.created(&THREE, 1);
                rig.server.on("POST /api/recordings", vec![created]);
                rig.server.on("PUT /put/1", vec![reply(200, "{}")]);
                rig.server.on("POST /api/recordings/:id/files/:id/confirm", vec![gone]);
            }
            _ => {
                let created = rig.server.created(&THREE, 1);
                rig.server.on("POST /api/recordings", vec![created]);
                rig.ok_tail(&[1, 2, 3]);
                rig.server.script.lock().unwrap().remove("POST /api/recordings/:id/complete");
                rig.server.on("POST /api/recordings/:id/complete", vec![gone]);
            }
        }
        let id = rig.queue.items()[0].id;
        let reason = "Deleted on bruhaOS — not uploaded again".to_string();
        assert_eq!(rig.run(), RunOutcome::Dropped(id, reason.clone()), "{stage}");
        assert_eq!(rig.state(), ItemState::Dropped { reason }, "{stage}");

        // Never retried, and the Desktop copy is untouched.
        let sent = rig.server.seen().len();
        assert_eq!(rig.run_at(SystemTime::now() + Duration::from_secs(86_400)), RunOutcome::Idle);
        assert_eq!(rig.queue.retry_failed(), 0);
        assert_eq!(rig.server.seen().len(), sent, "{stage}");
        assert!(rig.rec.manifest_path.exists());
        assert!(rig.rec.dir.join(format!("{BASE} - mic.ogg")).exists());
        assert_eq!(UploadQueue::load(&rig.queue_path).unwrap().items()[0].state, rig.state());
    }
}

#[test]
fn upload_three_refresh_cycles_and_five_retries_end_failed_after_eight_attempts() {
    let mut rig = rig(false);
    // Pass 1: three bad PUTs (refresh each time), then a 503 on the fourth create → 4 attempts.
    let mut creates = Vec::new();
    for i in 0..3 {
        creates.push(rig.server.created(&THREE, 1 + i * 10));
        rig.server.on(&format!("PUT /put/{}", 1 + i * 10), vec![reply(403, "{}")]);
    }
    creates.push(reply(503, "{}"));
    // Four more runs, each answered with a 503 on create: attempts 5, 6, 7 and 8.
    for _ in 0..4 {
        creates.push(reply(503, "{}"));
    }
    rig.server.on("POST /api/recordings", creates);

    let mut now = SystemTime::now();
    let mut attempts_seen = Vec::new();
    for _ in 0..5 {
        let out = rig.run_at(now);
        assert!(matches!(out, RunOutcome::Failed(..)), "{out:?}");
        let ItemState::Failed { attempts, next_at, .. } = rig.state() else { panic!("not failed") };
        attempts_seen.push(attempts);
        match next_at {
            Some(at) => now = at,
            None => break,
        }
    }
    assert_eq!(attempts_seen, vec![4, 5, 6, 7, 8]);
    assert!(matches!(rig.state(), ItemState::Failed { attempts: 8, next_at: None, .. }));
    assert_eq!(rig.server.count("POST /api/recordings"), 8);
    assert_eq!(rig.run_at(now + Duration::from_secs(86_400)), RunOutcome::Idle);
}

#[test]
fn upload_a_429_retry_after_sets_the_next_try_to_that_many_seconds() {
    let mut rig = rig(false);
    let mut limited = reply(429, r#"{"error":"rate_limited"}"#);
    limited.headers.push(("Retry-After".into(), "45".into()));
    rig.server.on("POST /api/recordings", vec![limited]);
    let now = SystemTime::now();
    assert!(matches!(rig.run_at(now), RunOutcome::Failed(..)));
    let after = SystemTime::now();
    let ItemState::Failed { next_at: Some(at), .. } = rig.state() else { panic!("no retry time") };
    assert!(at >= now + Duration::from_secs(45) && at <= after + Duration::from_secs(45));
}

#[test]
fn upload_the_wait_counts_from_the_failure_not_from_the_start_of_the_run() {
    let mut rig = rig(false);
    let mut slow = reply(429, r#"{"error":"rate_limited"}"#);
    slow.headers.push(("Retry-After".into(), "1".into()));
    slow.delay = Duration::from_millis(1500);
    rig.server.on("POST /api/recordings", vec![slow]);
    let now = SystemTime::now();
    assert!(matches!(rig.run_at(now), RunOutcome::Failed(..)));
    let ItemState::Failed { next_at: Some(at), .. } = rig.state() else { panic!("no retry time") };
    assert!(at > SystemTime::now(), "the retry time is already in the past");
    assert_eq!(rig.run_at(SystemTime::now()), RunOutcome::Idle);
}

#[test]
fn upload_a_retry_that_would_pass_the_deadline_is_stored_as_the_deadline_and_requeued_on_launch() {
    let mut rig = rig(false);
    let mut limited = reply(429, r#"{"error":"rate_limited"}"#);
    limited.headers.push(("Retry-After".into(), "600".into()));
    rig.server.on("POST /api/recordings", vec![limited]);
    let id = rig.queue.items()[0].id;
    rig.queue.set_started_at(id, Some(SystemTime::now() - Duration::from_secs(6 * 3600 - 60)));
    let out = rig.run_at(SystemTime::now());
    assert!(matches!(out, RunOutcome::Failed(_, ref why) if !why.contains("6 hours")), "real reason kept: {out:?}");
    let ItemState::Failed { attempts, last_error, next_at: None } = rig.state() else {
        panic!("not stopped: {:?}", rig.state())
    };
    assert_eq!(attempts, 1);
    assert!(last_error.contains("6 hours"), "{last_error}");
    assert_eq!(rig.queue.requeue_exhausted(), 1);
    assert_eq!(rig.queue.items()[0].state, ItemState::Queued);
    assert_eq!(rig.queue.items()[0].started_at, None);
}

#[test]
fn upload_a_recording_still_failing_six_hours_after_its_first_try_stops_retrying() {
    let mut rig = rig(false);
    rig.server.on("POST /api/recordings", vec![reply(503, "{}")]);
    let t0 = SystemTime::now();
    assert!(matches!(rig.run_at(t0), RunOutcome::Failed(..)));
    assert!(matches!(rig.state(), ItemState::Failed { next_at: Some(_), .. }));

    let late = t0 + Duration::from_secs(6 * 3600 + 60);
    let out = rig.run_at(late);
    assert!(matches!(out, RunOutcome::Failed(_, ref why) if why.contains("6 hours")), "{out:?}");
    assert!(matches!(rig.state(), ItemState::Failed { next_at: None, .. }));
    assert_eq!(rig.server.count("POST /api/recordings"), 1, "no request after the deadline");
    // A manual retry starts the clock again.
    assert_eq!(rig.queue.retry_failed(), 1);
    assert_eq!(rig.queue.items()[0].started_at, None);
}

#[test]
fn upload_a_failure_remembers_which_file_was_in_flight() {
    let mut rig = rig(false);
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.server.on("PUT /put/1", vec![reply(400, r#"{"error":"invalid mime type"}"#)]);
    assert!(matches!(rig.run(), RunOutcome::Failed(..)));
    assert_eq!(rig.queue.items()[0].failed_file.as_deref(), Some("mic"));
}

#[test]
fn upload_a_create_answer_over_sixteen_kib_is_read_whole() {
    let mut rig = rig(false);
    let pad = "x".repeat(8_000);
    let list: Vec<String> = THREE
        .iter()
        .enumerate()
        .map(|(i, (kind, part))| {
            format!(
                r#"{{"fileId":"{}","kind":"{kind}","part":{part},"signedUrl":"http://127.0.0.1:{}/put/{}?token={pad}"}}"#,
                Uuid::new_v4(),
                rig.server.port,
                i + 1
            )
        })
        .collect();
    let big = reply(201, &format!(r#"{{"recordingId":"{}","uploads":[{}]}}"#, Uuid::new_v4(), list.join(",")));
    assert!(big.body.len() > 16 * 1024);
    rig.server.on("POST /api/recordings", vec![big]);
    rig.ok_tail(&[1, 2, 3]);
    let id = rig.queue.items()[0].id;
    assert_eq!(rig.run(), RunOutcome::Uploaded(id));
}

#[test]
fn upload_a_create_answer_that_cannot_be_read_is_retried_later() {
    let mut rig = rig(false);
    rig.server.on("POST /api/recordings", vec![reply(200, "<html>not json</html>")]);
    assert!(matches!(rig.run(), RunOutcome::Failed(..)));
    assert!(matches!(rig.state(), ItemState::Failed { attempts: 1, next_at: Some(_), .. }));
}

#[test]
fn upload_a_missing_file_fails_without_a_request_and_says_what_happened() {
    let mut rig = rig(false);
    fs::remove_file(rig.rec.dir.join(format!("{BASE} - mic.ogg"))).unwrap();
    let out = rig.run();
    assert!(matches!(out, RunOutcome::Failed(_, ref why) if why.starts_with(ERR_FILE_MISSING)), "{out:?}");
    assert!(matches!(
        rig.state(),
        ItemState::Failed { ref last_error, next_at: None, .. } if last_error == "file moved or deleted"
    ));
    assert!(rig.server.seen().is_empty());
}

#[test]
fn upload_a_missing_manifest_fails_without_a_request() {
    let mut rig = rig(false);
    fs::remove_file(&rig.rec.manifest_path).unwrap();
    assert!(matches!(rig.run(), RunOutcome::Failed(..)));
    assert!(matches!(rig.state(), ItemState::Failed { next_at: None, .. }));
    assert!(rig.server.seen().is_empty());
}

#[test]
fn upload_a_manifest_without_an_end_time_fails_loudly_and_is_never_sent() {
    let mut rig = rig(false);
    let mut manifest = rig.rec.manifest.clone();
    manifest.ended_at = None;
    manifest.status = ManifestStatus::Interrupted;
    write_atomic(&rig.rec.manifest_path, &manifest).unwrap();
    let out = rig.run();
    assert!(matches!(out, RunOutcome::Failed(_, ref why) if why.contains("never finished")), "{out:?}");
    assert!(matches!(rig.state(), ItemState::Failed { next_at: None, .. }));
    assert!(rig.server.seen().is_empty());
}

#[test]
fn upload_a_redirect_is_refused_and_the_key_is_not_followed_elsewhere() {
    let mut rig = rig(false);
    let mut moved = reply(301, "");
    moved.headers.push(("Location".into(), "http://127.0.0.1:1/elsewhere".into()));
    rig.server.on("POST /api/recordings", vec![moved]);
    let out = rig.run();
    assert!(matches!(out, RunOutcome::Failed(_, ref why) if why.contains("redirect")), "{out:?}");
    assert_eq!(rig.server.seen().len(), 1);
}

#[test]
fn upload_a_dot_localhost_name_resolves_to_loopback() {
    let mut rig = rig(false);
    rig.settings.server_url = Some(format!("http://os.localhost:{}", rig.server.port));
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2, 3]);
    let id = rig.queue.items()[0].id;
    assert_eq!(rig.run(), RunOutcome::Uploaded(id));
    assert_eq!(rig.server.seen()[0].headers["host"], format!("os.localhost:{}", rig.server.port));
}

#[test]
fn upload_a_queue_saved_before_a_restart_picks_up_where_it_left_off() {
    let mut rig = rig(false);
    rig.server.on("POST /api/recordings", vec![reply(503, "{}")]);
    let now = SystemTime::now();
    assert!(matches!(rig.run_at(now), RunOutcome::Failed(..)));
    let ItemState::Failed { next_at: Some(at), .. } = rig.state() else { panic!("no retry time") };

    let mut reloaded = UploadQueue::load(&rig.queue_path).unwrap();
    assert!(reloaded.next_due(now - Duration::from_secs(1)).is_none());
    assert!(reloaded.next_due(at).is_some());
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2, 3]);
    let client = http_client(Timeouts::default());
    let out = run_once(&mut reloaded, &client, &rig.settings, at, &mut |_| {});
    assert!(matches!(out, RunOutcome::Uploaded(_)), "{out:?}");
}

#[cfg(feature = "contract-test")]
#[test]
fn upload_a_put_transform_truncates_exactly_the_put_it_targets() {
    use recorder_core::upload::{PutTransform, run_once_with};

    let mut rig = rig(false);
    let first = rig.server.created(&THREE, 1);
    let second = rig.server.created(&THREE, 11);
    rig.server.on("POST /api/recordings", vec![first, second]);
    rig.server.on("PUT /put/1", vec![reply(200, "{}")]);
    rig.server.on(
        "POST /api/recordings/:id/files/:id/confirm",
        vec![reply(409, r#"{"error":"size_mismatch"}"#)],
    );
    rig.ok_tail(&[11, 12, 13]);

    // Truncate only the first file's first PUT: attempt 0, the mic part.
    let mut transform: PutTransform = Box::new(|put| {
        if put.attempt == 0 && put.url.contains("/put/1?") {
            put.body.truncate(10);
        }
    });
    let client = http_client(Timeouts::default());
    let out = run_once_with(
        &mut rig.queue,
        &client,
        &rig.settings,
        SystemTime::now(),
        &mut |_| {},
        Some(&mut transform),
    );
    assert!(matches!(out, RunOutcome::Uploaded(_)), "{out:?}");
    let puts: Vec<_> = rig.server.seen().into_iter().filter(|s| s.method == "PUT").collect();
    assert_eq!(puts[0].route, "/put/1");
    assert_eq!(puts[0].body.len(), 10, "the targeted PUT was cut");
    assert!(puts[1..].iter().all(|p| p.body.len() > 10), "no other PUT was touched");
    assert_eq!(puts[1].route, "/put/11");
}

// ---------------------------------------------------------------------------------------------
// The mixed set
// ---------------------------------------------------------------------------------------------

const MIXED_SET: [(&str, u32); 4] =
    [("mixed", 1), ("speakers_vtt", 1), ("speakers_jsonl", 1), ("manifest", 1)];
const TRACKS_SET: [(&str, u32); 5] =
    [("mic", 1), ("meeting", 1), ("speakers_vtt", 1), ("speakers_jsonl", 1), ("manifest", 1)];

/// Replaces the fake track bytes of a rig's recording with one second of real Opus each.
fn with_real_audio(rec: &Rec) {
    for (kind, hz) in [(TrackKind::Mic, 440.0f32), (TrackKind::Meeting, 1000.0)] {
        let tone: Vec<f32> = (0..48_000)
            .map(|i| 0.3 * (2.0 * std::f32::consts::PI * hz * i as f32 / 48_000.0).sin())
            .collect();
        let mut roller = PartRoller::new(&rec.dir, BASE, kind, EncoderOpts::default());
        roller.write(&tone).unwrap();
        roller.finish().unwrap();
    }
}

impl Rig {
    fn run_observed(&mut self, now: SystemTime) -> (RunOutcome, Vec<UploadEvent>) {
        let client = http_client(Timeouts { connect: Duration::from_secs(5), overall: Duration::from_secs(20) });
        let mut events = Vec::new();
        let out = run_once_observed(&mut self.queue, &client, &self.settings, now, &mut |_| {}, &mut |e| {
            events.push(e)
        });
        (out, events)
    }

    fn create_kinds(&self) -> Vec<String> {
        let create = self.server.seen().into_iter().find(|s| s.route == "/api/recordings").expect("a create call");
        let body: serde_json::Value = serde_json::from_slice(&create.body).unwrap();
        body["files"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap().to_string()).collect()
    }
}

#[test]
fn upload_sends_the_mixed_file_the_speaker_files_and_the_manifest_and_keeps_the_tracks_local() {
    let mut rig = rig(true);
    with_real_audio(&rig.rec);
    let created = rig.server.created(&MIXED_SET, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2, 3, 4]);

    let (out, events) = rig.run_observed(SystemTime::now());
    assert!(matches!(out, RunOutcome::Uploaded(_)), "{out:?}");
    assert!(matches!(events.as_slice(), [UploadEvent::Mixing(_)]), "{events:?}");
    assert_eq!(rig.create_kinds(), vec!["mixed", "speakers_vtt", "speakers_jsonl", "manifest"]);
    assert_eq!(rig.server.count("PUT /put/5"), 0, "no fifth file");

    let mixed_path = rig.rec.dir.join(format!("{BASE} - recording.ogg"));
    let puts: Vec<_> = rig.server.seen().into_iter().filter(|s| s.method == "PUT").collect();
    assert_eq!(puts.len(), 4);
    assert_eq!(puts[0].body, fs::read(&mixed_path).unwrap(), "the mixed file goes up as it is");
    assert_eq!(puts[0].headers["content-type"], "audio/ogg");
    let uploaded_manifest: RecordingManifest = serde_json::from_slice(&puts[3].body).unwrap();
    assert_eq!(uploaded_manifest.mixed.len(), 1, "the uploaded recording.json names the mixed file");
    assert_eq!(uploaded_manifest.mixed[0].filename, format!("{BASE} - recording.ogg"));

    // The marker is a local file only, and the two tracks are still on the Desktop.
    assert!(rig.rec.dir.join(format!("{BASE} - recording.mixed-complete")).exists());
    assert!(rig.rec.dir.join(format!("{BASE} - mic.ogg")).exists());
    assert!(rig.rec.dir.join(format!("{BASE} - meeting.ogg")).exists());
}

#[test]
fn upload_sends_the_two_tracks_when_the_mix_fails_and_reports_why() {
    // The fake track bytes of `rig` are not audio, so the mixer refuses them.
    let mut rig = rig(true);
    let created = rig.server.created(&TRACKS_SET, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2, 3, 4, 5]);

    let (out, events) = rig.run_observed(SystemTime::now());
    assert!(matches!(out, RunOutcome::Uploaded(_)), "{out:?}");
    assert!(matches!(events.first(), Some(UploadEvent::Mixing(_))), "{events:?}");
    assert!(
        matches!(events.last(), Some(UploadEvent::MixFailed { error, .. }) if error.contains("mic.ogg")),
        "the error names the bad file: {events:?}"
    );
    assert_eq!(rig.create_kinds(), vec!["mic", "meeting", "speakers_vtt", "speakers_jsonl", "manifest"]);
    let puts: Vec<_> = rig.server.seen().into_iter().filter(|s| s.method == "PUT").collect();
    assert_eq!(puts[0].body, vec![1u8; 4_000]);
    assert_eq!(puts[1].body, vec![2u8; 6_000]);
    assert!(!rig.rec.dir.join(format!("{BASE} - recording.ogg")).exists(), "no half file is left");
}

#[test]
fn upload_a_retry_after_a_failed_try_reuses_the_finished_mix() {
    let mut rig = rig(false);
    with_real_audio(&rig.rec);
    let created = rig.server.created(&[("mixed", 1), ("manifest", 1)], 1);
    rig.server.on("POST /api/recordings", vec![reply(503, "{}"), created]);
    rig.ok_tail(&[1, 2]);
    let now = SystemTime::now();

    let (first, first_events) = rig.run_observed(now);
    assert!(matches!(first, RunOutcome::Failed(..)), "{first:?}");
    assert!(matches!(first_events.as_slice(), [UploadEvent::Mixing(_)]), "{first_events:?}");
    let marker = rig.rec.dir.join(format!("{BASE} - recording.mixed-complete"));
    let marker_body = fs::read(&marker).unwrap();

    let ItemState::Failed { next_at: Some(at), .. } = rig.state() else { panic!("no retry time") };
    let (second, second_events) = rig.run_observed(at);
    assert!(matches!(second, RunOutcome::Uploaded(_)), "{second:?}");
    assert!(second_events.is_empty(), "the second try did not mix again: {second_events:?}");
    assert_eq!(fs::read(&marker).unwrap(), marker_body);
    assert_eq!(rig.create_kinds(), vec!["mixed", "manifest"]);
    assert_eq!(rig.queue.items()[0].audio_set, Some(AudioSet::Mixed));
}

#[test]
fn upload_keeps_the_set_its_first_create_listed_even_when_a_later_mix_would_work() {
    // The fake track bytes are not audio, so the first mix fails and the two tracks are listed.
    let mut rig = rig(false);
    rig.server.on("POST /api/recordings", vec![reply(503, "{}")]);
    let now = SystemTime::now();
    let (first, first_events) = rig.run_observed(now);
    assert!(matches!(first, RunOutcome::Failed(..)), "{first:?}");
    assert!(first_events.iter().any(|e| matches!(e, UploadEvent::MixFailed { .. })), "{first_events:?}");
    assert_eq!(rig.create_kinds(), vec!["mic", "meeting", "manifest"]);
    assert_eq!(rig.queue.items()[0].audio_set, Some(AudioSet::Tracks));

    // The recorder restarts (the queue is read from its file) and the tracks are now good audio,
    // so a fresh choice would mix. The set the server already heard about stays.
    with_real_audio(&rig.rec);
    rig.queue = UploadQueue::load(&rig.queue_path).unwrap();
    assert_eq!(rig.queue.items()[0].audio_set, Some(AudioSet::Tracks), "saved before the create");
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2, 3]);
    let ItemState::Failed { next_at: Some(at), .. } = rig.state() else { panic!("no retry time") };
    let (second, second_events) = rig.run_observed(at);
    assert!(matches!(second, RunOutcome::Uploaded(_)), "{second:?}");
    assert!(second_events.is_empty(), "no new mix: {second_events:?}");
    let creates: Vec<serde_json::Value> = rig
        .server
        .seen()
        .into_iter()
        .filter(|s| s.route == "/api/recordings")
        .map(|s| serde_json::from_slice(&s.body).unwrap())
        .collect();
    assert_eq!(creates.len(), 2);
    assert_eq!(creates[0]["files"].as_array().unwrap().len(), creates[1]["files"].as_array().unwrap().len());
    assert!(creates[1]["files"].as_array().unwrap().iter().all(|f| f["kind"] != "mixed"));
    assert!(!rig.rec.dir.join(format!("{BASE} - recording.ogg")).exists(), "nothing was mixed");
}

#[test]
fn upload_a_queue_file_from_before_audio_sets_still_reads_and_chooses_freshly() {
    let rig = rig(false);
    rig.queue.save().unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&rig.queue_path).unwrap()).unwrap();
    json["items"][0].as_object_mut().unwrap().remove("audio_set");
    fs::write(&rig.queue_path, serde_json::to_vec(&json).unwrap()).unwrap();
    let loaded = UploadQueue::load(&rig.queue_path).expect("an old queue file still reads");
    assert_eq!(loaded.items()[0].audio_set, None);
}

#[test]
fn upload_without_the_marker_mixes_again_even_when_a_recording_ogg_is_there() {
    let mut rig = rig(false);
    with_real_audio(&rig.rec);
    fs::write(rig.rec.dir.join(format!("{BASE} - recording.ogg")), b"left by a crash").unwrap();
    let created = rig.server.created(&[("mixed", 1), ("manifest", 1)], 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2]);

    let (out, events) = rig.run_observed(SystemTime::now());
    assert!(matches!(out, RunOutcome::Uploaded(_)), "{out:?}");
    assert!(matches!(events.as_slice(), [UploadEvent::Mixing(_)]), "{events:?}");
    let puts: Vec<_> = rig.server.seen().into_iter().filter(|s| s.method == "PUT").collect();
    assert_ne!(puts[0].body, b"left by a crash".to_vec(), "the stray file was replaced, not uploaded");
}

// ---------------------------------------------------------------------------------------------
// Transcripts: append → PUT → confirm
// ---------------------------------------------------------------------------------------------

const VTT_NAME: &str = "2026-12-01 14.30 Weekly sync - transcript.vtt";
const VTT: &[u8] = b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nhello\n";
const APPEND: &str = "POST /api/recordings/:id/files";
const CONFIRM: &str = "POST /api/recordings/:id/files/:id/confirm";

/// A rig whose recording has uploaded, with the server id saved and a transcript VTT on disk.
fn uploaded_rig() -> (Rig, Uuid) {
    let mut rig = rig(false);
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![created]);
    rig.ok_tail(&[1, 2, 3]);
    let id = rig.queue.items()[0].id;
    assert_eq!(rig.run(), RunOutcome::Uploaded(id));
    let server_id = read_server_id(&rig.rec.dir, BASE).expect("the create saved the server id");
    fs::write(rig.rec.dir.join(VTT_NAME), VTT).unwrap();
    (rig, server_id)
}

impl Rig {
    fn queue_transcript(&mut self, server_id: Uuid) -> Uuid {
        self.queue.enqueue_transcript(self.rec.manifest_path.clone(), server_id, VTT_NAME.to_string())
    }

    fn transcript_state(&self) -> ItemState {
        self.queue.items().iter().rev().find(|i| i.is_transcript()).unwrap().state.clone()
    }

    fn routes_after(&self, skip: usize) -> Vec<String> {
        self.server.seen().iter().skip(skip).map(|s| format!("{} {}", s.method, s.route)).collect()
    }
}

#[test]
fn transcript_append_sends_one_vtt_confirms_it_and_never_calls_complete() {
    let (mut rig, server_id) = uploaded_rig();
    let skip = rig.server.seen().len();
    let created = rig.server.created(&[("transcript", 1)], 10);
    rig.server.on(APPEND, vec![created]);
    rig.server.on("PUT /put/10", vec![reply(200, r#"{"Key":"x"}"#)]);
    rig.server.on(CONFIRM, vec![reply(200, r#"{"status":"ready"}"#)]);
    let item = rig.queue_transcript(server_id);

    let mut reports: Vec<UploadProgress> = Vec::new();
    let client = http_client(Timeouts::default());
    let out = run_once(&mut rig.queue, &client, &rig.settings, SystemTime::now(), &mut |p| reports.push(p));
    assert_eq!(out, RunOutcome::Uploaded(item));
    assert_eq!(rig.transcript_state(), ItemState::Done);
    assert_eq!(rig.state(), ItemState::Done, "the recording's own item is untouched");
    assert_eq!(rig.routes_after(skip), vec![APPEND, "PUT /put/10", CONFIRM]);

    let seen = rig.server.seen();
    let append: serde_json::Value = serde_json::from_slice(&seen[skip].body).unwrap();
    assert_eq!(
        append,
        serde_json::json!({
            "kind": "transcript", "filename": VTT_NAME, "sizeBytes": VTT.len(), "contentType": "text/vtt"
        })
    );
    assert_eq!(seen[skip].headers.get("authorization"), Some(&format!("Bearer {KEY}")));
    assert_eq!(seen[skip + 1].body, VTT.to_vec());
    assert_eq!(seen[skip + 1].headers["content-type"], "text/vtt");
    assert_eq!(rig.server.count("POST /api/recordings/:id/complete"), 1, "only the recording's own");
    let last = reports.last().unwrap();
    let size = VTT.len() as u64;
    assert_eq!((last.file_index, last.file_count, last.bytes_sent, last.bytes_total), (1, 1, size, size));
    assert!(reports.iter().all(|r| r.recording == item));
}

#[test]
fn the_server_id_is_saved_when_the_first_create_succeeds_even_if_the_upload_then_fails() {
    let mut rig = rig(false);
    let created = rig.server.created(&THREE, 1);
    let answer: serde_json::Value = serde_json::from_str(&created.body).unwrap();
    rig.server.on("POST /api/recordings", vec![created]);
    rig.server.on("PUT /put/1", vec![reply(500, "{}")]);
    let out = rig.run();
    assert!(matches!(out, RunOutcome::Failed(..)), "{out:?}");
    let saved = read_server_id(&rig.rec.dir, BASE).expect("saved before the first PUT");
    assert_eq!(saved.to_string(), answer["recordingId"].as_str().unwrap());
    let names: Vec<String> = fs::read_dir(&rig.rec.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
    let on_disk: RecordingManifest = serde_json::from_slice(&fs::read(&rig.rec.manifest_path).unwrap()).unwrap();
    assert_eq!(on_disk, rig.rec.manifest, "recording.json is not changed by the upload");
}

#[test]
fn a_recording_with_no_saved_id_reads_as_none() {
    let rec = recording(false);
    assert_eq!(read_server_id(&rec.dir, BASE), None);
    fs::write(rec.dir.join(format!("{BASE} - bruhaos.json")), b"{ not json").unwrap();
    assert_eq!(read_server_id(&rec.dir, BASE), None);
}

#[test]
fn transcript_append_retries_a_503_with_the_same_backoff_as_a_recording() {
    let (mut rig, server_id) = uploaded_rig();
    let created = rig.server.created(&[("transcript", 1)], 10);
    rig.server.on(APPEND, vec![reply(503, r#"{"error":"storage_unavailable"}"#), created]);
    rig.server.on("PUT /put/10", vec![reply(200, "{}")]);
    rig.server.on(CONFIRM, vec![reply(200, "{}")]);
    let item = rig.queue_transcript(server_id);
    let now = SystemTime::now();

    let first = rig.run_at(now);
    assert!(matches!(first, RunOutcome::Failed(id, ref why) if id == item && why.contains("503")), "{first:?}");
    let ItemState::Failed { attempts, next_at, .. } = rig.transcript_state() else { panic!("not failed") };
    assert_eq!(attempts, 1);
    let next_at = next_at.expect("a retry time");
    assert_eq!(rig.run_at(now - Duration::from_secs(1)), RunOutcome::Idle);
    assert_eq!(rig.run_at(next_at), RunOutcome::Uploaded(item));
}

#[test]
fn transcript_append_refreshes_after_an_expired_put_url_and_asks_again() {
    let (mut rig, server_id) = uploaded_rig();
    let first = rig.server.created(&[("transcript", 1)], 10);
    let second = rig.server.created(&[("transcript", 1)], 11);
    rig.server.on(APPEND, vec![first, second]);
    rig.server.on("PUT /put/10", vec![reply(400, PUT_REAL_400)]);
    rig.server.on("PUT /put/11", vec![reply(200, "{}")]);
    rig.server.on(CONFIRM, vec![reply(200, "{}")]);
    let item = rig.queue_transcript(server_id);
    assert_eq!(rig.run(), RunOutcome::Uploaded(item));
    assert_eq!(rig.server.count(APPEND), 2);
}

#[test]
fn transcript_append_answers_map_to_clear_messages() {
    let cases: [(u16, &str, &str); 6] = [
        (401, r#"{"error":"unauthorized"}"#, ERR_KEY_REJECTED),
        (404, r#"{"error":"not_found"}"#, MSG_NOT_ON_SERVER),
        (409, r#"{"error":"too_many_versions"}"#, MSG_TOO_MANY_TRANSCRIPTS),
        (413, r#"{"error":"over_budget"}"#, ERR_DAILY_LIMIT),
        (400, r#"{"error":"invalid","field":"sizeBytes"}"#, MSG_TRANSCRIPT_TOO_LARGE),
        (400, r#"{"error":"invalid","field":"filename"}"#, "bruhaOS refused the transcript (filename)"),
    ];
    for (status, body, message) in cases {
        let (mut rig, server_id) = uploaded_rig();
        rig.server.on(APPEND, vec![reply(status, body)]);
        let item = rig.queue_transcript(server_id);
        let out = rig.run();
        assert_eq!(out, RunOutcome::Failed(item, message.to_string()), "{status}");
        let ItemState::Failed { last_error, next_at, .. } = rig.transcript_state() else { panic!("{status}") };
        assert_eq!((last_error.as_str(), next_at), (message, None), "{status}: waits for the user, no retry timer");
        assert_eq!(rig.server.count(APPEND), 1, "{status}: not retried");
        assert_eq!(rig.state(), ItemState::Done, "{status}: the recording stays uploaded");
    }
}

#[test]
fn transcript_append_to_a_recording_deleted_on_the_server_is_dropped() {
    let (mut rig, server_id) = uploaded_rig();
    rig.server.on(APPEND, vec![reply(410, r#"{"error":"deleted"}"#)]);
    let item = rig.queue_transcript(server_id);
    assert_eq!(rig.run(), RunOutcome::Dropped(item, MSG_DELETED.to_string()));
    assert!(matches!(rig.transcript_state(), ItemState::Dropped { .. }));
}

#[test]
fn transcript_append_that_the_server_already_holds_sends_no_bytes() {
    let (mut rig, server_id) = uploaded_rig();
    let skip = rig.server.seen().len();
    rig.server.on(APPEND, vec![reply(200, &format!(r#"{{"recordingId":"{server_id}","uploads":[]}}"#))]);
    let item = rig.queue_transcript(server_id);
    assert_eq!(rig.run(), RunOutcome::Uploaded(item));
    assert_eq!(rig.routes_after(skip), vec![APPEND]);
}

#[test]
fn a_missing_transcript_file_fails_without_a_request() {
    let (mut rig, server_id) = uploaded_rig();
    fs::remove_file(rig.rec.dir.join(VTT_NAME)).unwrap();
    let skip = rig.server.seen().len();
    let item = rig.queue_transcript(server_id);
    let out = rig.run();
    assert!(matches!(&out, RunOutcome::Failed(id, why) if *id == item && why.starts_with(ERR_FILE_MISSING)), "{out:?}");
    assert_eq!(rig.routes_after(skip), Vec::<String>::new());
}

#[test]
fn a_re_transcribe_replaces_a_transcript_that_has_not_gone_up_and_follows_one_that_has() {
    let (mut rig, server_id) = uploaded_rig();
    let first = rig.queue_transcript(server_id);
    let second = rig.queue_transcript(server_id);
    let ids: Vec<Uuid> = rig.queue.items().iter().filter(|i| i.is_transcript()).map(|i| i.id).collect();
    assert_eq!(ids, vec![second], "the waiting one was replaced");
    assert_ne!(first, second);

    let created = rig.server.created(&[("transcript", 1)], 10);
    rig.server.on(APPEND, vec![created]);
    rig.server.on("PUT /put/10", vec![reply(200, "{}")]);
    rig.server.on(CONFIRM, vec![reply(200, "{}")]);
    assert_eq!(rig.run(), RunOutcome::Uploaded(second));

    let third = rig.queue_transcript(server_id);
    let ids: Vec<Uuid> = rig.queue.items().iter().filter(|i| i.is_transcript()).map(|i| i.id).collect();
    assert_eq!(ids, vec![second, third], "a finished one stays; the new one follows");
    let created = rig.server.created(&[("transcript", 2)], 11);
    rig.server.on(APPEND, vec![created]);
    rig.server.on("PUT /put/11", vec![reply(200, "{}")]);
    rig.server.on(CONFIRM, vec![reply(200, "{}")]);
    assert_eq!(rig.run(), RunOutcome::Uploaded(third));
    assert_eq!(rig.server.count(APPEND), 2);
}

#[test]
fn a_transcript_item_never_stops_the_same_recording_being_queued_or_looked_up() {
    let (mut rig, server_id) = uploaded_rig();
    rig.queue_transcript(server_id);
    let before = rig.queue.items().len();
    rig.queue.enqueue(rig.rec.manifest_path.clone());
    assert_eq!(rig.queue.items().len(), before, "the recording is already queued");

    let mut only_transcript = UploadQueue::new(rig.queue_path.clone());
    only_transcript.enqueue_transcript(rig.rec.manifest_path.clone(), server_id, VTT_NAME.to_string());
    only_transcript.enqueue(rig.rec.manifest_path.clone());
    assert_eq!(only_transcript.items().len(), 2, "a transcript item does not count as the recording");
}

#[test]
fn a_queue_file_from_before_transcripts_reads_every_item_as_a_recording() {
    let rig = rig(false);
    rig.queue.save().unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&rig.queue_path).unwrap()).unwrap();
    json["items"][0].as_object_mut().unwrap().remove("job");
    fs::write(&rig.queue_path, serde_json::to_vec(&json).unwrap()).unwrap();
    let loaded = UploadQueue::load(&rig.queue_path).unwrap();
    assert_eq!(loaded.items()[0].job, ItemJob::Recording);
}

#[test]
fn a_queued_transcript_survives_a_restart() {
    let (mut rig, server_id) = uploaded_rig();
    rig.queue_transcript(server_id);
    rig.queue.save().unwrap();
    let loaded = UploadQueue::load(&rig.queue_path).unwrap();
    let item = loaded.items().iter().find(|i| i.is_transcript()).unwrap();
    assert_eq!(item.job, ItemJob::Transcript { server_recording_id: server_id, filename: VTT_NAME.to_string() });
    assert_eq!(item.state, ItemState::Queued);
}

#[test]
fn a_transcript_waits_behind_a_recording_that_is_in_backoff_and_runs_after_it_is_done() {
    let mut rig = rig(false);
    let created = rig.server.created(&THREE, 1);
    rig.server.on("POST /api/recordings", vec![reply(503, r#"{"error":"storage_unavailable"}"#), created]);
    rig.ok_tail(&[1, 2, 3]);
    let recording = rig.queue.items()[0].id;
    fs::write(rig.rec.dir.join(VTT_NAME), VTT).unwrap();
    let transcript = rig.queue_transcript(Uuid::new_v4());
    let now = SystemTime::now();

    let first = rig.run_at(now);
    assert!(matches!(first, RunOutcome::Failed(id, _) if id == recording), "{first:?}");
    let ItemState::Failed { next_at: Some(retry_at), .. } = rig.state() else { panic!("no retry time") };

    // The recording is waiting for its retry: the transcript does not jump ahead of it.
    let before = rig.server.seen().len();
    assert_eq!(rig.run_at(now - Duration::from_secs(1)), RunOutcome::Idle);
    assert_eq!(rig.server.seen().len(), before, "no request while the recording has not uploaded");
    assert_eq!(rig.transcript_state(), ItemState::Queued);

    assert_eq!(rig.run_at(retry_at), RunOutcome::Uploaded(recording));
    let created = rig.server.created(&[("transcript", 1)], 10);
    rig.server.on(APPEND, vec![created]);
    rig.server.on("PUT /put/10", vec![reply(200, "{}")]);
    rig.server.on(CONFIRM, vec![reply(200, "{}")]);
    assert_eq!(rig.run_at(retry_at), RunOutcome::Uploaded(transcript));
    let routes = rig.routes_after(before);
    let complete = routes.iter().position(|r| r == "POST /api/recordings/:id/complete").unwrap();
    let append = routes.iter().position(|r| r == APPEND).unwrap();
    assert!(complete < append, "the recording completes before the transcript is appended: {routes:?}");
}

#[test]
fn a_transcript_whose_recording_item_is_gone_from_the_queue_runs() {
    let (mut rig, server_id) = uploaded_rig();
    rig.queue = UploadQueue::new(rig.queue_path.clone());
    let created = rig.server.created(&[("transcript", 1)], 10);
    rig.server.on(APPEND, vec![created]);
    rig.server.on("PUT /put/10", vec![reply(200, "{}")]);
    rig.server.on(CONFIRM, vec![reply(200, "{}")]);
    let item = rig.queue_transcript(server_id);
    assert_eq!(rig.run(), RunOutcome::Uploaded(item));
}

#[test]
fn a_transcript_is_dropped_with_its_recording_when_bruhaos_deleted_it() {
    let mut rig = rig(false);
    rig.server.on("POST /api/recordings", vec![reply(410, r#"{"error":"deleted"}"#)]);
    fs::write(rig.rec.dir.join(VTT_NAME), VTT).unwrap();
    let recording = rig.queue.items()[0].id;
    rig.queue_transcript(Uuid::new_v4());
    assert_eq!(rig.run(), RunOutcome::Dropped(recording, MSG_DELETED.to_string()));
    assert_eq!(
        rig.transcript_state(),
        ItemState::Dropped { reason: MSG_TRANSCRIPT_RECORDING_GONE.to_string() }
    );

    // One queued after the recording was dropped is dropped at once, and nothing is sent.
    rig.queue_transcript(Uuid::new_v4());
    assert_eq!(
        rig.transcript_state(),
        ItemState::Dropped { reason: MSG_TRANSCRIPT_RECORDING_GONE.to_string() }
    );
    let before = rig.server.seen().len();
    assert_eq!(rig.run(), RunOutcome::Idle);
    assert_eq!(rig.server.seen().len(), before);
}
