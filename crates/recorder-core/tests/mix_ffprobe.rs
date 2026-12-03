use std::path::{Path, PathBuf};
use std::process::Command;

use recorder_core::encoder::{EncoderOpts, PartRoller};
use recorder_core::mix::mix_tracks;
use recorder_core::naming::TrackKind;

fn ffprobe_available() -> bool {
    Command::new("ffprobe")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn probe(path: &Path) -> serde_json::Value {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,sample_rate,channels:format=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .expect("ffprobe runs");
    assert!(
        out.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("ffprobe prints json")
}

fn track(dir: &Path, kind: TrackKind, hz: f32, seconds: usize) -> Vec<PathBuf> {
    let samples: Vec<f32> = (0..seconds * 48_000)
        .map(|i| 0.3 * (2.0 * std::f32::consts::PI * hz * i as f32 / 48_000.0).sin())
        .collect();
    let mut roller = PartRoller::new(dir, "in", kind, EncoderOpts::default());
    roller.write(&samples).unwrap();
    roller.finish().unwrap().into_iter().map(|f| f.path).collect()
}

#[test]
fn mixed_file_probes_as_mono_48k_opus_of_the_longer_track() {
    if !ffprobe_available() {
        println!("SKIPPED: ffprobe not found");
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mix-ffprobe");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mic = track(&dir, TrackKind::Mic, 440.0, 3);
    let meeting = track(&dir, TrackKind::Meeting, 1000.0, 2);

    let out = dir.join("out");
    let outcome = mix_tracks(&mic, &meeting, &out, "rec").unwrap();
    assert_eq!(outcome.leftover_work_dir, None);
    let parts = outcome.parts;
    assert_eq!(parts.len(), 1);

    let info = probe(&parts[0]);
    let stream = &info["streams"][0];
    assert_eq!(stream["codec_name"], "opus");
    assert_eq!(stream["channels"], 1);
    assert_eq!(stream["sample_rate"], "48000");
    let duration: f64 = info["format"]["duration"].as_str().unwrap().parse().unwrap();
    assert!((2.95..=3.05).contains(&duration), "duration {duration}");

    if ffmpeg_available() {
        let decoded = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&parts[0])
            .args(["-f", "f32le", "-ac", "1", "-ar", "48000", "-"])
            .output()
            .expect("ffmpeg runs");
        assert!(
            decoded.status.success(),
            "ffmpeg failed to decode the mixed file: {}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        let seconds = decoded.stdout.len() as f64 / 4.0 / 48_000.0;
        assert!((2.9..=3.1).contains(&seconds), "decoded {seconds} s");
    } else {
        println!("SKIPPED: ffmpeg not found, decode check not run");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
