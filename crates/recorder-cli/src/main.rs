use std::fs;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::{DateTime, FixedOffset, Local, SecondsFormat};
use recorder_core::encoder::{EncoderOpts, FinishedFile, PartRoller};
use recorder_core::manifest::{
    self, ManifestStatus, RecordingManifest, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry,
};
use recorder_core::naming::{self, TrackKind};
use uuid::Uuid;

const USAGE: &str = "usage: recorder-cli record --synthetic <secs> --out <dir> [--title <t>]";
const SAMPLES_PER_SECOND: usize = 48_000;
const MIC_HZ: f32 = 440.0;
const MEETING_HZ: f32 = 660.0;
const FALLBACK_TITLE: &str = "Recording";

#[derive(Debug, PartialEq, Eq)]
struct RecordArgs {
    synthetic_secs: u32,
    out: PathBuf,
    title: String,
}

fn parse_args(args: &[String]) -> Result<RecordArgs, String> {
    let mut it = args.iter();
    match it.next().map(String::as_str) {
        Some("record") => {}
        Some(other) => return Err(format!("unknown command `{other}`")),
        None => return Err("missing command".into()),
    }
    let (mut secs, mut out, mut title) = (None, None, String::new());
    while let Some(flag) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--synthetic" => {
                let raw = value("--synthetic")?;
                let n: u32 = raw
                    .parse()
                    .map_err(|_| format!("--synthetic wants whole seconds, got `{raw}`"))?;
                if n == 0 {
                    return Err("--synthetic must be at least 1 second".into());
                }
                secs = Some(n);
            }
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--title" => title = value("--title")?,
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    Ok(RecordArgs {
        synthetic_secs: secs.ok_or("--synthetic is required (real capture arrives in a later task)")?,
        out: out.ok_or("--out is required")?,
        title,
    })
}

fn mmss(secs: u32) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn human_bytes(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if bytes < MB {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

fn sine_block(hz: f32, first_sample: u64) -> Vec<f32> {
    (0..SAMPLES_PER_SECOND as u64)
        .map(|i| {
            let t = (first_sample + i) as f32 / SAMPLES_PER_SECOND as f32;
            0.3 * (2.0 * std::f32::consts::PI * hz * t).sin()
        })
        .collect()
}

fn track_entries(kind: TrackKind, files: &[FinishedFile]) -> Vec<TrackEntry> {
    files
        .iter()
        .enumerate()
        .map(|(i, f)| TrackEntry {
            kind,
            part: i as u32 + 1,
            filename: f
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            bytes: f.bytes,
            duration_ms: f.duration_ms,
        })
        .collect()
}

fn rfc3339(t: DateTime<FixedOffset>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn record(args: &RecordArgs) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let started = Local::now().fixed_offset();
    let title = naming::sanitize_title(&args.title, FALLBACK_TITLE);
    fs::create_dir_all(&args.out)?;
    let dir = naming::unique_dir(&args.out, &naming::folder_name(started, &title));
    fs::create_dir(&dir)?;
    let base = dir
        .file_name()
        .expect("unique_dir returns a named directory")
        .to_string_lossy()
        .into_owned();

    let manifest_path = dir.join(naming::manifest_file(&base));
    let mut manifest = RecordingManifest {
        schema_version: SCHEMA_VERSION,
        client_recording_id: Uuid::new_v4(),
        title,
        source: Source::Manual,
        meet_session: None,
        started_at: rfc3339(started),
        ended_at: None,
        duration_ms: 0,
        pauses: vec![],
        tracks: vec![],
        speaker_source: SpeakerSource::None,
        warnings: vec![],
        status: ManifestStatus::Recording,
    };
    manifest::write_atomic(&manifest_path, &manifest)?;

    let opts = EncoderOpts::default();
    let mut mic = PartRoller::new(&dir, &base, TrackKind::Mic, opts);
    let mut meeting = PartRoller::new(&dir, &base, TrackKind::Meeting, opts);
    let tty = std::io::stdout().is_terminal();
    let mut stdout = std::io::stdout().lock();

    for sec in 0..args.synthetic_secs {
        let first = u64::from(sec) * SAMPLES_PER_SECOND as u64;
        mic.write(&sine_block(MIC_HZ, first))?;
        meeting.write(&sine_block(MEETING_HZ, first))?;
        let at = mmss(sec + 1);
        let (mic_size, meeting_size) = (
            human_bytes(mic.bytes_written()),
            human_bytes(meeting.bytes_written()),
        );
        if tty {
            write!(stdout, "\r[mic] {at} {mic_size}  [meeting] {at} {meeting_size}")?;
        } else {
            writeln!(stdout, "[mic] {at} {mic_size}")?;
            writeln!(stdout, "[meeting] {at} {meeting_size}")?;
        }
        stdout.flush()?;
    }
    if tty {
        writeln!(stdout)?;
    }

    let mic_files = mic.finish()?;
    let meeting_files = meeting.finish()?;
    let total = |files: &[FinishedFile]| files.iter().map(|f| f.duration_ms).sum::<u64>();
    manifest.duration_ms = total(&mic_files).max(total(&meeting_files));
    manifest.tracks = [
        track_entries(TrackKind::Mic, &mic_files),
        track_entries(TrackKind::Meeting, &meeting_files),
    ]
    .concat();
    manifest.ended_at = Some(rfc3339(Local::now().fixed_offset()));
    manifest.status = ManifestStatus::Complete;
    manifest::write_atomic(&manifest_path, &manifest)?;

    writeln!(stdout, "saved {}", dir.display())?;
    Ok(dir)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = match parse_args(&args) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("error: {msg}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match record(&parsed) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_a_full_record_command() {
        let parsed = parse_args(&args(&[
            "record", "--synthetic", "5", "--out", "d", "--title", "Weekly sync",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            RecordArgs {
                synthetic_secs: 5,
                out: PathBuf::from("d"),
                title: "Weekly sync".into(),
            }
        );
    }

    #[test]
    fn rejects_bad_input_with_a_reason() {
        for bad in [
            args(&[]),
            args(&["play"]),
            args(&["record", "--out", "d"]),
            args(&["record", "--synthetic", "5"]),
            args(&["record", "--synthetic", "0", "--out", "d"]),
            args(&["record", "--synthetic", "x", "--out", "d"]),
            args(&["record", "--synthetic", "5", "--out"]),
            args(&["record", "--synthetic", "5", "--out", "d", "--loud"]),
        ] {
            assert!(parse_args(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn formats_progress_values() {
        assert_eq!(mmss(5), "00:05");
        assert_eq!(mmss(754), "12:34");
        assert_eq!(human_bytes(0), "0 KB");
        assert_eq!(human_bytes(4200), "5 KB");
        assert_eq!(human_bytes(1_258_291), "1.2 MB");
    }
}
