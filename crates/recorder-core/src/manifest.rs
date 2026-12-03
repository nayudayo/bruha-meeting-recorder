use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::naming::TrackKind;
use crate::{Error, Result};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Meet,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManifestStatus {
    Recording,
    Complete,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeakerSource {
    Captions,
    None,
}

/// A paused stretch, as offsets from the recording start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackEntry {
    pub kind: TrackKind,
    pub part: u32,
    pub filename: String,
    pub bytes: u64,
    pub duration_ms: u64,
}

/// One part of the mixed file (mic and meeting in one track) that goes to bruhaOS in place of the
/// two separate tracks. Written by the upload step once the mix is complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixedEntry {
    pub part: u32,
    pub filename: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingManifest {
    pub schema_version: u32,
    pub client_recording_id: Uuid,
    pub title: String,
    pub source: Source,
    pub meet_session: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub duration_ms: u64,
    pub pauses: Vec<Pause>,
    pub tracks: Vec<TrackEntry>,
    /// The parts of the mixed file, empty until a mix finished. Absent from older manifests and
    /// from the JSON while empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mixed: Vec<MixedEntry>,
    pub speaker_source: SpeakerSource,
    pub warnings: Vec<String>,
    pub status: ManifestStatus,
}

/// Writes to `<path>.tmp`, syncs, then renames over `path`, so a reader (or a crash) never sees
/// a half-written manifest.
pub fn write_atomic(path: &Path, manifest: &RecordingManifest) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let json = serde_json::to_vec(manifest)?;
    let mut file = File::create(&tmp).map_err(|e| Error::io(&tmp, e))?;
    file.write_all(&json).map_err(|e| Error::io(&tmp, e))?;
    file.sync_all().map_err(|e| Error::io(&tmp, e))?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| Error::io(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RecordingManifest {
        RecordingManifest {
            schema_version: SCHEMA_VERSION,
            client_recording_id: Uuid::new_v4(),
            title: "Weekly sync".into(),
            source: Source::Manual,
            meet_session: None,
            started_at: "2026-12-01T14:30:05+08:00".into(),
            ended_at: None,
            duration_ms: 0,
            pauses: vec![Pause {
                start_ms: 1000,
                end_ms: 2000,
            }],
            tracks: vec![TrackEntry {
                kind: TrackKind::Mic,
                part: 1,
                filename: "x - mic.ogg".into(),
                bytes: 20_873,
                duration_ms: 5000,
            }],
            mixed: vec![],
            speaker_source: SpeakerSource::None,
            warnings: vec![],
            status: ManifestStatus::Recording,
        }
    }

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-manifest-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn serde_round_trip_keeps_every_field() {
        let m = sample();
        let back: RecordingManifest = serde_json::from_str(&serde_json::to_string(&m).unwrap())
            .unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn json_uses_the_documented_spellings() {
        let mut m = sample();
        m.status = ManifestStatus::Complete;
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains(r#""status":"Complete""#), "{json}");
        assert!(json.contains(r#""source":"manual""#), "{json}");
        assert!(json.contains(r#""speaker_source":"none""#), "{json}");
        assert!(json.contains(r#""kind":"mic""#), "{json}");
        assert!(json.contains(r#""schema_version":1"#), "{json}");
    }

    #[test]
    fn mixed_entries_are_written_only_when_present_and_old_manifests_still_read() {
        let mut m = sample();
        let plain = serde_json::to_string(&m).unwrap();
        assert!(!plain.contains("mixed"), "{plain}");
        let old: RecordingManifest = serde_json::from_str(&plain).unwrap();
        assert!(old.mixed.is_empty());

        m.mixed = vec![MixedEntry { part: 1, filename: "x - recording.ogg".into(), bytes: 9 }];
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains(r#""mixed":[{"part":1,"filename":"x - recording.ogg","bytes":9}]"#), "{json}");
        let back: RecordingManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn write_atomic_replaces_the_file_and_leaves_no_temp() {
        let dir = temp_dir();
        let path = dir.join("x - recording.json");
        let mut m = sample();
        write_atomic(&path, &m).unwrap();
        let first: RecordingManifest = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(first.status, ManifestStatus::Recording);

        m.status = ManifestStatus::Complete;
        write_atomic(&path, &m).unwrap();
        let second: RecordingManifest = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(second.status, ManifestStatus::Complete);

        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec!["x - recording.json".to_string()]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_atomic_reports_a_missing_directory() {
        let path = std::env::temp_dir()
            .join(format!("rc-missing-{}", Uuid::new_v4()))
            .join("m.json");
        assert!(matches!(
            write_atomic(&path, &sample()),
            Err(Error::Io { .. })
        ));
    }
}
