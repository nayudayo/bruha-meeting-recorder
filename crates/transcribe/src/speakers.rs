//! Reads the D13 speaker-names sidecar (`<base> - speakers.jsonl`: names and times, never text) and
//! assigns a speaker to each transcript segment by time overlap.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::{Segment, TranscribeError};

/// Longest speaker-name prompt handed to the model. Whisper reads at most ~224 prompt tokens, and a
/// long prompt only invites the model to echo it.
const MAX_PROMPT_CHARS: usize = 200;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Line {
    SpeakerChanged { t_ms: u64, name: String },
    CaptionBlock { t_start_ms: u64, t_end_ms: u64, name: String },
}

/// One stretch of the recording a named person was talking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub start_ms: u64,
    pub end_ms: u64,
    pub name: String,
}

/// The speakers of one recording, in the order they first appear.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Speakers {
    turns: Vec<Turn>,
}

impl Speakers {
    pub fn from_turns(turns: Vec<Turn>) -> Self {
        Self { turns }
    }

    /// Reads the JSONL sidecar. Caption blocks give exact stretches; a log with only speaker
    /// changes (no captions were shown) gives each name the time until the next change. A final
    /// line cut short by a crash is ignored; a bad line anywhere else is an error.
    pub fn read(path: &Path) -> Result<Self, TranscribeError> {
        let body = fs::read_to_string(path).map_err(|e| TranscribeError::Io { path: path.to_path_buf(), source: e })?;
        let lines: Vec<&str> = body.lines().filter(|l| !l.trim().is_empty()).collect();
        let mut blocks = Vec::new();
        let mut changes: Vec<(u64, String)> = Vec::new();
        for (i, raw) in lines.iter().enumerate() {
            match serde_json::from_str::<Line>(raw) {
                Ok(Line::CaptionBlock { t_start_ms, t_end_ms, name }) => {
                    blocks.push(Turn { start_ms: t_start_ms, end_ms: t_end_ms, name });
                }
                Ok(Line::SpeakerChanged { t_ms, name }) => changes.push((t_ms, name)),
                Err(_) if i + 1 == lines.len() => {}
                Err(e) => {
                    return Err(TranscribeError::Speakers(format!(
                        "{} line {}: {e}",
                        path.display(),
                        i + 1
                    )));
                }
            }
        }
        if !blocks.is_empty() {
            return Ok(Self { turns: blocks });
        }
        let turns = changes
            .iter()
            .enumerate()
            .map(|(i, (start, name))| Turn {
                start_ms: *start,
                end_ms: changes.get(i + 1).map_or(u64::MAX, |next| next.0),
                name: name.clone(),
            })
            .collect();
        Ok(Self { turns })
    }

    /// Distinct names, in order of first appearance. Blank names are dropped.
    pub fn names(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for turn in &self.turns {
            let name = turn.name.split_whitespace().collect::<Vec<_>>().join(" ");
            if !name.is_empty() && !seen.contains(&name) {
                seen.push(name);
            }
        }
        seen
    }

    /// A short prompt that nudges the model toward these spellings. `None` when nobody is named.
    pub fn prompt(&self) -> Option<String> {
        let names = self.names();
        if names.is_empty() {
            return None;
        }
        let joined = names.join(", ");
        Some(joined.chars().take(MAX_PROMPT_CHARS).collect())
    }

    /// Sets each segment's speaker to the name with the most overlap with it; the earliest-seen
    /// name wins a tie, and a segment nobody overlaps keeps `None`.
    pub fn assign(&self, segments: &mut [Segment]) {
        for segment in segments {
            segment.speaker = self.speaker_for(segment.start_ms, segment.end_ms);
        }
    }

    fn speaker_for(&self, start_ms: u64, end_ms: u64) -> Option<String> {
        let mut overlap: HashMap<String, u64> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for turn in &self.turns {
            let from = turn.start_ms.max(start_ms);
            let to = turn.end_ms.min(end_ms);
            if to <= from {
                continue;
            }
            let name = turn.name.split_whitespace().collect::<Vec<_>>().join(" ");
            if name.is_empty() {
                continue;
            }
            if !overlap.contains_key(&name) {
                order.push(name.clone());
            }
            *overlap.entry(name).or_default() += to - from;
        }
        let mut best: Option<(&String, u64)> = None;
        for name in &order {
            let total = overlap[name];
            if best.is_none_or(|(_, top)| total > top) {
                best = Some((name, total));
            }
        }
        best.map(|(name, _)| name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start_ms: u64, end_ms: u64) -> Segment {
        Segment { start_ms, end_ms, text: "x".into(), speaker: None }
    }

    fn turn(start_ms: u64, end_ms: u64, name: &str) -> Turn {
        Turn { start_ms, end_ms, name: name.into() }
    }

    fn write(lines: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tr-spk-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x - speakers.jsonl");
        fs::write(&path, lines.join("\n")).unwrap();
        path
    }

    #[test]
    fn the_name_with_the_most_overlap_wins() {
        let speakers = Speakers::from_turns(vec![turn(0, 4_000, "Ana"), turn(4_000, 10_000, "Ben")]);
        let mut segments = vec![seg(3_000, 8_000), seg(500, 1_500)];
        speakers.assign(&mut segments);
        assert_eq!(segments[0].speaker.as_deref(), Some("Ben"));
        assert_eq!(segments[1].speaker.as_deref(), Some("Ana"));
    }

    #[test]
    fn a_tie_goes_to_the_first_name_seen() {
        let speakers = Speakers::from_turns(vec![turn(0, 5_000, "Ana"), turn(5_000, 10_000, "Ben")]);
        let mut segments = vec![seg(2_500, 7_500)];
        speakers.assign(&mut segments);
        assert_eq!(segments[0].speaker.as_deref(), Some("Ana"));
    }

    #[test]
    fn a_segment_nobody_overlaps_has_no_speaker() {
        let speakers = Speakers::from_turns(vec![turn(0, 1_000, "Ana")]);
        let mut segments = vec![seg(1_000, 2_000), seg(5_000, 6_000)];
        speakers.assign(&mut segments);
        assert_eq!(segments[0].speaker, None, "touching is not overlapping");
        assert_eq!(segments[1].speaker, None);
    }

    #[test]
    fn overlap_of_one_name_across_turns_adds_up() {
        let speakers = Speakers::from_turns(vec![
            turn(0, 1_000, "Ana"),
            turn(1_000, 3_000, "Ben"),
            turn(3_000, 4_000, "Ana"),
            turn(4_000, 4_500, "Ben"),
        ]);
        let mut segments = vec![seg(0, 4_500)];
        speakers.assign(&mut segments);
        assert_eq!(segments[0].speaker.as_deref(), Some("Ben"), "2.5 s against 2 s");
        let mut segments = vec![seg(0, 3_600)];
        speakers.assign(&mut segments);
        assert_eq!(segments[0].speaker.as_deref(), Some("Ben"), "2 s against 1.6 s");
    }

    #[test]
    fn caption_blocks_are_read_and_text_free() {
        let path = write(&[
            r#"{"kind":"speaker_changed","t_ms":1000,"name":"Ana"}"#,
            r#"{"kind":"caption_block","t_start_ms":1000,"t_end_ms":4500,"name":"Ana"}"#,
            r#"{"kind":"caption_block","t_start_ms":5250,"t_end_ms":9250,"name":"Ben"}"#,
        ]);
        let speakers = Speakers::read(&path).unwrap();
        assert_eq!(speakers.names(), vec!["Ana", "Ben"]);
        let mut segments = vec![seg(1_200, 4_000), seg(6_000, 9_000)];
        speakers.assign(&mut segments);
        assert_eq!(segments[0].speaker.as_deref(), Some("Ana"));
        assert_eq!(segments[1].speaker.as_deref(), Some("Ben"));
    }

    #[test]
    fn a_log_with_only_changes_runs_each_name_until_the_next() {
        let path = write(&[
            r#"{"kind":"speaker_changed","t_ms":0,"name":"Ana"}"#,
            r#"{"kind":"speaker_changed","t_ms":5000,"name":"Ben"}"#,
        ]);
        let speakers = Speakers::read(&path).unwrap();
        let mut segments = vec![seg(1_000, 2_000), seg(6_000, 600_000)];
        speakers.assign(&mut segments);
        assert_eq!(segments[0].speaker.as_deref(), Some("Ana"));
        assert_eq!(segments[1].speaker.as_deref(), Some("Ben"));
    }

    #[test]
    fn a_cut_short_last_line_is_ignored_but_a_bad_middle_line_is_an_error() {
        let torn = write(&[
            r#"{"kind":"caption_block","t_start_ms":0,"t_end_ms":1000,"name":"Ana"}"#,
            r#"{"kind":"caption_block","t_start_ms":1000,"t_en"#,
        ]);
        assert_eq!(Speakers::read(&torn).unwrap().names(), vec!["Ana"]);

        let bad = write(&[
            r#"{"kind":"caption_block","t_start_ms":0,"t_end_ms":1000,"name":"Ana"}"#,
            "not json",
            r#"{"kind":"caption_block","t_start_ms":1000,"t_end_ms":2000,"name":"Ben"}"#,
        ]);
        let err = Speakers::read(&bad).unwrap_err();
        assert!(matches!(err, TranscribeError::Speakers(ref m) if m.contains("line 2")), "{err}");
    }

    #[test]
    fn a_missing_file_is_an_io_error() {
        let path = std::env::temp_dir().join(format!("tr-gone-{}", uuid::Uuid::new_v4()));
        assert!(matches!(Speakers::read(&path), Err(TranscribeError::Io { .. })));
    }

    #[test]
    fn the_prompt_lists_distinct_names_and_is_capped() {
        let speakers = Speakers::from_turns(vec![
            turn(0, 1, "Ana  Reyes"),
            turn(1, 2, "Ana Reyes"),
            turn(2, 3, "  "),
            turn(3, 4, "Ben"),
        ]);
        assert_eq!(speakers.prompt().as_deref(), Some("Ana Reyes, Ben"));
        assert_eq!(Speakers::default().prompt(), None);

        let long = Speakers::from_turns((0..80).map(|i| turn(i, i + 1, &format!("Person{i:03}"))).collect());
        assert_eq!(long.prompt().unwrap().chars().count(), MAX_PROMPT_CHARS);
    }
}
