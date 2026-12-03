//! Transcribes a short spoken clip with a real model. Ignored by default: it needs the model files
//! and the `espeak-ng` and `ffmpeg` programs, all of which the Docker build image has.
//!
//! ```text
//! node scripts/fetch-test-models.mjs tmp/models
//! scripts/docker-run.sh -- env BRUHA_TEST_MODEL_DIR=/work/tmp/models \
//!     cargo test -p transcribe --release --test real_model -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `scripts/fetch-test-models.mjs` downloads `ggml-small-q8_0.bin` and `ggml-silero-v6.2.0.bin`
//! into the folder and checks their pinned SHA256. `BRUHA_TEST_MODEL_DIR` is that folder as the
//! test sees it.
//!
//! The clip is self-made: eSpeak NG reads two Taglish sentences written for this test (no real
//! meeting audio, no third-party recording), and ffmpeg turns that into the 48 kHz mono audio the
//! recorder stores. eSpeak NG 1.52 on Ubuntu 24.04 ships no Tagalog or Filipino voice (`tl` and
//! `fil` are rejected), so its Indonesian voice reads the Tagalog spelling; the vowels are the same
//! five pure ones. The result is a robotic, accented clip, which makes it a harder test than speech.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use recorder_core::encoder::{EncoderOpts, PartRoller};
use recorder_core::naming::TrackKind;
use transcribe::{TranscribeError, TranscribeOpts, transcribe_file, write_outputs};

const MODEL_FILE: &str = "ggml-small-q8_0.bin";
const VAD_FILE: &str = "ggml-silero-v6.2.0.bin";
const CANCEL_AFTER: Duration = Duration::from_secs(3);
const SPOKEN: &str = "Magandang umaga po sa lahat. Ngayon pag-uusapan natin ang schedule ng project \
at ang budget para sa susunod na buwan. Pagkatapos, magsisimula na tayo sa unang agenda.";

fn model_dir() -> PathBuf {
    let dir = std::env::var("BRUHA_TEST_MODEL_DIR")
        .expect("set BRUHA_TEST_MODEL_DIR to the folder holding the ggml model files");
    PathBuf::from(dir)
}

fn run(program: &str, args: &[&str]) {
    let out = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("cannot run {program}: {e}"));
    assert!(
        out.status.success(),
        "{program} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Speaks `SPOKEN` with eSpeak's Indonesian voice and writes it as Opus parts the way the recorder stores a mix.
fn speak_into_parts(dir: &Path, repeat: usize) -> (Vec<PathBuf>, u64) {
    let wav = dir.join("speech.wav");
    let raw = dir.join("speech.f32");
    run("espeak-ng", &["-v", "id", "-s", "140", "-w", wav.to_str().unwrap(), SPOKEN]);
    run(
        "ffmpeg",
        &[
            "-y", "-loglevel", "error", "-i", wav.to_str().unwrap(), "-ar", "48000", "-ac", "1", "-f", "f32le",
            raw.to_str().unwrap(),
        ],
    );
    let bytes = std::fs::read(&raw).unwrap();
    let samples: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    assert!(samples.len() > 48_000 * 5, "the clip is too short: {} samples", samples.len());
    // Half a second of lead-in silence, so the first words do not start at sample zero.
    let mut padded = vec![0.0f32; 24_000];
    for _ in 0..repeat {
        padded.extend_from_slice(&samples);
        padded.extend(std::iter::repeat_n(0.0f32, 24_000));
    }
    let duration_ms = padded.len() as u64 * 1000 / 48_000;

    let mut roller = PartRoller::new(dir, "clip", TrackKind::Mic, EncoderOpts::default());
    for chunk in padded.chunks(9_600) {
        roller.write(chunk).unwrap();
    }
    let parts = roller.finish().unwrap().into_iter().map(|f| f.path).collect();
    (parts, duration_ms)
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tr-real-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[ignore = "needs BRUHA_TEST_MODEL_DIR with a real model; run it in Docker"]
fn a_spoken_tagalog_clip_becomes_a_timed_named_transcript() {
    let models = model_dir();
    let model = models.join(MODEL_FILE);
    let vad = models.join(VAD_FILE);
    let dir = temp_dir();
    let (parts, duration_ms) = speak_into_parts(&dir, 1);

    let sidecar = dir.join("clip - speakers.jsonl");
    std::fs::write(
        &sidecar,
        format!(r#"{{"kind":"caption_block","t_start_ms":0,"t_end_ms":{duration_ms},"name":"Ana"}}{}"#, "\n"),
    )
    .unwrap();

    let last_percent = std::cell::Cell::new(-1.0f32);
    let progress = |fraction: f32| {
        assert!((0.0..=1.0).contains(&fraction), "progress {fraction}");
        assert!(fraction >= last_percent.get(), "progress went back: {fraction} after {}", last_percent.get());
        last_percent.set(fraction);
    };
    let started = Instant::now();
    let transcript = transcribe_file(
        &parts,
        Some(&sidecar),
        &model,
        &vad,
        &TranscribeOpts::new("small-q8_0"),
        &progress,
        &AtomicBool::new(false),
    )
    .expect("transcription failed");
    let wall = started.elapsed();

    eprintln!("clip: {:.1} s of audio", duration_ms as f64 / 1000.0);
    eprintln!("wall: {:.2} s", wall.as_secs_f64());
    eprintln!("rtf: {:.3}", transcript.rtf);
    for s in &transcript.segments {
        eprintln!("[{} -> {} ms] {:?}: {}", s.start_ms, s.end_ms, s.speaker, s.text);
    }

    assert!(!transcript.segments.is_empty(), "no segments");
    let all_text: String = transcript.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
    assert!(all_text.trim().chars().count() > 20, "text too short: {all_text:?}");

    let mut previous_end = 0;
    for s in &transcript.segments {
        assert!(s.start_ms >= previous_end.min(s.start_ms), "segments out of order");
        assert!(s.end_ms >= s.start_ms, "segment ends before it starts: {s:?}");
        assert!(s.start_ms >= previous_end, "segment starts before the last one ended: {s:?} after {previous_end}");
        previous_end = s.end_ms;
    }
    assert!(
        previous_end <= duration_ms + 1_500,
        "last segment ends at {previous_end} ms, after the {duration_ms} ms clip"
    );
    assert!(
        transcript.segments.iter().all(|s| s.speaker.as_deref() == Some("Ana")),
        "every segment lies inside Ana's turn"
    );
    assert!(transcript.rtf > 0.0);
    assert_eq!(transcript.language, "tl");
    assert_eq!(transcript.model_id, "small-q8_0");
    assert!((last_percent.get() - 1.0).abs() < f32::EPSILON, "progress must end at 1.0");

    let out = write_outputs(&dir, "clip", &transcript).unwrap();
    let vtt = std::fs::read_to_string(&out.vtt).unwrap();
    assert!(vtt.starts_with("WEBVTT"));
    assert!(vtt.contains("<v Ana>"));
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&out.json).unwrap()).unwrap();
    assert_eq!(json["language"], "tl");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs BRUHA_TEST_MODEL_DIR with a real model; run it in Docker"]
fn cancel_stops_a_real_run_in_the_middle() {
    let models = model_dir();
    let dir = temp_dir();
    // About three minutes of audio, so a full pass takes far longer than the cancel delay.
    let (parts, duration_ms) = speak_into_parts(&dir, 12);
    assert!(duration_ms > 150_000, "{duration_ms}");

    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(CANCEL_AFTER);
            cancel.store(true, Ordering::Relaxed);
        });
        transcribe_file(
            &parts,
            None,
            &models.join(MODEL_FILE),
            &models.join(VAD_FILE),
            &TranscribeOpts::new("small-q8_0"),
            &|_| {},
            &cancel,
        )
    });
    let elapsed = started.elapsed();
    eprintln!("cancel after {CANCEL_AFTER:?} returned after {elapsed:?}");
    assert!(matches!(result, Err(TranscribeError::Cancelled)), "{result:?}");
    assert!(
        elapsed < CANCEL_AFTER + Duration::from_secs(15),
        "cancel took {elapsed:?}; it must stop inside the model's loop, not finish the pass"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
