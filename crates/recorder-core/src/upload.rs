//! The upload worker: a persisted queue of finished recordings and one serial worker that sends
//! them to bruhaOS (`create` → `PUT` each file to its signed URL → `confirm` → `complete`).
//!
//! The app and the CLI share it. It holds no UI: it reports through [`UploadProgress`] and
//! [`RunOutcome`], and the caller decides what to show. The bruhaOS contract it follows is Task 7's
//! (`<server>/api/recordings…`, never `/os/…`). A signed URL is used for one `PUT` only: after a
//! wrong-size upload or a failed `PUT` the worker repeats `create` for fresh URLs.

use std::fs;
use std::io::{self, Cursor, Read};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use reqwest::Url;
use reqwest::blocking::{Body, Client, RequestBuilder};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::manifest::{self, MixedEntry, RecordingManifest, Source};
use crate::mix::{self, MixError, MixOutcome};
use crate::naming::{TrackKind, manifest_file, server_id_file};
use crate::sidecar::{jsonl_file, vtt_file};
use crate::{Error, Result};

/// Failed tries (a retry, or a repeat `create` after a bad `PUT`) before a recording waits for a
/// manual "Retry upload".
pub const MAX_ATTEMPTS: u32 = 8;
/// Base of the retry delay; the wait doubles per attempt up to 2^7 times this.
pub const BACKOFF_BASE_MS: u64 = 2_000;
/// A recording that has not uploaded this long after its first try stops retrying on its own.
pub const TOTAL_DEADLINE: Duration = Duration::from_secs(6 * 3600);
const BACKOFF_MAX_EXPONENT: u32 = 7;
/// A server's `Retry-After` is honoured up to this long.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(3600);
/// How long a `create`, `confirm` or `complete` call may take.
const API_TIMEOUT: Duration = Duration::from_secs(15);
/// How often progress is reported while a file is on the wire.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// Finished (done or dropped) items kept in the queue file; older ones are forgotten.
const FINISHED_KEPT: usize = 50;
const BODY_READ_LIMIT: u64 = 16 * 1024;
/// A `create` answer holds one signed URL (a few hundred bytes) per file, up to 45 files.
const CREATE_READ_LIMIT: u64 = 1024 * 1024;

/// The reason texts the tray recognises (`uploader` maps them to its failure lines).
pub const ERR_KEY_REJECTED: &str = "Key not accepted — replace it in Settings";
pub const ERR_DAILY_LIMIT: &str = "Daily upload limit reached — use Retry upload tomorrow";
pub const ERR_FILE_MISSING: &str = "file moved or deleted";
pub const ERR_NO_CONNECTION: &str = "No connection";
/// A recording pinned to the mixed set whose mix cannot be made again. A retry fails the same
/// way, so the tray line offers no retry.
pub const ERR_MIX_REMAKE: &str =
    "Couldn't remake the mixed file, so this recording wasn't uploaded. It's still on your Desktop.";
pub const MSG_DELETED: &str = "Deleted on bruhaOS — not uploaded again";
const MSG_BAD_ANSWER: &str = "bruhaOS answered in a form this app does not understand";
const MSG_FILE_CHANGED: &str = "A file changed on disk while it was uploading";
const MSG_DEADLINE: &str = "Gave up after 6 hours of trying — use Retry upload";
const MSG_NO_END: &str = "The recording was never finished (recording.json has no end time)";
/// What the Library shows while a transcript waits for a recording upload that failed.
pub const MSG_TRANSCRIPT_WAITING: &str = "Transcript uploads after the recording upload succeeds.";
pub const MSG_TRANSCRIPT_RECORDING_GONE: &str =
    "The recording was deleted on bruhaOS — its transcript is not uploaded";
pub const MSG_NOT_ON_SERVER: &str =
    "bruhaOS has no such recording for this key — the transcript stays on this computer";
pub const MSG_TOO_MANY_TRANSCRIPTS: &str =
    "This recording already has 20 transcripts on bruhaOS — the new one stays on this computer";
pub const MSG_TRANSCRIPT_TOO_LARGE: &str = "The transcript is too large for bruhaOS";
/// What the Library shows for a recording that has no server id (uploaded by an older app, or not
/// uploaded at all).
pub const MSG_TRANSCRIPT_LOCAL: &str = "Transcript saved on this computer";

// ---------------------------------------------------------------------------------------------
// Backoff
// ---------------------------------------------------------------------------------------------

/// A source of random numbers for the retry jitter. A trait so tests can pin the draw.
pub trait Rng {
    fn next_u64(&mut self) -> u64;
}

/// xorshift64*, seeded from a random UUID. Jitter needs spread, not cryptographic strength.
pub struct SystemRng {
    state: u64,
}

impl SystemRng {
    pub fn new() -> Self {
        let seed = Uuid::new_v4().as_u128();
        Self { state: (seed as u64 ^ (seed >> 64) as u64) | 1 }
    }
}

impl Default for SystemRng {
    fn default() -> Self {
        Self::new()
    }
}

impl Rng for SystemRng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// Full jitter: a random wait between zero and `base_ms * 2^attempt`, with the exponent capped at 7.
pub fn backoff(attempt: u32, base_ms: u64, rng: &mut impl Rng) -> Duration {
    let ceiling = base_ms.saturating_mul(1u64 << attempt.min(BACKOFF_MAX_EXPONENT));
    Duration::from_millis(rng.next_u64() % ceiling.saturating_add(1))
}

// ---------------------------------------------------------------------------------------------
// Classifying a server answer
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Create,
    Put,
    Confirm,
    Complete,
    /// `POST api/recordings/{id}/files`: add a transcript to an uploaded recording.
    Append,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Try again later (the network, a busy server, the rate limit).
    Retry,
    /// Do not retry on its own; the user must act. Carries the reason shown to them.
    Permanent(String),
    /// The key was refused.
    Reauth,
    /// Ask `create` for fresh upload URLs.
    RefreshUrls,
    /// The recording was deleted on bruhaOS.
    Gone(String),
    Done,
}

fn mentions(body: &str, words: &[&str]) -> bool {
    let lower = body.to_ascii_lowercase();
    words.iter().any(|w| lower.contains(w))
}

/// The first bad field of a refused create, from `{"error":"invalid","field":"files.0.sizeBytes"}`.
fn refused_field(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body)
        .ok()?
        .get("field")?
        .as_str()
        .map(str::to_string)
}

/// Turns one HTTP answer into what the worker does next. `body` is the answer's text.
pub fn classify(op: Op, status: u16, body: &str) -> Outcome {
    match status {
        200..=299 => Outcome::Done,
        410 if mentions(body, &["deleted"]) => Outcome::Gone(MSG_DELETED.into()),
        401 => Outcome::Reauth,
        408 | 429 | 500..=599 => Outcome::Retry,
        _ => match (op, status) {
            (Op::Put, 403) => Outcome::RefreshUrls,
            (Op::Put, 400) if mentions(body, &["jwt", "exp", "signature"]) => Outcome::RefreshUrls,
            (Op::Put, 400) => Outcome::Permanent("bruhaOS storage refused the file".into()),
            (Op::Put, 413) => Outcome::Permanent("A file is too large for bruhaOS".into()),
            (Op::Create, 413) => Outcome::Permanent(ERR_DAILY_LIMIT.into()),
            (Op::Create, 400) => Outcome::Permanent(match refused_field(body) {
                Some(field) => format!("bruhaOS refused the recording ({field})"),
                None => "bruhaOS refused the recording".into(),
            }),
            // The route answers 404 for a missing recording and for another person's alike.
            (Op::Append, 404) => Outcome::Permanent(MSG_NOT_ON_SERVER.into()),
            (Op::Append, 409) if mentions(body, &["too_many_versions"]) => {
                Outcome::Permanent(MSG_TOO_MANY_TRANSCRIPTS.into())
            }
            (Op::Append, 413) => Outcome::Permanent(ERR_DAILY_LIMIT.into()),
            (Op::Append, 400) => Outcome::Permanent(match refused_field(body).as_deref() {
                Some("sizeBytes") => MSG_TRANSCRIPT_TOO_LARGE.into(),
                Some(field) => format!("bruhaOS refused the transcript ({field})"),
                None => "bruhaOS refused the transcript".into(),
            }),
            (Op::Confirm, 409) if mentions(body, &["size_mismatch", "missing"]) => {
                Outcome::RefreshUrls
            }
            (Op::Complete, 409) if mentions(body, &["incomplete"]) => Outcome::RefreshUrls,
            (_, 300..=399) => Outcome::Permanent(
                "bruhaOS answered with a redirect — check the address in Settings".into(),
            ),
            _ => Outcome::Permanent(format!("bruhaOS refused the upload ({status})")),
        },
    }
}

// ---------------------------------------------------------------------------------------------
// What goes to the server
// ---------------------------------------------------------------------------------------------

/// A file of one recording that exists on disk and is a candidate for upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOnDisk {
    /// The wire name of the kind: `mixed`, `mic`, `meeting`, `speakers_vtt`, `speakers_jsonl`,
    /// `manifest`.
    pub kind: &'static str,
    pub part: u32,
    pub filename: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

impl FileOnDisk {
    pub fn content_type(&self) -> &'static str {
        match self.kind {
            "speakers_vtt" => "text/vtt",
            "speakers_jsonl" => "application/x-ndjson",
            "manifest" => "application/json",
            "transcript" => "text/vtt",
            _ => "audio/ogg",
        }
    }
}

/// A file the manifest names (or that the recording always has) is not on disk.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{name} is missing")]
pub struct MissingFile {
    pub name: String,
}

fn track_wire_name(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Mic => "mic",
        TrackKind::Meeting => "meeting",
    }
}

/// `<base> - mic part 2.ogg` → `<base>`. The last ` - ` is the separator, so a title that holds
/// one is safe.
fn base_of_track(filename: &str) -> Option<&str> {
    filename.rsplit_once(" - ").map(|(base, _)| base)
}

fn stat(dir: &Path, name: &str, kind: &'static str, part: u32) -> Option<FileOnDisk> {
    // A manifest is read from disk: a name that climbs out of the folder is never followed.
    if Path::new(name).file_name().is_none_or(|n| n != name) {
        return None;
    }
    let path = dir.join(name);
    let meta = fs::metadata(&path).ok().filter(fs::Metadata::is_file)?;
    Some(FileOnDisk { kind, part, filename: name.to_string(), path, size_bytes: meta.len() })
}

/// Every file of a recording that is on disk: the audio, the two speaker files if they were
/// written, and `recording.json`. The audio is the mixed parts when the manifest lists a mixed set
/// (the two tracks stay on this computer), otherwise the two tracks' parts. An audio part the
/// manifest names, or the manifest file itself, missing from `dir` is a [`MissingFile`]. A 0-byte
/// file is listed here; [`create_body`] and the worker leave it out.
pub fn files_on_disk(
    dir: &Path,
    m: &RecordingManifest,
) -> std::result::Result<Vec<FileOnDisk>, MissingFile> {
    let missing = |name: &str| MissingFile { name: name.to_string() };
    let mut files = Vec::new();
    if m.mixed.is_empty() {
        for track in &m.tracks {
            let found = stat(dir, &track.filename, track_wire_name(track.kind), track.part);
            files.push(found.ok_or_else(|| missing(&track.filename))?);
        }
    } else {
        for part in &m.mixed {
            let found = stat(dir, &part.filename, "mixed", part.part);
            files.push(found.ok_or_else(|| missing(&part.filename))?);
        }
    }
    let base = m
        .tracks
        .first()
        .and_then(|t| base_of_track(&t.filename))
        .ok_or_else(|| missing("recording.json (no audio tracks listed)"))?;
    for (kind, name) in [("speakers_vtt", vtt_file(base)), ("speakers_jsonl", jsonl_file(base))] {
        if let Some(found) = stat(dir, &name, kind, 1) {
            files.push(found);
        }
    }
    let name = manifest_file(base);
    files.push(stat(dir, &name, "manifest", 1).ok_or_else(|| missing(&name))?);
    Ok(files)
}

/// What the worker sends: files with bytes only.
fn uploadable(files: &[FileOnDisk]) -> impl Iterator<Item = &FileOnDisk> {
    files.iter().filter(|f| f.size_bytes > 0)
}

/// The `create` request body. It lists only files present with at least one byte, so a manual
/// recording with no speaker events lists the two audio tracks and the manifest and nothing else.
pub fn create_body(m: &RecordingManifest, files: &[FileOnDisk]) -> Value {
    let listed: Vec<Value> = uploadable(files)
        .map(|f| {
            json!({
                "kind": f.kind,
                "part": f.part,
                "filename": f.filename,
                "sizeBytes": f.size_bytes,
                "contentType": f.content_type(),
            })
        })
        .collect();
    let mut body = json!({
        "clientRecordingId": m.client_recording_id,
        "title": m.title,
        "source": match m.source { Source::Meet => "meet", Source::Manual => "manual" },
        "startedAt": m.started_at,
        "endedAt": m.ended_at,
        "durationMs": m.duration_ms,
        "files": listed,
    });
    if let Some(code) = m.meet_session.as_deref().filter(|c| !c.is_empty() && c.chars().count() <= 64) {
        body["meetCode"] = json!(code);
    }
    body
}

// ---------------------------------------------------------------------------------------------
// Mixing before upload
// ---------------------------------------------------------------------------------------------

/// Something that happened while a recording was prepared for upload, for the caller to log or
/// show. None of it stops the upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadEvent {
    /// The two tracks are being mixed. Not sent when a finished mix is reused.
    Mixing(Uuid),
    /// Mixing failed, so the two separate tracks are uploaded instead.
    MixFailed { recording: Uuid, error: String },
    /// A mix finished but its work folder could not be removed.
    MixWorkFolderLeft { recording: Uuid, path: PathBuf },
    /// The mic track was missing or cut off. The mix is whole (the mic is silence from the cut),
    /// so the upload carries on with it; this is for the log.
    MicTrackDamaged { recording: Uuid, issue: String },
    /// bruhaOS created the recording but its id could not be written beside it, so a transcript
    /// of this recording will not upload.
    ServerIdNotSaved { recording: Uuid, error: String },
}

/// The id bruhaOS gave the recording of `base`, written after the first `create` succeeds. It sits
/// in a file of its own (not in `recording.json`, which is uploaded and must not change under the
/// upload). The write is atomic.
pub fn save_server_id(dir: &Path, base: &str, id: Uuid) -> Result<()> {
    use std::io::Write;
    let target = dir.join(server_id_file(base));
    let temp = dir.join(format!(".{}.{}.tmp", server_id_file(base), Uuid::new_v4()));
    let json = serde_json::to_vec(&json!({ "recording_id": id }))?;
    let mut out = fs::File::create(&temp).map_err(|e| Error::io(&temp, e))?;
    out.write_all(&json).map_err(|e| Error::io(&temp, e))?;
    out.sync_all().map_err(|e| Error::io(&temp, e))?;
    drop(out);
    fs::rename(&temp, &target).map_err(|e| {
        let _ = fs::remove_file(&temp);
        Error::io(&target, e)
    })
}

/// The server's id for the recording of `base`, or `None` when the file is missing or unreadable
/// (a recording uploaded by an older app, or never uploaded).
pub fn read_server_id(dir: &Path, base: &str) -> Option<Uuid> {
    let bytes = fs::read(dir.join(server_id_file(base))).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.get("recording_id")?.as_str()?.parse().ok()
}

/// What turns the two tracks into the mixed file. [`mix::mix_tracks`] outside tests.
type Mixer<'a> =
    dyn Fn(&[PathBuf], &[PathBuf], &Path, &str) -> std::result::Result<MixOutcome, MixError> + Sync + 'a;

fn real_mixer(
    mic: &[PathBuf],
    meeting: &[PathBuf],
    out_dir: &Path,
    base: &str,
) -> std::result::Result<MixOutcome, MixError> {
    mix::mix_tracks(mic, meeting, out_dir, base)
}

/// Held while one process or thread mixes into a recording folder. `mix_tracks` clears the other
/// `.mix-*` work folders in the folder when it starts, so two mixes at once would delete each
/// other's work. The lock is advisory and the OS drops it when the file closes, a crash included.
const MIX_LOCK_FILE: &str = ".mix.lock";

struct MixLock {
    _held: fs::File,
}

impl MixLock {
    /// Waits for any mix already running in `dir` to finish.
    fn acquire(dir: &Path) -> std::result::Result<Self, String> {
        let path = dir.join(MIX_LOCK_FILE);
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        file.lock().map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
        Ok(Self { _held: file })
    }
}

fn mixed_entries(parts: &[PathBuf]) -> std::result::Result<Vec<MixedEntry>, String> {
    (1u32..)
        .zip(parts)
        .map(|(part, path)| {
            let bytes = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
            let filename = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            Ok(MixedEntry { part, filename, bytes })
        })
        .collect()
}

/// The track part paths of one kind, in part order.
fn track_paths(dir: &Path, m: &RecordingManifest, kind: TrackKind) -> Vec<PathBuf> {
    let mut parts: Vec<(u32, PathBuf)> = m
        .tracks
        .iter()
        .filter(|t| t.kind == kind)
        .map(|t| (t.part, dir.join(&t.filename)))
        .collect();
    parts.sort_by_key(|(part, _)| *part);
    parts.into_iter().map(|(_, path)| path).collect()
}

/// Gets the audio ready for upload and returns the manifest to upload with: it lists the mixed
/// parts when a mix is in place, and none when the two tracks must go instead.
///
/// A finished mix is reused only when [`mix::complete_parts`] says it is complete; the presence of
/// `<base> - recording.ogg` decides nothing. Otherwise the tracks are mixed. A mix that fails
/// never fails the upload: the error comes back as [`UploadEvent::MixFailed`] and the two tracks go
/// up as before. Only one mix runs in a folder at a time (see [`MixLock`]).
///
/// `recording.json` on disk is rewritten when its `mixed` list changes, so the copy that is
/// uploaded matches the files that go with it.
fn prepare_audio(
    manifest_path: &Path,
    mut manifest: RecordingManifest,
    id: Uuid,
    mixer: &Mixer<'_>,
    emit: &mut dyn FnMut(UploadEvent),
) -> RecordingManifest {
    let dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let Some(base) = manifest
        .tracks
        .first()
        .and_then(|t| base_of_track(&t.filename))
        .map(str::to_string)
    else {
        manifest.mixed.clear();
        return manifest;
    };
    let mic = track_paths(dir, &manifest, TrackKind::Mic);
    let meeting = track_paths(dir, &manifest, TrackKind::Meeting);

    // The manifest is rewritten under the lock too: every writer shares one `.tmp` name.
    let (wanted, error) = match MixLock::acquire(dir) {
        Err(error) => (Vec::new(), Some(error)),
        Ok(_lock) => {
            let mixed = (|| {
                let parts = match mix::complete_parts(dir, &base) {
                    Some(parts) => parts,
                    None => {
                        emit(UploadEvent::Mixing(id));
                        let outcome = mixer(&mic, &meeting, dir, &base).map_err(|e| e.to_string())?;
                        if let Some(path) = outcome.leftover_work_dir {
                            emit(UploadEvent::MixWorkFolderLeft { recording: id, path });
                        }
                        if let Some(issue) = outcome.mic_issue {
                            emit(UploadEvent::MicTrackDamaged { recording: id, issue });
                        }
                        outcome.parts
                    }
                };
                mixed_entries(&parts)
            })();
            let (mut wanted, mut error) = match mixed {
                Ok(entries) => (entries, None),
                Err(error) => (Vec::new(), Some(error)),
            };
            if manifest.mixed != wanted {
                let mut updated = manifest.clone();
                updated.mixed.clone_from(&wanted);
                if let Err(e) = manifest::write_atomic(manifest_path, &updated) {
                    // The uploaded recording.json would not match the files, so send the tracks.
                    wanted.clear();
                    error.get_or_insert_with(|| format!("recording.json could not be updated: {e}"));
                }
            }
            (wanted, error)
        }
    };
    manifest.mixed = wanted;
    if let Some(error) = error {
        emit(UploadEvent::MixFailed { recording: id, error });
    }
    manifest
}

/// Mixes a finished recording's two tracks, whether or not it will ever be uploaded. The app runs
/// this once after Stop, and the Library runs it for an older recording that has no mix. It is the
/// same step the upload worker runs first ([`prepare_audio`]): same folder lock, and a finished
/// mix is reused, so the upload that follows never mixes again. Returns the manifest as it now
/// stands (its `mixed` list is empty when the mix failed, with [`UploadEvent::MixFailed`] emitted).
///
/// Whether a recording is live is not decided here, and neither the manifest's status nor its end
/// time says so (a crash leaves both unfinished): a caller that could be looking at a recording in
/// progress must check that first, as [`crate::library::ensure_mixed`] does. A manifest that
/// cannot be read is an error.
pub fn mix_recording(
    manifest_path: &Path,
    emit: &mut dyn FnMut(UploadEvent),
) -> Result<RecordingManifest> {
    mix_recording_with(manifest_path, &real_mixer, emit)
}

fn mix_recording_with(
    manifest_path: &Path,
    mixer: &Mixer<'_>,
    emit: &mut dyn FnMut(UploadEvent),
) -> Result<RecordingManifest> {
    let manifest = read_manifest(manifest_path)?;
    let id = manifest.client_recording_id;
    Ok(prepare_audio(manifest_path, manifest, id, mixer, emit))
}

// ---------------------------------------------------------------------------------------------
// The queue
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemState {
    Queued,
    Uploading,
    /// `next_at: None` means a manual "Retry upload" is needed.
    Failed { attempts: u32, last_error: String, next_at: Option<SystemTime> },
    /// Terminal: never retried, not counted as waiting, left out of "Retry upload".
    Dropped { reason: String },
    Done,
}

impl ItemState {
    fn is_finished(&self) -> bool {
        matches!(self, ItemState::Done | ItemState::Dropped { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: Uuid,
    pub manifest_path: PathBuf,
    pub state: ItemState,
    /// When the first try began; the 6 hour deadline counts from here. Cleared by a manual retry.
    #[serde(default)]
    pub started_at: Option<SystemTime>,
    /// The kind of the file in flight when the last try failed, for the give-up log line.
    #[serde(default)]
    pub failed_file: Option<String>,
    /// The audio set the first `create` for this recording listed. Once set it never changes: a
    /// repeated `create` with another set would add the new files beside the old ones on the
    /// server. Empty in a queue file from before this field, and until the first try.
    #[serde(default)]
    pub audio_set: Option<AudioSet>,
    /// What the item uploads. A queue file from before transcripts has none: a recording.
    #[serde(default)]
    pub job: ItemJob,
}

/// What a queue item uploads. `manifest_path` always names the recording's `recording.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemJob {
    /// The recording itself: `create → PUT → confirm → complete`.
    #[default]
    Recording,
    /// A transcript of an uploaded recording: `append → PUT → confirm`. `filename` is the VTT in
    /// the recording's folder; a re-transcribe overwrites that file, and the next try sends the
    /// current one.
    Transcript { server_recording_id: Uuid, filename: String },
}

impl QueueItem {
    pub fn is_transcript(&self) -> bool {
        matches!(self.job, ItemJob::Transcript { .. })
    }
}

/// Which audio goes to the server for one recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioSet {
    /// The mixed file.
    Mixed,
    /// The mic and meeting tracks.
    Tracks,
}

#[derive(Serialize, Deserialize)]
struct QueueFile {
    version: u32,
    items: Vec<QueueItem>,
}

const QUEUE_VERSION: u32 = 1;

/// The queue of recordings to upload, saved to one JSON file.
#[derive(Debug)]
pub struct UploadQueue {
    path: PathBuf,
    items: Vec<QueueItem>,
}

impl UploadQueue {
    /// An empty queue that saves to `path`.
    pub fn new(path: PathBuf) -> Self {
        Self { path, items: Vec::new() }
    }

    /// A missing file is an empty queue; a damaged one is an error. An item that was `Uploading`
    /// when the app stopped is queued again.
    pub fn load(path: &Path) -> Result<Self> {
        let items = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<QueueFile>(&bytes)?.items,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(Error::io(path, e)),
        };
        let mut queue = Self { path: path.to_path_buf(), items };
        for item in &mut queue.items {
            if item.state == ItemState::Uploading {
                item.state = ItemState::Queued;
            }
        }
        Ok(queue)
    }

    pub fn items(&self) -> &[QueueItem] {
        &self.items
    }

    /// Adds a finished recording. The same manifest is never queued twice. The item id is the
    /// recording's own id when the manifest can be read.
    pub fn enqueue(&mut self, manifest_path: PathBuf) {
        if self.items.iter().any(|i| i.manifest_path == manifest_path && !i.is_transcript()) {
            return;
        }
        let id = read_manifest(&manifest_path)
            .map_or_else(|_| Uuid::new_v4(), |m| m.client_recording_id);
        self.items.push(QueueItem {
            id,
            manifest_path,
            state: ItemState::Queued,
            started_at: None,
            failed_file: None,
            audio_set: None,
            job: ItemJob::Recording,
        });
    }

    /// Adds the upload of a transcript VTT (`filename`, in the recording's folder) to the recording
    /// `server_recording_id` on bruhaOS. A transcript of this recording that has not gone up yet
    /// (queued, or failed and waiting) is replaced by this one, so a re-transcribe sends only the
    /// newest; one that is uploading or done stays, and this one follows it (the server keeps the
    /// newest version it confirms). Returns the new item's id.
    pub fn enqueue_transcript(
        &mut self,
        manifest_path: PathBuf,
        server_recording_id: Uuid,
        filename: String,
    ) -> Uuid {
        self.items.retain(|i| {
            !(i.manifest_path == manifest_path
                && i.is_transcript()
                && matches!(i.state, ItemState::Queued | ItemState::Failed { .. }))
        });
        let id = Uuid::new_v4();
        self.items.push(QueueItem {
            id,
            manifest_path,
            state: ItemState::Queued,
            started_at: None,
            failed_file: None,
            audio_set: None,
            job: ItemJob::Transcript { server_recording_id, filename },
        });
        // A recording already deleted on bruhaOS has nowhere to take it.
        self.drop_transcripts_of_dropped_recordings();
        id
    }

    fn with_item(&mut self, id: Uuid, change: impl FnOnce(&mut QueueItem)) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            change(item);
        }
    }

    pub fn set_started_at(&mut self, id: Uuid, at: Option<SystemTime>) {
        self.with_item(id, |i| i.started_at = at);
    }

    pub fn set_failed_file(&mut self, id: Uuid, kind: Option<&str>) {
        self.with_item(id, |i| i.failed_file = kind.map(str::to_string));
    }

    pub fn set_audio_set(&mut self, id: Uuid, set: AudioSet) {
        self.with_item(id, |i| i.audio_set = Some(set));
    }

    /// True while any recording still needs an upload or a decision (anything not done or dropped).
    pub fn has_pending(&self) -> bool {
        self.items.iter().any(|i| !i.state.is_finished())
    }

    /// The first item due now: queued, or failed with a retry time that has passed. A transcript
    /// is not due until its recording has uploaded (see [`transcript_may_run`](Self::transcript_may_run)).
    pub fn next_due(&self, now: SystemTime) -> Option<QueueItem> {
        self.items
            .iter()
            .find(|i| {
                let due = match &i.state {
                    ItemState::Queued => true,
                    ItemState::Failed { next_at: Some(at), .. } => *at <= now,
                    _ => false,
                };
                due && (!i.is_transcript() || self.transcript_may_run(&i.manifest_path))
            })
            .cloned()
    }

    /// The item of the recording itself for `manifest_path`, if the queue still holds it.
    fn recording_item(&self, manifest_path: &Path) -> Option<&QueueItem> {
        self.items.iter().find(|i| i.manifest_path == manifest_path && !i.is_transcript())
    }

    /// A transcript goes up only once its recording is ready on the server, because a pending
    /// transcript part would make the recording's own `complete` answer incomplete. That is when
    /// the recording's item is done, or is no longer in the queue (a finished one is forgotten
    /// after 50 more).
    fn transcript_may_run(&self, manifest_path: &Path) -> bool {
        self.recording_item(manifest_path).is_none_or(|i| i.state == ItemState::Done)
    }

    /// A transcript whose recording was dropped (deleted on bruhaOS) has nowhere to go: it is
    /// dropped too, with the reason.
    fn drop_transcripts_of_dropped_recordings(&mut self) {
        let gone: Vec<PathBuf> = self
            .items
            .iter()
            .filter(|i| !i.is_transcript() && matches!(i.state, ItemState::Dropped { .. }))
            .map(|i| i.manifest_path.clone())
            .collect();
        for item in &mut self.items {
            if item.is_transcript() && !item.state.is_finished() && gone.contains(&item.manifest_path) {
                item.state = ItemState::Dropped { reason: MSG_TRANSCRIPT_RECORDING_GONE.into() };
            }
        }
    }

    pub fn mark(&mut self, id: Uuid, state: ItemState) {
        let dropped_recording = matches!(&state, ItemState::Dropped { .. });
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.state = state;
        }
        if dropped_recording {
            self.drop_transcripts_of_dropped_recordings();
        }
        let finished = self.items.iter().filter(|i| i.state.is_finished()).count();
        let mut drop_first = finished.saturating_sub(FINISHED_KEPT);
        self.items.retain(|i| {
            if drop_first > 0 && i.state.is_finished() {
                drop_first -= 1;
                false
            } else {
                true
            }
        });
    }

    /// "Retry upload": every failed item is queued again with a clean attempt count. Dropped and
    /// done items are left alone. Returns how many were queued.
    pub fn retry_failed(&mut self) -> usize {
        self.retry_where(|_| true)
    }

    /// Like [`retry_failed`](Self::retry_failed), for the failures whose `last_error` is `reason`.
    pub fn retry_failed_with(&mut self, reason: &str) -> usize {
        self.retry_where(|last_error| last_error == reason)
    }

    /// For app launch: a recording that ran out of retries (8 attempts, or the 6 hour deadline)
    /// is queued again with a fresh attempt count and deadline. Failures the user must act on (a
    /// rejected key, the daily limit, a missing file, a refused recording) stay as they are.
    /// Returns how many were queued.
    pub fn requeue_exhausted(&mut self) -> usize {
        let mut n = 0;
        for item in &mut self.items {
            let exhausted = match &item.state {
                ItemState::Failed { attempts, last_error, next_at: None } => {
                    last_error == MSG_DEADLINE
                        || (*attempts >= MAX_ATTEMPTS
                            && ![ERR_KEY_REJECTED, ERR_DAILY_LIMIT, ERR_FILE_MISSING]
                                .contains(&last_error.as_str()))
                }
                _ => false,
            };
            if exhausted {
                item.state = ItemState::Queued;
                item.started_at = None;
                n += 1;
            }
        }
        n
    }

    fn retry_where(&mut self, pick: impl Fn(&str) -> bool) -> usize {
        let mut n = 0;
        for item in &mut self.items {
            if matches!(&item.state, ItemState::Failed { last_error, .. } if pick(last_error)) {
                item.state = ItemState::Queued;
                item.started_at = None;
                n += 1;
            }
        }
        n
    }

    /// Writes to `<path>.tmp`, syncs, then renames over the queue file.
    pub fn save(&self) -> Result<()> {
        use std::io::Write;
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        }
        let file = QueueFile { version: QUEUE_VERSION, items: self.items.clone() };
        let json = serde_json::to_vec(&file)?;
        let mut out = fs::File::create(&tmp).map_err(|e| Error::io(&tmp, e))?;
        out.write_all(&json).map_err(|e| Error::io(&tmp, e))?;
        out.sync_all().map_err(|e| Error::io(&tmp, e))?;
        drop(out);
        fs::rename(&tmp, &self.path).map_err(|e| Error::io(&self.path, e))
    }
}

fn read_manifest(path: &Path) -> Result<RecordingManifest> {
    let bytes = fs::read(path).map_err(|e| Error::io(path, e))?;
    Ok(serde_json::from_slice(&bytes)?)
}

// ---------------------------------------------------------------------------------------------
// The HTTP client
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub connect: Duration,
    /// The longest one request may take; a `PUT` of a large part is the slow one.
    pub overall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self { connect: Duration::from_secs(15), overall: Duration::from_secs(600) }
    }
}

/// Sends every `*.localhost` name to 127.0.0.1 (the local stack of D12) and leaves other names to
/// the system.
struct LocalhostResolver;

impl Resolve for LocalhostResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_ascii_lowercase();
        let found: std::result::Result<Addrs, Box<dyn std::error::Error + Send + Sync>> =
            if host.ends_with(".localhost") {
                Ok(Box::new(std::iter::once(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))))
            } else {
                // The blocking client resolves on its own thread, so a blocking lookup is fine.
                (host.as_str(), 0)
                    .to_socket_addrs()
                    .map(|addrs| Box::new(addrs) as Addrs)
                    .map_err(Into::into)
            };
        Box::pin(std::future::ready(found))
    }
}

/// The client type [`http_client`] builds, named here so callers need no HTTP crate of their own.
pub type HttpClient = Client;

/// The one HTTP client the worker uses: rustls, no redirects (a redirect would carry the key
/// somewhere the user did not choose), and `*.localhost` resolved locally.
pub fn http_client(timeouts: Timeouts) -> Client {
    Client::builder()
        .tls_backend_rustls()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeouts.connect)
        .timeout(timeouts.overall)
        .dns_resolver(Arc::new(LocalhostResolver))
        .user_agent(concat!("bruha-recorder/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("the static HTTP client settings are valid")
}

/// `https://` for any host; `http://` only for `localhost`, `127.0.0.1` and `*.localhost`. The
/// same rule the app's Settings applies, checked again here because the key goes to this address.
fn checked_url(raw: &str) -> std::result::Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "That is not a web address.".to_string())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The address must not hold a user name or password.".into());
    }
    let host = url.host_str().map(str::to_ascii_lowercase).unwrap_or_default();
    let local = host == "localhost" || host == "127.0.0.1" || host.ends_with(".localhost");
    match url.scheme() {
        "https" if !host.is_empty() => Ok(url),
        "http" if local => Ok(url),
        _ => Err("The address must start with https://.".into()),
    }
}

// ---------------------------------------------------------------------------------------------
// The worker
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerSettings {
    pub server_url: Option<String>,
    pub key: Option<String>,
}

/// Where an upload stands. `file_index` counts from 1; `bytes_*` cover the files this run sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadProgress {
    pub recording: Uuid,
    pub file_index: usize,
    pub file_count: usize,
    pub bytes_sent: u64,
    pub bytes_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// Nothing is due.
    Idle,
    WaitingForServer,
    WaitingForKey,
    Uploaded(Uuid),
    Failed(Uuid, String),
    Dropped(Uuid, String),
    /// The recording's state changed (the server may well have accepted it) but the queue file
    /// could not be written. A local problem, not an upload failure.
    QueueNotSaved(Uuid, String),
}

/// Why one `create → PUT → confirm → complete` pass ended early.
enum Stop {
    /// Ask `create` for fresh upload URLs.
    Refresh,
    Retry { reason: String, retry_after: Option<Duration> },
    Failed(String),
    Reauth,
    Gone(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    recording_id: Uuid,
    uploads: Vec<UploadTarget>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadTarget {
    file_id: Uuid,
    kind: String,
    part: u32,
    signed_url: String,
}

/// Why reading an answer body failed, with no URL in it. The `io::Error` from reqwest's `Read`
/// can carry the request URL, and a signed upload URL holds a token that must never reach a log,
/// the tray or a queue outcome. A reqwest error is stripped of its URL; any other error text goes
/// through [`without_urls`].
fn body_read_failure(e: io::Error) -> String {
    let kind = e.kind();
    let text = match e.into_inner() {
        Some(inner) => match inner.downcast::<reqwest::Error>() {
            Ok(failure) => failure.without_url().to_string(),
            Err(other) => other.to_string(),
        },
        None => kind.to_string(),
    };
    without_urls(&text)
}

/// `text` with every `http://` or `https://` address cut out, up to the next space, quote or
/// bracket. A backstop for error texts whose source this code does not control.
fn without_urls(text: &str) -> String {
    const SCHEMES: [&str; 2] = ["https://", "http://"];
    const ENDS: [char; 6] = [' ', '"', '\'', ')', '>', '\n'];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = SCHEMES.iter().filter_map(|s| rest.find(s)).min() {
        out.push_str(&rest[..at]);
        out.push_str("<address removed>");
        let after = &rest[at..];
        rest = match after.find(|c| ENDS.contains(&c)) {
            Some(end) => &after[end..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// The server's answer text, or why the call ended the pass.
fn exchange(op: Op, request: RequestBuilder) -> std::result::Result<String, Stop> {
    let limit = if op == Op::Create { CREATE_READ_LIMIT } else { BODY_READ_LIMIT };
    // The error text drops the URL: a signed upload URL carries a token.
    let lost = |e: reqwest::Error| Stop::Retry {
        reason: format!("{ERR_NO_CONNECTION}: {}", without_urls(&e.without_url().to_string())),
        retry_after: None,
    };
    let response = request.send().map_err(lost)?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|secs| Duration::from_secs(secs).min(RETRY_AFTER_CAP));
    let mut raw = Vec::new();
    response
        .take(limit)
        .read_to_end(&mut raw)
        .map_err(|e| Stop::Retry {
            reason: format!("{ERR_NO_CONNECTION}: answer cut off ({})", body_read_failure(e)),
            retry_after: None,
        })?;
    let body = String::from_utf8_lossy(&raw).into_owned();
    match classify(op, status, &body) {
        Outcome::Done => Ok(body),
        Outcome::Retry => Err(Stop::Retry {
            reason: if status == 429 {
                "bruhaOS asked the recorder to slow down".into()
            } else {
                format!("bruhaOS did not answer properly ({status})")
            },
            retry_after,
        }),
        Outcome::Permanent(reason) => Err(Stop::Failed(reason)),
        Outcome::Reauth => Err(Stop::Reauth),
        Outcome::RefreshUrls => Err(Stop::Refresh),
        Outcome::Gone(reason) => Err(Stop::Gone(reason)),
    }
}

/// Counts the bytes the HTTP stack has taken from the file, for the progress report.
struct CountingReader {
    inner: Cursor<Vec<u8>>,
    taken: Arc<AtomicU64>,
}

impl Read for CountingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.taken.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// A `PUT` as the contract-test hook sees it, before it is sent.
#[cfg(feature = "contract-test")]
pub struct PutRequest {
    pub url: String,
    pub body: Vec<u8>,
    /// Failed tries so far for this recording (0 on the first pass).
    pub attempt: u32,
}

/// Test-only: rewrites a `PUT` (tamper the token, truncate the body) before it is sent.
#[cfg(feature = "contract-test")]
pub type PutTransform = Box<dyn FnMut(&mut PutRequest) + Send>;

struct Hooks<'a> {
    #[cfg(feature = "contract-test")]
    put: Option<&'a mut PutTransform>,
    #[cfg(not(feature = "contract-test"))]
    _unused: std::marker::PhantomData<&'a ()>,
}

impl Hooks<'_> {
    #[cfg(feature = "contract-test")]
    fn none() -> Self {
        Self { put: None }
    }

    #[cfg(not(feature = "contract-test"))]
    fn none() -> Self {
        Self { _unused: std::marker::PhantomData }
    }
}

struct Ctx<'a> {
    client: &'a Client,
    base: &'a Url,
    key: &'a str,
    id: Uuid,
    dir: &'a Path,
    manifest: &'a RecordingManifest,
    files: &'a [FileOnDisk],
}

impl Ctx<'_> {
    fn api(&self, path: &str) -> RequestBuilder {
        let url = format!("{}/{path}", self.base.as_str().trim_end_matches('/'));
        self.client.post(url).bearer_auth(self.key).timeout(API_TIMEOUT)
    }
}

/// One file's place in a run, for progress reports.
struct Place {
    recording: Uuid,
    index: usize,
    count: usize,
    before: u64,
    total: u64,
}

impl Place {
    fn report(&self, progress: &mut dyn FnMut(UploadProgress), within_file: u64) {
        progress(UploadProgress {
            recording: self.recording,
            file_index: self.index,
            file_count: self.count,
            bytes_sent: self.before + within_file,
            bytes_total: self.total,
        });
    }
}

/// `PUT`s one file to its signed URL. The key is not sent: the URL carries its own authority.
fn put_file(
    ctx: &Ctx,
    target: &UploadTarget,
    file: &FileOnDisk,
    attempt: u32,
    place: &Place,
    progress: &mut dyn FnMut(UploadProgress),
    hooks: &mut Hooks,
) -> std::result::Result<(), Stop> {
    let url = checked_url(&target.signed_url).map_err(Stop::Failed)?;
    let body = fs::read(&file.path).map_err(|_| Stop::Failed(ERR_FILE_MISSING.into()))?;
    if body.len() as u64 != file.size_bytes {
        return Err(Stop::Failed(MSG_FILE_CHANGED.into()));
    }
    #[cfg(feature = "contract-test")]
    let (put_url, body) = {
        let mut request = PutRequest { url: url.to_string(), body, attempt };
        if let Some(transform) = hooks.put.as_mut() {
            transform(&mut request);
        }
        (request.url, request.body)
    };
    #[cfg(not(feature = "contract-test"))]
    let put_url = {
        let _ = (attempt, &hooks);
        url.to_string()
    };

    let len = body.len() as u64;
    let taken = Arc::new(AtomicU64::new(0));
    let reader = CountingReader { inner: Cursor::new(body), taken: Arc::clone(&taken) };
    let request = ctx
        .client
        .put(put_url)
        .header(CONTENT_TYPE, file.content_type())
        .body(Body::sized(reader, len));
    place.report(progress, 0);
    // The request blocks, so it runs on its own thread while this one reports progress.
    let finished = std::thread::scope(|scope| {
        let sending = scope.spawn(move || exchange(Op::Put, request));
        while !sending.is_finished() {
            std::thread::sleep(PROGRESS_EVERY);
            place.report(progress, taken.load(Ordering::Relaxed).min(len));
        }
        sending.join()
    });
    match finished {
        Ok(answer) => answer.map(|_| place.report(progress, len)),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// One `create → PUT each file → confirm → complete` pass.
fn run_cycle(
    ctx: &Ctx,
    attempt: u32,
    progress: &mut dyn FnMut(UploadProgress),
    events: &mut dyn FnMut(UploadEvent),
    hooks: &mut Hooks,
    at: &mut Option<&'static str>,
) -> std::result::Result<(), Stop> {
    let request = ctx.api("api/recordings").json(&create_body(ctx.manifest, ctx.files));
    let answer = exchange(Op::Create, request)?;
    let created: Created =
        serde_json::from_str(&answer).map_err(|_| Stop::Retry {
            reason: MSG_BAD_ANSWER.into(),
            retry_after: None,
        })?;
    // Saved now, not at the end: the id exists on the server from this answer on. It is a file of
    // its own, so the `recording.json` that is about to be uploaded does not change.
    if let Some(base) = ctx.manifest.tracks.first().and_then(|t| base_of_track(&t.filename)) {
        if read_server_id(ctx.dir, base) != Some(created.recording_id) {
            if let Err(e) = save_server_id(ctx.dir, base, created.recording_id) {
                events(UploadEvent::ServerIdNotSaved { recording: ctx.id, error: e.to_string() });
            }
        }
    }

    let mut todo = Vec::new();
    for target in &created.uploads {
        let file = uploadable(ctx.files)
            .find(|f| f.kind == target.kind && f.part == target.part)
            .ok_or_else(|| Stop::Failed(MSG_BAD_ANSWER.into()))?;
        todo.push((target, file));
    }
    let total: u64 = todo.iter().map(|(_, f)| f.size_bytes).sum();
    let mut before = 0;
    for (i, (target, file)) in todo.iter().enumerate() {
        let place = Place { recording: ctx.id, index: i + 1, count: todo.len(), before, total };
        *at = Some(file.kind);
        put_file(ctx, target, file, attempt, &place, progress, hooks)?;
        let confirm = format!("api/recordings/{}/files/{}/confirm", created.recording_id, target.file_id);
        exchange(Op::Confirm, ctx.api(&confirm))?;
        before += file.size_bytes;
    }
    *at = None;
    exchange(Op::Complete, ctx.api(&format!("api/recordings/{}/complete", created.recording_id)))?;
    Ok(())
}

/// One `append → PUT → confirm` pass for the transcript in `ctx.files[0]`. Asking again for a
/// transcript the server already holds is safe: an unfinished row of the same size is reused, and a
/// finished one answers with nothing left to send.
fn append_cycle(
    ctx: &Ctx,
    server_id: Uuid,
    attempt: u32,
    progress: &mut dyn FnMut(UploadProgress),
    hooks: &mut Hooks,
    at: &mut Option<&'static str>,
) -> std::result::Result<(), Stop> {
    let file = &ctx.files[0];
    let body = json!({
        "kind": file.kind,
        "filename": file.filename,
        "sizeBytes": file.size_bytes,
        "contentType": file.content_type(),
    });
    let request = ctx.api(&format!("api/recordings/{server_id}/files")).json(&body);
    let answer = exchange(Op::Append, request)?;
    let created: Created = serde_json::from_str(&answer)
        .map_err(|_| Stop::Retry { reason: MSG_BAD_ANSWER.into(), retry_after: None })?;
    match created.uploads.as_slice() {
        [] => Ok(()),
        [target] if target.kind == file.kind && target.part >= 1 => {
            let place = Place {
                recording: ctx.id,
                index: 1,
                count: 1,
                before: 0,
                total: file.size_bytes,
            };
            *at = Some(file.kind);
            put_file(ctx, target, file, attempt, &place, progress, hooks)?;
            let confirm = format!("api/recordings/{server_id}/files/{}/confirm", target.file_id);
            exchange(Op::Confirm, ctx.api(&confirm))?;
            *at = None;
            Ok(())
        }
        _ => Err(Stop::Failed(MSG_BAD_ANSWER.into())),
    }
}

/// Saves the queue after a final state. A queue that cannot be saved is reported as its own
/// outcome, whatever the upload did: the upload may be repeated after a restart, which the
/// server's `create` tolerates.
fn settle(queue: &mut UploadQueue, id: Uuid, state: ItemState, outcome: RunOutcome) -> RunOutcome {
    queue.mark(id, state);
    match queue.save() {
        Ok(()) => outcome,
        Err(e) => RunOutcome::QueueNotSaved(id, e.to_string()),
    }
}

fn fail(
    queue: &mut UploadQueue,
    id: Uuid,
    attempts: u32,
    last_error: &str,
    next_at: Option<SystemTime>,
    detail: Option<String>,
) -> RunOutcome {
    let message = detail.unwrap_or_else(|| last_error.to_string());
    let state = ItemState::Failed { attempts, last_error: last_error.to_string(), next_at };
    settle(queue, id, state, RunOutcome::Failed(id, message))
}

/// The attempt count a permanent failure is stored with: one more than before, but never the
/// cap, which is how a launch tells "ran out of retries" from "the user must act".
fn permanent_attempts(attempts: u32) -> u32 {
    (attempts + 1).min(MAX_ATTEMPTS - 1)
}

fn upload_one(
    queue: &mut UploadQueue,
    item: QueueItem,
    env: (&Client, &Url, &str),
    now: SystemTime,
    progress: &mut dyn FnMut(UploadProgress),
    events: &mut dyn FnMut(UploadEvent),
    hooks: &mut Hooks,
) -> RunOutcome {
    let id = item.id;
    let started_with = match &item.state {
        ItemState::Failed { attempts, .. } => *attempts,
        _ => 0,
    };
    if let ItemJob::Transcript { server_recording_id, filename } = item.job.clone() {
        return append_one(queue, &item, (server_recording_id, &filename), env, now, progress, hooks);
    }
    let manifest = match read_manifest(&item.manifest_path) {
        Ok(m) => m,
        Err(Error::Io { path, .. }) => {
            let detail = format!("{ERR_FILE_MISSING}: {}", path.display());
            return fail(queue, id, started_with, ERR_FILE_MISSING, None, Some(detail));
        }
        Err(e) => {
            let reason = format!("recording.json could not be read: {e}");
            return fail(queue, id, started_with, &reason, None, None);
        }
    };
    if manifest.ended_at.is_none() {
        return fail(queue, id, started_with, MSG_NO_END, None, None);
    }
    let dir = item.manifest_path.parent().unwrap_or_else(|| Path::new("."));
    // Once a create has listed a set, that set is fixed for this recording (see `QueueItem`).
    let manifest = match item.audio_set {
        Some(AudioSet::Tracks) => RecordingManifest { mixed: Vec::new(), ..manifest },
        _ => prepare_audio(&item.manifest_path, manifest, id, &real_mixer, events),
    };
    let chosen = if manifest.mixed.is_empty() { AudioSet::Tracks } else { AudioSet::Mixed };
    if item.audio_set == Some(AudioSet::Mixed) && chosen == AudioSet::Tracks {
        return fail(queue, id, permanent_attempts(started_with), ERR_MIX_REMAKE, None, None);
    }
    let files = match files_on_disk(dir, &manifest) {
        Ok(files) => files,
        Err(missing) => {
            let detail = format!("{ERR_FILE_MISSING}: {}", missing.name);
            return fail(queue, id, started_with, ERR_FILE_MISSING, None, Some(detail));
        }
    };
    let (client, base, key) = env;
    let ctx = Ctx { client, base, key, id, dir, manifest: &manifest, files: &files };
    let on_start = |queue: &mut UploadQueue| {
        if item.audio_set.is_none() {
            // Written before the first create, so a restart cannot choose again. A save that
            // fails is reported when the try ends (`settle` saves again).
            queue.set_audio_set(id, chosen);
            let _ = queue.save();
        }
    };
    drive(queue, &item, now, started_with, on_start, |attempts, at| {
        run_cycle(&ctx, attempts, progress, events, hooks, at)
    })
}

/// The `append → PUT → confirm` upload of one transcript. The same retries, backoff, deadline and
/// failure rules as a recording ([`drive`]); no `complete` call, because the recording is already
/// ready and a `complete` while the new transcript is pending would answer "incomplete".
fn append_one(
    queue: &mut UploadQueue,
    item: &QueueItem,
    (server_id, filename): (Uuid, &str),
    env: (&Client, &Url, &str),
    now: SystemTime,
    progress: &mut dyn FnMut(UploadProgress),
    hooks: &mut Hooks,
) -> RunOutcome {
    let id = item.id;
    let started_with = match &item.state {
        ItemState::Failed { attempts, .. } => *attempts,
        _ => 0,
    };
    let manifest = match read_manifest(&item.manifest_path) {
        Ok(m) => m,
        Err(e) => {
            let detail = format!("{ERR_FILE_MISSING}: recording.json ({e})");
            return fail(queue, id, started_with, ERR_FILE_MISSING, None, Some(detail));
        }
    };
    let dir = item.manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let Some(file) = stat(dir, filename, "transcript", 1).filter(|f| f.size_bytes > 0) else {
        let detail = format!("{ERR_FILE_MISSING}: {filename}");
        return fail(queue, id, started_with, ERR_FILE_MISSING, None, Some(detail));
    };
    let files = [file];
    let (client, base, key) = env;
    let ctx = Ctx { client, base, key, id, dir, manifest: &manifest, files: &files };
    drive(queue, item, now, started_with, |_| {}, |attempts, at| {
        append_cycle(&ctx, server_id, attempts, progress, hooks, at)
    })
}

/// Runs `cycle` until it succeeds or stops for good, applying the retry rules every upload shares:
/// refreshed URLs, backoff with jitter, the 8-attempt cap, the 6 hour deadline, and what each kind
/// of stop means for the queue item. `on_start` runs once the deadline check has passed, before
/// the first try.
fn drive(
    queue: &mut UploadQueue,
    item: &QueueItem,
    now: SystemTime,
    started_with: u32,
    on_start: impl FnOnce(&mut UploadQueue),
    mut cycle: impl FnMut(u32, &mut Option<&'static str>) -> std::result::Result<(), Stop>,
) -> RunOutcome {
    let id = item.id;
    let mut attempts = started_with;
    let mut rng = SystemRng::new();
    let began = item.started_at.unwrap_or_else(|| now.max(SystemTime::now()));
    let deadline = began + TOTAL_DEADLINE;
    if now.max(SystemTime::now()) > deadline {
        return fail(queue, id, started_with, MSG_DEADLINE, None, None);
    }
    queue.set_started_at(id, Some(began));
    on_start(queue);
    loop {
        queue.mark(id, ItemState::Uploading);
        let mut at = None;
        let result = cycle(attempts, &mut at);
        queue.set_failed_file(id, if result.is_err() { at } else { None });
        match result {
            Ok(()) => return settle(queue, id, ItemState::Done, RunOutcome::Uploaded(id)),
            Err(Stop::Refresh) => {
                attempts += 1;
                if attempts >= MAX_ATTEMPTS {
                    let reason = "bruhaOS kept refusing the uploaded files";
                    return fail(queue, id, attempts, reason, None, None);
                }
            }
            Err(Stop::Retry { reason, retry_after }) => {
                attempts += 1;
                // The wait counts from the failure, not from when the tick began: an upload can
                // run for minutes before it fails. `now` stays a floor for callers that pass a
                // later time.
                let failed_at = now.max(SystemTime::now());
                let wait = retry_after.unwrap_or_else(|| backoff(attempts - 1, BACKOFF_BASE_MS, &mut rng));
                let next_at = (attempts < MAX_ATTEMPTS)
                    .then_some(failed_at + wait)
                    .filter(|at| *at <= deadline);
                if attempts < MAX_ATTEMPTS && next_at.is_none() {
                    // Stopped by the deadline, not the cap: stored as the deadline failure so a
                    // launch queues it again; the real reason stays in the outcome and the log.
                    return fail(queue, id, attempts, MSG_DEADLINE, None, Some(reason));
                }
                return fail(queue, id, attempts, &reason, next_at, None);
            }
            Err(Stop::Failed(reason)) => {
                return fail(queue, id, permanent_attempts(attempts), &reason, None, None);
            }
            Err(Stop::Reauth) => {
                return fail(queue, id, permanent_attempts(attempts), ERR_KEY_REJECTED, None, None);
            }
            Err(Stop::Gone(reason)) => {
                let state = ItemState::Dropped { reason: reason.clone() };
                return settle(queue, id, state, RunOutcome::Dropped(id, reason));
            }
        }
    }
}

fn run_inner(
    queue: &mut UploadQueue,
    client: &Client,
    settings: &WorkerSettings,
    now: SystemTime,
    progress: &mut dyn FnMut(UploadProgress),
    events: &mut dyn FnMut(UploadEvent),
    hooks: &mut Hooks,
) -> RunOutcome {
    let Some(item) = queue.next_due(now) else {
        return RunOutcome::Idle;
    };
    let filled = |value: &Option<String>| value.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    // An address that does not pass the check is as good as none: nothing is sent to it.
    let Some(base) = filled(&settings.server_url).and_then(|raw| checked_url(&raw).ok()) else {
        return RunOutcome::WaitingForServer;
    };
    let Some(key) = filled(&settings.key) else {
        return RunOutcome::WaitingForKey;
    };
    upload_one(queue, item, (client, &base, &key), now, progress, events, hooks)
}

/// Uploads the next due recording, if any, start to finish. Serial: one recording per call.
///
/// The recording's two tracks are mixed into one file first, and that file goes up in their place
/// (see [`prepare_audio`]). A mix that fails does not fail the upload.
pub fn run_once(
    queue: &mut UploadQueue,
    client: &Client,
    settings: &WorkerSettings,
    now: SystemTime,
    progress: &mut dyn FnMut(UploadProgress),
) -> RunOutcome {
    run_once_observed(queue, client, settings, now, progress, &mut |_| {})
}

/// [`run_once`] that also reports what happened while the audio was prepared (a mix started, a
/// mix failed and the tracks go up instead).
pub fn run_once_observed(
    queue: &mut UploadQueue,
    client: &Client,
    settings: &WorkerSettings,
    now: SystemTime,
    progress: &mut dyn FnMut(UploadProgress),
    events: &mut dyn FnMut(UploadEvent),
) -> RunOutcome {
    run_inner(queue, client, settings, now, progress, events, &mut Hooks::none())
}

/// [`run_once`] with a hook that may rewrite each `PUT` before it is sent. Test builds only.
#[cfg(feature = "contract-test")]
pub fn run_once_with(
    queue: &mut UploadQueue,
    client: &Client,
    settings: &WorkerSettings,
    now: SystemTime,
    progress: &mut dyn FnMut(UploadProgress),
    transform: Option<&mut PutTransform>,
) -> RunOutcome {
    run_inner(queue, client, settings, now, progress, &mut |_| {}, &mut Hooks { put: transform })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a fixed draw, so a test can ask for the top of the range.
    struct Fixed(u64);

    impl Rng for Fixed {
        fn next_u64(&mut self) -> u64 {
            self.0
        }
    }

    /// Serves one canned reply on a local port and returns the port. The reply promises 1000 body
    /// bytes and sends 7, so a body read ends in an error.
    fn serve_cut_off_answer() -> u16 {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut chunk = [0u8; 512];
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = conn.read(&mut chunk).unwrap();
                assert!(n > 0, "the client closed before sending a full request");
                seen.extend_from_slice(&chunk[..n]);
            }
            conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\npartial").unwrap();
        });
        port
    }

    #[test]
    fn a_cut_off_answer_never_puts_the_signed_url_in_the_reason() {
        let port = serve_cut_off_answer();
        let client = http_client(Timeouts::default());
        let url = format!("http://127.0.0.1:{port}/put?token=SECRETTOKEN&sig=abc");
        let request = client.get(url);
        let Err(Stop::Retry { reason, .. }) = exchange(Op::Put, request) else {
            panic!("a cut-off body must end the pass with a retry");
        };
        assert!(reason.starts_with(ERR_NO_CONNECTION), "{reason}");
        assert!(reason.contains("answer cut off"), "{reason}");
        for leaked in ["token=", "SECRETTOKEN", "sig=", "127.0.0.1"] {
            assert!(!reason.contains(leaked), "reason leaks `{leaked}`: {reason}");
        }
    }

    #[test]
    fn a_body_read_error_that_names_a_url_is_scrubbed() {
        let e = io::Error::other("error decoding response body for url (https://s3.example/b/k?token=abc&x=1)");
        let text = body_read_failure(e);
        assert!(!text.contains("token="), "{text}");
        assert!(!text.contains("s3.example"), "{text}");
        assert!(text.starts_with("error decoding response body"), "{text}");
    }

    #[test]
    fn a_body_read_error_with_no_source_text_names_its_kind() {
        let text = body_read_failure(io::ErrorKind::UnexpectedEof.into());
        assert!(text.contains("end of file"), "{text}");
    }

    #[test]
    fn without_urls_cuts_each_address_and_keeps_the_rest() {
        assert_eq!(without_urls("plain text"), "plain text");
        assert_eq!(
            without_urls("a http://h/p?token=1 b https://h2/q\"c"),
            "a <address removed> b <address removed>\"c"
        );
        assert_eq!(without_urls("trailing https://h/p?token=1"), "trailing <address removed>");
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-upload-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn upload_backoff_stays_within_the_doubling_ceiling_for_attempts_0_to_7() {
        let base = 1_000;
        for attempt in 0..=7u32 {
            let ceiling = base * (1u64 << attempt);
            assert_eq!(backoff(attempt, base, &mut Fixed(0)), Duration::ZERO);
            assert_eq!(backoff(attempt, base, &mut Fixed(ceiling)), Duration::from_millis(ceiling));
            let mut rng = SystemRng::new();
            for _ in 0..200 {
                assert!(backoff(attempt, base, &mut rng) <= Duration::from_millis(ceiling));
            }
        }
    }

    #[test]
    fn upload_backoff_caps_the_exponent_at_seven() {
        let cap = 1_000 * 128;
        for attempt in [8, 9, 30, u32::MAX] {
            assert_eq!(backoff(attempt, 1_000, &mut Fixed(cap)), Duration::from_millis(cap));
            let mut rng = SystemRng::new();
            for _ in 0..200 {
                assert!(backoff(attempt, 1_000, &mut rng) <= Duration::from_millis(cap));
            }
        }
    }

    #[test]
    fn upload_backoff_spreads_across_the_range() {
        let mut rng = SystemRng::new();
        let draws: Vec<_> = (0..200).map(|_| backoff(5, 1_000, &mut rng)).collect();
        assert!(draws.iter().any(|d| *d < Duration::from_millis(8_000)));
        assert!(draws.iter().any(|d| *d > Duration::from_millis(24_000)));
    }

    #[test]
    fn upload_classify_put_table() {
        assert_eq!(classify(Op::Put, 403, ""), Outcome::RefreshUrls);
        let real = r#"{"statusCode":"400","error":"InvalidJWT","message":"signature verification failed","code":"InvalidJWT"}"#;
        assert_eq!(classify(Op::Put, 400, real), Outcome::RefreshUrls);
        let junk = r#"{"statusCode":"400","error":"InvalidJWT","message":"Invalid Compact JWS"}"#;
        assert_eq!(classify(Op::Put, 400, junk), Outcome::RefreshUrls);
        assert_eq!(classify(Op::Put, 400, r#"{"error":"Token EXPIRED"}"#), Outcome::RefreshUrls);
        assert!(matches!(
            classify(Op::Put, 400, r#"{"error":"invalid mime type"}"#),
            Outcome::Permanent(_)
        ));
        assert!(matches!(classify(Op::Put, 413, ""), Outcome::Permanent(_)));
        assert_eq!(classify(Op::Put, 200, "{}"), Outcome::Done);
    }

    #[test]
    fn upload_classify_create_table() {
        assert_eq!(classify(Op::Create, 401, r#"{"error":"unauthorized"}"#), Outcome::Reauth);
        assert_eq!(
            classify(Op::Create, 413, r#"{"error":"over_budget"}"#),
            Outcome::Permanent("Daily upload limit reached — use Retry upload tomorrow".into())
        );
        assert_eq!(
            classify(Op::Create, 400, r#"{"error":"invalid","field":"files.0.sizeBytes"}"#),
            Outcome::Permanent("bruhaOS refused the recording (files.0.sizeBytes)".into())
        );
        assert_eq!(classify(Op::Create, 201, "{}"), Outcome::Done);
    }

    #[test]
    fn upload_classify_confirm_and_complete_table() {
        assert_eq!(classify(Op::Confirm, 409, r#"{"error":"size_mismatch"}"#), Outcome::RefreshUrls);
        assert_eq!(classify(Op::Confirm, 409, r#"{"error":"missing"}"#), Outcome::RefreshUrls);
        assert_eq!(
            classify(Op::Complete, 409, r#"{"error":"incomplete","missing":["a"]}"#),
            Outcome::RefreshUrls
        );
        assert!(matches!(classify(Op::Confirm, 404, r#"{"error":"not_found"}"#), Outcome::Permanent(_)));
    }

    #[test]
    fn upload_classify_deleted_is_gone_for_every_op() {
        for op in [Op::Create, Op::Put, Op::Confirm, Op::Complete] {
            assert_eq!(
                classify(op, 410, r#"{"error":"deleted"}"#),
                Outcome::Gone("Deleted on bruhaOS — not uploaded again".into())
            );
        }
    }

    #[test]
    fn upload_classify_key_rate_limit_and_server_errors_for_every_op() {
        for op in [Op::Create, Op::Put, Op::Confirm, Op::Complete] {
            assert_eq!(classify(op, 401, ""), Outcome::Reauth);
            assert_eq!(classify(op, 429, r#"{"error":"rate_limited"}"#), Outcome::Retry);
            assert_eq!(classify(op, 500, ""), Outcome::Retry);
            assert_eq!(classify(op, 503, r#"{"error":"storage_unavailable"}"#), Outcome::Retry);
        }
    }

    #[test]
    fn upload_checked_url_allows_https_anywhere_and_http_only_locally() {
        for ok in [
            "https://os.example.com",
            "http://localhost:3201",
            "http://127.0.0.1:3201",
            "http://os.localhost:3202",
        ] {
            assert!(checked_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://os.example.com",
            "http://127.0.0.2",
            "ftp://os.example.com",
            "https://user:pw@os.example.com",
            "not a url",
        ] {
            assert!(checked_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn upload_queue_round_trips_through_its_file() {
        let dir = temp_dir();
        let path = dir.join("queue.json");
        let mut queue = UploadQueue::new(path.clone());
        queue.enqueue(dir.join("a - recording.json"));
        queue.enqueue(dir.join("b - recording.json"));
        let (a, b) = (queue.items()[0].id, queue.items()[1].id);
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        queue.mark(
            a,
            ItemState::Failed { attempts: 3, last_error: "No connection".into(), next_at: Some(at) },
        );
        queue.mark(b, ItemState::Dropped { reason: "gone".into() });
        queue.save().unwrap();

        let loaded = UploadQueue::load(&path).unwrap();
        assert_eq!(loaded.items(), queue.items());
        assert!(!path.with_extension("json.tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn upload_queue_loads_a_missing_file_as_empty_and_refuses_a_damaged_one() {
        let dir = temp_dir();
        assert!(UploadQueue::load(&dir.join("none.json")).unwrap().items().is_empty());
        let bad = dir.join("bad.json");
        fs::write(&bad, b"{ not json").unwrap();
        assert!(matches!(UploadQueue::load(&bad), Err(Error::Json(_))));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn upload_queue_requeues_what_was_uploading_when_the_app_stopped() {
        let dir = temp_dir();
        let path = dir.join("queue.json");
        let mut queue = UploadQueue::new(path.clone());
        queue.enqueue(dir.join("a - recording.json"));
        let id = queue.items()[0].id;
        queue.mark(id, ItemState::Uploading);
        queue.save().unwrap();
        let loaded = UploadQueue::load(&path).unwrap();
        assert_eq!(loaded.items()[0].state, ItemState::Queued);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn upload_queue_never_holds_the_same_recording_twice() {
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        queue.enqueue(PathBuf::from("/x/a - recording.json"));
        queue.enqueue(PathBuf::from("/x/a - recording.json"));
        assert_eq!(queue.items().len(), 1);
    }

    #[test]
    fn upload_queue_next_due_waits_for_the_retry_time_and_skips_finished_and_manual_items() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        for name in ["done", "dropped", "manual", "later", "due"] {
            queue.enqueue(PathBuf::from(format!("/x/{name} - recording.json")));
        }
        let id = |i: usize, q: &UploadQueue| q.items()[i].id;
        let ids: Vec<_> = (0..5).map(|i| id(i, &queue)).collect();
        queue.mark(ids[0], ItemState::Done);
        queue.mark(ids[1], ItemState::Dropped { reason: "x".into() });
        queue.mark(
            ids[2],
            ItemState::Failed { attempts: 8, last_error: "x".into(), next_at: None },
        );
        queue.mark(
            ids[3],
            ItemState::Failed {
                attempts: 1,
                last_error: "x".into(),
                next_at: Some(now + Duration::from_secs(1)),
            },
        );
        queue.mark(
            ids[4],
            ItemState::Failed {
                attempts: 1,
                last_error: "x".into(),
                next_at: Some(now - Duration::from_secs(1)),
            },
        );
        assert_eq!(queue.next_due(now).map(|i| i.id), Some(ids[4]));
        queue.mark(ids[4], ItemState::Done);
        assert_eq!(queue.next_due(now), None);
        assert_eq!(queue.next_due(now + Duration::from_secs(2)).map(|i| i.id), Some(ids[3]));
    }

    #[test]
    fn upload_queue_has_pending_until_everything_is_done_or_dropped() {
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        assert!(!queue.has_pending());
        queue.enqueue(PathBuf::from("/x/a - recording.json"));
        queue.enqueue(PathBuf::from("/x/b - recording.json"));
        let ids: Vec<_> = queue.items().iter().map(|i| i.id).collect();
        assert!(queue.has_pending());
        queue.mark(ids[0], ItemState::Done);
        queue.mark(
            ids[1],
            ItemState::Failed { attempts: 8, last_error: "x".into(), next_at: None },
        );
        assert!(queue.has_pending(), "a failure waiting for the user is still pending");
        queue.mark(ids[1], ItemState::Dropped { reason: "gone".into() });
        assert!(!queue.has_pending());
    }

    #[test]
    fn upload_retry_queues_failures_again_but_never_a_dropped_recording() {
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        for name in ["a", "b", "c"] {
            queue.enqueue(PathBuf::from(format!("/x/{name} - recording.json")));
        }
        let ids: Vec<_> = queue.items().iter().map(|i| i.id).collect();
        let failed = |reason: &str| ItemState::Failed {
            attempts: 8,
            last_error: reason.into(),
            next_at: None,
        };
        queue.mark(ids[0], failed(ERR_KEY_REJECTED));
        queue.mark(ids[1], failed("No connection"));
        queue.mark(ids[2], ItemState::Dropped { reason: "gone".into() });
        assert_eq!(queue.retry_failed_with(ERR_KEY_REJECTED), 1);
        assert_eq!(queue.items()[0].state, ItemState::Queued);
        assert_eq!(queue.retry_failed(), 1);
        assert_eq!(queue.items()[1].state, ItemState::Queued);
        assert_eq!(queue.retry_failed(), 0);
        assert!(matches!(queue.items()[2].state, ItemState::Dropped { .. }));
    }

    #[test]
    fn upload_a_queue_that_cannot_be_saved_is_its_own_outcome_not_an_upload_failure() {
        let dir = temp_dir();
        let blocker = dir.join("not-a-folder");
        fs::write(&blocker, b"x").unwrap();
        let mut queue = UploadQueue::new(blocker.join("queue.json"));
        queue.enqueue(PathBuf::from("/x/a - recording.json"));
        let id = queue.items()[0].id;
        let out = settle(&mut queue, id, ItemState::Done, RunOutcome::Uploaded(id));
        assert!(matches!(out, RunOutcome::QueueNotSaved(got, ref why) if got == id && !why.is_empty()), "{out:?}");
        assert_eq!(queue.items()[0].state, ItemState::Done);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn upload_launch_queues_retry_exhausted_failures_again_and_leaves_permanent_ones() {
        let dir = temp_dir();
        let path = dir.join("queue.json");
        let now = SystemTime::now();
        let mut queue = UploadQueue::new(path.clone());
        for name in ["network", "deadline", "key", "limit", "missing", "refused", "waiting"] {
            queue.enqueue(PathBuf::from(format!("/x/{name} - recording.json")));
        }
        let ids: Vec<_> = queue.items().iter().map(|i| i.id).collect();
        let failed = |attempts: u32, reason: &str, next_at: Option<SystemTime>| ItemState::Failed {
            attempts,
            last_error: reason.into(),
            next_at,
        };
        queue.mark(ids[0], failed(MAX_ATTEMPTS, ERR_NO_CONNECTION, None));
        queue.mark(ids[1], failed(3, MSG_DEADLINE, None));
        queue.mark(ids[2], failed(1, ERR_KEY_REJECTED, None));
        queue.mark(ids[3], failed(1, ERR_DAILY_LIMIT, None));
        queue.mark(ids[4], failed(0, ERR_FILE_MISSING, None));
        queue.mark(ids[5], failed(1, "bruhaOS refused the recording", None));
        queue.mark(ids[6], failed(2, ERR_NO_CONNECTION, Some(now + Duration::from_secs(60))));
        queue.set_started_at(ids[0], Some(now - Duration::from_secs(7 * 3600)));
        queue.save().unwrap();

        let mut launched = UploadQueue::load(&path).unwrap();
        assert_eq!(launched.requeue_exhausted(), 2);
        assert_eq!(launched.items()[0].state, ItemState::Queued);
        assert_eq!(launched.items()[0].started_at, None, "a fresh 6 hour deadline");
        assert_eq!(launched.items()[1].state, ItemState::Queued);
        for i in 2..5 {
            assert!(matches!(launched.items()[i].state, ItemState::Failed { next_at: None, .. }), "{i}");
        }
        assert!(matches!(launched.items()[5].state, ItemState::Failed { next_at: None, .. }));
        assert!(matches!(launched.items()[6].state, ItemState::Failed { next_at: Some(_), .. }));
        assert_eq!(launched.next_due(now).map(|i| i.id), Some(ids[0]));
        assert_eq!(launched.requeue_exhausted(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn upload_launch_queues_a_failure_the_deadline_stopped_but_keeps_the_real_reason_in_the_outcome() {
        let dir = temp_dir();
        let mut queue = UploadQueue::new(dir.join("queue.json"));
        queue.enqueue(PathBuf::from("/x/a - recording.json"));
        let id = queue.items()[0].id;
        let out = fail(&mut queue, id, 5, MSG_DEADLINE, None, Some(ERR_NO_CONNECTION.into()));
        assert_eq!(out, RunOutcome::Failed(id, ERR_NO_CONNECTION.into()));
        assert_eq!(
            queue.items()[0].state,
            ItemState::Failed { attempts: 5, last_error: MSG_DEADLINE.into(), next_at: None }
        );
        assert_eq!(queue.requeue_exhausted(), 1);
        assert_eq!(queue.items()[0].state, ItemState::Queued);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn upload_queue_forgets_the_oldest_finished_items_past_the_cap() {
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        for n in 0..(FINISHED_KEPT + 5) {
            queue.enqueue(PathBuf::from(format!("/x/{n} - recording.json")));
        }
        queue.enqueue(PathBuf::from("/x/waiting - recording.json"));
        let ids: Vec<_> = queue.items().iter().map(|i| i.id).collect();
        for id in &ids[..FINISHED_KEPT + 5] {
            queue.mark(*id, ItemState::Done);
        }
        assert_eq!(queue.items().len(), FINISHED_KEPT + 1);
        assert_eq!(queue.items().last().unwrap().state, ItemState::Queued);
        assert_eq!(queue.items()[0].manifest_path, PathBuf::from("/x/5 - recording.json"));
    }

    #[test]
    fn upload_run_once_with_nothing_queued_is_idle() {
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        let client = http_client(Timeouts::default());
        let settings = WorkerSettings { server_url: Some("https://x.test".into()), key: Some("k".into()) };
        let out = run_once(&mut queue, &client, &settings, SystemTime::now(), &mut |_| {});
        assert_eq!(out, RunOutcome::Idle);
    }

    #[test]
    fn upload_run_once_without_an_address_waits_and_sends_nothing() {
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        queue.enqueue(PathBuf::from("/nowhere/a - recording.json"));
        let client = http_client(Timeouts::default());
        for server_url in [None, Some(String::new()), Some("http://os.example.com".to_string())] {
            let settings = WorkerSettings { server_url, key: Some("k".into()) };
            let out = run_once(&mut queue, &client, &settings, SystemTime::now(), &mut |_| {
                panic!("no progress without a request")
            });
            assert_eq!(out, RunOutcome::WaitingForServer);
        }
        assert_eq!(queue.items()[0].state, ItemState::Queued);
    }

    #[test]
    fn upload_run_once_without_a_key_waits() {
        let mut queue = UploadQueue::new(PathBuf::from("unused.json"));
        queue.enqueue(PathBuf::from("/nowhere/a - recording.json"));
        let client = http_client(Timeouts::default());
        let settings = WorkerSettings { server_url: Some("https://x.test".into()), key: None };
        let out = run_once(&mut queue, &client, &settings, SystemTime::now(), &mut |_| {});
        assert_eq!(out, RunOutcome::WaitingForKey);
        assert_eq!(queue.items()[0].state, ItemState::Queued);
    }

    // -----------------------------------------------------------------------------------------
    // The mixed upload set
    // -----------------------------------------------------------------------------------------

    mod mixed_set {
        use std::sync::atomic::AtomicUsize;

        use super::*;
        use crate::encoder::{EncoderOpts, PartRoller};
        use crate::manifest::{ManifestStatus, MixedEntry, SCHEMA_VERSION, SpeakerSource, TrackEntry, write_atomic};
        use crate::mix::complete_parts;
        use crate::naming;

        const BASE: &str = "2026-12-01 14.30 Weekly sync";

        fn tone(hz: f32) -> Vec<f32> {
            (0..48_000).map(|i| 0.3 * (2.0 * std::f32::consts::PI * hz * i as f32 / 48_000.0).sin()).collect()
        }

        struct Folder {
            dir: PathBuf,
            manifest_path: PathBuf,
            manifest: RecordingManifest,
        }

        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.dir);
            }
        }

        /// A finished recording with real one-second Opus tracks and the two speaker files.
        fn folder() -> Folder {
            let dir = temp_dir();
            let mut tracks = Vec::new();
            for (kind, hz) in [(TrackKind::Mic, 440.0), (TrackKind::Meeting, 1000.0)] {
                let mut roller = PartRoller::new(&dir, BASE, kind, EncoderOpts::default());
                roller.write(&tone(hz)).unwrap();
                for f in roller.finish().unwrap() {
                    let filename = f.path.file_name().unwrap().to_string_lossy().into_owned();
                    tracks.push(TrackEntry { kind, part: 1, filename, bytes: f.bytes, duration_ms: f.duration_ms });
                }
            }
            fs::write(dir.join(vtt_file(BASE)), b"WEBVTT\n").unwrap();
            fs::write(dir.join(jsonl_file(BASE)), b"{}\n").unwrap();
            let manifest = RecordingManifest {
                schema_version: SCHEMA_VERSION,
                client_recording_id: Uuid::new_v4(),
                title: "Weekly sync".into(),
                source: Source::Meet,
                meet_session: None,
                started_at: "2026-12-01T14:30:05+08:00".into(),
                ended_at: Some("2026-12-01T14:30:06+08:00".into()),
                duration_ms: 1_000,
                pauses: vec![],
                tracks,
                mixed: vec![],
                mic_gaps: vec![],
                speaker_source: SpeakerSource::Captions,
                warnings: vec![],
                status: ManifestStatus::Complete,
            };
            let manifest_path = dir.join(manifest_file(BASE));
            write_atomic(&manifest_path, &manifest).unwrap();
            Folder { dir, manifest_path, manifest }
        }

        fn kinds(files: &[FileOnDisk]) -> Vec<&'static str> {
            files.iter().map(|f| f.kind).collect()
        }

        fn real_mix(mic: &[PathBuf], meeting: &[PathBuf], out: &Path, base: &str) -> std::result::Result<MixOutcome, MixError> {
            mix::mix_tracks(mic, meeting, out, base)
        }

        fn prepare(f: &Folder, manifest: RecordingManifest, mixer: &Mixer<'_>) -> (RecordingManifest, Vec<UploadEvent>) {
            let mut events = Vec::new();
            let out = prepare_audio(&f.manifest_path, manifest, f.manifest.client_recording_id, mixer, &mut |e| events.push(e));
            (out, events)
        }

        fn on_disk(f: &Folder) -> RecordingManifest {
            serde_json::from_slice(&fs::read(&f.manifest_path).unwrap()).unwrap()
        }

        #[test]
        fn a_mixed_set_replaces_the_two_tracks_and_the_manifest_records_it() {
            let f = folder();
            let (m, events) = prepare(&f, f.manifest.clone(), &real_mix);
            assert_eq!(events, vec![UploadEvent::Mixing(m.client_recording_id)]);
            let parts = complete_parts(&f.dir, BASE).expect("a complete set");
            let bytes = fs::metadata(&parts[0]).unwrap().len();
            assert_eq!(m.mixed, vec![MixedEntry { part: 1, filename: format!("{BASE} - recording.ogg"), bytes }]);
            assert_eq!(on_disk(&f), m, "recording.json says the same");
            let files = files_on_disk(&f.dir, &m).unwrap();
            assert_eq!(kinds(&files), vec!["mixed", "speakers_vtt", "speakers_jsonl", "manifest"]);
            let body = create_body(&m, &files);
            assert_eq!(body["files"][0]["kind"], "mixed");
            assert_eq!(body["files"][0]["contentType"], "audio/ogg");
            assert!(files.iter().all(|x| !x.filename.ends_with(".mixed-complete")), "the marker is never listed");
        }

        #[test]
        fn a_failed_mix_uploads_the_two_tracks_and_says_why() {
            let f = folder();
            let failing = |_: &[PathBuf], _: &[PathBuf], _: &Path, _: &str| -> std::result::Result<MixOutcome, MixError> {
                Err(MixError::Corrupt { path: PathBuf::from("mic.ogg"), reason: "bad page".into() })
            };
            let (m, events) = prepare(&f, f.manifest.clone(), &failing);
            assert!(m.mixed.is_empty());
            let id = m.client_recording_id;
            assert_eq!(events.len(), 2, "{events:?}");
            assert_eq!(events[0], UploadEvent::Mixing(id));
            assert!(
                matches!(&events[1], UploadEvent::MixFailed { recording, error } if *recording == id && error.contains("mic.ogg") && error.contains("bad page")),
                "{events:?}"
            );
            let files = files_on_disk(&f.dir, &m).unwrap();
            assert_eq!(kinds(&files), vec!["mic", "meeting", "speakers_vtt", "speakers_jsonl", "manifest"]);
            assert!(!f.dir.join(naming::mixed_file(BASE, 1)).exists());
        }

        /// What an older build wrote when the mic failed: `Interrupted`, with the failure texts.
        fn marked_failed_by_the_mic(f: &Folder) -> RecordingManifest {
            let mut m = f.manifest.clone();
            m.status = ManifestStatus::Interrupted;
            m.warnings = vec![
                "mic stopped after a second device error: device unplugged".into(),
                "mic track failed during the recording; it is silent from that point".into(),
            ];
            write_atomic(&f.manifest_path, &m).unwrap();
            m
        }

        #[test]
        fn a_recording_an_old_build_marked_failed_by_the_mic_is_mixed_and_uploads_the_mix() {
            let f = folder();
            let m = marked_failed_by_the_mic(&f);
            let (out, events) = prepare(&f, m, &real_mix);
            assert_eq!(out.status, ManifestStatus::Interrupted, "the status is left as it was written");
            assert!(!events.iter().any(|e| matches!(e, UploadEvent::MixFailed { .. })), "{events:?}");
            assert_eq!(out.mixed.len(), 1);
            let files = files_on_disk(&f.dir, &out).unwrap();
            assert_eq!(kinds(&files), vec!["mixed", "speakers_vtt", "speakers_jsonl", "manifest"]);
        }

        #[test]
        fn a_mic_file_the_failure_cut_off_still_uploads_the_mix_and_says_so() {
            let f = folder();
            let m = marked_failed_by_the_mic(&f);
            let mic = f.dir.join(&m.tracks.iter().find(|t| t.kind == TrackKind::Mic).unwrap().filename);
            let bytes = fs::read(&mic).unwrap();
            fs::write(&mic, &bytes[..bytes.len() / 2]).unwrap();

            let (out, events) = prepare(&f, m, &real_mix);
            assert!(!events.iter().any(|e| matches!(e, UploadEvent::MixFailed { .. })), "{events:?}");
            assert!(
                events.iter().any(|e| matches!(e, UploadEvent::MicTrackDamaged { issue, .. } if issue.contains("mic.ogg"))),
                "{events:?}"
            );
            assert_eq!(out.mixed.len(), 1, "the meeting audio is not lost to a damaged mic file");
            assert!(complete_parts(&f.dir, BASE).is_some());
        }

        #[test]
        fn a_stale_mixed_entry_is_dropped_when_the_next_mix_fails() {
            let f = folder();
            let (mixed, _) = prepare(&f, f.manifest.clone(), &real_mix);
            assert!(!mixed.mixed.is_empty());
            for p in fs::read_dir(&f.dir).unwrap().flatten().map(|e| e.path()) {
                if p.to_string_lossy().contains(" - recording.") && !p.to_string_lossy().ends_with(".json") {
                    fs::remove_file(p).unwrap();
                }
            }
            let failing = |_: &[PathBuf], _: &[PathBuf], _: &Path, _: &str| -> std::result::Result<MixOutcome, MixError> {
                Err(MixError::NoInput)
            };
            let (m, _) = prepare(&f, on_disk(&f), &failing);
            assert!(m.mixed.is_empty());
            assert!(on_disk(&f).mixed.is_empty(), "recording.json no longer names a mixed set");
        }

        #[test]
        fn a_complete_mixed_set_is_reused_without_mixing_again() {
            let f = folder();
            let (first, _) = prepare(&f, f.manifest.clone(), &real_mix);
            let calls = AtomicUsize::new(0);
            let counting = |a: &[PathBuf], b: &[PathBuf], o: &Path, base: &str| {
                calls.fetch_add(1, Ordering::SeqCst);
                real_mix(a, b, o, base)
            };
            let (again, events) = prepare(&f, on_disk(&f), &counting);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert!(events.is_empty(), "{events:?}");
            assert_eq!(again.mixed, first.mixed);
        }

        #[test]
        fn a_recording_ogg_without_its_marker_is_not_trusted() {
            let f = folder();
            let (first, _) = prepare(&f, f.manifest.clone(), &real_mix);
            fs::remove_file(f.dir.join(naming::mixed_marker_file(BASE))).unwrap();
            assert!(f.dir.join(naming::mixed_file(BASE, 1)).exists());
            let calls = AtomicUsize::new(0);
            let counting = |a: &[PathBuf], b: &[PathBuf], o: &Path, base: &str| {
                calls.fetch_add(1, Ordering::SeqCst);
                real_mix(a, b, o, base)
            };
            let (again, _) = prepare(&f, first, &counting);
            assert_eq!(calls.load(Ordering::SeqCst), 1, "mixed again");
            assert!(complete_parts(&f.dir, BASE).is_some());
            assert_eq!(again.mixed.len(), 1);
        }

        #[test]
        fn mixing_after_stop_leaves_a_mix_the_upload_step_reuses_without_mixing_again() {
            let f = folder();
            let mut events = Vec::new();
            let mixed = mix_recording_with(&f.manifest_path, &real_mix, &mut |e| events.push(e)).unwrap();
            assert_eq!(events, vec![UploadEvent::Mixing(mixed.client_recording_id)]);
            assert_eq!(mixed.mixed.len(), 1);
            assert_eq!(on_disk(&f), mixed, "recording.json names the mix");
            let before = fs::metadata(f.dir.join(naming::mixed_file(BASE, 1))).unwrap().modified().unwrap();

            let calls = AtomicUsize::new(0);
            let counting = |a: &[PathBuf], b: &[PathBuf], o: &Path, base: &str| {
                calls.fetch_add(1, Ordering::SeqCst);
                real_mix(a, b, o, base)
            };
            let (again, events) = prepare(&f, on_disk(&f), &counting);
            assert_eq!(calls.load(Ordering::SeqCst), 0, "the upload step did not mix a second time");
            assert!(events.is_empty(), "{events:?}");
            assert_eq!(again.mixed, mixed.mixed);
            let after = fs::metadata(f.dir.join(naming::mixed_file(BASE, 1))).unwrap().modified().unwrap();
            assert_eq!(before, after);
        }

        #[test]
        fn mixing_twice_after_stop_mixes_once() {
            let f = folder();
            let calls = AtomicUsize::new(0);
            let counting = |a: &[PathBuf], b: &[PathBuf], o: &Path, base: &str| {
                calls.fetch_add(1, Ordering::SeqCst);
                real_mix(a, b, o, base)
            };
            mix_recording_with(&f.manifest_path, &counting, &mut |_| {}).unwrap();
            mix_recording_with(&f.manifest_path, &counting, &mut |_| {}).unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn a_crashed_recording_with_no_end_time_is_mixed_like_any_other() {
            let f = folder();
            let mut crashed = f.manifest.clone();
            crashed.status = ManifestStatus::Recording;
            crashed.ended_at = None;
            write_atomic(&f.manifest_path, &crashed).unwrap();
            let out = mix_recording_with(&f.manifest_path, &real_mix, &mut |_| {}).unwrap();
            assert_eq!(out.mixed.len(), 1);
            assert!(complete_parts(&f.dir, BASE).is_some());
        }

        #[test]
        fn a_failed_mix_after_stop_reports_and_writes_no_mixed_entry() {
            let f = folder();
            let failing = |_: &[PathBuf], _: &[PathBuf], _: &Path, _: &str| -> std::result::Result<MixOutcome, MixError> {
                Err(MixError::NoInput)
            };
            let mut events = Vec::new();
            let out = mix_recording_with(&f.manifest_path, &failing, &mut |e| events.push(e)).unwrap();
            assert!(out.mixed.is_empty());
            assert!(events.iter().any(|e| matches!(e, UploadEvent::MixFailed { .. })), "{events:?}");
            assert!(on_disk(&f).mixed.is_empty());
        }

        #[test]
        fn a_missing_manifest_is_an_error_not_a_silent_skip() {
            let f = folder();
            let gone = f.dir.join("nothing - recording.json");
            assert!(matches!(mix_recording(&gone, &mut |_| {}), Err(Error::Io { .. })));
        }

        #[test]
        fn a_work_folder_that_could_not_be_removed_is_reported() {
            let f = folder();
            let stuck = f.dir.join(".mix-stuck");
            let leaving = |a: &[PathBuf], b: &[PathBuf], o: &Path, base: &str| -> std::result::Result<MixOutcome, MixError> {
                let mut outcome = real_mix(a, b, o, base)?;
                outcome.leftover_work_dir = Some(stuck.clone());
                Ok(outcome)
            };
            let (m, events) = prepare(&f, f.manifest.clone(), &leaving);
            assert_eq!(m.mixed.len(), 1, "the mix still counts");
            assert!(events.contains(&UploadEvent::MixWorkFolderLeft {
                recording: m.client_recording_id,
                path: stuck.clone()
            }));
        }

        #[test]
        fn two_callers_on_one_folder_mix_once_and_never_at_the_same_time() {
            let f = folder();
            let calls = AtomicUsize::new(0);
            let running = AtomicUsize::new(0);
            let overlap = AtomicUsize::new(0);
            let slow: &Mixer<'_> = &|a: &[PathBuf], b: &[PathBuf], o: &Path, base: &str| {
                calls.fetch_add(1, Ordering::SeqCst);
                if running.fetch_add(1, Ordering::SeqCst) > 0 {
                    overlap.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::sleep(Duration::from_millis(150));
                let out = real_mix(a, b, o, base);
                running.fetch_sub(1, Ordering::SeqCst);
                out
            };
            let results: Vec<RecordingManifest> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..4)
                    .map(|_| s.spawn(|| prepare(&f, f.manifest.clone(), slow).0))
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            assert_eq!(overlap.load(Ordering::SeqCst), 0, "two mixes ran in one folder at once");
            assert_eq!(calls.load(Ordering::SeqCst), 1, "the later callers reused the finished mix");
            assert!(results.iter().all(|m| m.mixed.len() == 1));
        }

        #[test]
        fn a_manifest_that_names_a_mixed_part_missing_from_disk_is_a_missing_file() {
            let f = folder();
            let mut m = f.manifest.clone();
            m.mixed = vec![MixedEntry { part: 1, filename: format!("{BASE} - recording.ogg"), bytes: 5 }];
            assert_eq!(
                files_on_disk(&f.dir, &m),
                Err(MissingFile { name: format!("{BASE} - recording.ogg") })
            );
        }

        #[test]
        fn a_folder_with_no_tracks_is_left_for_the_missing_file_check() {
            let f = folder();
            let mut m = f.manifest.clone();
            m.tracks.clear();
            let never: &Mixer<'_> = &|_: &[PathBuf], _: &[PathBuf], _: &Path, _: &str| -> std::result::Result<MixOutcome, MixError> {
                panic!("nothing to mix")
            };
            let (out, events) = prepare(&f, m, never);
            assert!(out.mixed.is_empty());
            assert!(events.is_empty());
        }
    }
}
