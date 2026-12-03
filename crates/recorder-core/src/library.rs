//! The local library: what is in the recordings folder on this computer.
//!
//! [`scan`] only reads. It never mixes, repairs, moves or writes anything, so listing a folder of
//! hundreds of recordings is cheap and safe. Making a mix for an older recording is a separate,
//! explicit step ([`ensure_mixed`]) that the app runs when the user plays or transcribes it.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset};
use serde::Serialize;

use crate::manifest::{ManifestStatus, RecordingManifest, Source};
use crate::mix;
use crate::naming::{self, MANIFEST_SUFFIX};
use crate::sidecar;
use crate::upload::{self, ItemState, UploadEvent, UploadQueue};

/// Whether a finished transcript sits beside the recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TranscriptState {
    None,
    /// At least one of `<base> - transcript.txt/.vtt/.json` exists.
    Saved,
}

/// Where the recording stands in the upload queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "detail")]
pub enum UploadState {
    /// Not in the queue: upload is off, or the recording is older than the queue.
    NotQueued,
    Queued,
    Uploading,
    Failed(String),
    Dropped(String),
    Done,
}

/// Where the newest transcript stands on its way to bruhaOS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "detail")]
pub enum TranscriptUploadState {
    /// bruhaOS never gave this recording an id (uploaded by an older app, or not uploaded): a
    /// transcript stays on this computer. The window shows [`upload::MSG_TRANSCRIPT_LOCAL`].
    LocalOnly,
    /// The recording is on bruhaOS and no transcript has been queued.
    NotQueued,
    /// Waiting for the recording's own upload, which has failed and needs a retry. The window
    /// shows [`upload::MSG_TRANSCRIPT_WAITING`].
    WaitingForRecording,
    Queued,
    Uploading,
    Failed(String),
    Dropped(String),
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryEntry {
    pub folder: PathBuf,
    pub base: String,
    pub title: String,
    pub started_at: String,
    pub duration_ms: u64,
    pub source: Source,
    pub status: ManifestStatus,
    /// The parts of the mixed file, only when [`mix::complete_parts`] says the set is complete.
    pub mixed: Option<Vec<PathBuf>>,
    /// The mic and meeting track files that are on disk.
    pub tracks: Vec<PathBuf>,
    pub speakers: bool,
    pub transcript: TranscriptState,
    pub live_transcript: bool,
    pub upload: UploadState,
    pub transcript_upload: TranscriptUploadState,
}

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("{0} is not a recording folder in the library")]
    NotInLibrary(PathBuf),
    #[error("there is no recording in {0}")]
    NoRecording(PathBuf),
    #[error("this recording is still in progress")]
    StillRecording,
    #[error("the mixed file could not be made: {0}")]
    MixFailed(String),
    #[error(transparent)]
    Recorder(#[from] crate::Error),
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// A name that is a bare file name (no folders, no `..`).
fn is_plain_name(name: &str) -> bool {
    Path::new(name).file_name().is_some_and(|n| n == name)
}

fn is_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// The `<base> - recording.json` in `dir`, if there is one. With several the first by name wins,
/// so the answer does not depend on the order the OS lists them.
pub fn find_manifest(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(MANIFEST_SUFFIX)) && is_file(p)
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

/// `<base>` of a `<base> - recording.json` path.
pub fn base_of(manifest_path: &Path) -> String {
    let name = manifest_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.strip_suffix(MANIFEST_SUFFIX).unwrap_or(&name).to_string()
}

fn item_state(state: &ItemState) -> UploadState {
    match state {
        ItemState::Queued => UploadState::Queued,
        ItemState::Uploading => UploadState::Uploading,
        ItemState::Failed { last_error, .. } => UploadState::Failed(last_error.clone()),
        ItemState::Dropped { reason } => UploadState::Dropped(reason.clone()),
        ItemState::Done => UploadState::Done,
    }
}

/// The newest transcript upload of the recording. `None` for a recording with no id on bruhaOS.
fn transcript_upload_state(queue: &UploadQueue, manifest_path: &Path, dir: &Path, base: &str) -> TranscriptUploadState {
    if upload::read_server_id(dir, base).is_none() {
        return TranscriptUploadState::LocalOnly;
    }
    let newest = queue.items().iter().rev().find(|i| i.manifest_path == manifest_path && i.is_transcript());
    match newest.map(|i| item_state(&i.state)) {
        None => TranscriptUploadState::NotQueued,
        Some(UploadState::Queued) => {
            // A transcript goes up after its recording. While that has failed and waits for a
            // retry, say so instead of showing a transcript that seems to be about to go.
            let recording_failed = matches!(upload_state(queue, manifest_path), UploadState::Failed(_));
            if recording_failed { TranscriptUploadState::WaitingForRecording } else { TranscriptUploadState::Queued }
        }
        Some(UploadState::Uploading) => TranscriptUploadState::Uploading,
        Some(UploadState::Failed(why)) => TranscriptUploadState::Failed(why),
        Some(UploadState::Dropped(why)) => TranscriptUploadState::Dropped(why),
        Some(UploadState::Done | UploadState::NotQueued) => TranscriptUploadState::Done,
    }
}

fn upload_state(queue: &UploadQueue, manifest_path: &Path) -> UploadState {
    let recording = queue.items().iter().find(|i| i.manifest_path == manifest_path && !i.is_transcript());
    recording.map_or(UploadState::NotQueued, |i| item_state(&i.state))
}

fn entry_for(dir: &Path, queue: &UploadQueue) -> Option<LibraryEntry> {
    let manifest_path = find_manifest(dir)?;
    let manifest: RecordingManifest = serde_json::from_slice(&fs::read(&manifest_path).ok()?).ok()?;
    let base = base_of(&manifest_path);
    let tracks = manifest
        .tracks
        .iter()
        .filter(|t| is_plain_name(&t.filename))
        .map(|t| dir.join(&t.filename))
        .filter(|p| is_file(p))
        .collect();
    let transcript = if ["txt", "vtt", "json"].iter().any(|ext| is_file(&dir.join(naming::transcript_file(&base, ext)))) {
        TranscriptState::Saved
    } else {
        TranscriptState::None
    };
    Some(LibraryEntry {
        folder: dir.to_path_buf(),
        title: manifest.title,
        started_at: manifest.started_at,
        duration_ms: manifest.duration_ms,
        source: manifest.source,
        status: manifest.status,
        mixed: mix::complete_parts(dir, &base),
        tracks,
        speakers: is_file(&dir.join(sidecar::jsonl_file(&base))),
        transcript,
        live_transcript: is_file(&dir.join(naming::live_transcript_file(&base))),
        upload: upload_state(queue, &manifest_path),
        transcript_upload: transcript_upload_state(queue, &manifest_path, dir, &base),
        base,
    })
}

/// Every recording folder under `root`, newest first. A folder with no readable
/// `recording.json` is left out, and so is a link (it would list a folder that
/// [`resolve_folder`] later refuses). `queue` is only read.
pub fn scan(root: &Path, queue: &UploadQueue) -> Vec<LibraryEntry> {
    let Ok(listing) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut entries: Vec<LibraryEntry> = listing
        .flatten()
        .map(|e| e.path())
        .filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
        .filter_map(|dir| entry_for(&dir, queue))
        .collect();
    let started = |e: &LibraryEntry| DateTime::<FixedOffset>::parse_from_rfc3339(&e.started_at).ok();
    entries.sort_by(|a, b| started(b).cmp(&started(a)).then_with(|| a.folder.cmp(&b.folder)));
    entries
}

/// `folder` as a path under `root`, only when it really is a folder directly inside `root`.
/// Anything else (a path that climbs out with `..`, a nested folder, a link that leads elsewhere,
/// a file) is refused, so no command that takes a folder from the window can reach outside the
/// recordings folder.
///
/// The check uses real (canonical) paths, but the answer is written under `root` as the caller
/// gave it: `root.join(<folder name>)`, the same form [`scan`] and the upload queue use. (On
/// Windows a canonical path starts with `\\?\`, which would never equal the queue's path.)
pub fn resolve_folder(root: &Path, folder: &Path) -> Result<PathBuf, LibraryError> {
    let root_real = fs::canonicalize(root).map_err(|source| LibraryError::Io { path: root.to_path_buf(), source })?;
    let refused = || LibraryError::NotInLibrary(folder.to_path_buf());
    let real = fs::canonicalize(folder).map_err(|_| refused())?;
    if !real.is_dir() || real.parent() != Some(root_real.as_path()) {
        return Err(refused());
    }
    let name = real.file_name().ok_or_else(refused)?;
    Ok(root.join(name))
}

/// The mixed file of a recording that has none yet, made now, and its parts. A recording that
/// already has a complete mix is not mixed again. Runs under the folder lock shared with the
/// upload worker, so it can run at the same time as an upload of the same recording.
///
/// `live` is the folder the app is recording into right now, if any. That folder is refused with
/// [`LibraryError::StillRecording`]; nothing else is judged live. A manifest left unfinished by a
/// crash (no end time, status `Recording`) in any other folder is an interrupted recording and is
/// mixed like the rest.
pub fn ensure_mixed(
    root: &Path,
    folder: &Path,
    live: Option<&Path>,
    emit: &mut dyn FnMut(UploadEvent),
) -> Result<Vec<PathBuf>, LibraryError> {
    let dir = resolve_folder(root, folder)?;
    let dir_real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
    if live.is_some_and(|live| fs::canonicalize(live).unwrap_or_else(|_| live.to_path_buf()) == dir_real) {
        return Err(LibraryError::StillRecording);
    }
    let manifest_path = find_manifest(&dir).ok_or_else(|| LibraryError::NoRecording(dir.clone()))?;
    let mut failure = None;
    upload::mix_recording(&manifest_path, &mut |event| {
        if let UploadEvent::MixFailed { error, .. } = &event {
            failure = Some(error.clone());
        }
        emit(event);
    })?;
    mix::complete_parts(&dir, &base_of(&manifest_path))
        .ok_or_else(|| LibraryError::MixFailed(failure.unwrap_or_else(|| "no mix was produced".into())))
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use uuid::Uuid;

    use super::*;
    use crate::encoder::{EncoderOpts, PartRoller};
    use crate::manifest::{self, SCHEMA_VERSION, SpeakerSource, TrackEntry};
    use crate::naming::TrackKind;

    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("rc-library-{}", Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            Root(dir)
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn manifest_for(base: &str, started_at: &str, status: ManifestStatus) -> RecordingManifest {
        let track = |kind, name: String| TrackEntry { kind, part: 1, filename: name, bytes: 100, duration_ms: 1000 };
        RecordingManifest {
            schema_version: SCHEMA_VERSION,
            client_recording_id: Uuid::new_v4(),
            title: "Weekly sync".into(),
            source: Source::Manual,
            meet_session: None,
            started_at: started_at.into(),
            ended_at: (status != ManifestStatus::Recording).then(|| "2026-12-01T14:40:05+08:00".to_string()),
            duration_ms: 600_000,
            pauses: vec![],
            tracks: vec![
                track(TrackKind::Mic, naming::track_file(base, TrackKind::Mic, 1)),
                track(TrackKind::Meeting, naming::track_file(base, TrackKind::Meeting, 1)),
            ],
            mixed: vec![],
            mic_gaps: vec![],
            speaker_source: SpeakerSource::None,
            warnings: vec![],
            status,
        }
    }

    /// A folder with a manifest and two stand-in track files (bytes the mixer cannot decode).
    fn fake(root: &Root, folder: &str, started_at: &str, status: ManifestStatus) -> (PathBuf, String) {
        let dir = root.0.join(folder);
        fs::create_dir_all(&dir).unwrap();
        let base = format!("{folder} base");
        for kind in [TrackKind::Mic, TrackKind::Meeting] {
            fs::write(dir.join(naming::track_file(&base, kind, 1)), b"track").unwrap();
        }
        manifest::write_atomic(&dir.join(naming::manifest_file(&base)), &manifest_for(&base, started_at, status)).unwrap();
        (dir, base)
    }

    /// A folder whose tracks are one second of real Opus each, so a real mix works.
    fn real(root: &Root, folder: &str, status: ManifestStatus) -> (PathBuf, String) {
        let dir = root.0.join(folder);
        fs::create_dir_all(&dir).unwrap();
        let base = format!("{folder} base");
        for kind in [TrackKind::Mic, TrackKind::Meeting] {
            let tone: Vec<f32> = (0..48_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
            let mut roller = PartRoller::new(&dir, &base, kind, EncoderOpts::default());
            roller.write(&tone).unwrap();
            roller.finish().unwrap();
        }
        let m = manifest_for(&base, "2026-12-01T14:30:05+08:00", status);
        manifest::write_atomic(&dir.join(naming::manifest_file(&base)), &m).unwrap();
        (dir, base)
    }

    /// Marks a set of `n` bytes complete the way `mix_tracks` does.
    fn fake_mix(dir: &Path, base: &str) {
        let part = dir.join(naming::mixed_file(base, 1));
        fs::write(&part, b"mixed!").unwrap();
        fs::write(dir.join(naming::mixed_marker_file(base)), "6\t".to_string() + &naming::mixed_file(base, 1) + "\n").unwrap();
    }

    fn empty_queue() -> UploadQueue {
        UploadQueue::new(std::env::temp_dir().join(format!("rc-library-queue-{}.json", Uuid::new_v4())))
    }

    fn snapshot(root: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut seen = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in fs::read_dir(&dir).unwrap().flatten() {
                let meta = e.metadata().unwrap();
                if meta.is_dir() {
                    stack.push(e.path());
                }
                seen.push((e.path(), meta.len(), meta.modified().unwrap()));
            }
        }
        seen.sort();
        seen
    }

    #[test]
    fn a_complete_recording_lists_its_mix_tracks_speakers_and_transcript() {
        let root = Root::new();
        let (dir, base) = fake(&root, "complete", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        fake_mix(&dir, &base);
        fs::write(dir.join(sidecar::jsonl_file(&base)), b"{}\n").unwrap();
        fs::write(dir.join(naming::transcript_file(&base, "vtt")), b"WEBVTT\n").unwrap();
        fs::write(dir.join(naming::live_transcript_file(&base)), b"WEBVTT\n").unwrap();

        let entries = scan(&root.0, &empty_queue());
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!((e.title.as_str(), e.base.as_str()), ("Weekly sync", base.as_str()));
        assert_eq!(e.folder, dir);
        assert_eq!(e.duration_ms, 600_000);
        assert_eq!(e.status, ManifestStatus::Complete);
        assert_eq!(e.mixed, Some(vec![dir.join(naming::mixed_file(&base, 1))]));
        assert_eq!(e.tracks.len(), 2);
        assert!(e.speakers);
        assert_eq!(e.transcript, TranscriptState::Saved);
        assert!(e.live_transcript);
        assert_eq!(e.upload, UploadState::NotQueued);
    }

    #[test]
    fn an_interrupted_recording_is_listed_with_its_status() {
        let root = Root::new();
        fake(&root, "crashed", "2026-12-01T14:30:05+08:00", ManifestStatus::Interrupted);
        let entries = scan(&root.0, &empty_queue());
        assert_eq!(entries[0].status, ManifestStatus::Interrupted);
    }

    #[test]
    fn a_recording_with_no_mix_lists_none_and_is_not_mixed_by_the_scan() {
        let root = Root::new();
        let (dir, base) = fake(&root, "old", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let before = snapshot(&root.0);
        let entries = scan(&root.0, &empty_queue());
        assert_eq!(entries[0].mixed, None);
        assert_eq!(entries[0].transcript, TranscriptState::None);
        assert!(!entries[0].speakers && !entries[0].live_transcript);
        assert_eq!(snapshot(&root.0), before, "the scan wrote nothing");
        assert!(!dir.join(naming::mixed_file(&base, 1)).exists());
    }

    #[test]
    fn a_mix_with_no_marker_is_not_trusted() {
        let root = Root::new();
        let (dir, base) = fake(&root, "half", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        fake_mix(&dir, &base);
        fs::remove_file(dir.join(naming::mixed_marker_file(&base))).unwrap();
        assert!(dir.join(naming::mixed_file(&base, 1)).exists());
        assert_eq!(scan(&root.0, &empty_queue())[0].mixed, None);
    }

    #[test]
    fn a_mix_whose_part_changed_size_is_not_trusted() {
        let root = Root::new();
        let (dir, base) = fake(&root, "torn", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        fake_mix(&dir, &base);
        fs::write(dir.join(naming::mixed_file(&base, 1)), b"cut").unwrap();
        assert_eq!(scan(&root.0, &empty_queue())[0].mixed, None);
    }

    #[test]
    fn a_missing_track_file_is_left_out_of_the_tracks() {
        let root = Root::new();
        let (dir, base) = fake(&root, "lost", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        fs::remove_file(dir.join(naming::track_file(&base, TrackKind::Mic, 1))).unwrap();
        let tracks = scan(&root.0, &empty_queue())[0].tracks.clone();
        assert_eq!(tracks, vec![dir.join(naming::track_file(&base, TrackKind::Meeting, 1))]);
    }

    #[test]
    fn the_transcript_is_saved_when_any_of_its_three_files_exists() {
        for ext in ["txt", "vtt", "json"] {
            let root = Root::new();
            let (dir, base) = fake(&root, "t", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
            fs::write(dir.join(naming::transcript_file(&base, ext)), b"x").unwrap();
            assert_eq!(scan(&root.0, &empty_queue())[0].transcript, TranscriptState::Saved, "{ext}");
        }
    }

    #[test]
    fn the_upload_state_comes_from_the_queue_and_the_queue_is_not_changed() {
        let root = Root::new();
        let (dir, base) = fake(&root, "queued", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let manifest_path = dir.join(naming::manifest_file(&base));
        let queue_path = root.0.join("queue.json");
        let mut queue = UploadQueue::new(queue_path.clone());
        queue.enqueue(manifest_path);
        let id = queue.items()[0].id;
        let cases = [
            (ItemState::Queued, UploadState::Queued),
            (ItemState::Uploading, UploadState::Uploading),
            (
                ItemState::Failed { attempts: 2, last_error: "No connection".into(), next_at: None },
                UploadState::Failed("No connection".into()),
            ),
            (ItemState::Dropped { reason: "gone".into() }, UploadState::Dropped("gone".into())),
            (ItemState::Done, UploadState::Done),
        ];
        for (state, expected) in cases {
            queue.mark(id, state);
            assert_eq!(scan(&root.0, &queue)[0].upload, expected);
        }
        assert!(!queue_path.exists(), "scan never saved the queue");
    }

    #[test]
    fn the_transcript_upload_state_says_local_only_without_a_server_id_and_follows_the_queue_with_one() {
        let root = Root::new();
        let (dir, base) = fake(&root, "queued", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let manifest_path = dir.join(naming::manifest_file(&base));
        let mut queue = UploadQueue::new(root.0.join("queue.json"));
        queue.enqueue(manifest_path.clone());
        queue.mark(queue.items()[0].id, ItemState::Done);
        assert_eq!(scan(&root.0, &queue)[0].transcript_upload, TranscriptUploadState::LocalOnly);

        let server_id = Uuid::new_v4();
        upload::save_server_id(&dir, &base, server_id).unwrap();
        assert_eq!(scan(&root.0, &queue)[0].transcript_upload, TranscriptUploadState::NotQueued);

        let item = queue.enqueue_transcript(manifest_path, server_id, naming::transcript_file(&base, "vtt"));
        let cases = [
            (ItemState::Queued, TranscriptUploadState::Queued),
            (ItemState::Uploading, TranscriptUploadState::Uploading),
            (
                ItemState::Failed { attempts: 1, last_error: "No connection".into(), next_at: None },
                TranscriptUploadState::Failed("No connection".into()),
            ),
            (ItemState::Dropped { reason: "gone".into() }, TranscriptUploadState::Dropped("gone".into())),
            (ItemState::Done, TranscriptUploadState::Done),
        ];
        for (state, expected) in cases {
            queue.mark(item, state);
            let entry = &scan(&root.0, &queue)[0];
            assert_eq!(entry.transcript_upload, expected);
            assert_eq!(entry.upload, UploadState::Done, "the recording's own state is not the transcript's");
        }
    }

    #[test]
    fn a_transcript_behind_a_failed_recording_upload_says_it_is_waiting_for_the_recording() {
        let root = Root::new();
        let (dir, base) = fake(&root, "queued", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let manifest_path = dir.join(naming::manifest_file(&base));
        let mut queue = UploadQueue::new(root.0.join("queue.json"));
        queue.enqueue(manifest_path.clone());
        let recording = queue.items()[0].id;
        let server_id = Uuid::new_v4();
        upload::save_server_id(&dir, &base, server_id).unwrap();
        queue.enqueue_transcript(manifest_path, server_id, naming::transcript_file(&base, "vtt"));

        queue.mark(recording, ItemState::Failed { attempts: 8, last_error: "No connection".into(), next_at: None });
        assert_eq!(scan(&root.0, &queue)[0].transcript_upload, TranscriptUploadState::WaitingForRecording);
        queue.mark(recording, ItemState::Queued);
        assert_eq!(scan(&root.0, &queue)[0].transcript_upload, TranscriptUploadState::Queued);
        queue.mark(recording, ItemState::Done);
        assert_eq!(scan(&root.0, &queue)[0].transcript_upload, TranscriptUploadState::Queued);
    }

    #[test]
    fn the_recordings_upload_state_survives_its_item_being_forgotten_while_a_transcript_item_stays() {
        let root = Root::new();
        let (dir, base) = fake(&root, "queued", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let mut queue = UploadQueue::new(root.0.join("queue.json"));
        queue.enqueue_transcript(dir.join(naming::manifest_file(&base)), Uuid::new_v4(), "t.vtt".into());
        assert_eq!(scan(&root.0, &queue)[0].upload, UploadState::NotQueued);
    }

    #[test]
    fn entries_come_newest_first_and_folders_without_a_readable_manifest_are_skipped() {
        let root = Root::new();
        fake(&root, "a-old", "2026-11-30T09:00:00+08:00", ManifestStatus::Complete);
        fake(&root, "b-new", "2026-12-02T09:00:00+08:00", ManifestStatus::Complete);
        fake(&root, "c-mid", "2026-12-01T09:00:00+08:00", ManifestStatus::Complete);
        let broken = root.0.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("x - recording.json"), b"{ nope").unwrap();
        fs::create_dir_all(root.0.join("empty")).unwrap();
        fs::write(root.0.join("loose.txt"), b"x").unwrap();
        let folders: Vec<String> = scan(&root.0, &empty_queue())
            .iter()
            .map(|e| e.folder.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(folders, ["b-new", "c-mid", "a-old"]);
    }

    #[test]
    fn scanning_a_missing_root_is_an_empty_library() {
        let missing = std::env::temp_dir().join(format!("rc-library-none-{}", Uuid::new_v4()));
        assert!(scan(&missing, &empty_queue()).is_empty());
    }

    #[test]
    fn a_folder_directly_inside_the_root_resolves_and_everything_else_is_refused() {
        let root = Root::new();
        let (dir, _) = fake(&root, "mine", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let nested = dir.join("inner");
        fs::create_dir_all(&nested).unwrap();
        let outside = Root::new();
        let file = root.0.join("loose.txt");
        fs::write(&file, b"x").unwrap();

        assert_eq!(resolve_folder(&root.0, &dir).unwrap(), root.0.join("mine"));
        let escape = dir.join("..").join("..");
        let refused = [&nested, &outside.0, &root.0, &file, &escape, &root.0.join("missing")];
        for path in refused {
            assert!(matches!(resolve_folder(&root.0, path), Err(LibraryError::NotInLibrary(_))), "{path:?}");
        }
        assert!(matches!(resolve_folder(&root.0, &dir.join("..").join("mine")), Ok(_)), "a dotted path to a real child is fine");
    }

    #[cfg(unix)]
    #[test]
    fn the_resolved_folder_keeps_the_root_the_caller_gave_even_when_that_root_is_a_link() {
        let real_root = Root::new();
        let (dir, _) = fake(&real_root, "mine", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let holder = Root::new();
        let via_link = holder.0.join("recordings");
        std::os::unix::fs::symlink(&real_root.0, &via_link).unwrap();

        // The caller's root is the link, and the folder is named through the real path.
        let resolved = resolve_folder(&via_link, &dir).unwrap();
        assert_eq!(resolved, via_link.join("mine"));
        assert!(resolved.starts_with(&via_link) && !resolved.starts_with(&real_root.0));
        // It is the same path form the scan and the queue use.
        assert_eq!(scan(&via_link, &empty_queue())[0].folder, resolved);
        // A folder reached through the link resolves to the same answer.
        assert_eq!(resolve_folder(&via_link, &via_link.join("mine")).unwrap(), resolved);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_the_root_that_leads_outside_is_refused() {
        let root = Root::new();
        let outside = Root::new();
        let link = root.0.join("sneaky");
        std::os::unix::fs::symlink(&outside.0, &link).unwrap();
        assert!(matches!(resolve_folder(&root.0, &link), Err(LibraryError::NotInLibrary(_))));
    }

    #[test]
    fn ensure_mixed_makes_the_mix_once_and_the_next_call_reuses_it() {
        let root = Root::new();
        let (dir, base) = real(&root, "older", ManifestStatus::Complete);
        let mut events = Vec::new();
        let parts = ensure_mixed(&root.0, &dir, None, &mut |e| events.push(e)).unwrap();
        assert_eq!(parts, vec![dir.join(naming::mixed_file(&base, 1))]);
        assert!(events.iter().any(|e| matches!(e, UploadEvent::Mixing(_))));
        assert_eq!(scan(&root.0, &empty_queue())[0].mixed.as_ref().map(Vec::len), Some(1));

        let mut again = Vec::new();
        let same = ensure_mixed(&root.0, &dir, None, &mut |e| again.push(e)).unwrap();
        assert_eq!(same, parts);
        assert!(again.is_empty(), "no second mix: {again:?}");
    }

    #[test]
    fn ensure_mixed_on_undecodable_tracks_says_why() {
        let root = Root::new();
        let (dir, _) = fake(&root, "broken", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        let mut failed = 0;
        let err = ensure_mixed(&root.0, &dir, None, &mut |e| {
            if matches!(e, UploadEvent::MixFailed { .. }) {
                failed += 1;
            }
        })
        .unwrap_err();
        assert!(matches!(&err, LibraryError::MixFailed(why) if !why.is_empty()), "{err}");
        assert_eq!(failed, 1);
    }

    /// What an older build left when the mic failed: status `Interrupted`, the failure texts.
    fn mark_failed_by_the_mic(dir: &Path, base: &str) {
        let path = dir.join(naming::manifest_file(base));
        let mut m: RecordingManifest = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        m.status = ManifestStatus::Interrupted;
        m.warnings = vec![
            "mic stopped after a second device error: device unplugged".into(),
            "mic track failed during the recording; it is silent from that point".into(),
        ];
        manifest::write_atomic(&path, &m).unwrap();
    }

    #[test]
    fn ensure_mixed_accepts_a_recording_an_old_build_marked_failed_by_the_mic() {
        let root = Root::new();
        let (dir, base) = real(&root, "mic-failed", ManifestStatus::Complete);
        mark_failed_by_the_mic(&dir, &base);

        let mut events = Vec::new();
        let parts = ensure_mixed(&root.0, &dir, None, &mut |e| events.push(e)).unwrap();
        assert_eq!(parts.len(), 1);
        assert!(!events.iter().any(|e| matches!(e, UploadEvent::MixFailed { .. })), "{events:?}");
        let entry = &scan(&root.0, &empty_queue())[0];
        assert_eq!(entry.status, ManifestStatus::Interrupted, "the Library shows it as interrupted");
        assert!(entry.mixed.is_some(), "and it has a mix to play, transcribe and upload");
    }

    #[test]
    fn ensure_mixed_makes_a_mix_when_the_failure_cut_the_mic_file_off() {
        let root = Root::new();
        let (dir, base) = real(&root, "mic-cut", ManifestStatus::Complete);
        mark_failed_by_the_mic(&dir, &base);
        let mic = dir.join(naming::track_file(&base, TrackKind::Mic, 1));
        let bytes = fs::read(&mic).unwrap();
        fs::write(&mic, &bytes[..bytes.len() / 2]).unwrap();

        let mut events = Vec::new();
        let parts = ensure_mixed(&root.0, &dir, None, &mut |e| events.push(e)).unwrap();
        assert_eq!(parts.len(), 1);
        assert!(events.iter().any(|e| matches!(e, UploadEvent::MicTrackDamaged { .. })), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, UploadEvent::MixFailed { .. })), "{events:?}");
    }

    #[test]
    fn ensure_mixed_refuses_the_folder_the_app_is_recording_into_and_one_outside_the_library() {
        let root = Root::new();
        let (live, base) = real(&root, "live", ManifestStatus::Recording);
        let live_path = Some(live.as_path());
        let mut events = Vec::new();
        assert!(matches!(
            ensure_mixed(&root.0, &live, live_path, &mut |e| events.push(e)),
            Err(LibraryError::StillRecording)
        ));
        assert!(events.is_empty());
        assert!(!live.join(naming::mixed_file(&base, 1)).exists());
        // The same folder reached by a dotted path is still the live one.
        let dotted = live.join("..").join("live");
        assert!(matches!(ensure_mixed(&root.0, &dotted, live_path, &mut |_| {}), Err(LibraryError::StillRecording)));

        let outside = Root::new();
        let (elsewhere, _) = real(&outside, "other", ManifestStatus::Complete);
        assert!(matches!(ensure_mixed(&root.0, &elsewhere, None, &mut |_| {}), Err(LibraryError::NotInLibrary(_))));
        assert!(!elsewhere.join(naming::mixed_marker_file("other base")).exists());
    }

    #[test]
    fn a_crashed_folder_with_no_end_time_is_mixed_when_it_is_not_the_live_one() {
        let root = Root::new();
        let (crashed, base) = real(&root, "crashed", ManifestStatus::Recording);
        let (other, _) = real(&root, "current", ManifestStatus::Recording);
        let parts = ensure_mixed(&root.0, &crashed, Some(&other), &mut |_| {}).unwrap();
        assert_eq!(parts.len(), 1);
        assert!(mix::complete_parts(&crashed, &base).is_some());
        assert!(mix::complete_parts(&other, "current base").is_none(), "the live folder was not touched");
    }

    #[test]
    fn ensure_mixed_on_a_folder_with_no_manifest_is_an_error() {
        let root = Root::new();
        let dir = root.0.join("bare");
        fs::create_dir_all(&dir).unwrap();
        assert!(matches!(ensure_mixed(&root.0, &dir, None, &mut |_| {}), Err(LibraryError::NoRecording(_))));
    }

    #[cfg(unix)]
    #[test]
    fn the_scan_skips_a_link_even_when_it_leads_to_a_real_recording_folder() {
        let root = Root::new();
        let outside = Root::new();
        fake(&outside, "elsewhere", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        fake(&root, "mine", "2026-12-01T14:30:05+08:00", ManifestStatus::Complete);
        std::os::unix::fs::symlink(outside.0.join("elsewhere"), root.0.join("sneaky")).unwrap();
        let folders: Vec<String> = scan(&root.0, &empty_queue())
            .iter()
            .map(|e| e.folder.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(folders, ["mine"]);
    }
}
