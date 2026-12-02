use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{Error, Result};

pub fn jsonl_file(base: &str) -> String {
    format!("{base} - speakers.jsonl")
}

pub fn vtt_file(base: &str) -> String {
    format!("{base} - speakers.vtt")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerFiles {
    pub jsonl: PathBuf,
    /// Written only when at least one caption block was logged.
    pub vtt: Option<PathBuf>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Line<'a> {
    SpeakerChanged { t_ms: u64, name: &'a str },
    CaptionBlock { t_start_ms: u64, t_end_ms: u64, name: &'a str },
}

struct Cue {
    start_ms: u64,
    end_ms: u64,
    name: String,
}

/// Speaker-names log (D13 A: names only, never caption text). Nothing touches the disk until the
/// first event, so a recording without captions leaves no sidecar files. Every event is appended to
/// the JSONL as it arrives, so a crash keeps what was logged so far.
pub struct SpeakerLog {
    dir: PathBuf,
    base: String,
    jsonl: Option<File>,
    cues: Vec<Cue>,
    events: usize,
}

impl SpeakerLog {
    pub fn create(dir: &Path, base: &str) -> Self {
        Self {
            dir: dir.to_path_buf(),
            base: base.to_string(),
            jsonl: None,
            cues: Vec::new(),
            events: 0,
        }
    }

    fn jsonl_path(&self) -> PathBuf {
        self.dir.join(jsonl_file(&self.base))
    }

    fn append(&mut self, line: &Line) -> Result<()> {
        let path = self.jsonl_path();
        if self.jsonl.is_none() {
            self.jsonl = Some(File::create(&path).map_err(|e| Error::io(&path, e))?);
        }
        let mut json = serde_json::to_string(line)?;
        json.push('\n');
        self.jsonl
            .as_mut()
            .expect("opened above")
            .write_all(json.as_bytes())
            .map_err(|e| Error::io(&path, e))?;
        self.events += 1;
        Ok(())
    }

    pub fn speaker_changed(&mut self, t_ms: u64, name: &str) -> Result<()> {
        self.append(&Line::SpeakerChanged { t_ms, name })
    }

    /// `text` is accepted so callers can pass the extension's value straight through; under D13 A
    /// it is never written anywhere.
    pub fn caption_block(
        &mut self,
        t_end_ms: u64,
        duration_ms: u32,
        name: &str,
        _text: Option<&str>,
    ) -> Result<()> {
        let t_start_ms = t_end_ms.saturating_sub(u64::from(duration_ms));
        self.append(&Line::CaptionBlock {
            t_start_ms,
            t_end_ms,
            name,
        })?;
        self.cues.push(Cue {
            start_ms: t_start_ms,
            end_ms: t_end_ms,
            name: name.to_string(),
        });
        Ok(())
    }

    /// `None`, with no file written, when no event was logged.
    pub fn finish(self) -> Result<Option<SpeakerFiles>> {
        let Some(file) = self.jsonl.as_ref() else {
            return Ok(None);
        };
        let jsonl = self.jsonl_path();
        file.sync_all().map_err(|e| Error::io(&jsonl, e))?;
        let vtt = if self.cues.is_empty() {
            None
        } else {
            let path = self.dir.join(vtt_file(&self.base));
            fs::write(&path, render_vtt(&self.cues)).map_err(|e| Error::io(&path, e))?;
            Some(path)
        };
        Ok(Some(SpeakerFiles { jsonl, vtt }))
    }
}

fn vtt_time(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

const BLANK_NAME_LABEL: &str = "Unknown";

/// A blank name would make `<v ></v>`, which is not a valid voice tag, so it reads "Unknown" in
/// the VTT. The JSONL keeps the name exactly as received.
fn vtt_escape(name: &str) -> String {
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let named = if collapsed.is_empty() {
        BLANK_NAME_LABEL
    } else {
        &collapsed
    };
    named
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn render_vtt(cues: &[Cue]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for cue in cues {
        let name = vtt_escape(&cue.name);
        out.push_str(&format!(
            "{} --> {}\n<v {name}>{name}</v>\n\n",
            vtt_time(cue.start_ms),
            vtt_time(cue.end_ms)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-sidecar-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn zero_events_returns_none_and_writes_nothing() {
        let dir = temp_dir();
        let log = SpeakerLog::create(&dir, "x");
        assert_eq!(log.finish().unwrap(), None);
        assert!(file_names(&dir).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_changes_and_three_blocks_make_five_lines_and_three_cues() {
        let dir = temp_dir();
        let mut log = SpeakerLog::create(&dir, "x");
        log.speaker_changed(1_000, "Ana").unwrap();
        log.caption_block(4_500, 3_500, "Ana", None).unwrap();
        log.speaker_changed(5_000, "Ben").unwrap();
        log.caption_block(9_250, 4_000, "Ben", None).unwrap();
        log.caption_block(3_723_004, 1_000, "Ana", None).unwrap();
        let files = log.finish().unwrap().expect("events were logged");

        let jsonl = fs::read_to_string(&files.jsonl).unwrap();
        let lines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0], r#"{"kind":"speaker_changed","t_ms":1000,"name":"Ana"}"#);
        assert_eq!(
            lines[1],
            r#"{"kind":"caption_block","t_start_ms":1000,"t_end_ms":4500,"name":"Ana"}"#
        );

        let vtt = fs::read_to_string(files.vtt.expect("caption blocks exist")).unwrap();
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert_eq!(vtt.matches(" --> ").count(), 3);
        assert!(vtt.contains("00:00:01.000 --> 00:00:04.500\n<v Ana>Ana</v>\n"));
        assert!(vtt.contains("00:00:05.250 --> 00:00:09.250\n<v Ben>Ben</v>\n"));
        assert!(vtt.contains("01:02:02.004 --> 01:02:03.004\n<v Ana>Ana</v>\n"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn speaker_changes_alone_write_the_jsonl_but_no_vtt() {
        let dir = temp_dir();
        let mut log = SpeakerLog::create(&dir, "x");
        log.speaker_changed(0, "Ana").unwrap();
        let files = log.finish().unwrap().unwrap();
        assert_eq!(files.vtt, None);
        assert_eq!(file_names(&dir), vec!["x - speakers.jsonl".to_string()]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn caption_text_is_never_written() {
        let dir = temp_dir();
        let mut log = SpeakerLog::create(&dir, "x");
        log.caption_block(2_000, 1_000, "Ana", Some("hunter2 is my password"))
            .unwrap();
        let files = log.finish().unwrap().unwrap();
        let all = format!(
            "{}{}",
            fs::read_to_string(&files.jsonl).unwrap(),
            fs::read_to_string(files.vtt.unwrap()).unwrap()
        );
        assert!(!all.contains("hunter2"), "{all}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_block_longer_than_its_end_time_starts_at_zero() {
        let dir = temp_dir();
        let mut log = SpeakerLog::create(&dir, "x");
        log.caption_block(500, 4_000, "Ana", None).unwrap();
        let files = log.finish().unwrap().unwrap();
        let vtt = fs::read_to_string(files.vtt.unwrap()).unwrap();
        assert!(vtt.contains("00:00:00.000 --> 00:00:00.500"), "{vtt}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_are_escaped_so_a_cue_cannot_break_out_of_its_tag() {
        let dir = temp_dir();
        let mut log = SpeakerLog::create(&dir, "x");
        log.caption_block(1_000, 500, "A <b>&\nCo", None).unwrap();
        let files = log.finish().unwrap().unwrap();
        let vtt = fs::read_to_string(files.vtt.unwrap()).unwrap();
        assert!(
            vtt.contains("<v A &lt;b&gt;&amp; Co>A &lt;b&gt;&amp; Co</v>"),
            "{vtt}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_blank_name_never_makes_an_empty_voice_tag() {
        let dir = temp_dir();
        let mut log = SpeakerLog::create(&dir, "x");
        log.caption_block(1_000, 500, "  ", None).unwrap();
        let files = log.finish().unwrap().unwrap();
        let vtt = fs::read_to_string(files.vtt.unwrap()).unwrap();
        assert!(!vtt.contains("<v >"), "{vtt}");
        assert!(vtt.contains("<v Unknown>Unknown</v>"), "{vtt}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_directory_is_reported() {
        let dir = std::env::temp_dir().join(format!("rc-gone-{}", Uuid::new_v4()));
        let mut log = SpeakerLog::create(&dir, "x");
        assert!(matches!(
            log.speaker_changed(0, "Ana"),
            Err(Error::Io { .. })
        ));
    }
}
