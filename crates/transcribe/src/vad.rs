//! Silero voice-activity detection, run by whisper.cpp itself before the model sees the audio.
//! It keeps silence out of the model, which is what makes Whisper invent text on quiet stretches.

use std::path::Path;

use whisper_rs::{FullParams, WhisperVadParams};

use crate::TranscribeError;

/// Turns VAD on for `params` with the ggml Silero model at `model`. The thresholds are whisper.cpp's
/// own defaults, written out so a library update cannot move them unnoticed.
pub fn enable(params: &mut FullParams<'_, '_>, model: &Path) -> Result<(), TranscribeError> {
    if !model.is_file() {
        return Err(TranscribeError::MissingFile { what: "voice-activity model", path: model.to_path_buf() });
    }
    let path = model.to_str().ok_or_else(|| {
        TranscribeError::Whisper(format!("the voice-activity model path is not valid UTF-8: {}", model.display()))
    })?;
    let mut vad = WhisperVadParams::new();
    vad.set_threshold(0.5);
    vad.set_min_speech_duration(250);
    vad.set_min_silence_duration(100);
    vad.set_speech_pad(30);
    vad.set_samples_overlap(0.1);
    // whisper-rs panics if VAD is switched on before the model path is set, so the path goes first.
    params.set_vad_model_path(Some(path));
    params.set_vad_params(vad);
    params.enable_vad(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use whisper_rs::SamplingStrategy;

    #[test]
    fn a_missing_model_is_reported_with_its_path() {
        let gone = std::env::temp_dir().join(format!("tr-no-vad-{}.bin", uuid::Uuid::new_v4()));
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        match enable(&mut params, &gone) {
            Err(TranscribeError::MissingFile { path, .. }) => assert_eq!(path, gone),
            other => panic!("expected MissingFile, got {other:?}"),
        }
    }

    #[test]
    fn an_existing_model_file_turns_vad_on() {
        let dir = std::env::temp_dir().join(format!("tr-vad-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("ggml-silero.bin");
        std::fs::write(&model, b"not a real model; only the path is checked here").unwrap();
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        enable(&mut params, &model).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
