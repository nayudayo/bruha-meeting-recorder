//! Crash recovery. A recording whose manifest still says `Recording` was cut short (the app was
//! killed or the machine lost power). The Ogg writer closes a page about every second, so every
//! part decodes up to its last complete page; this module cuts each part there, adds the missing
//! end-of-stream page, works out the real duration from the granule positions, and marks the
//! manifest `Interrupted` so the uploader can take it.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, SecondsFormat};
use recorder_core::manifest::{self, ManifestStatus, RecordingManifest, SpeakerSource, TrackEntry};
use recorder_core::naming::{self, TrackKind};
use recorder_core::sidecar;

use crate::engine::Logger;

const SAMPLE_RATE: u64 = 48_000;
const OGG_HEADER_LEN: usize = 27;
const EOS_FLAG: u8 = 0x04;
const MAX_PARTS: u32 = 99;
const MANIFEST_SUFFIX: &str = " - recording.json";

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not an Opus-in-Ogg file")]
    NotOpus { path: PathBuf },
    #[error("manifest: {0}")]
    Manifest(#[from] recorder_core::Error),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> RecoveryError + '_ {
    move |source| RecoveryError::Io { path: path.to_path_buf(), source }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredRecording {
    pub dir: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest: RecordingManifest,
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut r = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            r = if r & 0x8000_0000 != 0 { (r << 1) ^ 0x04c1_1db7 } else { r << 1 };
            bit += 1;
        }
        table[i] = r;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// The Ogg page checksum: CRC-32, polynomial 0x04c11db7, no reflection, initial value 0.
fn ogg_crc(data: &[u8]) -> u32 {
    data.iter()
        .fold(0u32, |crc, b| (crc << 8) ^ CRC_TABLE[(((crc >> 24) as u8) ^ b) as usize])
}

#[derive(Debug, Clone, Copy)]
struct Page {
    start: usize,
    end: usize,
    header_type: u8,
    granule: u64,
    serial: u32,
    sequence: u32,
}

/// The complete, checksum-valid pages from the start of `bytes`. Parsing stops at the first page
/// that is cut short or damaged, which is exactly where a crash leaves the file.
fn parse_pages(bytes: &[u8]) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut pos = 0usize;
    while pos + OGG_HEADER_LEN <= bytes.len() {
        if &bytes[pos..pos + 4] != b"OggS" || bytes[pos + 4] != 0 {
            break;
        }
        let segments = bytes[pos + 26] as usize;
        let header_end = pos + OGG_HEADER_LEN + segments;
        if header_end > bytes.len() {
            break;
        }
        let payload: usize = bytes[pos + OGG_HEADER_LEN..header_end].iter().map(|&b| b as usize).sum();
        let end = header_end + payload;
        if end > bytes.len() {
            break;
        }
        let mut page = bytes[pos..end].to_vec();
        let stored = u32::from_le_bytes([page[22], page[23], page[24], page[25]]);
        page[22..26].fill(0);
        if ogg_crc(&page) != stored {
            break;
        }
        pages.push(Page {
            start: pos,
            end,
            header_type: bytes[pos + 5],
            granule: u64::from_le_bytes(bytes[pos + 6..pos + 14].try_into().expect("8 bytes")),
            serial: u32::from_le_bytes(bytes[pos + 14..pos + 18].try_into().expect("4 bytes")),
            sequence: u32::from_le_bytes(bytes[pos + 18..pos + 22].try_into().expect("4 bytes")),
        });
        pos = end;
    }
    pages
}

struct OggInfo {
    /// Length of the valid part of the file.
    valid_len: usize,
    file_len: usize,
    pre_skip: u64,
    last_granule: u64,
    last: Page,
}

fn analyze(path: &Path) -> Result<OggInfo, RecoveryError> {
    let bytes = fs::read(path).map_err(io(path))?;
    let pages = parse_pages(&bytes);
    let not_opus = || RecoveryError::NotOpus { path: path.to_path_buf() };
    let first = pages.first().ok_or_else(not_opus)?;
    let payload_start = first.start + OGG_HEADER_LEN + bytes[first.start + 26] as usize;
    let head = &bytes[payload_start..first.end];
    if head.len() < 12 || &head[..8] != b"OpusHead" {
        return Err(not_opus());
    }
    let pre_skip = u64::from(u16::from_le_bytes([head[10], head[11]]));
    let last = *pages.last().ok_or_else(not_opus)?;
    let last_granule = pages
        .iter()
        .rev()
        .map(|p| p.granule)
        .find(|g| *g != u64::MAX)
        .unwrap_or(pre_skip);
    Ok(OggInfo { valid_len: last.end, file_len: bytes.len(), pre_skip, last_granule, last })
}

/// Recorded milliseconds in each file: `(last granule position - pre-skip) / 48000`, read from the
/// last complete page, summed over the parts of one track.
pub fn duration_from_ogg(paths: &[PathBuf]) -> Result<u64, RecoveryError> {
    let mut total = 0;
    for path in paths {
        let info = analyze(path)?;
        total += info.last_granule.saturating_sub(info.pre_skip) * 1000 / SAMPLE_RATE;
    }
    Ok(total)
}

fn eos_page(last: &Page, granule: u64) -> Vec<u8> {
    let mut page = Vec::with_capacity(OGG_HEADER_LEN);
    page.extend_from_slice(b"OggS");
    page.push(0);
    page.push(EOS_FLAG);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&last.serial.to_le_bytes());
    page.extend_from_slice(&(last.sequence + 1).to_le_bytes());
    page.extend_from_slice(&[0; 4]);
    page.push(0);
    let crc = ogg_crc(&page).to_le_bytes();
    page[22..26].copy_from_slice(&crc);
    page
}

/// Cuts a part back to its last complete page and makes sure it ends with an end-of-stream page.
fn repair_part(path: &Path) -> Result<(), RecoveryError> {
    let info = analyze(path)?;
    let file = OpenOptions::new().write(true).open(path).map_err(io(path))?;
    if info.valid_len < info.file_len {
        file.set_len(info.valid_len as u64).map_err(io(path))?;
    }
    drop(file);
    if info.last.header_type & EOS_FLAG == 0 {
        let mut file = OpenOptions::new().append(true).open(path).map_err(io(path))?;
        file.write_all(&eos_page(&info.last, info.last_granule)).map_err(io(path))?;
        file.sync_all().map_err(io(path))?;
    }
    Ok(())
}

fn part_paths(dir: &Path, base: &str, kind: TrackKind) -> Vec<PathBuf> {
    (1..=MAX_PARTS)
        .map(|part| dir.join(naming::track_file(base, kind, part)))
        .take_while(|p| p.exists())
        .collect()
}

fn track_entries(kind: TrackKind, parts: &[PathBuf]) -> Result<Vec<TrackEntry>, RecoveryError> {
    parts
        .iter()
        .enumerate()
        .map(|(i, path)| {
            Ok(TrackEntry {
                kind,
                part: i as u32 + 1,
                filename: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                bytes: fs::metadata(path).map_err(io(path))?.len(),
                duration_ms: duration_from_ogg(std::slice::from_ref(path))?,
            })
        })
        .collect()
}

fn recover(dir: &Path, manifest_path: &Path, mut manifest: RecordingManifest) -> Result<RecoveredRecording, RecoveryError> {
    let file_name = manifest_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let base = file_name.strip_suffix(MANIFEST_SUFFIX).unwrap_or(&file_name).to_string();

    let mut tracks = Vec::new();
    let mut sums = Vec::new();
    for kind in [TrackKind::Mic, TrackKind::Meeting] {
        let parts = part_paths(dir, &base, kind);
        let repaired = parts
            .iter()
            .try_for_each(|part| repair_part(part))
            .and_then(|()| track_entries(kind, &parts));
        match repaired {
            Ok(entries) => {
                sums.push(entries.iter().map(|e| e.duration_ms).sum::<u64>());
                tracks.extend(entries);
            }
            // A part that is not audio at all (a crash before the first page) costs that track
            // only; the other track is still recovered. Write errors stay loud.
            Err(RecoveryError::NotOpus { path }) => {
                sums.push(0);
                manifest.warnings.push(format!(
                    "{} track could not be recovered: {} is damaged",
                    if kind == TrackKind::Mic { "mic" } else { "meeting" },
                    path.display()
                ));
            }
            Err(e) => return Err(e),
        }
    }
    // The mic track sets the duration; the meeting track stands in when the mic track failed.
    let duration_ms = if sums[0] > 0 { sums[0] } else { sums[1] };
    let paused_ms: u64 = manifest.pauses.iter().map(|p| p.end_ms.saturating_sub(p.start_ms)).sum();

    manifest.ended_at = match DateTime::parse_from_rfc3339(&manifest.started_at) {
        Ok(start) => Some(
            (start + Duration::milliseconds((duration_ms + paused_ms) as i64))
                .to_rfc3339_opts(SecondsFormat::Secs, false),
        ),
        Err(_) => {
            manifest.warnings.push("start time could not be read; end time unknown".into());
            None
        }
    };
    manifest.duration_ms = duration_ms;
    manifest.tracks = tracks;
    manifest.mixed.clear();
    if dir.join(sidecar::jsonl_file(&base)).exists() {
        manifest.speaker_source = SpeakerSource::Captions;
    }
    manifest.warnings.push("recovered after a crash".into());
    manifest.status = ManifestStatus::Interrupted;
    manifest::write_atomic(manifest_path, &manifest)?;
    Ok(RecoveredRecording { dir: dir.to_path_buf(), manifest_path: manifest_path.to_path_buf(), manifest })
}

/// Repairs every recording under `root` whose manifest says `Recording` and returns them, ready to
/// be queued for upload. A recording that cannot be repaired is reported in the app log and
/// skipped, so one damaged folder never hides the rest.
pub fn scan(root: &Path, log: &Logger) -> Vec<RecoveredRecording> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        let manifest_path = files
            .flatten()
            .map(|f| f.path())
            .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(MANIFEST_SUFFIX)));
        let Some(manifest_path) = manifest_path else {
            continue;
        };
        let manifest: RecordingManifest = match fs::read(&manifest_path)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        {
            Ok(m) => m,
            Err(e) => {
                log.error(&format!("recovery: {} is not readable: {e}", manifest_path.display()));
                continue;
            }
        };
        if manifest.status != ManifestStatus::Recording {
            continue;
        }
        match recover(&dir, &manifest_path, manifest) {
            // A recording with no readable audio is marked Interrupted (so it is not scanned
            // again) but never queued: there is nothing to upload.
            Ok(done) if done.manifest.tracks.is_empty() => log.warn(&format!(
                "recovery: {} has no readable audio and was not queued",
                dir.display()
            )),
            Ok(done) => found.push(done),
            Err(e) => log.error(&format!("recovery: {} could not be recovered: {e}", dir.display())),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use recorder_core::encoder::{EncoderOpts, PartRoller};
    use recorder_core::manifest::{Pause, SCHEMA_VERSION, Source};
    use uuid::Uuid;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-recovery-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tone(samples: usize) -> Vec<f32> {
        (0..samples).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect()
    }

    /// Writes `secs` of audio and drops the writer without `finish`, as a crash would, then glues
    /// a half-written page header onto the end.
    fn crashed_track(dir: &Path, base: &str, kind: TrackKind, secs_x100: usize) -> PathBuf {
        let mut roller = PartRoller::new(dir, base, kind, EncoderOpts::default());
        roller.write(&tone(secs_x100 * 480)).unwrap();
        drop(roller);
        let path = dir.join(naming::track_file(base, kind, 1));
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"OggS\0\x00\x00\x00\x00").unwrap();
        path
    }

    fn recording_manifest(started: &str, pauses: Vec<Pause>) -> RecordingManifest {
        RecordingManifest {
            schema_version: SCHEMA_VERSION,
            client_recording_id: Uuid::new_v4(),
            title: "Weekly sync".into(),
            source: Source::Manual,
            meet_session: None,
            started_at: started.into(),
            ended_at: None,
            duration_ms: 0,
            pauses,
            tracks: vec![],
            mixed: vec![],
            mic_gaps: vec![],
            speaker_source: SpeakerSource::None,
            warnings: vec![],
            status: ManifestStatus::Recording,
        }
    }

    #[test]
    fn the_crc_matches_the_one_the_encoder_wrote() {
        let dir = temp_dir();
        let path = {
            let mut roller = PartRoller::new(&dir, "x", TrackKind::Mic, EncoderOpts::default());
            roller.write(&tone(48_000)).unwrap();
            roller.finish().unwrap().remove(0).path
        };
        let bytes = fs::read(&path).unwrap();
        let pages = parse_pages(&bytes);
        assert!(pages.len() >= 3, "{}", pages.len());
        assert_eq!(pages.last().unwrap().end, bytes.len());
        assert!(pages.last().unwrap().header_type & EOS_FLAG != 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn duration_comes_from_the_last_complete_page_and_ignores_a_cut_page() {
        let dir = temp_dir();
        let path = crashed_track(&dir, "x", TrackKind::Mic, 404);
        let ms = duration_from_ogg(std::slice::from_ref(&path)).unwrap();
        assert!((3900..=4100).contains(&ms), "{ms}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn duration_sums_over_the_parts_of_a_track() {
        let dir = temp_dir();
        let opts = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let mut roller = PartRoller::new(&dir, "x", TrackKind::Mic, opts);
        roller.write(&tone(48_000 * 3)).unwrap();
        let parts: Vec<_> = roller.finish().unwrap().into_iter().map(|f| f.path).collect();
        assert!(parts.len() >= 2);
        let ms = duration_from_ogg(&parts).unwrap();
        assert!((2950..=3050).contains(&ms), "{ms}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_non_ogg_file_is_refused() {
        let dir = temp_dir();
        let path = dir.join("junk.ogg");
        fs::write(&path, b"this is not audio").unwrap();
        assert!(matches!(duration_from_ogg(&[path]), Err(RecoveryError::NotOpus { .. })));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scan_recovers_a_crashed_recording_with_a_pause_in_its_manifest() {
        let root = temp_dir();
        let base = "2026-12-01 14.30 Weekly sync";
        let dir = root.join(base);
        fs::create_dir_all(&dir).unwrap();
        let mic = crashed_track(&dir, base, TrackKind::Mic, 404);
        crashed_track(&dir, base, TrackKind::Meeting, 404);
        let manifest = recording_manifest(
            "2026-12-01T14:30:00+08:00",
            vec![Pause { start_ms: 1000, end_ms: 3000 }],
        );
        let manifest_path = dir.join(naming::manifest_file(base));
        manifest::write_atomic(&manifest_path, &manifest).unwrap();

        let recovered = scan(&root, &Logger::default());
        assert_eq!(recovered.len(), 1);
        let m = &recovered[0].manifest;
        assert_eq!(m.status, ManifestStatus::Interrupted);
        assert!((3900..=4100).contains(&m.duration_ms), "{}", m.duration_ms);
        let start = DateTime::parse_from_rfc3339(&m.started_at).unwrap();
        let end = DateTime::parse_from_rfc3339(m.ended_at.as_deref().unwrap()).unwrap();
        let span = (end - start).num_milliseconds();
        assert!((5900..=6100).contains(&span), "{span}");
        assert_eq!(m.tracks.len(), 2);
        assert!(m.warnings.contains(&"recovered after a crash".to_string()));
        assert_eq!(recovered[0].manifest_path, manifest_path);

        // The part now ends with an end-of-stream page and nothing after it.
        let bytes = fs::read(&mic).unwrap();
        let pages = parse_pages(&bytes);
        assert_eq!(pages.last().unwrap().end, bytes.len());
        assert!(pages.last().unwrap().header_type & EOS_FLAG != 0);

        // The manifest on disk says the same, so a second scan finds nothing left to do.
        let on_disk: RecordingManifest = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(on_disk.status, ManifestStatus::Interrupted);
        assert!(scan(&root, &Logger::default()).is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_recording_with_no_audio_is_marked_but_never_queued() {
        let root = temp_dir();
        let base = "2026-12-01 14.30 Empty";
        let dir = root.join(base);
        fs::create_dir_all(&dir).unwrap();
        let manifest_path = dir.join(naming::manifest_file(base));
        manifest::write_atomic(&manifest_path, &recording_manifest("2026-12-01T14:30:00+08:00", vec![])).unwrap();

        assert!(scan(&root, &Logger::default()).is_empty());
        let on_disk: RecordingManifest = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(on_disk.status, ManifestStatus::Interrupted);
        assert!(scan(&root, &Logger::default()).is_empty(), "and it is not scanned again");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_damaged_mic_part_costs_only_that_track() {
        let root = temp_dir();
        let base = "2026-12-01 14.30 Weekly sync";
        let dir = root.join(base);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(naming::track_file(base, TrackKind::Mic, 1)), b"junk").unwrap();
        crashed_track(&dir, base, TrackKind::Meeting, 404);
        let manifest_path = dir.join(naming::manifest_file(base));
        manifest::write_atomic(&manifest_path, &recording_manifest("2026-12-01T14:30:00+08:00", vec![])).unwrap();

        let recovered = scan(&root, &Logger::default());
        assert_eq!(recovered.len(), 1, "the good meeting track is still recovered");
        let m = &recovered[0].manifest;
        assert_eq!(m.status, ManifestStatus::Interrupted);
        assert_eq!(m.tracks.len(), 1);
        assert_eq!(m.tracks[0].kind, TrackKind::Meeting);
        assert!((3900..=4100).contains(&m.duration_ms), "the meeting track stands in: {}", m.duration_ms);
        assert!(m.warnings.iter().any(|w| w.contains("mic track could not be recovered")), "{:?}", m.warnings);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_repaired_part_decodes_cleanly_when_ffmpeg_is_available() {
        let dir = temp_dir();
        let path = crashed_track(&dir, "x", TrackKind::Mic, 404);
        repair_part(&path).unwrap();
        match std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-f", "null", "-"])
            .output()
        {
            Ok(out) => {
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
                assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
            }
            Err(_) => eprintln!("SKIPPED: ffmpeg not found"),
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scan_leaves_finished_recordings_and_missing_roots_alone() {
        let root = temp_dir();
        let base = "2026-12-01 14.30 Done";
        let dir = root.join(base);
        fs::create_dir_all(&dir).unwrap();
        let mut manifest = recording_manifest("2026-12-01T14:30:00+08:00", vec![]);
        manifest.status = ManifestStatus::Complete;
        manifest::write_atomic(&dir.join(naming::manifest_file(base)), &manifest).unwrap();
        assert!(scan(&root, &Logger::default()).is_empty());
        assert!(scan(&root.join("missing"), &Logger::default()).is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_recovered_recording_is_mixed_when_it_uploads() {
        use recorder_core::mix::complete_parts;
        use recorder_core::upload::{
            RunOutcome, Timeouts, UploadEvent, UploadQueue, WorkerSettings, http_client, run_once_observed,
        };

        let root = temp_dir();
        let base = "2026-12-01 14.30 Weekly sync";
        let dir = root.join(base);
        fs::create_dir_all(&dir).unwrap();
        crashed_track(&dir, base, TrackKind::Mic, 200);
        crashed_track(&dir, base, TrackKind::Meeting, 200);
        let manifest_path = dir.join(naming::manifest_file(base));
        manifest::write_atomic(&manifest_path, &recording_manifest("2026-12-01T14:30:00+08:00", vec![])).unwrap();
        let recovered = scan(&root, &Logger::default());
        assert_eq!(recovered.len(), 1);
        assert!(recovered[0].manifest.mixed.is_empty(), "a recovered manifest names no mixed set yet");

        // An address nothing listens on: the worker mixes first and then fails to connect.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let settings =
            WorkerSettings { server_url: Some(format!("http://127.0.0.1:{port}")), key: Some("k".into()) };
        let mut queue = UploadQueue::new(root.join("queue.json"));
        queue.enqueue(recovered[0].manifest_path.clone());
        let mut events = Vec::new();
        let out = run_once_observed(
            &mut queue,
            &http_client(Timeouts::default()),
            &settings,
            std::time::SystemTime::now(),
            &mut |_| {},
            &mut |e| events.push(e),
        );

        assert!(matches!(out, RunOutcome::Failed(..)), "{out:?}");
        assert!(matches!(events.as_slice(), [UploadEvent::Mixing(_)]), "{events:?}");
        assert!(complete_parts(&dir, base).is_some(), "the recovered tracks were mixed");
        let on_disk: RecordingManifest = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(on_disk.mixed.len(), 1);
        assert_eq!(on_disk.status, ManifestStatus::Interrupted);
        fs::remove_dir_all(&root).unwrap();
    }
}
