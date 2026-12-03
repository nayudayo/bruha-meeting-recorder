//! Local transcription of a finished recording: decode, resample, whisper.cpp with Silero VAD,
//! name the speakers from the D13 sidecar, write TXT, VTT and JSON beside the recording.

pub mod decode;
pub mod speakers;
pub mod stream;
pub mod vad;
pub mod whisper;
pub mod writers;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use recorder_core::mix::MixError;

pub use speakers::Speakers;
pub use writers::{Outputs, write_live_vtt, write_outputs};

/// The language every transcript is forced to. Whisper's Tagalog handles Taglish best.
pub const LANGUAGE: &str = "tl";
/// Threads whisper.cpp gets at most unless the caller says otherwise; more rarely helps.
const MAX_DEFAULT_THREADS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub speaker: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub segments: Vec<Segment>,
    pub model_id: String,
    pub language: String,
    /// RFC 3339, local time of the machine that transcribed.
    pub created_at: String,
    /// Wall time (model load included) divided by audio length: 0.5 means twice as fast as real time.
    pub rtf: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscribeOpts {
    /// Catalogue id of the model, recorded in the transcript.
    pub model_id: String,
    pub language: String,
    pub threads: i32,
    pub use_gpu: bool,
    /// Wins over the prompt built from the speaker names.
    pub initial_prompt: Option<String>,
}

impl TranscribeOpts {
    pub fn new(model_id: impl Into<String>) -> Self {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(MAX_DEFAULT_THREADS));
        Self {
            model_id: model_id.into(),
            language: LANGUAGE.to_string(),
            threads: threads as i32,
            use_gpu: true,
            initial_prompt: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TranscribeError {
    #[error("the recording cannot be decoded: {0}")]
    Decode(#[from] MixError),
    #[error("resampling failed: {0}")]
    Resample(String),
    #[error("the {what} is missing: {}", path.display())]
    MissingFile { what: &'static str, path: PathBuf },
    #[error("the recording has no audio")]
    NoAudio,
    #[error("whisper: {0}")]
    Whisper(String),
    #[error("transcription was cancelled")]
    Cancelled,
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the speaker log cannot be read: {0}")]
    Speakers(String),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Transcribes the mixed recording `audio_parts` (in order) with `model`, using the Silero model at
/// `vad`. `speakers` is the D13 sidecar, when the recording has one: it names who spoke and biases
/// the model toward those spellings. `progress` gets 0.0..=1.0; `cancel` stops the run.
pub fn transcribe_file(
    audio_parts: &[PathBuf],
    speakers: Option<&Path>,
    model: &Path,
    vad: &Path,
    opts: &TranscribeOpts,
    progress: &dyn Fn(f32),
    cancel: &AtomicBool,
) -> Result<Transcript, TranscribeError> {
    let speakers = speakers.map(Speakers::read).transpose()?;
    progress(0.0);
    let started = Instant::now();
    let samples = decode::decode_16k(audio_parts, cancel)?;
    if samples.is_empty() {
        return Err(TranscribeError::NoAudio);
    }
    let audio_secs = samples.len() as f64 / f64::from(decode::WHISPER_RATE);

    let prompt = opts
        .initial_prompt
        .clone()
        .or_else(|| speakers.as_ref().and_then(Speakers::prompt));
    let mut segments = whisper::run(&samples, model, vad, opts, prompt.as_deref(), progress, cancel)?;
    if let Some(speakers) = &speakers {
        speakers.assign(&mut segments);
    }
    progress(1.0);

    Ok(Transcript {
        segments,
        model_id: opts.model_id.clone(),
        language: opts.language.clone(),
        created_at: chrono::Local::now().to_rfc3339(),
        rtf: started.elapsed().as_secs_f64() / audio_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use recorder_core::encoder::{EncoderOpts, PartRoller};
    use recorder_core::naming::TrackKind;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tr-lib-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn one_second_of_tone(dir: &Path) -> Vec<PathBuf> {
        let samples: Vec<f32> = (0..48_000)
            .map(|i| 0.3 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin())
            .collect();
        let mut roller = PartRoller::new(dir, "in", TrackKind::Mic, EncoderOpts::default());
        roller.write(&samples).unwrap();
        roller.finish().unwrap().into_iter().map(|f| f.path).collect()
    }

    #[test]
    fn default_options_force_tagalog() {
        let opts = TranscribeOpts::new("small-q8_0");
        assert_eq!(opts.language, "tl");
        assert_eq!(opts.model_id, "small-q8_0");
        assert!(opts.threads >= 1 && opts.threads <= 8);
        assert_eq!(opts.initial_prompt, None);
    }

    #[test]
    fn a_missing_speaker_log_fails_before_any_work() {
        let dir = temp_dir();
        let parts = one_second_of_tone(&dir);
        let gone = dir.join("nope - speakers.jsonl");
        let called = std::cell::Cell::new(false);
        let err = transcribe_file(
            &parts,
            Some(&gone),
            &dir.join("m.bin"),
            &dir.join("v.bin"),
            &TranscribeOpts::new("x"),
            &|_| called.set(true),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(matches!(err, TranscribeError::Io { .. }), "{err}");
        assert!(!called.get(), "no progress before the inputs are known good");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cancel_during_decode_returns_cancelled() {
        let dir = temp_dir();
        let parts = one_second_of_tone(&dir);
        let err = transcribe_file(
            &parts,
            None,
            &dir.join("m.bin"),
            &dir.join("v.bin"),
            &TranscribeOpts::new("x"),
            &|_| {},
            &AtomicBool::new(true),
        )
        .unwrap_err();
        assert!(matches!(err, TranscribeError::Cancelled), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_audio_parts_is_an_error() {
        let dir = temp_dir();
        let err = transcribe_file(
            &[],
            None,
            &dir.join("m.bin"),
            &dir.join("v.bin"),
            &TranscribeOpts::new("x"),
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(matches!(err, TranscribeError::NoAudio), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
