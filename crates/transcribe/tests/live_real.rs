//! The live pipeline with a real model: a spoken clip goes through the same collector, chunker and
//! `LiveEngine` the app runs, and the real-time factor of the live path is measured.
//! Ignored by default: it needs the model files and `espeak-ng` and `ffmpeg`, which the Docker
//! build image has.
//!
//! ```text
//! node scripts/fetch-test-models.mjs tmp/models
//! scripts/docker-run.sh -- env BRUHA_TEST_MODEL_DIR=/work/tmp/models \
//!     cargo test -p transcribe --release --test live_real -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The clip is self-made (see `real_model.rs`): eSpeak NG reads three Taglish sentences written for
//! these tests, with a second of silence between the readings. No real meeting audio is used.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use transcribe::TranscribeOpts;
use transcribe::stream::{Chunk, Collector, MAX_CHUNK_MS, Recognizer};
use transcribe::whisper::LiveEngine;

const MODEL_ID: &str = "small-q8_0";
const MODEL_FILE: &str = "ggml-small-q8_0.bin";
const VAD_FILE: &str = "ggml-silero-v6.2.0.bin";
const RATE: usize = 48_000;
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
    assert!(out.status.success(), "{program} failed: {}", String::from_utf8_lossy(&out.stderr));
}

/// The spoken sentences at 48 kHz mono, `repeats` times, a second of silence before and between.
fn spoken_clip(dir: &std::path::Path, repeats: usize) -> Vec<f32> {
    let wav = dir.join("speech.wav");
    let raw = dir.join("speech.f32");
    run("espeak-ng", &["-v", "id", "-s", "140", "-w", wav.to_str().unwrap(), SPOKEN]);
    run(
        "ffmpeg",
        &["-y", "-loglevel", "error", "-i", wav.to_str().unwrap(), "-ar", "48000", "-ac", "1", "-f", "f32le", raw.to_str().unwrap()],
    );
    let bytes = std::fs::read(&raw).unwrap();
    let one: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    assert!(one.len() > RATE * 5, "the clip is too short: {} samples", one.len());
    let mut clip = vec![0.0f32; RATE];
    for _ in 0..repeats {
        clip.extend_from_slice(&one);
        clip.extend(std::iter::repeat_n(0.0f32, RATE));
    }
    clip
}

/// The number the app's live threads setting uses: half the cores, one to four.
fn live_threads() -> i32 {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    (cores / 2).clamp(1, 4) as i32
}

#[test]
#[ignore = "needs BRUHA_TEST_MODEL_DIR with a real model; run it in Docker"]
fn a_spoken_clip_streams_through_the_live_path_and_the_real_time_factor_is_measured() {
    let models = model_dir();
    let dir = std::env::temp_dir().join(format!("tr-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = spoken_clip(&dir, 3);
    let clip_ms = (clip.len() * 1000 / RATE) as u64;

    let mut opts = TranscribeOpts::new(MODEL_ID);
    opts.threads = live_threads();
    let loading = Instant::now();
    let mut engine = LiveEngine::load(&models.join(MODEL_FILE), &models.join(VAD_FILE), opts.clone())
        .expect("the live model loads");
    let load_secs = loading.elapsed().as_secs_f64();

    // Stream the clip the way the writer does: 20 ms messages, each carrying its sample index.
    let mut collector = Collector::new(1, 0).unwrap();
    let mut chunks: Vec<Chunk> = Vec::new();
    for (i, block) in clip.chunks(960).enumerate() {
        chunks.extend(collector.push(0, (i * 960) as u64, block).unwrap());
    }
    chunks.extend(collector.finish().unwrap());

    let cancel = AtomicBool::new(false);
    let (mut spent, mut audio_ms) = (0.0f64, 0u64);
    let mut texts = Vec::new();
    let mut previous_end = 0;
    for chunk in &chunks {
        assert!(chunk.duration_ms() <= MAX_CHUNK_MS, "chunk of {} ms", chunk.duration_ms());
        assert!(chunk.start_ms >= previous_end, "chunks overlap: {} after {previous_end}", chunk.start_ms);
        previous_end = chunk.end_ms();
        let started = Instant::now();
        let segments = engine.recognize(chunk, &cancel).expect("a chunk is recognized");
        let took = started.elapsed().as_secs_f64();
        spent += took;
        audio_ms += chunk.duration_ms();
        eprintln!("chunk {}..{} ms: {:.2} s for {:.2} s of audio", chunk.start_ms, chunk.end_ms(), took, chunk.duration_ms() as f64 / 1000.0);
        for s in &segments {
            eprintln!("  [{} -> {} ms] {}", s.start_ms, s.end_ms, s.text);
            assert!(s.end_ms >= s.start_ms, "{s:?}");
            assert!(s.start_ms + 500 >= chunk.start_ms, "a segment starts before its chunk: {s:?}");
            assert!(s.end_ms <= chunk.end_ms() + 1_500, "a segment ends well after its chunk: {s:?}");
            texts.push(s.text.clone());
        }
    }
    let rtf = spent / (audio_ms as f64 / 1000.0);
    eprintln!(
        "live: {} chunks, {:.1} s of speech in a {:.1} s clip; model load {:.2} s; recognition {:.2} s; RTF {:.3} ({} threads)",
        chunks.len(),
        audio_ms as f64 / 1000.0,
        clip_ms as f64 / 1000.0,
        load_secs,
        spent,
        rtf,
        opts.threads
    );

    assert!(chunks.len() >= 3, "three readings with a second between them are three chunks: {chunks:?}");
    let all = texts.join(" ");
    assert!(all.trim().chars().count() > 40, "text too short: {all:?}");
    assert!(rtf > 0.0 && rtf.is_finite());
    std::fs::remove_dir_all(&dir).unwrap();
}
