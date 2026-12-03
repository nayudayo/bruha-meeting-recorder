//! The commands the app window uses to browse this computer's recordings. The scan, the folder
//! check and the mix are in `recorder-core::library`; this file only reads what the app knows (the
//! recordings folder, the upload queue file) and keeps long work off the main thread.
//!
//! Every command that takes a folder from the window checks it with
//! [`recorder_core::library::resolve_folder`]: it must be a folder directly inside the recordings
//! folder, so a path from the window can never reach anywhere else.

use std::path::{Path, PathBuf};

use recorder_core::library::{self, LibraryEntry};
use recorder_core::upload::{UploadEvent, UploadQueue};
use tauri::State;

use crate::engine::Logger;
use crate::{SharedState, lock, open_folder};

/// Every recording in `root`, newest first, with its upload state from the queue file at
/// `queue_path`. Reads only. A queue file that cannot be read is an error, not an empty list.
pub fn list(root: &Path, queue_path: &Path) -> Result<Vec<LibraryEntry>, String> {
    let queue = UploadQueue::load(queue_path).map_err(|e| format!("The upload list could not be read: {e}"))?;
    Ok(library::scan(root, &queue))
}

/// The folder to open in Finder or Explorer: only a recording folder inside `root`.
pub fn reveal_path(root: &Path, folder: &Path) -> Result<PathBuf, String> {
    library::resolve_folder(root, folder).map_err(|e| e.to_string())
}

/// Makes the mixed file for an older recording (or finds the one it has) and returns its parts.
/// `live` is the folder the engine is recording into, which is refused.
pub fn mix(root: &Path, folder: &Path, live: Option<&Path>, log: &Logger) -> Result<Vec<PathBuf>, String> {
    library::ensure_mixed(root, folder, live, &mut |event| match event {
        UploadEvent::Mixing(id) => log.info(&format!("mixing the two tracks of recording {id}")),
        UploadEvent::MixFailed { recording, error } => {
            log.error(&format!("mix_failed recording={recording} reason={error}"));
        }
        UploadEvent::MixWorkFolderLeft { recording, path } => log.warn(&format!(
            "mix work folder of recording {recording} could not be removed: {}",
            path.display()
        )),
        UploadEvent::MicTrackDamaged { recording, issue } => log.warn(&format!(
            "mic_track_damaged recording={recording} the mix has silence for the rest of the mic: {issue}"
        )),
        UploadEvent::ServerIdNotSaved { recording, error } => {
            log.warn(&format!("server_id_not_saved recording={recording}: {error}"));
        }
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) async fn library_list(shared: State<'_, SharedState>) -> Result<Vec<LibraryEntry>, String> {
    let (root, queue_path) = {
        let guard = lock(&shared);
        (guard.recordings_dir.clone(), guard.queue_path.clone())
    };
    tauri::async_runtime::spawn_blocking(move || list(&root, &queue_path))
        .await
        .map_err(|e| format!("The library scan stopped: {e}"))?
}

#[tauri::command]
pub(crate) fn library_reveal(shared: State<'_, SharedState>, folder: PathBuf) -> Result<(), String> {
    let root = lock(&shared).recordings_dir.clone();
    let real = reveal_path(&root, &folder)?;
    open_folder(&real);
    Ok(())
}

/// Runs the mix on a blocking thread: a long recording takes a while, and neither the window nor
/// the tray waits for it. The app lock is not held.
#[tauri::command]
pub(crate) async fn ensure_mixed(shared: State<'_, SharedState>, folder: PathBuf) -> Result<Vec<PathBuf>, String> {
    let (root, log, live) = {
        let guard = lock(&shared);
        (guard.recordings_dir.clone(), guard.engine.log().clone(), guard.engine.recording_folder())
    };
    tauri::async_runtime::spawn_blocking(move || mix(&root, &folder, live.as_deref(), &log))
        .await
        .map_err(|e| format!("The mix stopped: {e}"))?
}

#[cfg(test)]
mod tests {
    use recorder_core::encoder::{EncoderOpts, PartRoller};
    use recorder_core::manifest::{
        self, ManifestStatus, RecordingManifest, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry,
    };
    use recorder_core::naming::{self, TrackKind};
    use uuid::Uuid;

    use super::*;

    struct Root(PathBuf);

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn root() -> Root {
        let dir = std::env::temp_dir().join(format!("rc-applib-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Root(dir)
    }

    const BASE: &str = "2026-12-01 14.30 Older";

    /// A finished recording with one second of real Opus on each track and no mix.
    fn recording(root: &Root) -> (PathBuf, PathBuf) {
        let dir = root.0.join("2026-12-01 14.30 Older");
        std::fs::create_dir_all(&dir).unwrap();
        let mut tracks = Vec::new();
        for kind in [TrackKind::Mic, TrackKind::Meeting] {
            let tone: Vec<f32> = (0..48_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
            let mut roller = PartRoller::new(&dir, BASE, kind, EncoderOpts::default());
            roller.write(&tone).unwrap();
            roller.finish().unwrap();
            tracks.push(TrackEntry { kind, part: 1, filename: naming::track_file(BASE, kind, 1), bytes: 1, duration_ms: 1000 });
        }
        let manifest = RecordingManifest {
            schema_version: SCHEMA_VERSION,
            client_recording_id: Uuid::new_v4(),
            title: "Older".into(),
            source: Source::Manual,
            meet_session: None,
            started_at: "2026-12-01T14:30:05+08:00".into(),
            ended_at: Some("2026-12-01T14:30:06+08:00".into()),
            duration_ms: 1000,
            pauses: vec![],
            tracks,
            mixed: vec![],
            mic_gaps: vec![],
            speaker_source: SpeakerSource::None,
            warnings: vec![],
            status: ManifestStatus::Complete,
        };
        let manifest_path = dir.join(naming::manifest_file(BASE));
        manifest::write_atomic(&manifest_path, &manifest).unwrap();
        (dir, manifest_path)
    }

    #[test]
    fn the_list_reads_the_upload_state_from_the_queue_file_and_changes_nothing() {
        let root = root();
        let (dir, manifest_path) = recording(&root);
        let queue_path = root.0.join("upload-queue.json");
        let mut queue = UploadQueue::new(queue_path.clone());
        queue.enqueue(manifest_path);
        queue.save().unwrap();
        let queue_bytes = std::fs::read(&queue_path).unwrap();

        let entries = list(&root.0, &queue_path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].upload, recorder_core::library::UploadState::Queued);
        assert_eq!(entries[0].mixed, None);
        assert_eq!(std::fs::read(&queue_path).unwrap(), queue_bytes);
        assert!(!dir.join(naming::mixed_file(BASE, 1)).exists(), "listing never mixes");
    }

    #[test]
    fn a_missing_queue_file_lists_everything_as_not_queued_and_a_damaged_one_is_an_error() {
        let root = root();
        recording(&root);
        let missing = root.0.join("none.json");
        assert_eq!(list(&root.0, &missing).unwrap()[0].upload, recorder_core::library::UploadState::NotQueued);

        let damaged = root.0.join("damaged.json");
        std::fs::write(&damaged, b"{ nope").unwrap();
        let err = list(&root.0, &damaged).unwrap_err();
        assert!(err.starts_with("The upload list could not be read"), "{err}");
    }

    #[test]
    fn reveal_only_opens_a_recording_folder_inside_the_library() {
        let root = root();
        let (dir, _) = recording(&root);
        assert_eq!(reveal_path(&root.0, &dir).unwrap(), std::fs::canonicalize(&dir).unwrap());
        let outside = self::root();
        for bad in [outside.0.clone(), root.0.clone(), dir.join(".."), PathBuf::from("/"), dir.join("nope")] {
            assert!(reveal_path(&root.0, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn mixing_an_older_recording_makes_the_mix_and_refuses_a_folder_outside_the_library() {
        let root = root();
        let (dir, _) = recording(&root);
        let parts = mix(&root.0, &dir, None, &Logger::default()).unwrap();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].exists());
        assert!(recorder_core::mix::complete_parts(&dir, BASE).is_some());

        let outside = self::root();
        let (elsewhere, _) = recording(&outside);
        assert!(mix(&root.0, &elsewhere, None, &Logger::default()).is_err());
        assert!(recorder_core::mix::complete_parts(&elsewhere, BASE).is_none(), "nothing written outside");
    }
}
