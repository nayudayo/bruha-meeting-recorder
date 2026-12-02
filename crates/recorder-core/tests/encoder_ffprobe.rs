use std::path::Path;
use std::process::Command;

use recorder_core::encoder::{EncoderOpts, OggOpusWriter};

fn ffprobe_available() -> bool {
    Command::new("ffprobe")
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

#[test]
fn three_second_file_probes_as_mono_opus() {
    if !ffprobe_available() {
        println!("SKIPPED: ffprobe not found");
        return;
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("three-second.ogg");
    let samples: Vec<f32> = (0..3 * 48_000)
        .map(|i| 0.3 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin())
        .collect();
    let mut writer = OggOpusWriter::create(&path, EncoderOpts::default()).unwrap();
    writer.write(&samples).unwrap();
    writer.finish().unwrap();

    let info = probe(&path);
    let stream = &info["streams"][0];
    assert_eq!(stream["codec_name"], "opus");
    assert_eq!(stream["channels"], 1);
    let duration: f64 = info["format"]["duration"].as_str().unwrap().parse().unwrap();
    assert!((2.9..=3.1).contains(&duration), "duration {duration}");

    let decode = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-f", "null", "-"])
        .output();
    if let Ok(out) = decode {
        assert!(out.status.success() && out.stderr.is_empty());
    }
    std::fs::remove_file(&path).unwrap();
}
