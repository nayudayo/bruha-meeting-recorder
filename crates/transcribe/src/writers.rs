//! Renders a [`Transcript`] as TXT, VTT and JSON and writes the three beside the recording.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use recorder_core::naming;

use crate::{Segment, Transcript, TranscribeError};

/// The three files `write_outputs` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outputs {
    pub txt: PathBuf,
    pub vtt: PathBuf,
    pub json: PathBuf,
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hms(ms: u64) -> String {
    format!("{:02}:{:02}:{:02}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60)
}

fn vtt_time(ms: u64) -> String {
    format!("{}.{:03}", hms(ms), ms % 1000)
}

/// Escapes what WebVTT cue text reserves; `>` also keeps a stray `-->` from reading as a timing line.
fn vtt_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Segments with text, whitespace collapsed. Empty segments (silence the model still timed) are dropped.
fn spoken(segments: &[Segment]) -> impl Iterator<Item = (&Segment, String)> {
    segments
        .iter()
        .map(|s| (s, collapse(&s.text)))
        .filter(|(_, text)| !text.is_empty())
}

/// One line per segment: `[hh:mm:ss] Speaker: text`, or `[hh:mm:ss] text` with no speaker.
pub fn render_txt(transcript: &Transcript) -> String {
    let mut out = String::new();
    for (segment, text) in spoken(&transcript.segments) {
        let speaker = segment
            .speaker
            .as_deref()
            .map(collapse)
            .filter(|name| !name.is_empty());
        match speaker {
            Some(name) => out.push_str(&format!("[{}] {name}: {text}\n", hms(segment.start_ms))),
            None => out.push_str(&format!("[{}] {text}\n", hms(segment.start_ms))),
        }
    }
    out
}

/// WebVTT with a `<v Name>` voice tag on cues that have a speaker.
pub fn render_vtt(transcript: &Transcript) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for (segment, text) in spoken(&transcript.segments) {
        let text = vtt_escape(&text);
        let speaker = segment
            .speaker
            .as_deref()
            .map(collapse)
            .filter(|name| !name.is_empty());
        out.push_str(&format!("{} --> {}\n", vtt_time(segment.start_ms), vtt_time(segment.end_ms)));
        match speaker {
            Some(name) => out.push_str(&format!("<v {}>{text}</v>\n\n", vtt_escape(&name))),
            None => out.push_str(&format!("{text}\n\n")),
        }
    }
    out
}

#[derive(Serialize)]
struct JsonSegment<'a> {
    start_ms: u64,
    end_ms: u64,
    text: &'a str,
    speaker: Option<&'a str>,
}

#[derive(Serialize)]
struct JsonTranscript<'a> {
    model_id: &'a str,
    language: &'a str,
    created_at: &'a str,
    rtf: f64,
    segments: Vec<JsonSegment<'a>>,
}

pub fn render_json(transcript: &Transcript) -> Result<String, TranscribeError> {
    let doc = JsonTranscript {
        model_id: &transcript.model_id,
        language: &transcript.language,
        created_at: &transcript.created_at,
        rtf: transcript.rtf,
        segments: transcript
            .segments
            .iter()
            .map(|s| JsonSegment {
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                text: &s.text,
                speaker: s.speaker.as_deref(),
            })
            .collect(),
    };
    Ok(serde_json::to_string_pretty(&doc)?)
}

/// Writes `<base> - transcript.txt/.vtt/.json` into `dir`. Each file is staged under a temporary
/// name first and the three are renamed into place only after every one was written, so a reader
/// never sees a half-written file and a failed write leaves the previous transcript untouched.
pub fn write_outputs(dir: &Path, base: &str, transcript: &Transcript) -> Result<Outputs, TranscribeError> {
    let files = [
        ("txt", render_txt(transcript)),
        ("vtt", render_vtt(transcript)),
        ("json", render_json(transcript)?),
    ];
    let io = |path: &Path, source| TranscribeError::Io { path: path.to_path_buf(), source };

    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (ext, body) in &files {
        let target = dir.join(naming::transcript_file(base, ext));
        let temp = dir.join(format!("{}.tmp", naming::transcript_file(base, ext)));
        if let Err(e) = fs::write(&temp, body) {
            for (leftover, _) in &staged {
                let _ = fs::remove_file(leftover);
            }
            let _ = fs::remove_file(&temp);
            return Err(io(&temp, e));
        }
        staged.push((temp, target));
    }
    for (temp, target) in &staged {
        fs::rename(temp, target).map_err(|e| io(target, e))?;
    }
    let path = |ext: &str| dir.join(naming::transcript_file(base, ext));
    Ok(Outputs { txt: path("txt"), vtt: path("vtt"), json: path("json") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(start_ms: u64, end_ms: u64, text: &str, speaker: Option<&str>) -> Segment {
        Segment { start_ms, end_ms, text: text.into(), speaker: speaker.map(Into::into) }
    }

    fn sample() -> Transcript {
        Transcript {
            segments: vec![
                segment(1_000, 4_500, " Magandang umaga po.", Some("Ana")),
                segment(5_250, 9_250, "Okay, let's start.\nSige.", None),
                segment(9_300, 9_400, "   ", Some("Ben")),
                segment(3_723_004, 3_725_000, "a < b && c --> d", Some("Ben <3>")),
            ],
            model_id: "small-q8_0".into(),
            language: "tl".into(),
            created_at: "2026-12-03T10:00:00+08:00".into(),
            rtf: 0.42,
        }
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tr-wr-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn txt_has_one_timed_line_per_spoken_segment() {
        let txt = render_txt(&sample());
        assert_eq!(
            txt,
            "[00:00:01] Ana: Magandang umaga po.\n\
             [00:00:05] Okay, let's start. Sige.\n\
             [01:02:03] Ben <3>: a < b && c --> d\n"
        );
    }

    #[test]
    fn vtt_is_valid_webvtt_with_escaped_voice_tags() {
        let vtt = render_vtt(&sample());
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert!(vtt.contains("00:00:01.000 --> 00:00:04.500\n<v Ana>Magandang umaga po.</v>\n\n"));
        assert!(vtt.contains("00:00:05.250 --> 00:00:09.250\nOkay, let's start. Sige.\n\n"));
        assert!(
            vtt.contains("01:02:03.004 --> 01:02:05.000\n<v Ben &lt;3&gt;>a &lt; b &amp;&amp; c --&gt; d</v>\n\n"),
            "{vtt}"
        );
        assert_eq!(vtt.matches(" --> ").count(), 3, "the blank segment is dropped and no text adds a timing line");
        for block in vtt.trim_end().split("\n\n").skip(1) {
            assert_eq!(block.lines().count(), 2, "a cue is its timing line plus one text line: {block:?}");
        }
    }

    #[test]
    fn json_carries_the_schema() {
        let value: serde_json::Value = serde_json::from_str(&render_json(&sample()).unwrap()).unwrap();
        assert_eq!(value["model_id"], "small-q8_0");
        assert_eq!(value["language"], "tl");
        assert_eq!(value["created_at"], "2026-12-03T10:00:00+08:00");
        assert_eq!(value["rtf"], 0.42);
        let segments = value["segments"].as_array().unwrap();
        assert_eq!(segments.len(), 4, "JSON keeps every segment as the model returned it");
        assert_eq!(segments[0]["start_ms"], 1_000);
        assert_eq!(segments[0]["end_ms"], 4_500);
        assert_eq!(segments[0]["text"], " Magandang umaga po.");
        assert_eq!(segments[0]["speaker"], "Ana");
        assert!(segments[1]["speaker"].is_null());
    }

    #[test]
    fn write_outputs_puts_three_files_beside_the_recording_and_leaves_no_temp() {
        let dir = temp_dir();
        let out = write_outputs(&dir, "2026-12-03 10.00 Sync", &sample()).unwrap();
        assert_eq!(out.txt, dir.join("2026-12-03 10.00 Sync - transcript.txt"));
        assert_eq!(out.vtt, dir.join("2026-12-03 10.00 Sync - transcript.vtt"));
        assert_eq!(out.json, dir.join("2026-12-03 10.00 Sync - transcript.json"));
        assert!(fs::read_to_string(&out.vtt).unwrap().starts_with("WEBVTT"));
        let mut names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), 3, "{names:?}");
        assert!(names.iter().all(|n| !n.ends_with(".tmp")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_rewrite_replaces_the_old_transcript() {
        let dir = temp_dir();
        write_outputs(&dir, "A", &sample()).unwrap();
        let mut again = sample();
        again.segments = vec![segment(0, 1_000, "bago", None)];
        write_outputs(&dir, "A", &again).unwrap();
        assert_eq!(fs::read_to_string(dir.join("A - transcript.txt")).unwrap(), "[00:00:00] bago\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_folder_is_an_io_error_and_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("tr-gone-{}", uuid::Uuid::new_v4()));
        assert!(matches!(write_outputs(&dir, "A", &sample()), Err(TranscribeError::Io { .. })));
    }

    #[test]
    fn an_empty_transcript_still_writes_valid_files() {
        let empty = Transcript { segments: Vec::new(), ..sample() };
        assert_eq!(render_txt(&empty), "");
        assert_eq!(render_vtt(&empty), "WEBVTT\n\n");
        let value: serde_json::Value = serde_json::from_str(&render_json(&empty).unwrap()).unwrap();
        assert_eq!(value["segments"].as_array().unwrap().len(), 0);
    }
}
