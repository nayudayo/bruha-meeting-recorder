//! The one place that calls whisper.cpp (through `whisper-rs` 0.16, whisper.cpp v1.8.3).

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

use crate::decode::WHISPER_RATE;
use crate::stream::{Chunk, Recognizer};
use crate::{Segment, TranscribeError, TranscribeOpts, vad};

/// whisper.cpp refuses input under 100 ms and does its best work with at least a second, so a
/// shorter recording is padded with silence at the end. Times do not move.
const MIN_SAMPLES: usize = WHISPER_RATE as usize;
/// whisper.cpp reports times in 10 ms units.
const MS_PER_TICK: i64 = 10;

/// whisper.cpp polls this from its compute threads; the flag is only read.
unsafe extern "C" fn should_abort(user_data: *mut c_void) -> bool {
    // SAFETY: `user_data` is the `&AtomicBool` that `run` passed in, and `run` outlives the call.
    let flag = unsafe { &*(user_data as *const AtomicBool) };
    flag.load(Ordering::Relaxed)
}

/// The caller's progress closure with its borrow lifetime erased, so a `'static` callback can hold
/// it. Sound only because the callback runs inside `WhisperState::full`, which consumes the params
/// (and the callback in them) before it returns, while the closure is still borrowed by `run`.
struct ProgressRef(*const (dyn Fn(f32) + 'static));

impl ProgressRef {
    fn new(report: &dyn Fn(f32)) -> Self {
        // SAFETY: only the trait-object lifetime bound is erased; the pointer is unchanged.
        Self(unsafe {
            std::mem::transmute::<*const (dyn Fn(f32) + '_), *const (dyn Fn(f32) + 'static)>(report)
        })
    }

    /// # Safety
    /// The closure this was made from must still be alive.
    unsafe fn call(&self, fraction: f32) {
        unsafe { (*self.0)(fraction) }
    }
}

/// Runs `model` over `samples` (16 kHz mono) with VAD on. `progress` gets 0.0..=1.0 as whisper.cpp
/// reports it, on the calling thread. `cancel` stops the run inside the model's own compute loop.
pub fn run(
    samples: &[f32],
    model: &Path,
    vad_model: &Path,
    opts: &TranscribeOpts,
    prompt: Option<&str>,
    progress: &dyn Fn(f32),
    cancel: &AtomicBool,
) -> Result<Vec<Segment>, TranscribeError> {
    if !model.is_file() {
        return Err(TranscribeError::MissingFile { what: "model", path: model.to_path_buf() });
    }
    let model_path = model.to_str().ok_or_else(|| {
        TranscribeError::Whisper(format!("the model path is not valid UTF-8: {}", model.display()))
    })?;

    let mut state = new_state(model_path, model, opts.use_gpu)?;

    let mut params = base_params(SamplingStrategy::Greedy { best_of: 5 }, opts, prompt);
    vad::enable(&mut params, vad_model)?;

    let progress = ProgressRef::new(progress);
    params.set_progress_callback_safe(move |percent: i32| {
        // SAFETY: runs inside `state.full` below, while the caller's closure is still borrowed.
        unsafe { progress.call((percent.clamp(0, 100) as f32) / 100.0) };
    });
    abort_on(&mut params, cancel);

    let padded = padded_to_minimum(samples);
    let result = state.full(params, padded.as_deref().unwrap_or(samples));
    if cancel.load(Ordering::Relaxed) {
        return Err(TranscribeError::Cancelled);
    }
    result.map_err(|e| TranscribeError::Whisper(format!("transcribing: {e}")))?;
    collect_segments(&state, 0)
}

/// Loads `model` and opens one decoder state. The state keeps the loaded model alive.
fn new_state(model_path: &str, model: &Path, use_gpu: bool) -> Result<WhisperState, TranscribeError> {
    let mut context_params = WhisperContextParameters::default();
    context_params.use_gpu(use_gpu);
    let context = WhisperContext::new_with_params(model_path, context_params)
        .map_err(|e| TranscribeError::Whisper(format!("loading {}: {e}", model.display())))?;
    context
        .create_state()
        .map_err(|e| TranscribeError::Whisper(format!("creating the decoder state: {e}")))
}

/// The settings a file run and a live run share: language, threads, no printing, no non-speech
/// tokens, and the optional prompt.
fn base_params<'a>(strategy: SamplingStrategy, opts: &'a TranscribeOpts, prompt: Option<&str>) -> FullParams<'a, 'a> {
    let mut params = FullParams::new(strategy);
    params.set_language(Some(&opts.language));
    params.set_translate(false);
    params.set_n_threads(opts.threads);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_suppress_nst(true);
    if let Some(prompt) = prompt.filter(|p| !p.is_empty()) {
        params.set_initial_prompt(prompt);
    }
    params
}

/// Makes whisper.cpp stop inside its compute loop once `cancel` is set. `cancel` must outlive the
/// `full` call that takes `params`.
fn abort_on(params: &mut FullParams<'_, '_>, cancel: &AtomicBool) {
    // SAFETY: `should_abort` matches the callback type and only reads the flag, which the caller
    // keeps alive for the whole `full` call.
    unsafe {
        params.set_abort_callback(Some(should_abort));
        params.set_abort_callback_user_data(cancel as *const AtomicBool as *mut c_void);
    }
}

/// `samples` padded with silence to the minimum whisper.cpp accepts; `None` when it is long enough.
fn padded_to_minimum(samples: &[f32]) -> Option<Vec<f32>> {
    (samples.len() < MIN_SAMPLES).then(|| {
        let mut v = samples.to_vec();
        v.resize(MIN_SAMPLES, 0.0);
        v
    })
}

/// The segments of the last `full` call, with `offset_ms` added to every time.
fn collect_segments(state: &WhisperState, offset_ms: u64) -> Result<Vec<Segment>, TranscribeError> {
    let mut segments = Vec::new();
    for index in 0..state.full_n_segments() {
        let Some(segment) = state.get_segment(index) else {
            return Err(TranscribeError::Whisper(format!("segment {index} is missing from the result")));
        };
        let text = segment
            .to_str_lossy()
            .map_err(|e| TranscribeError::Whisper(format!("segment {index} text: {e}")))?;
        let start = segment.start_timestamp().max(0) * MS_PER_TICK;
        let end = segment.end_timestamp().max(0) * MS_PER_TICK;
        segments.push(Segment {
            start_ms: start as u64 + offset_ms,
            end_ms: end.max(start) as u64 + offset_ms,
            text: text.trim().to_string(),
            speaker: None,
        });
    }
    Ok(segments)
}

/// A model kept loaded for the live transcript: one context and one decoder state serve every
/// chunk, so only the first chunk pays for loading the model.
///
/// Each chunk is transcribed on its own (no carried-over text), so one bad stretch cannot make the
/// next ones repeat it. The Silero model still runs inside whisper.cpp for every chunk, which keeps
/// the quiet stretches inside a chunk out of the model.
pub struct LiveEngine {
    state: WhisperState,
    opts: TranscribeOpts,
    vad_model: PathBuf,
}

impl LiveEngine {
    pub fn load(model: &Path, vad_model: &Path, opts: TranscribeOpts) -> Result<Self, TranscribeError> {
        if !model.is_file() {
            return Err(TranscribeError::MissingFile { what: "model", path: model.to_path_buf() });
        }
        if !vad_model.is_file() {
            return Err(TranscribeError::MissingFile { what: "voice-activity model", path: vad_model.to_path_buf() });
        }
        let model_path = model.to_str().ok_or_else(|| {
            TranscribeError::Whisper(format!("the model path is not valid UTF-8: {}", model.display()))
        })?;
        let state = new_state(model_path, model, opts.use_gpu)?;
        Ok(Self { state, opts, vad_model: vad_model.to_path_buf() })
    }
}

impl Recognizer for LiveEngine {
    fn recognize(&mut self, chunk: &Chunk, cancel: &AtomicBool) -> Result<Vec<Segment>, TranscribeError> {
        let Self { state, opts, vad_model } = self;
        let mut params = base_params(SamplingStrategy::Greedy { best_of: 1 }, opts, None);
        params.set_no_context(true);
        vad::enable(&mut params, vad_model)?;
        abort_on(&mut params, cancel);

        let padded = padded_to_minimum(&chunk.samples);
        let result = state.full(params, padded.as_deref().unwrap_or(&chunk.samples));
        if cancel.load(Ordering::Relaxed) {
            return Err(TranscribeError::Cancelled);
        }
        result.map_err(|e| TranscribeError::Whisper(format!("transcribing: {e}")))?;
        collect_segments(state, chunk.start_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_model_is_reported_before_anything_loads() {
        let gone = std::env::temp_dir().join(format!("tr-no-model-{}.bin", uuid_like()));
        let opts = TranscribeOpts::new("none");
        let err = run(&[0.0; 16_000], &gone, &gone, &opts, None, &|_| {}, &AtomicBool::new(false)).unwrap_err();
        assert!(matches!(err, TranscribeError::MissingFile { what: "model", .. }), "{err}");
    }

    #[test]
    fn a_file_that_is_not_a_model_is_a_whisper_error_not_a_crash() {
        let dir = std::env::temp_dir().join(format!("tr-bad-model-{}", uuid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        let bogus = dir.join("ggml-bogus.bin");
        std::fs::write(&bogus, b"this is not a ggml file").unwrap();
        let opts = TranscribeOpts::new("bogus");
        let err = run(&[0.0; 16_000], &bogus, &bogus, &opts, None, &|_| {}, &AtomicBool::new(false)).unwrap_err();
        assert!(matches!(err, TranscribeError::Whisper(_)), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn uuid_like() -> String {
        format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
    }
}
