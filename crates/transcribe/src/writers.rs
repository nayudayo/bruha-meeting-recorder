//! Renders a [`Transcript`] as TXT, VTT and JSON and writes the three beside the recording.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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

/// Names for the temporary files of one run, so two runs in one folder never share a temp file.
fn run_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{}-{nanos}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// Writes `<base> - transcript.txt/.vtt/.json` into `dir`, all or nothing.
///
/// All three are staged under temporary names first. Each existing file is then moved aside to a
/// backup and its new file renamed into place. If any step fails, every file already replaced is
/// put back and every temporary and backup file of this run is deleted, so the folder holds the
/// previous transcript exactly as it was and the error names the step that failed. A file that
/// cannot be restored is named in the error too. A reader never sees a half-written file.
pub fn write_outputs(dir: &Path, base: &str, transcript: &Transcript) -> Result<Outputs, TranscribeError> {
    write_outputs_with(dir, base, transcript, &|from, to| fs::rename(from, to))
}

/// [`write_outputs`] with the rename step injectable, so a test can make a rename fail.
fn write_outputs_with(
    dir: &Path,
    base: &str,
    transcript: &Transcript,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<Outputs, TranscribeError> {
    let files = [
        ("txt", render_txt(transcript)),
        ("vtt", render_vtt(transcript)),
        ("json", render_json(transcript)?),
    ];
    let id = run_id();
    let io = |path: &Path, source| TranscribeError::Io { path: path.to_path_buf(), source };
    let sibling = |target: &Path, suffix: &str| {
        let mut name = target.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{id}.{suffix}"));
        target.with_file_name(name)
    };

    let mut staged: Vec<Staged> = Vec::new();
    for (ext, body) in &files {
        let target = dir.join(naming::transcript_file(base, ext));
        let temp = sibling(&target, "tmp");
        let backup = sibling(&target, "bak");
        if let Err(e) = fs::write(&temp, body) {
            let _ = fs::remove_file(&temp);
            discard(&staged);
            return Err(io(&temp, e));
        }
        staged.push(Staged { temp, target, backup, had_old: false, installed: false });
    }

    for i in 0..staged.len() {
        let step = install(&mut staged[i], rename);
        if let Err(failure) = step {
            let unrestored = roll_back(&staged);
            discard(&staged);
            return Err(match unrestored.first() {
                None => failure,
                Some(stuck) => TranscribeError::Io {
                    path: stuck.clone(),
                    source: std::io::Error::other(format!(
                        "writing the transcript failed ({failure}) and the previous file could not be put back; \
                         it is saved as {}",
                        sibling(stuck, "bak").display()
                    )),
                },
            });
        }
    }
    // The new transcript is in place; a backup that will not delete is only clutter.
    for s in &staged {
        if s.had_old {
            let _ = fs::remove_file(&s.backup);
        }
    }
    let path = |ext: &str| dir.join(naming::transcript_file(base, ext));
    Ok(Outputs { txt: path("txt"), vtt: path("vtt"), json: path("json") })
}

/// Writes the live draft, `<base> - live transcript.vtt`, as WebVTT built the same way as the
/// finished transcript's. The file is staged under a temporary name and renamed over the old one,
/// so a reader sees the previous draft or this one, never half of it.
pub fn write_live_vtt(dir: &Path, base: &str, transcript: &Transcript) -> Result<PathBuf, TranscribeError> {
    let target = dir.join(naming::live_transcript_file(base));
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", run_id()));
    let temp = target.with_file_name(name);
    fs::write(&temp, render_vtt(transcript)).map_err(|source| {
        let _ = fs::remove_file(&temp);
        TranscribeError::Io { path: temp.clone(), source }
    })?;
    fs::rename(&temp, &target).map_err(|source| {
        let _ = fs::remove_file(&temp);
        TranscribeError::Io { path: target.clone(), source }
    })?;
    Ok(target)
}

/// One output file's journey: written to `temp`, the old file (if any) moved to `backup`, then
/// `temp` renamed to `target`.
struct Staged {
    temp: PathBuf,
    target: PathBuf,
    backup: PathBuf,
    had_old: bool,
    installed: bool,
}

fn install(s: &mut Staged, rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>) -> Result<(), TranscribeError> {
    let io = |path: &Path, source| TranscribeError::Io { path: path.to_path_buf(), source };
    if s.target.exists() {
        rename(&s.target, &s.backup).map_err(|e| io(&s.target, e))?;
        s.had_old = true;
    }
    rename(&s.temp, &s.target).map_err(|e| io(&s.target, e))?;
    s.installed = true;
    Ok(())
}

/// Puts every old file back and removes every new file that was installed. Returns the targets
/// whose old file could not be restored.
fn roll_back(staged: &[Staged]) -> Vec<PathBuf> {
    let mut stuck = Vec::new();
    for s in staged.iter().rev() {
        if s.installed && fs::remove_file(&s.target).is_err() {
            stuck.push(s.target.clone());
            continue;
        }
        if s.had_old && fs::rename(&s.backup, &s.target).is_err() {
            stuck.push(s.target.clone());
        }
    }
    stuck
}

/// Deletes the temporary files of this run that still exist.
fn discard(staged: &[Staged]) {
    for s in staged {
        let _ = fs::remove_file(&s.temp);
    }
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

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn newer() -> Transcript {
        Transcript { segments: vec![segment(0, 1_000, "bago", None)], ..sample() }
    }

    /// A rename that fails when `refuse(from, to)` says so, as a locked or read-only file would.
    fn refusing(refuse: impl Fn(&str, &str) -> bool) -> impl Fn(&Path, &Path) -> std::io::Result<()> {
        move |from, to| {
            let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
            if refuse(&name(from), &name(to)) {
                Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "locked"))
            } else {
                fs::rename(from, to)
            }
        }
    }

    fn contents(dir: &Path, base: &str) -> Vec<String> {
        ["txt", "vtt", "json"]
            .iter()
            .map(|ext| fs::read_to_string(dir.join(naming::transcript_file(base, ext))).unwrap())
            .collect()
    }

    #[test]
    fn a_rename_failure_on_the_second_file_restores_the_old_transcript_and_leaves_no_stray_file() {
        let dir = temp_dir();
        write_outputs(&dir, "A", &sample()).unwrap();
        let before = contents(&dir, "A");
        let names_before = names_in(&dir);

        let fail_vtt_install = refusing(|from, to| from.ends_with(".tmp") && to == "A - transcript.vtt");
        let err = write_outputs_with(&dir, "A", &newer(), &fail_vtt_install).unwrap_err();

        assert!(
            matches!(&err, TranscribeError::Io { path, .. } if path.ends_with("A - transcript.vtt")),
            "the error names the file that failed: {err}"
        );
        assert_eq!(contents(&dir, "A"), before, "the txt was replaced and must be back as it was");
        assert_eq!(names_in(&dir), names_before, "no .tmp or .bak file may stay behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_locked_old_file_changes_nothing() {
        // On Windows a transcript open in an editor cannot be moved or replaced.
        let dir = temp_dir();
        write_outputs(&dir, "A", &sample()).unwrap();
        let before = contents(&dir, "A");
        let names_before = names_in(&dir);

        let locked_vtt = refusing(|from, _| from == "A - transcript.vtt");
        let err = write_outputs_with(&dir, "A", &newer(), &locked_vtt).unwrap_err();

        assert!(matches!(&err, TranscribeError::Io { path, .. } if path.ends_with("A - transcript.vtt")), "{err}");
        assert_eq!(contents(&dir, "A"), before);
        assert_eq!(names_in(&dir), names_before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failure_on_a_first_ever_transcript_leaves_the_folder_empty() {
        let dir = temp_dir();
        let fail_json_install = refusing(|from, to| from.ends_with(".tmp") && to == "A - transcript.json");
        let err = write_outputs_with(&dir, "A", &sample(), &fail_json_install).unwrap_err();
        assert!(matches!(err, TranscribeError::Io { .. }));
        assert_eq!(names_in(&dir), Vec::<String>::new(), "the txt and vtt just installed must be removed");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_successful_rewrite_leaves_no_backup_file() {
        let dir = temp_dir();
        write_outputs(&dir, "A", &sample()).unwrap();
        write_outputs(&dir, "A", &newer()).unwrap();
        assert_eq!(names_in(&dir).len(), 3, "{:?}", names_in(&dir));
        assert_eq!(fs::read_to_string(dir.join("A - transcript.txt")).unwrap(), "[00:00:00] bago\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_runs_never_share_temp_file_names() {
        assert_ne!(run_id(), run_id());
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
    fn the_live_draft_is_a_vtt_with_its_own_name_and_a_rewrite_replaces_it_without_leftovers() {
        let dir = temp_dir();
        let path = write_live_vtt(&dir, "A", &sample()).unwrap();
        assert_eq!(path, dir.join("A - live transcript.vtt"));
        assert_eq!(fs::read_to_string(&path).unwrap(), render_vtt(&sample()));
        write_live_vtt(&dir, "A", &newer()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), render_vtt(&newer()));
        assert_eq!(names_in(&dir), vec!["A - live transcript.vtt".to_string()]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_live_draft_into_a_missing_folder_is_an_io_error() {
        let dir = std::env::temp_dir().join(format!("tr-gone-{}", uuid::Uuid::new_v4()));
        assert!(matches!(write_live_vtt(&dir, "A", &sample()), Err(TranscribeError::Io { .. })));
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
