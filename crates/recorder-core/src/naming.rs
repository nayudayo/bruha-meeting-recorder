use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

pub const MAX_TITLE_CHARS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackKind {
    Mic,
    Meeting,
}

const FORBIDDEN: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// `title` must already be sanitized with [`sanitize_title`].
pub fn folder_name(start: DateTime<FixedOffset>, title: &str) -> String {
    format!("{} {}", start.format("%Y-%m-%d %H.%M"), title)
}

pub fn sanitize_title(raw: &str, fallback: &str) -> String {
    let stripped: String = raw
        .chars()
        .filter(|c| !c.is_control() && !FORBIDDEN.contains(c))
        .collect();
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = collapsed.chars().take(MAX_TITLE_CHARS).collect();
    let trimmed = cut.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn unique_dir(parent: &Path, name: &str) -> PathBuf {
    let first = parent.join(name);
    if !first.exists() {
        return first;
    }
    (2u32..)
        .map(|n| parent.join(format!("{name} ({n})")))
        .find(|candidate| !candidate.exists())
        .expect("counter space exhausted")
}

pub fn track_file(base: &str, kind: TrackKind, part: u32) -> String {
    let kind = match kind {
        TrackKind::Mic => "mic",
        TrackKind::Meeting => "meeting",
    };
    if part <= 1 {
        format!("{base} - {kind}.ogg")
    } else {
        format!("{base} - {kind} part {part}.ogg")
    }
}

pub fn mixed_file(base: &str, part: u32) -> String {
    if part <= 1 {
        format!("{base} - recording.ogg")
    } else {
        format!("{base} - recording part {part}.ogg")
    }
}

pub fn mixed_marker_file(base: &str) -> String {
    format!("{base} - recording.mixed-complete")
}

pub fn manifest_file(base: &str) -> String {
    format!("{base} - recording.json")
}

/// The ending every recording's manifest file name carries.
pub const MANIFEST_SUFFIX: &str = " - recording.json";

/// A finished transcript beside the recording: `ext` is `txt`, `vtt` or `json`.
pub fn transcript_file(base: &str, ext: &str) -> String {
    format!("{base} - transcript.{ext}")
}

/// Where the app keeps the id bruhaOS gave the recording, once its upload created it there. It is
/// a file of its own so `recording.json`, which goes to the server, never changes after upload.
pub fn server_id_file(base: &str) -> String {
    format!("{base} - bruhaos.json")
}

/// The draft written while a recording runs; it stays on this computer.
pub fn live_transcript_file(base: &str) -> String {
    format!("{base} - live transcript.vtt")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at_0830() -> DateTime<FixedOffset> {
        FixedOffset::east_opt(8 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 12, 1, 14, 30, 5)
            .unwrap()
    }

    #[test]
    fn folder_name_uses_start_offset_and_dotted_time() {
        assert_eq!(
            folder_name(at_0830(), "Weekly sync"),
            "2026-12-01 14.30 Weekly sync"
        );
    }

    #[test]
    fn plain_title_is_unchanged() {
        assert_eq!(sanitize_title("Weekly sync", "Meeting"), "Weekly sync");
    }

    #[test]
    fn forbidden_characters_are_stripped() {
        assert_eq!(
            sanitize_title("Weekly sync: Q4/plan", "Meeting"),
            "Weekly sync Q4plan"
        );
        assert_eq!(sanitize_title("a<b>c\"d\\e|f?g*h", "Meeting"), "abcdefgh");
    }

    #[test]
    fn control_characters_are_stripped_and_spaces_collapse() {
        assert_eq!(sanitize_title("a\tb\n\u{7}  c", "Meeting"), "ab c");
    }

    #[test]
    fn empty_or_all_stripped_title_uses_fallback() {
        assert_eq!(sanitize_title("", "Meeting"), "Meeting");
        assert_eq!(sanitize_title("  :/?  ", "Meeting"), "Meeting");
        assert_eq!(sanitize_title("...", "Meeting"), "Meeting");
    }

    #[test]
    fn long_title_is_cut_to_80_chars() {
        let long = "x".repeat(200);
        assert_eq!(sanitize_title(&long, "Meeting").chars().count(), 80);
        let multibyte = "é".repeat(200);
        assert_eq!(sanitize_title(&multibyte, "Meeting").chars().count(), 80);
    }

    #[test]
    fn trailing_dots_and_spaces_are_stripped() {
        assert_eq!(sanitize_title("Q4 plan...", "Meeting"), "Q4 plan");
        assert_eq!(sanitize_title("Q4 plan. . ", "Meeting"), "Q4 plan");
    }

    #[test]
    fn cut_at_80_does_not_leave_trailing_space() {
        let title = format!("{} tail", "x".repeat(79));
        let out = sanitize_title(&title, "Meeting");
        assert_eq!(out, "x".repeat(79));
    }

    #[test]
    fn unique_dir_appends_counter_on_collision() {
        let root = std::env::temp_dir().join(format!("rc-naming-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(unique_dir(&root, "A"), root.join("A"));
        std::fs::create_dir(root.join("A")).unwrap();
        assert_eq!(unique_dir(&root, "A"), root.join("A (2)"));
        std::fs::create_dir(root.join("A (2)")).unwrap();
        assert_eq!(unique_dir(&root, "A"), root.join("A (3)"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn track_file_names_follow_part_rule() {
        let base = "2026-12-01 14.30 Weekly sync";
        assert_eq!(
            track_file(base, TrackKind::Mic, 1),
            "2026-12-01 14.30 Weekly sync - mic.ogg"
        );
        assert_eq!(
            track_file(base, TrackKind::Meeting, 1),
            "2026-12-01 14.30 Weekly sync - meeting.ogg"
        );
        assert_eq!(
            track_file(base, TrackKind::Mic, 2),
            "2026-12-01 14.30 Weekly sync - mic part 2.ogg"
        );
    }

    #[test]
    fn mixed_file_names_follow_part_rule() {
        assert_eq!(mixed_file("A", 1), "A - recording.ogg");
        assert_eq!(mixed_file("A", 2), "A - recording part 2.ogg");
    }

    #[test]
    fn manifest_file_name() {
        assert_eq!(manifest_file("A"), "A - recording.json");
    }
}
