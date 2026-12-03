//! The one place that calls whisper.cpp (through `whisper-rs` 0.16, whisper.cpp v1.8.3).

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::decode::WHISPER_RATE;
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

    let mut context_params = WhisperContextParameters::default();
    context_params.use_gpu(opts.use_gpu);
    let context = WhisperContext::new_with_params(model_path, context_params)
        .map_err(|e| TranscribeError::Whisper(format!("loading {}: {e}", model.display())))?;
    let mut state = context
        .create_state()
        .map_err(|e| TranscribeError::Whisper(format!("creating the decoder state: {e}")))?;

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 5 });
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
    vad::enable(&mut params, vad_model)?;

    let progress = ProgressRef::new(progress);
    params.set_progress_callback_safe(move |percent: i32| {
        // SAFETY: runs inside `state.full` below, while the caller's closure is still borrowed.
        unsafe { progress.call((percent.clamp(0, 100) as f32) / 100.0) };
    });
    // SAFETY: `should_abort` matches the callback type and reads the flag, which outlives `full`.
    unsafe {
        params.set_abort_callback(Some(should_abort));
        params.set_abort_callback_user_data(cancel as *const AtomicBool as *mut c_void);
    }

    let padded;
    let audio: &[f32] = if samples.len() < MIN_SAMPLES {
        let mut v = samples.to_vec();
        v.resize(MIN_SAMPLES, 0.0);
        padded = v;
        &padded
    } else {
        samples
    };

    let result = state.full(params, audio);
    if cancel.load(Ordering::Relaxed) {
        return Err(TranscribeError::Cancelled);
    }
    result.map_err(|e| TranscribeError::Whisper(format!("transcribing: {e}")))?;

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
            start_ms: start as u64,
            end_ms: end.max(start) as u64,
            text: text.trim().to_string(),
            speaker: None,
        });
    }
    Ok(segments)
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
