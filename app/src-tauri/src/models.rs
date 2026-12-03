//! The transcription model catalogue and the downloader behind the Engines view.
//!
//! The catalogue is fixed in code. Each entry carries the exact size and SHA-256 of one file on
//! Hugging Face, so nothing the window sends can name a different address. A download happens only
//! when the window calls `model_download`; the app never starts one on its own.
//!
//! The rules of Locked Decision 4:
//! - https only, to `huggingface.co` or a host ending in `.hf.co`. The check runs on the first
//!   address and on every redirect hop.
//! - The file is written to `<id>.bin.part`, resumed with a `Range` request after a cut, checked
//!   against its SHA-256, and only then renamed to `<id>.bin`.
//! - Free disk space is checked before the first byte is requested.
//! - A download can be cancelled (the partial file stays so it can resume); a model can be deleted.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE};
use reqwest::redirect;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, State};
use url::Url;

use crate::engine::Logger;

/// The voice-activity detector every model needs.
pub const SILERO_ID: &str = "silero-v6.2.0";
/// The default model for finished files.
pub const DEFAULT_FILES_ID: &str = "large-v3-turbo-q8_0";
/// The default live model on Apple Silicon (Metal).
pub const DEFAULT_LIVE_GPU_ID: &str = "large-v3-turbo-q5_0";
/// The default live model everywhere else.
pub const DEFAULT_LIVE_CPU_ID: &str = "small-q8_0";

/// Disk left free after a download, on top of the bytes still to fetch.
pub const FREE_MARGIN: u64 = 256 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// A stalled connection ends after this long without a byte, so Cancel never waits longer.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
const HASH_BUFFER: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Model,
    Vad,
}

/// One downloadable file. All text is plain words for the Engines view.
#[derive(Debug, Serialize)]
pub struct CatalogueEntry {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    /// What this file is for, in a sentence.
    pub use_note: &'static str,
    pub url: &'static str,
    /// Full lowercase hex SHA-256 (the Hugging Face LFS oid), checked before the file is kept.
    pub sha256: &'static str,
    pub size_bytes: u64,
    pub license: &'static str,
    pub license_note: &'static str,
    /// Tagalog word error rate on FLEURS, in percent. Lower is better.
    pub tagalog_wer: Option<f32>,
    pub wer_source: &'static str,
    /// Ids of the files this one needs before it can run.
    pub needs: &'static [&'static str],
}

const MODEL_LICENSE_NOTE: &str = "OpenAI Whisper weights, converted to ggml in ggerganov/whisper.cpp (Hugging Face model card: mit; checked 2026-12-03)";
const WER_FP16_NOTE: &str = "OpenAI Whisper, FLEURS Tagalog, from the 2026-12-03 research in the plan; not re-measured here";

pub static CATALOGUE: &[CatalogueEntry] = &[
    CatalogueEntry {
        id: "large-v3-turbo-q8_0",
        label: "Large v3 Turbo (8-bit)",
        kind: Kind::Model,
        use_note: "Finished files. The default.",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin",
        sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
        size_bytes: 874_188_075,
        license: "MIT",
        license_note: MODEL_LICENSE_NOTE,
        tagalog_wer: Some(11.1),
        wer_source: "OpenAI Whisper, FLEURS Tagalog (16-bit figure), from the 2026-12-03 research in the plan; this 8-bit file was not measured",
        needs: &[SILERO_ID],
    },
    CatalogueEntry {
        id: "large-v3",
        label: "Large v3",
        kind: Kind::Model,
        use_note: "Finished files, best quality. Needs about 3.9 GB of memory.",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3.bin",
        sha256: "64d182b440b98d5203c4f9bd541544d84c605196c4f7b845dfa11fb23594d1e2",
        size_bytes: 3_095_033_483,
        license: "MIT",
        license_note: MODEL_LICENSE_NOTE,
        tagalog_wer: Some(10.6),
        wer_source: WER_FP16_NOTE,
        needs: &[SILERO_ID],
    },
    CatalogueEntry {
        id: "medium-q5_0",
        label: "Medium (5-bit)",
        kind: Kind::Model,
        use_note: "Finished files on a computer with little memory.",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-medium-q5_0.bin",
        sha256: "19fea4b380c3a618ec4723c3eef2eb785ffba0d0538cf43f8f235e7b3b34220f",
        size_bytes: 539_212_467,
        license: "MIT",
        license_note: MODEL_LICENSE_NOTE,
        tagalog_wer: Some(16.5),
        wer_source: "OpenAI Whisper, FLEURS Tagalog (16-bit figure), from the 2026-12-03 research in the plan; this 5-bit file was not measured",
        needs: &[SILERO_ID],
    },
    CatalogueEntry {
        id: "large-v3-turbo-q5_0",
        label: "Large v3 Turbo (5-bit)",
        kind: Kind::Model,
        use_note: "Live transcript on Apple Silicon or a GPU. The live default there.",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        size_bytes: 574_041_195,
        license: "MIT",
        license_note: MODEL_LICENSE_NOTE,
        tagalog_wer: Some(11.0),
        wer_source: "About 11: the unquantized large-v3-turbo figure from the 2026-12-03 research in the plan; this 5-bit file was not measured",
        needs: &[SILERO_ID],
    },
    CatalogueEntry {
        id: "small-q8_0",
        label: "Small (8-bit)",
        kind: Kind::Model,
        use_note: "Live transcript on a computer without a GPU. The live default there.",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q8_0.bin",
        sha256: "49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f",
        size_bytes: 264_464_607,
        license: "MIT",
        license_note: MODEL_LICENSE_NOTE,
        tagalog_wer: Some(25.6),
        wer_source: "OpenAI Whisper, FLEURS Tagalog (16-bit figure), from the 2026-12-03 research in the plan; this 8-bit file was not measured",
        needs: &[SILERO_ID],
    },
    CatalogueEntry {
        id: SILERO_ID,
        label: "Voice activity detector (Silero v6.2.0)",
        kind: Kind::Vad,
        use_note: "Finds the speech in a recording so silence is skipped. Every model needs it.",
        url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin",
        sha256: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
        size_bytes: 885_098,
        license: "MIT",
        license_note: "Silero VAD by snakers4 (GitHub license: MIT), converted to ggml in ggml-org/whisper-vad (Hugging Face model card: mit); both checked 2026-12-03",
        tagalog_wer: None,
        wer_source: "Not a transcription model",
        needs: &[],
    },
];

/// Which job a default model is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Usage {
    Files,
    Live,
}

/// The built-in live default: the 5-bit Turbo model where Metal is available, else the small one.
pub fn live_default_for(metal: bool) -> &'static str {
    if metal { DEFAULT_LIVE_GPU_ID } else { DEFAULT_LIVE_CPU_ID }
}

fn builtin_default(usage: Usage) -> &'static str {
    match usage {
        Usage::Files => DEFAULT_FILES_ID,
        Usage::Live => live_default_for(cfg!(all(target_os = "macos", target_arch = "aarch64"))),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("Unknown model: {0}")]
    Unknown(String),
    #[error("A download is already running ({0}). Cancel it or wait for it to finish.")]
    Busy(String),
    #[error(
        "Not enough free disk space: {} MB needed, {} MB free.",
        need / 1_000_000,
        free / 1_000_000
    )]
    NotEnoughSpace { need: u64, free: u64 },
    #[error("That download address is not allowed: {0}")]
    Refused(String),
    #[error("The download was cancelled. Download again to continue where it stopped.")]
    Cancelled,
    #[error("The server answered with status {0}.")]
    Status(u16),
    #[error("The server reported {got} bytes but the file should be {expected}.")]
    WrongSize { expected: u64, got: u64 },
    #[error("The server did not accept the resume. The partial file was removed; download again.")]
    ResumeRejected,
    #[error("The connection ended early ({done} of {total} bytes). Download again to continue.")]
    Interrupted { done: u64, total: u64 },
    #[error("The downloaded file did not match its checksum, so it was removed.")]
    Checksum,
    #[error("Network error: {0}")]
    Network(String),
    #[error("Disk error: {0}")]
    Disk(String),
    #[error("{0} is not downloaded yet.")]
    NotInstalled(String),
    #[error("{0} is not a transcription model.")]
    WrongKind(String),
}

fn disk(context: &'static str) -> impl Fn(io::Error) -> ModelError {
    move |e| ModelError::Disk(format!("{context}: {e}"))
}

/// An error and its causes on one line. reqwest keeps the useful part in the source chain.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(next) = source {
        text.push_str(": ");
        text.push_str(&next.to_string());
        source = next.source();
    }
    text
}

/// Which addresses a download may touch.
#[derive(Debug, Clone)]
pub struct HostPolicy {
    kind: PolicyKind,
}

#[derive(Debug, Clone)]
enum PolicyKind {
    HuggingFace,
    /// Tests only: http, one exact host, any port.
    #[cfg(test)]
    Loopback(String),
}

impl HostPolicy {
    pub fn hugging_face() -> Self {
        Self { kind: PolicyKind::HuggingFace }
    }

    #[cfg(test)]
    fn loopback(host: &str) -> Self {
        Self { kind: PolicyKind::Loopback(host.to_owned()) }
    }

    /// Ok when `url` may be requested. Applied to the first address and to every redirect hop.
    pub fn check(&self, url: &Url) -> Result<(), String> {
        let shown = format!("{}://{}", url.scheme(), url.host_str().unwrap_or("(no host)"));
        if !url.username().is_empty() || url.password().is_some() {
            return Err(format!("{shown} carries a user name"));
        }
        match &self.kind {
            PolicyKind::HuggingFace => {
                if url.scheme() != "https" {
                    return Err(format!("{shown} is not https"));
                }
                if url.port().is_some() {
                    return Err(format!("{shown} uses a non-standard port"));
                }
                let host = url.host_str().unwrap_or_default();
                if host == "huggingface.co" || host.ends_with(".hf.co") {
                    Ok(())
                } else {
                    Err(format!("{shown} is not huggingface.co or a .hf.co host"))
                }
            }
            #[cfg(test)]
            PolicyKind::Loopback(allowed) => {
                if url.scheme() == "http" && url.host_str() == Some(allowed.as_str()) {
                    Ok(())
                } else {
                    Err(format!("{shown} is not the test host"))
                }
            }
        }
    }
}

/// One file to fetch, resolved from the catalogue.
#[derive(Debug, Clone)]
pub struct Source {
    pub id: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

impl CatalogueEntry {
    fn source(&self) -> Source {
        Source {
            id: self.id.to_owned(),
            url: self.url.to_owned(),
            sha256: self.sha256.to_owned(),
            size: self.size_bytes,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Downloading,
    Verifying,
    Installed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub id: String,
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
}

/// Lets a progress callback fire at most every [`PROGRESS_EVERY`], and always on the first call.
struct Ticker {
    last: Option<Instant>,
}

impl Ticker {
    fn new() -> Self {
        Self { last: None }
    }

    fn due(&mut self) -> bool {
        let now = Instant::now();
        let due = self.last.is_none_or(|last| now.duration_since(last) >= PROGRESS_EVERY);
        if due {
            self.last = Some(now);
        }
        due
    }
}

fn part_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.bin.part"))
}

fn final_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.bin"))
}

fn len_of(path: &Path) -> io::Result<Option<u64>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(meta.len())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A model counts as installed when its final file has exactly the catalogue size. The file only
/// gets its final name after the SHA-256 check, so the size is enough here.
fn is_installed(dir: &Path, id: &str, size: u64) -> bool {
    len_of(&final_path(dir, id)).ok().flatten() == Some(size)
}

/// File names come from the catalogue, but a path is only ever built from a plain name.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(
    path: &Path,
    id: &str,
    total: u64,
    cancel: &AtomicBool,
    on: &mut dyn FnMut(Progress),
) -> Result<String, ModelError> {
    let mut file = File::open(path).map_err(disk("The downloaded file could not be read"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; HASH_BUFFER];
    let (mut done, mut ticker) = (0u64, Ticker::new());
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        let n = file.read(&mut buffer).map_err(disk("The downloaded file could not be read"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        done += n as u64;
        if ticker.due() {
            on(Progress { id: id.to_owned(), phase: Phase::Verifying, done, total });
        }
    }
    Ok(hex(&hasher.finalize()))
}

fn client(policy: &HostPolicy) -> Result<reqwest::Client, ModelError> {
    let for_redirects = policy.clone();
    reqwest::Client::builder()
        .redirect(redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.error("too many redirects");
            }
            match for_redirects.check(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(why) => attempt.error(format!("redirect refused: {why}")),
            }
        }))
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .user_agent("bruha-recorder")
        .build()
        .map_err(|e| ModelError::Network(chain(&e)))
}

async fn send(client: &reqwest::Client, url: &Url, from: u64) -> Result<reqwest::Response, ModelError> {
    // `identity`: the bytes on disk must be the bytes the SHA-256 was taken over.
    let mut request = client.get(url.clone()).header(ACCEPT_ENCODING, "identity");
    if from > 0 {
        request = request.header(RANGE, format!("bytes={from}-"));
    }
    request.send().await.map_err(|e| {
        if e.is_redirect() {
            ModelError::Refused(chain(&e))
        } else {
            ModelError::Network(chain(&e))
        }
    })
}

/// `bytes 100-199/200` -> (100, 199, 200).
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

/// Streams the body into `part` until it holds `src.size` bytes. `have` is how many bytes `part`
/// holds now.
async fn download_part(
    client: &reqwest::Client,
    url: &Url,
    src: &Source,
    part: &Path,
    have: u64,
    cancel: &AtomicBool,
    on: &mut dyn FnMut(Progress),
) -> Result<(), ModelError> {
    let mut response = send(client, url, have).await?;
    let code = response.status().as_u16();
    let (mut file, mut written) = match (code, have) {
        (206, from) if from > 0 => {
            let range = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            if !range.is_some_and(|(start, _, total)| start == from && total == src.size) {
                remove_if_present(part).map_err(disk("The partial file could not be removed"))?;
                return Err(ModelError::ResumeRejected);
            }
            let file = OpenOptions::new()
                .append(true)
                .open(part)
                .map_err(disk("The partial file could not be opened"))?;
            (file, from)
        }
        (200, _) => {
            // A full answer to a Range request means the server ignored it: start again from zero.
            if let Some(got) = response.content_length().filter(|len| *len != src.size) {
                return Err(ModelError::WrongSize { expected: src.size, got });
            }
            let file = File::create(part).map_err(disk("The download file could not be created"))?;
            (file, 0)
        }
        (416, _) => {
            remove_if_present(part).map_err(disk("The partial file could not be removed"))?;
            return Err(ModelError::ResumeRejected);
        }
        (code, _) => return Err(ModelError::Status(code)),
    };

    let mut ticker = Ticker::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        match response.chunk().await {
            Ok(Some(bytes)) => {
                if written + bytes.len() as u64 > src.size {
                    remove_if_present(part).map_err(disk("The download file could not be removed"))?;
                    return Err(ModelError::WrongSize { expected: src.size, got: written + bytes.len() as u64 });
                }
                file.write_all(&bytes).map_err(disk("The download could not be written"))?;
                written += bytes.len() as u64;
                if ticker.due() {
                    on(Progress { id: src.id.clone(), phase: Phase::Downloading, done: written, total: src.size });
                }
            }
            Ok(None) => break,
            Err(e) => {
                // The part file stays; the next download resumes from it.
                return Err(ModelError::Network(chain(&e)));
            }
        }
    }
    file.sync_all().map_err(disk("The download could not be saved"))?;
    if written != src.size {
        return Err(ModelError::Interrupted { done: written, total: src.size });
    }
    on(Progress { id: src.id.clone(), phase: Phase::Downloading, done: written, total: src.size });
    Ok(())
}

async fn fetch_one(
    client: &reqwest::Client,
    policy: &HostPolicy,
    dir: &Path,
    src: &Source,
    cancel: &AtomicBool,
    on: &mut dyn FnMut(Progress),
) -> Result<(), ModelError> {
    let url = Url::parse(&src.url).map_err(|e| ModelError::Refused(format!("{}: {e}", src.url)))?;
    policy.check(&url).map_err(ModelError::Refused)?;
    let part = part_path(dir, &src.id);
    let target = final_path(dir, &src.id);

    let mut have = len_of(&part).map_err(disk("The partial file could not be read"))?.unwrap_or(0);
    if have > src.size {
        remove_if_present(&part).map_err(disk("The partial file could not be removed"))?;
        have = 0;
    }
    // A part file that already holds every byte (the app stopped before the check) goes
    // straight to verification.
    if have < src.size {
        download_part(client, &url, src, &part, have, cancel, on).await?;
    }

    on(Progress { id: src.id.clone(), phase: Phase::Verifying, done: 0, total: src.size });
    let digest = sha256_file(&part, &src.id, src.size, cancel, on)?;
    if !digest.eq_ignore_ascii_case(&src.sha256) {
        remove_if_present(&part).map_err(disk("The bad download could not be removed"))?;
        return Err(ModelError::Checksum);
    }
    // Windows will not rename over an existing file; a stale final file of the wrong size goes first.
    remove_if_present(&target).map_err(disk("The old file could not be replaced"))?;
    fs::rename(&part, &target).map_err(disk("The model could not be moved into place"))?;
    on(Progress { id: src.id.clone(), phase: Phase::Installed, done: src.size, total: src.size });
    Ok(())
}

/// Downloads every file of `plan` that is not installed yet, one after another. The free-space
/// check covers the bytes still missing from all of them, before anything is requested.
pub async fn install_sources(
    policy: &HostPolicy,
    dir: &Path,
    plan: &[Source],
    free: &dyn Fn(&Path) -> io::Result<u64>,
    cancel: &AtomicBool,
    on: &mut dyn FnMut(Progress),
) -> Result<(), ModelError> {
    if let Some(bad) = plan.iter().find(|s| !valid_id(&s.id)) {
        return Err(ModelError::Unknown(bad.id.clone()));
    }
    fs::create_dir_all(dir).map_err(disk("The model folder could not be created"))?;

    let mut todo = Vec::new();
    let mut need = 0u64;
    for src in plan {
        if is_installed(dir, &src.id, src.size) {
            continue;
        }
        let part = len_of(&part_path(dir, &src.id)).map_err(disk("The partial file could not be read"))?;
        need += src.size - part.unwrap_or(0).min(src.size);
        todo.push(src);
    }
    if todo.is_empty() {
        return Ok(());
    }
    let free_bytes = free(dir).map_err(disk("The free disk space could not be read"))?;
    if free_bytes < need.saturating_add(FREE_MARGIN) {
        return Err(ModelError::NotEnoughSpace { need, free: free_bytes });
    }

    let client = client(policy)?;
    for src in todo {
        fetch_one(&client, policy, dir, src, cancel, on).await?;
    }
    Ok(())
}

/// What the app keeps about models between runs.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelState {
    #[serde(default)]
    pub default_files: Option<String>,
    #[serde(default)]
    pub default_live: Option<String>,
    /// Measured real-time factor per model on this computer: seconds of work per second of audio.
    #[serde(default)]
    pub rtf: BTreeMap<String, f32>,
}

impl ModelState {
    fn default_slot(&mut self, usage: Usage) -> &mut Option<String> {
        match usage {
            Usage::Files => &mut self.default_files,
            Usage::Live => &mut self.default_live,
        }
    }

    fn saved_default(&self, usage: Usage) -> Option<&String> {
        match usage {
            Usage::Files => self.default_files.as_ref(),
            Usage::Live => self.default_live.as_ref(),
        }
    }
}

/// Loads the state file. One that cannot be parsed is moved aside (never emptied in place) and the
/// app starts with no saved choices; the downloaded models are untouched.
pub fn load_state(path: &Path, log: &Logger) -> Result<ModelState, ModelError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ModelState::default()),
        Err(e) => return Err(ModelError::Disk(format!("The model settings could not be read: {e}"))),
    };
    match serde_json::from_str(&text) {
        Ok(state) => Ok(state),
        Err(e) => {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".unreadable");
            let aside = PathBuf::from(aside);
            log.error(&format!(
                "model settings {} could not be read ({e}); keeping them as {}",
                path.display(),
                aside.display()
            ));
            // NotFound: another caller already moved it aside, which is the outcome wanted.
            match fs::rename(path, &aside) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(disk("The unreadable model settings could not be moved aside")(e));
                }
                _ => {}
            }
            Ok(ModelState::default())
        }
    }
}

fn save_state(path: &Path, state: &ModelState) -> Result<(), ModelError> {
    let json = serde_json::to_vec_pretty(state).map_err(|e| ModelError::Disk(e.to_string()))?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = File::create(&tmp).map_err(disk("The model settings could not be written"))?;
    file.write_all(&json).map_err(disk("The model settings could not be written"))?;
    file.sync_all().map_err(disk("The model settings could not be written"))?;
    fs::rename(&tmp, path).map_err(disk("The model settings could not be saved"))
}

struct Active {
    id: String,
    cancel: Arc<AtomicBool>,
}

/// Holds the one download slot; the slot is free again when this drops.
pub struct ActiveGuard<'a> {
    models: &'a Models,
    cancel: Arc<AtomicBool>,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        *self.models.active() = None;
    }
}

/// The models folder, the saved choices and the one running download.
pub struct Models {
    dir: PathBuf,
    state_path: PathBuf,
    log: Logger,
    catalogue: &'static [CatalogueEntry],
    active: Mutex<Option<Active>>,
    /// Serialises read-modify-write of the state file.
    state_lock: Mutex<()>,
}

#[derive(Debug, Serialize)]
pub struct ModelView {
    #[serde(flatten)]
    pub entry: &'static CatalogueEntry,
    pub installed: bool,
    /// Bytes of an unfinished download kept for resume.
    pub partial_bytes: u64,
    /// Ids of needed files that are not installed (the Engines view says "needs the voice detector").
    pub missing_needs: Vec<&'static str>,
    pub measured_rtf: Option<f32>,
    pub default_for: Vec<Usage>,
    pub downloading: bool,
}

#[derive(Debug, Serialize)]
pub struct ModelsView {
    pub models: Vec<ModelView>,
    pub default_files: String,
    pub default_live: String,
    pub models_dir: String,
    /// Free bytes where the models go; None when the disk could not be asked.
    pub free_bytes: Option<u64>,
}

impl Models {
    pub fn new(dir: PathBuf, state_path: PathBuf, log: Logger) -> Self {
        Self::build(dir, state_path, log, CATALOGUE)
    }

    fn build(dir: PathBuf, state_path: PathBuf, log: Logger, catalogue: &'static [CatalogueEntry]) -> Self {
        Self {
            dir,
            state_path,
            log,
            catalogue,
            active: Mutex::new(None),
            state_lock: Mutex::new(()),
        }
    }

    fn active(&self) -> MutexGuard<'_, Option<Active>> {
        self.active.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn entry(&self, id: &str) -> Result<&'static CatalogueEntry, ModelError> {
        self.catalogue.iter().find(|e| e.id == id).ok_or_else(|| ModelError::Unknown(id.to_owned()))
    }

    /// Where an installed model's file lives, or an error when it is not downloaded. For the
    /// transcription tasks.
    pub fn installed_path(&self, id: &str) -> Result<PathBuf, ModelError> {
        let entry = self.entry(id)?;
        if is_installed(&self.dir, entry.id, entry.size_bytes) {
            Ok(final_path(&self.dir, entry.id))
        } else {
            Err(ModelError::NotInstalled(entry.label.to_owned()))
        }
    }

    /// The files to fetch for `id`: what it needs first, then the file itself.
    fn plan_for(&self, id: &str) -> Result<Vec<Source>, ModelError> {
        let entry = self.entry(id)?;
        let mut plan = Vec::new();
        for needed in entry.needs {
            plan.push(self.entry(needed)?.source());
        }
        plan.push(entry.source());
        Ok(plan)
    }

    fn begin(&self, id: &str) -> Result<ActiveGuard<'_>, ModelError> {
        let mut slot = self.active();
        if let Some(running) = slot.as_ref() {
            return Err(ModelError::Busy(running.id.clone()));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *slot = Some(Active { id: id.to_owned(), cancel: cancel.clone() });
        Ok(ActiveGuard { models: self, cancel })
    }

    /// Downloads `id` and whatever it needs. One download runs at a time. A second call for the id
    /// that is already downloading changes nothing and answers `AlreadyRunning`; a call for another
    /// id is refused with `Busy`.
    pub async fn install(
        &self,
        id: &str,
        policy: &HostPolicy,
        free: &dyn Fn(&Path) -> io::Result<u64>,
        on: &mut dyn FnMut(Progress),
    ) -> Result<InstallOutcome, ModelError> {
        let plan = self.plan_for(id)?;
        let guard = match self.begin(id) {
            Ok(guard) => guard,
            Err(ModelError::Busy(running)) if running == id => return Ok(InstallOutcome::AlreadyRunning),
            Err(e) => return Err(e),
        };
        install_sources(policy, &self.dir, &plan, free, &guard.cancel, on).await?;
        Ok(InstallOutcome::Finished)
    }

    /// Stops the running download of `id`. The partial file stays, so a later download resumes.
    pub fn cancel(&self, id: &str) -> Result<(), ModelError> {
        self.entry(id)?;
        // The running job is cancelled when `id` is the model it was started for or a file it
        // fetches on the way (the voice detector); the window may offer Cancel on either.
        let running_job = self.active();
        let covers = |a: &Active| {
            a.id == id || self.entry(&a.id).is_ok_and(|e| e.needs.iter().any(|n| *n == id))
        };
        if let Some(running) = running_job.as_ref().filter(|a| covers(a)) {
            running.cancel.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Removes the model file and any partial download. Refused while a download is running.
    pub fn delete(&self, id: &str) -> Result<(), ModelError> {
        self.delete_with(id, || {})
    }

    /// `delete`, with a hook that runs after the busy check and before the files go. The slot lock
    /// is held from the check to the last removal, so `begin` cannot start a download in between.
    fn delete_with(&self, id: &str, between: impl FnOnce()) -> Result<(), ModelError> {
        let entry = self.entry(id)?;
        let slot = self.active();
        if let Some(running) = slot.as_ref() {
            return Err(ModelError::Busy(running.id.clone()));
        }
        between();
        remove_if_present(&final_path(&self.dir, entry.id)).map_err(disk("The model could not be deleted"))?;
        remove_if_present(&part_path(&self.dir, entry.id)).map_err(disk("The partial download could not be deleted"))?;
        let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = load_state(&self.state_path, &self.log)?;
        let mut changed = false;
        for usage in [Usage::Files, Usage::Live] {
            let slot = state.default_slot(usage);
            if slot.as_deref() == Some(id) {
                *slot = None;
                changed = true;
            }
        }
        if changed {
            save_state(&self.state_path, &state)?;
        }
        Ok(())
    }

    /// Chooses the model used for `usage`. It must be a transcription model that is downloaded.
    pub fn set_default(&self, usage: Usage, id: &str) -> Result<(), ModelError> {
        let entry = self.entry(id)?;
        if entry.kind != Kind::Model {
            return Err(ModelError::WrongKind(entry.label.to_owned()));
        }
        if !is_installed(&self.dir, entry.id, entry.size_bytes) {
            return Err(ModelError::NotInstalled(entry.label.to_owned()));
        }
        let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = load_state(&self.state_path, &self.log)?;
        *state.default_slot(usage) = Some(id.to_owned());
        save_state(&self.state_path, &state)
    }

    /// The model to use for `usage`: the saved choice, else the built-in default.
    pub fn default_id(&self, usage: Usage) -> Result<String, ModelError> {
        let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        let state = load_state(&self.state_path, &self.log)?;
        Ok(self.resolve_default(&state, usage))
    }

    fn resolve_default(&self, state: &ModelState, usage: Usage) -> String {
        state
            .saved_default(usage)
            .filter(|id| self.entry(id).is_ok())
            .cloned()
            .unwrap_or_else(|| builtin_default(usage).to_owned())
    }

    /// Stores the real-time factor a finished transcription measured for `id`. The transcription
    /// task calls this with `Transcript.rtf`; the Engines view shows the stored number.
    pub fn record_rtf(&self, id: &str, rtf: f32) -> Result<(), ModelError> {
        self.entry(id)?;
        if !rtf.is_finite() || rtf <= 0.0 {
            return Err(ModelError::Disk(format!("{rtf} is not a real-time factor")));
        }
        let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = load_state(&self.state_path, &self.log)?;
        state.rtf.insert(id.to_owned(), rtf);
        save_state(&self.state_path, &state)
    }

    pub fn list(&self, free: &dyn Fn(&Path) -> io::Result<u64>) -> Result<ModelsView, ModelError> {
        // The slot lock is taken and released first: `delete` takes slot then state, so this order
        // never waits on a lock the other way round.
        let downloading = self.active().as_ref().map(|a| a.id.clone());
        let state = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            load_state(&self.state_path, &self.log)?
        };
        let default_files = self.resolve_default(&state, Usage::Files);
        let default_live = self.resolve_default(&state, Usage::Live);
        let models = self
            .catalogue
            .iter()
            .map(|entry| {
                let installed = is_installed(&self.dir, entry.id, entry.size_bytes);
                let partial = len_of(&part_path(&self.dir, entry.id)).ok().flatten().unwrap_or(0);
                let missing_needs = entry
                    .needs
                    .iter()
                    .copied()
                    .filter(|needed| {
                        self.entry(needed)
                            .is_ok_and(|n| !is_installed(&self.dir, n.id, n.size_bytes))
                    })
                    .collect();
                let mut default_for = Vec::new();
                if entry.kind == Kind::Model && entry.id == default_files {
                    default_for.push(Usage::Files);
                }
                if entry.kind == Kind::Model && entry.id == default_live {
                    default_for.push(Usage::Live);
                }
                ModelView {
                    entry,
                    installed,
                    partial_bytes: if installed { 0 } else { partial },
                    missing_needs,
                    measured_rtf: state.rtf.get(entry.id).copied(),
                    default_for,
                    downloading: downloading.as_deref().is_some_and(|d| {
                        d == entry.id || self.entry(d).is_ok_and(|e| e.needs.contains(&entry.id))
                    }),
                }
            })
            .collect();
        Ok(ModelsView {
            models,
            default_files,
            default_live,
            models_dir: self.dir.display().to_string(),
            free_bytes: free(&self.dir).ok().or_else(|| self.dir.parent().and_then(|p| free(p).ok())),
        })
    }
}

#[derive(Debug, Serialize)]
struct Finished<'a> {
    id: &'a str,
    error: Option<String>,
    cancelled: bool,
}

#[tauri::command]
pub(crate) async fn models_list(models: State<'_, Arc<Models>>) -> Result<ModelsView, String> {
    models.list(&|p| fs4::available_space(p)).map_err(|e| e.to_string())
}

/// Downloads a model (and the voice detector it needs, when that is missing). Emits `model-progress`
/// while it runs and `model-finished` at the end. Nothing here runs unless the window calls it.
#[tauri::command]
pub(crate) async fn model_download(
    app: AppHandle,
    models: State<'_, Arc<Models>>,
    id: String,
) -> Result<(), String> {
    let models = Arc::clone(&models);
    let (events, job_id) = (app.clone(), id.clone());
    let log = models.log.clone();
    let ran = tauri::async_runtime::spawn_blocking(move || {
        tauri::async_runtime::block_on(async {
            models
                .install(
                    &job_id,
                    &HostPolicy::hugging_face(),
                    &|p| fs4::available_space(p),
                    &mut |progress| {
                        if let Err(e) = events.emit("model-progress", &progress) {
                            log.warn(&format!("model progress not delivered: {e}"));
                        }
                    },
                )
                .await
        })
    })
    .await
    .map_err(|e| format!("The download stopped: {e}"))?;
    if finished_event_due(&ran) {
        let finished = Finished {
            id: &id,
            error: ran.as_ref().err().map(ToString::to_string),
            cancelled: matches!(ran, Err(ModelError::Cancelled)),
        };
        if let Err(e) = app.emit("model-finished", &finished) {
            eprintln!("model-finished not delivered: {e}");
        }
    }
    ran.map(|_| ()).map_err(|e| e.to_string())
}

/// What a call to `install` did.
#[derive(Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    /// The download ran to the end (or everything was already installed).
    Finished,
    /// The same id was already downloading; this call changed nothing.
    AlreadyRunning,
}

/// `model-finished` ends a download. A start that was refused (busy, unknown id) or merged into the
/// running download of the same id must not send it, or the window would show the real download as
/// over. Those calls answer through the command's return value only.
fn finished_event_due(result: &Result<InstallOutcome, ModelError>) -> bool {
    !matches!(
        result,
        Ok(InstallOutcome::AlreadyRunning) | Err(ModelError::Busy(_) | ModelError::Unknown(_))
    )
}

#[tauri::command]
pub(crate) fn model_cancel(models: State<'_, Arc<Models>>, id: String) -> Result<(), String> {
    models.cancel(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn model_delete(models: State<'_, Arc<Models>>, id: String) -> Result<(), String> {
    models.delete(&id).map_err(|e| e.to_string())
}

/// `usage` is `"files"` or `"live"`.
#[tauri::command]
pub(crate) fn model_set_default(
    models: State<'_, Arc<Models>>,
    usage: Usage,
    id: String,
) -> Result<(), String> {
    models.set_default(usage, &id).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    use tauri::async_runtime::block_on;

    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-models-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn body_bytes(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn plenty(_: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }

    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    #[derive(Debug, Clone)]
    struct Seen {
        path: String,
        range: Option<String>,
    }

    /// A local HTTP server that runs `handler(request number, request, stream)` for each request.
    struct Fake {
        addr: SocketAddr,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Fake {
        fn start(handler: impl Fn(usize, &Seen, &mut TcpStream) + Send + Sync + 'static) -> Fake {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (log, handler, counter) = (seen.clone(), Arc::new(handler), Arc::new(AtomicUsize::new(0)));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let (log, handler, counter) = (log.clone(), handler.clone(), counter.clone());
                    std::thread::spawn(move || {
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut first = String::new();
                        if reader.read_line(&mut first).unwrap_or(0) == 0 {
                            return;
                        }
                        let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
                        let mut range = None;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                                break;
                            }
                            if let Some((name, value)) = line.split_once(':') {
                                if name.eq_ignore_ascii_case("range") {
                                    range = Some(value.trim().to_owned());
                                }
                            }
                        }
                        let seen = Seen { path, range };
                        let n = counter.fetch_add(1, Ordering::SeqCst);
                        log.lock().unwrap().push(seen.clone());
                        let mut stream = stream;
                        handler(n, &seen, &mut stream);
                    });
                }
            });
            Fake { addr, seen }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{path}", self.addr)
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    /// Answers with `body`, honouring `Range: bytes=N-`. `cut_after` drops the connection after that
    /// many payload bytes; `slow` pauses between writes.
    fn serve_body(stream: &mut TcpStream, seen: &Seen, body: &[u8], cut_after: Option<usize>, slow: bool) {
        let from = seen
            .range
            .as_deref()
            .and_then(|r| r.strip_prefix("bytes="))
            .and_then(|r| r.strip_suffix('-'))
            .and_then(|n| n.parse::<usize>().ok());
        let payload = &body[from.unwrap_or(0)..];
        let head = match from {
            Some(n) => format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {n}-{}/{}\r\nContent-Length: {}\r\n",
                body.len() - 1,
                body.len(),
                payload.len()
            ),
            None => format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n", payload.len()),
        };
        stream
            .write_all(format!("{head}Accept-Ranges: bytes\r\nConnection: close\r\n\r\n").as_bytes())
            .unwrap();
        let limit = cut_after.unwrap_or(payload.len()).min(payload.len());
        for piece in payload[..limit].chunks(16 * 1024) {
            if stream.write_all(piece).is_err() {
                return;
            }
            let _ = stream.flush();
            if slow {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn redirect_to(stream: &mut TcpStream, location: &str) {
        let reply = format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        stream.write_all(reply.as_bytes()).unwrap();
    }

    fn source(id: &str, url: String, body: &[u8]) -> Source {
        Source { id: id.to_owned(), url, sha256: sha256_hex(body), size: body.len() as u64 }
    }

    fn run_install(
        dir: &Path,
        plan: &[Source],
        cancel: &AtomicBool,
        on: &mut dyn FnMut(Progress),
    ) -> Result<(), ModelError> {
        block_on(install_sources(&HostPolicy::loopback("127.0.0.1"), dir, plan, &plenty, cancel, on))
    }

    #[test]
    fn sha256_matches_the_known_answer() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn content_range_parses_and_rejects_nonsense() {
        assert_eq!(parse_content_range("bytes 100-199/200"), Some((100, 199, 200)));
        assert_eq!(parse_content_range("bytes 100-199/*"), None);
        assert_eq!(parse_content_range("items 1-2/3"), None);
        assert_eq!(parse_content_range(""), None);
    }

    #[test]
    fn the_production_policy_allows_only_https_hugging_face_hosts() {
        let policy = HostPolicy::hugging_face();
        let ok = |u: &str| policy.check(&Url::parse(u).unwrap()).is_ok();
        assert!(ok("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/x.bin"));
        assert!(ok("https://us.aws.cdn.hf.co/xet-bridge-us/abc"));
        assert!(ok("https://cas-bridge.xethub.hf.co/x"));
        assert!(!ok("http://huggingface.co/x"), "plain http");
        assert!(!ok("https://huggingface.co.evil.example/x"), "suffix trick");
        assert!(!ok("https://evilhuggingface.co/x"), "prefix trick");
        assert!(!ok("https://evil.example/hf.co"), "path trick");
        assert!(!ok("https://nothf.co/x"), "no dot before hf.co");
        assert!(!ok("https://hf.co/x"), "bare hf.co is not on the list");
        assert!(!ok("https://huggingface.co@evil.example/x"), "user-info trick");
        assert!(!ok("https://user:pw@huggingface.co/x"), "credentials");
        assert!(!ok("https://huggingface.co:8443/x"), "odd port");
        assert!(!ok("https://127.0.0.1/x"), "an address");
        assert!(!ok("file:///etc/passwd"));
    }

    #[test]
    fn every_catalogue_entry_is_well_formed_and_allowed() {
        let policy = HostPolicy::hugging_face();
        let mut ids = std::collections::BTreeSet::new();
        for e in CATALOGUE {
            assert!(ids.insert(e.id), "duplicate id {}", e.id);
            assert!(valid_id(e.id), "{}", e.id);
            assert_eq!(e.sha256.len(), 64, "{}", e.id);
            assert!(e.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')), "{}", e.id);
            assert!(e.size_bytes > 0);
            policy.check(&Url::parse(e.url).unwrap()).unwrap_or_else(|w| panic!("{}: {w}", e.id));
            assert!(e.url.ends_with(&format!("/ggml-{}.bin", e.id)), "{}", e.id);
            assert!(!e.license.is_empty() && !e.license_note.is_empty() && !e.wer_source.is_empty());
            for needed in e.needs {
                let n = CATALOGUE.iter().find(|c| c.id == *needed).expect("needs an unknown id");
                assert_eq!(n.kind, Kind::Vad);
            }
            assert_eq!(e.kind == Kind::Model, e.tagalog_wer.is_some(), "{}", e.id);
        }
        for id in [DEFAULT_FILES_ID, DEFAULT_LIVE_GPU_ID, DEFAULT_LIVE_CPU_ID, SILERO_ID] {
            assert!(ids.contains(id), "{id}");
        }
        assert_eq!(live_default_for(true), "large-v3-turbo-q5_0");
        assert_eq!(live_default_for(false), "small-q8_0");
    }

    #[test]
    fn a_download_cut_midway_resumes_with_a_range_request() {
        let dir = temp_dir();
        let body = body_bytes(400_000);
        let served = body.clone();
        let fake = Fake::start(move |n, seen, s| {
            serve_body(s, seen, &served, if n == 0 { Some(150_000) } else { None }, false)
        });
        let src = source("m", fake.url("/m.bin"), &body);
        let cancel = AtomicBool::new(false);

        let first = run_install(&dir, &[src.clone()], &cancel, &mut |_| {});
        assert!(
            matches!(first, Err(ModelError::Network(_) | ModelError::Interrupted { .. })),
            "{first:?}"
        );
        let kept = fs::metadata(part_path(&dir, "m")).unwrap().len();
        assert!(kept > 0 && kept < body.len() as u64, "the cut left {kept} bytes");
        assert!(!final_path(&dir, "m").exists());

        let mut phases = Vec::new();
        run_install(&dir, &[src], &cancel, &mut |p| phases.push(p.phase)).unwrap();
        assert_eq!(fs::read(final_path(&dir, "m")).unwrap(), body);
        assert!(!part_path(&dir, "m").exists());
        assert_eq!(phases.last(), Some(&Phase::Installed));
        assert!(phases.contains(&Phase::Verifying));
        let seen = fake.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].range, None);
        assert_eq!(seen[1].range, Some(format!("bytes={kept}-")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_part_file_that_is_already_complete_is_verified_without_a_request() {
        let dir = temp_dir();
        let body = body_bytes(50_000);
        let fake = Fake::start(|_, _, _| {});
        let src = source("m", fake.url("/m.bin"), &body);
        fs::write(part_path(&dir, "m"), &body).unwrap();
        run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(fs::read(final_path(&dir, "m")).unwrap(), body);
        assert!(fake.seen().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_server_that_ignores_range_restarts_the_file_from_zero() {
        let dir = temp_dir();
        let body = body_bytes(80_000);
        let served = body.clone();
        let fake = Fake::start(move |_, seen, s| {
            let ignoring = Seen { path: seen.path.clone(), range: None };
            serve_body(s, &ignoring, &served, None, false)
        });
        let src = source("m", fake.url("/m.bin"), &body);
        fs::write(part_path(&dir, "m"), &body[..30_000]).unwrap();
        run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(fs::read(final_path(&dir, "m")).unwrap(), body);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_checksum_mismatch_deletes_the_part_file_and_errors() {
        let dir = temp_dir();
        let body = body_bytes(60_000);
        let served = body.clone();
        let fake = Fake::start(move |_, seen, s| serve_body(s, seen, &served, None, false));
        let mut src = source("m", fake.url("/m.bin"), &body);
        src.sha256 = sha256_hex(b"something else");
        let result = run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {});
        assert!(matches!(result, Err(ModelError::Checksum)), "{result:?}");
        assert!(!part_path(&dir, "m").exists(), "the bad part file is gone");
        assert!(!final_path(&dir, "m").exists(), "nothing was installed");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_server_that_sends_too_many_bytes_is_refused_and_cleaned_up() {
        let dir = temp_dir();
        let body = body_bytes(60_000);
        let served = body.clone();
        let fake = Fake::start(move |_, seen, s| serve_body(s, seen, &served, None, false));
        let mut src = source("m", fake.url("/m.bin"), &body);
        src.size = 40_000;
        let result = run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {});
        assert!(matches!(result, Err(ModelError::WrongSize { expected: 40_000, got: 60_000 })), "{result:?}");
        assert!(!final_path(&dir, "m").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_redirect_to_a_host_outside_the_allowlist_is_refused() {
        let dir = temp_dir();
        let body = body_bytes(10_000);
        let elsewhere = Fake::start(|_, _, _| {});
        let port = elsewhere.addr.port();
        let origin = Fake::start(move |_, _, s| redirect_to(s, &format!("http://localhost:{port}/x.bin")));
        let src = source("m", origin.url("/m.bin"), &body);
        let result = run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {});
        match result {
            Err(ModelError::Refused(why)) => assert!(why.contains("localhost"), "{why}"),
            other => panic!("expected Refused, got {other:?}"),
        }
        assert!(elsewhere.seen().is_empty(), "the refused host was never contacted");
        assert!(!part_path(&dir, "m").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_redirect_to_an_allowed_host_is_followed_and_keeps_the_range_header() {
        let dir = temp_dir();
        let body = body_bytes(90_000);
        let served = body.clone();
        let target = Fake::start(move |_, seen, s| serve_body(s, seen, &served, None, false));
        let port = target.addr.port();
        let origin = Fake::start(move |_, _, s| redirect_to(s, &format!("http://127.0.0.1:{port}/cdn.bin")));
        let src = source("m", origin.url("/m.bin"), &body);
        fs::write(part_path(&dir, "m"), &body[..20_000]).unwrap();
        run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(fs::read(final_path(&dir, "m")).unwrap(), body);
        assert_eq!(target.seen()[0].range.as_deref(), Some("bytes=20000-"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_redirect_loop_stops_after_a_few_hops() {
        let dir = temp_dir();
        let looping = Fake::start(|_, _, s| redirect_to(s, "/again"));
        let src = source("m", looping.url("/m.bin"), b"x");
        let result = run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {});
        match result {
            Err(ModelError::Refused(why)) => assert!(why.contains("too many redirects"), "{why}"),
            other => panic!("expected Refused, got {other:?}"),
        }
        assert!(looping.seen().len() <= MAX_REDIRECTS + 1, "{} requests", looping.seen().len());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_stops_the_download_and_keeps_a_resumable_part_file() {
        let dir = temp_dir();
        let body = body_bytes(1_000_000);
        let served = body.clone();
        let fake = Fake::start(move |_, seen, s| serve_body(s, seen, &served, None, true));
        let src = source("m", fake.url("/m.bin"), &body);
        let cancel = AtomicBool::new(false);

        let result = run_install(&dir, &[src.clone()], &cancel, &mut |_| cancel.store(true, Ordering::Relaxed));
        assert!(matches!(result, Err(ModelError::Cancelled)), "{result:?}");
        let kept = fs::metadata(part_path(&dir, "m")).unwrap().len();
        assert!(kept < body.len() as u64, "stopped early, kept {kept}");
        assert!(!final_path(&dir, "m").exists());

        run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(fs::read(final_path(&dir, "m")).unwrap(), body);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn models_cancel_flags_the_running_download_only() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        let guard = models.begin("small-q8_0").unwrap();
        models.cancel("large-v3").unwrap();
        assert!(!guard.cancel.load(Ordering::Relaxed), "another model's cancel leaves it running");
        models.cancel("small-q8_0").unwrap();
        assert!(guard.cancel.load(Ordering::Relaxed));
        assert!(matches!(models.cancel("nope"), Err(ModelError::Unknown(_))));
        drop(guard);
        models.cancel("small-q8_0").unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancelling_the_voice_detector_cancels_the_model_download_that_fetches_it() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        let guard = models.begin("large-v3").unwrap();
        models.cancel("small-q8_0").unwrap();
        assert!(!guard.cancel.load(Ordering::Relaxed), "a model this job does not fetch");
        models.cancel(SILERO_ID).unwrap();
        assert!(guard.cancel.load(Ordering::Relaxed), "the detector belongs to the running job");
        drop(guard);

        let idle = models.begin("small-q8_0").unwrap();
        models.cancel("large-v3").unwrap();
        assert!(!idle.cancel.load(Ordering::Relaxed), "another model's cancel changes nothing");
        drop(idle);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_corrupt_state_file_read_by_many_callers_at_once_never_errors() {
        let dir = temp_dir();
        let state = dir.join("models.json");
        fs::write(&state, b"{ not json").unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(16));
        let readers: Vec<_> = (0..16)
            .map(|_| {
                let (barrier, state) = (barrier.clone(), state.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    load_state(&state, &Logger::default())
                })
            })
            .collect();
        for reader in readers {
            assert_eq!(reader.join().unwrap().unwrap(), ModelState::default(), "a lost move-aside race is fine");
        }
        assert_eq!(fs::read(dir.join("models.json.unreadable")).unwrap(), b"{ not json");

        fs::write(&state, b"{ not json").unwrap();
        let models = Arc::new(Models::new(dir.join("models"), state.clone(), Logger::default()));
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let lists: Vec<_> = (0..8)
            .map(|_| {
                let (barrier, models) = (barrier.clone(), models.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    models.list(&plenty).map(|v| (v.default_files, v.default_live))
                })
            })
            .collect();
        for list in lists {
            let (files, _) = list.join().unwrap().unwrap();
            assert_eq!(files, DEFAULT_FILES_ID);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_list_takes_both_defaults_from_one_read_of_the_state() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        pretend_installed(&models, "large-v3");
        pretend_installed(&models, "small-q8_0");
        models.set_default(Usage::Files, "large-v3").unwrap();
        models.set_default(Usage::Live, "small-q8_0").unwrap();
        let view = models.list(&plenty).unwrap();
        assert_eq!((view.default_files.as_str(), view.default_live.as_str()), ("large-v3", "small-q8_0"));
        let find = |id: &str| view.models.iter().find(|m| m.entry.id == id).unwrap();
        assert_eq!(find("large-v3").default_for, [Usage::Files]);
        assert_eq!(find("small-q8_0").default_for, [Usage::Live]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn free_space_is_checked_before_any_request() {
        let dir = temp_dir();
        let body = body_bytes(100_000);
        let served = body.clone();
        let fake = Fake::start(move |_, seen, s| serve_body(s, seen, &served, None, false));
        let src = source("m", fake.url("/m.bin"), &body);
        let policy = HostPolicy::loopback("127.0.0.1");
        let cancel = AtomicBool::new(false);
        let need = body.len() as u64;

        let short = block_on(install_sources(&policy, &dir, &[src.clone()], &|_| Ok(need + FREE_MARGIN - 1), &cancel, &mut |_| {}));
        match short {
            Err(ModelError::NotEnoughSpace { need: n, free }) => {
                assert_eq!(n, need);
                assert_eq!(free, need + FREE_MARGIN - 1);
            }
            other => panic!("expected NotEnoughSpace, got {other:?}"),
        }
        assert!(fake.seen().is_empty(), "no request was made");
        assert!(!part_path(&dir, "m").exists());

        block_on(install_sources(&policy, &dir, &[src], &|_| Ok(need + FREE_MARGIN), &cancel, &mut |_| {})).unwrap();
        assert!(final_path(&dir, "m").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_free_space_check_counts_only_the_bytes_still_missing() {
        let dir = temp_dir();
        let body = body_bytes(100_000);
        let served = body.clone();
        let fake = Fake::start(move |_, seen, s| serve_body(s, seen, &served, None, false));
        let src = source("m", fake.url("/m.bin"), &body);
        fs::write(part_path(&dir, "m"), &body[..70_000]).unwrap();
        let policy = HostPolicy::loopback("127.0.0.1");
        let result = block_on(install_sources(&policy, &dir, &[src], &|_| Ok(30_000 + FREE_MARGIN), &AtomicBool::new(false), &mut |_| {}));
        result.unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unreadable_free_space_fails_loudly() {
        let dir = temp_dir();
        let src = source("m", "http://127.0.0.1:9/m.bin".into(), b"x");
        let policy = HostPolicy::loopback("127.0.0.1");
        let result = block_on(install_sources(
            &policy,
            &dir,
            &[src],
            &|_| Err(io::Error::other("no statvfs")),
            &AtomicBool::new(false),
            &mut |_| {},
        ));
        assert!(matches!(&result, Err(ModelError::Disk(m)) if m.contains("no statvfs")), "{result:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_plan_with_an_unsafe_file_name_is_refused() {
        let dir = temp_dir();
        for bad in ["../x", "a/b", "", ".hidden", "a b"] {
            let src = Source { id: bad.into(), url: "http://127.0.0.1:9/x".into(), sha256: "0".repeat(64), size: 1 };
            let result = run_install(&dir, &[src], &AtomicBool::new(false), &mut |_| {});
            assert!(matches!(result, Err(ModelError::Unknown(_))), "{bad}: {result:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    fn test_catalogue(fake: &Fake, model: &[u8], vad: &[u8]) -> &'static [CatalogueEntry] {
        let entry = |id: &'static str, kind, path: &str, body: &[u8], needs: &'static [&'static str]| CatalogueEntry {
            id,
            label: id,
            kind,
            use_note: "test",
            url: leak(fake.url(path)),
            sha256: leak(sha256_hex(body)),
            size_bytes: body.len() as u64,
            license: "MIT",
            license_note: "test",
            tagalog_wer: (kind == Kind::Model).then_some(10.0),
            wer_source: "test",
            needs,
        };
        Box::leak(
            vec![
                entry("tiny", Kind::Model, "/tiny.bin", model, &["vad"]),
                entry("other", Kind::Model, "/other.bin", model, &["vad"]),
                entry("vad", Kind::Vad, "/vad.bin", vad, &[]),
            ]
            .into_boxed_slice(),
        )
    }

    fn fake_with_files(model: Vec<u8>, vad: Vec<u8>) -> Fake {
        Fake::start(move |_, seen, s| {
            let body = if seen.path == "/vad.bin" { &vad } else { &model };
            serve_body(s, seen, body, None, false)
        })
    }

    #[test]
    fn installing_a_model_also_fetches_the_voice_detector_and_a_second_install_is_a_no_op() {
        let dir = temp_dir();
        let (model, vad) = (body_bytes(70_000), body_bytes(9_000));
        let fake = fake_with_files(model.clone(), vad.clone());
        let catalogue = test_catalogue(&fake, &model, &vad);
        let models = Models::build(dir.join("models"), dir.join("models.json"), Logger::default(), catalogue);
        let policy = HostPolicy::loopback("127.0.0.1");

        let mut ids = Vec::new();
        block_on(models.install("tiny", &policy, &plenty, &mut |p| {
            if p.phase == Phase::Installed {
                ids.push(p.id);
            }
        }))
        .unwrap();
        assert_eq!(ids, ["vad", "tiny"], "the detector first, then the model");
        assert_eq!(fs::read(models.installed_path("tiny").unwrap()).unwrap(), model);
        assert_eq!(fs::read(models.installed_path("vad").unwrap()).unwrap(), vad);
        let requests = fake.seen().len();

        block_on(models.install("tiny", &policy, &plenty, &mut |_| {})).unwrap();
        assert_eq!(fake.seen().len(), requests, "everything was already installed");

        block_on(models.install("other", &policy, &plenty, &mut |_| {})).unwrap();
        assert_eq!(fake.seen().len(), requests + 1, "the detector is not fetched twice");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_one_download_runs_at_a_time() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        let guard = models.begin("large-v3").unwrap();
        let result = block_on(models.install("small-q8_0", &HostPolicy::hugging_face(), &plenty, &mut |_| {}));
        assert!(matches!(result, Err(ModelError::Busy(ref id)) if id == "large-v3"), "{result:?}");
        assert!(!dir.join("models").exists(), "the refused install touched nothing");
        drop(guard);
        assert!(models.begin("small-q8_0").is_ok(), "the slot is free again");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_second_start_for_the_same_id_changes_nothing_and_sends_no_finished_event() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        let policy = HostPolicy::hugging_face();
        let guard = models.begin("large-v3").unwrap();

        let again = block_on(models.install("large-v3", &policy, &plenty, &mut |_| panic!("no progress")));
        assert_eq!(again.as_ref().ok(), Some(&InstallOutcome::AlreadyRunning), "{again:?}");
        assert!(!finished_event_due(&again));
        assert!(!guard.cancel.load(Ordering::Relaxed), "the running download is untouched");
        assert!(matches!(models.begin("small-q8_0"), Err(ModelError::Busy(ref id)) if id == "large-v3"), "still held");

        let other = block_on(models.install("small-q8_0", &policy, &plenty, &mut |_| {}));
        assert!(matches!(other, Err(ModelError::Busy(_))), "{other:?}");
        assert!(!finished_event_due(&other), "a refused start is not a finished download");
        let unknown = block_on(models.install("nope", &policy, &plenty, &mut |_| {}));
        assert!(!finished_event_due(&unknown));
        assert!(!dir.join("models").exists(), "nothing was written");
        drop(guard);

        assert!(finished_event_due(&Ok(InstallOutcome::Finished)));
        assert!(finished_event_due(&Err(ModelError::Cancelled)));
        assert!(finished_event_due(&Err(ModelError::Checksum)));
        assert!(finished_event_due(&Err(ModelError::NotEnoughSpace { need: 2, free: 1 })));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_download_cannot_start_while_delete_is_removing_files() {
        let dir = temp_dir();
        let models = Arc::new(Models::new(dir.join("models"), dir.join("models.json"), Logger::default()));
        pretend_installed(&models, "small-q8_0");
        fs::write(part_path(&models.dir, "large-v3"), b"half").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut starter = None;

        models
            .delete_with("large-v3", || {
                let other = models.clone();
                starter = Some(std::thread::spawn(move || {
                    let started = other.begin("large-v3").map(drop).is_ok();
                    tx.send(started).unwrap();
                }));
                assert!(
                    rx.recv_timeout(Duration::from_millis(300)).is_err(),
                    "begin must wait until delete has finished"
                );
            })
            .unwrap();

        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "begin ran after delete released the lock");
        starter.unwrap().join().unwrap();
        assert!(!part_path(&models.dir, "large-v3").exists());
        assert!(final_path(&models.dir, "small-q8_0").exists(), "another model is untouched");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unknown_id_is_refused_by_every_command() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        let policy = HostPolicy::hugging_face();
        let install = block_on(models.install("../etc/passwd", &policy, &plenty, &mut |_| {}));
        assert!(matches!(install, Err(ModelError::Unknown(_))));
        assert!(matches!(models.delete("nope"), Err(ModelError::Unknown(_))));
        assert!(matches!(models.set_default(Usage::Files, "nope"), Err(ModelError::Unknown(_))));
        assert!(matches!(models.record_rtf("nope", 1.0), Err(ModelError::Unknown(_))));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An installed-looking file of the catalogue size, without writing the bytes.
    fn pretend_installed(models: &Models, id: &str) {
        let size = models.entry(id).unwrap().size_bytes;
        fs::create_dir_all(&models.dir).unwrap();
        File::create(final_path(&models.dir, id)).unwrap().set_len(size).unwrap();
    }

    #[test]
    fn delete_removes_the_model_its_part_file_and_its_default() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        pretend_installed(&models, "small-q8_0");
        models.set_default(Usage::Live, "small-q8_0").unwrap();
        assert_eq!(models.default_id(Usage::Live).unwrap(), "small-q8_0");
        fs::write(part_path(&models.dir, "small-q8_0"), b"half").unwrap();

        models.delete("small-q8_0").unwrap();
        assert!(!final_path(&models.dir, "small-q8_0").exists());
        assert!(!part_path(&models.dir, "small-q8_0").exists());
        assert_eq!(models.default_id(Usage::Live).unwrap(), builtin_default(Usage::Live), "back to the built-in");
        models.delete("small-q8_0").unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_partial_download_can_be_deleted_without_a_finished_file() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        fs::create_dir_all(&models.dir).unwrap();
        fs::write(part_path(&models.dir, "large-v3"), b"part").unwrap();
        models.delete("large-v3").unwrap();
        assert!(!part_path(&models.dir, "large-v3").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn delete_is_refused_while_a_download_runs() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        pretend_installed(&models, "small-q8_0");
        let guard = models.begin("large-v3").unwrap();
        assert!(matches!(models.delete("small-q8_0"), Err(ModelError::Busy(_))));
        assert!(final_path(&models.dir, "small-q8_0").exists());
        drop(guard);
        models.delete("small-q8_0").unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_default_must_be_an_installed_transcription_model() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        assert!(matches!(models.set_default(Usage::Files, "large-v3"), Err(ModelError::NotInstalled(_))));
        pretend_installed(&models, SILERO_ID);
        assert!(matches!(models.set_default(Usage::Files, SILERO_ID), Err(ModelError::WrongKind(_))));
        pretend_installed(&models, "large-v3");
        models.set_default(Usage::Files, "large-v3").unwrap();
        assert_eq!(models.default_id(Usage::Files).unwrap(), "large-v3");
        assert_eq!(models.default_id(Usage::Live).unwrap(), builtin_default(Usage::Live), "live is separate");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_built_in_defaults_apply_until_the_user_chooses() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        assert_eq!(models.default_id(Usage::Files).unwrap(), "large-v3-turbo-q8_0");
        let live = models.default_id(Usage::Live).unwrap();
        assert!(live == "small-q8_0" || live == "large-v3-turbo-q5_0");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn measured_speed_is_stored_per_model_and_survives_a_reload() {
        let dir = temp_dir();
        let state = dir.join("models.json");
        let models = Models::new(dir.join("models"), state.clone(), Logger::default());
        models.record_rtf("small-q8_0", 0.42).unwrap();
        models.record_rtf("large-v3", 1.5).unwrap();
        models.record_rtf("small-q8_0", 0.40).unwrap();
        assert!(models.record_rtf("large-v3", f32::NAN).is_err());
        assert!(models.record_rtf("large-v3", 0.0).is_err());
        assert!(models.record_rtf("large-v3", -1.0).is_err());

        let again = Models::new(dir.join("models"), state, Logger::default());
        let view = again.list(&plenty).unwrap();
        let rtf = |id: &str| view.models.iter().find(|m| m.entry.id == id).unwrap().measured_rtf;
        assert_eq!(rtf("small-q8_0"), Some(0.40));
        assert_eq!(rtf("large-v3"), Some(1.5));
        assert_eq!(rtf("medium-q5_0"), None, "never an invented number");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unreadable_state_file_is_kept_aside_and_the_app_starts_with_no_choices() {
        let dir = temp_dir();
        let state = dir.join("models.json");
        fs::write(&state, b"{ not json").unwrap();
        let models = Models::new(dir.join("models"), state.clone(), Logger::default());
        let view = models.list(&plenty).unwrap();
        assert!(view.models.iter().all(|m| m.measured_rtf.is_none()));
        assert!(!state.exists());
        assert_eq!(fs::read(dir.join("models.json.unreadable")).unwrap(), b"{ not json");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_list_reports_installed_partial_missing_needs_and_defaults() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        pretend_installed(&models, "small-q8_0");
        fs::write(part_path(&models.dir, "large-v3"), vec![0u8; 1234]).unwrap();
        let view = models.list(&|_| Ok(7)).unwrap();
        let find = |id: &str| view.models.iter().find(|m| m.entry.id == id).unwrap();

        assert_eq!(view.models.len(), CATALOGUE.len());
        assert_eq!(view.free_bytes, Some(7));
        assert_eq!(view.default_files, "large-v3-turbo-q8_0");
        assert!(find("small-q8_0").installed && find("small-q8_0").partial_bytes == 0);
        assert!(!find("large-v3").installed);
        assert_eq!(find("large-v3").partial_bytes, 1234);
        assert_eq!(find("large-v3").missing_needs, [SILERO_ID]);
        assert!(find(SILERO_ID).missing_needs.is_empty());
        assert_eq!(find(DEFAULT_FILES_ID).default_for, [Usage::Files]);
        assert!(find(SILERO_ID).default_for.is_empty(), "the detector is never a default");
        assert!(!find("small-q8_0").downloading);
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["models"][0]["id"], "large-v3-turbo-q8_0");
        assert_eq!(json["models"][0]["size_bytes"], 874_188_075u64);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_list_marks_a_running_download_and_the_files_it_brings() {
        let dir = temp_dir();
        let models = Models::new(dir.join("models"), dir.join("models.json"), Logger::default());
        let guard = models.begin("large-v3").unwrap();
        let view = models.list(&plenty).unwrap();
        let on = |id: &str| view.models.iter().find(|m| m.entry.id == id).unwrap().downloading;
        assert!(on("large-v3") && on(SILERO_ID));
        assert!(!on("small-q8_0"));
        drop(guard);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Network smoke test against the real host: the real redirect chain, then a real download of
    /// the smallest catalogue file through the production policy. Run with
    /// `cargo test -p bruha-recorder --lib real_hugging_face -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the internet"]
    fn real_hugging_face_redirects_are_followed_and_the_file_verifies() {
        let silero = CATALOGUE.iter().find(|e| e.id == SILERO_ID).unwrap();
        let policy = HostPolicy::hugging_face();
        let client = client(&policy).unwrap();
        let url = Url::parse(silero.url).unwrap();
        let response = block_on(send(&client, &url, 0)).unwrap();
        let landed = response.url().clone();
        eprintln!("redirect chain: {} -> {} (status {})", url.host_str().unwrap(), landed.host_str().unwrap(), response.status());
        assert_ne!(landed.host_str(), url.host_str(), "the real host redirects to its CDN");
        policy.check(&landed).unwrap();
        drop(response);

        let dir = temp_dir();
        let models = Models::new(dir.clone(), dir.join("models.json"), Logger::default());
        block_on(models.install(SILERO_ID, &policy, &|p| fs4::available_space(p), &mut |p| {
            eprintln!("{:?} {}/{}", p.phase, p.done, p.total);
        }))
        .unwrap();
        let path = models.installed_path(SILERO_ID).unwrap();
        assert_eq!(sha256_hex(&fs::read(path).unwrap()), silero.sha256);
        fs::remove_dir_all(&dir).unwrap();
    }
}
