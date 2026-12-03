//! Turns a recording's Opus/Ogg parts into the 16 kHz mono f32 samples Whisper wants.
//!
//! Decoding is the mixer's own path ([`PartsDecoder`]: pre-skip dropped, a part's last packet padded
//! to its stated length), so a part that decodes a few samples short at a frame-aligned boundary is
//! padded the same way here as in the mix. The 48 kHz to 16 kHz step is rubato's FFT resampler,
//! with its start-up delay trimmed so a sound keeps its time.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use audioadapter_buffers::direct::InterleavedSlice;
use recorder_core::mix::{PartsDecoder, SAMPLE_RATE};
use rubato::{Fft, FixedSync, Resampler};

use crate::TranscribeError;

/// What Whisper takes.
pub const WHISPER_RATE: u32 = 16_000;
/// Input frames the resampler takes per call (10 ms at 48 kHz).
const CHUNK_FRAMES: usize = 480;
/// Samples decoded per step: two seconds, so cancel is checked often and memory stays flat.
const DECODE_BLOCK: usize = 96_000;
/// Flush passes in a row that may add no output (the start-up delay trim can swallow the first
/// ones) before the resampler counts as stalled.
const MAX_IDLE_FLUSH_PASSES: u32 = 16;

fn resample_error(e: impl std::fmt::Display) -> TranscribeError {
    TranscribeError::Resample(e.to_string())
}

/// Streaming 48 kHz to 16 kHz resampler with `finish` to flush its tail. The live transcript reads
/// its output as it goes with `drain_output`; `finish` then returns only what is left.
pub(crate) struct Down16k {
    resampler: Fft<f32>,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    out: Vec<f32>,
    /// Start-up samples still to drop from the front of the output.
    to_trim: usize,
    fed: u64,
    /// Output samples already handed out by `drain_output`.
    drained: u64,
}

impl Down16k {
    pub(crate) fn new() -> Result<Self, TranscribeError> {
        let resampler = Fft::<f32>::new(
            SAMPLE_RATE as usize,
            WHISPER_RATE as usize,
            CHUNK_FRAMES,
            1,
            FixedSync::Input,
        )
        .map_err(resample_error)?;
        let to_trim = resampler.output_delay();
        Ok(Self {
            resampler,
            pending: Vec::new(),
            scratch: Vec::new(),
            out: Vec::new(),
            to_trim,
            fed: 0,
            drained: 0,
        })
    }

    pub(crate) fn feed(&mut self, samples: &[f32]) -> Result<(), TranscribeError> {
        self.fed += samples.len() as u64;
        self.pending.extend_from_slice(samples);
        self.drain_full_chunks()
    }

    /// The 16 kHz samples produced since the last call.
    pub(crate) fn drain_output(&mut self) -> Vec<f32> {
        self.drained += self.out.len() as u64;
        std::mem::take(&mut self.out)
    }

    fn drain_full_chunks(&mut self) -> Result<(), TranscribeError> {
        loop {
            let need = self.resampler.input_frames_next();
            if self.pending.len() < need {
                return Ok(());
            }
            let capacity = self.resampler.output_frames_max();
            self.scratch.resize(capacity, 0.0);
            let input = InterleavedSlice::new(&self.pending[..need], 1, need).map_err(resample_error)?;
            let mut output = InterleavedSlice::new_mut(&mut self.scratch[..], 1, capacity).map_err(resample_error)?;
            let (used, produced) = self
                .resampler
                .process_into_buffer(&input, &mut output, None)
                .map_err(resample_error)?;
            let skip = self.to_trim.min(produced);
            self.to_trim -= skip;
            self.out.extend_from_slice(&self.scratch[skip..produced]);
            self.pending.drain(..used);
        }
    }

    /// Flushes with silence until every input sample has produced its output, then cuts the result
    /// to exactly the length the input implies.
    pub(crate) fn finish(self) -> Result<Vec<f32>, TranscribeError> {
        self.flush_with(Self::silence_pass)
    }

    /// One flush step: a chunk of silence goes in, whatever the resampler can produce comes out.
    fn silence_pass(&mut self) -> Result<(), TranscribeError> {
        self.pending.extend_from_slice(&[0.0f32; CHUNK_FRAMES]);
        self.drain_full_chunks()
    }

    /// Runs `pass` until the output is as long as the input implies, then cuts it to that length.
    /// A run of passes that add no output is a stalled resampler and an error, never a hang.
    fn flush_with(
        mut self,
        mut pass: impl FnMut(&mut Self) -> Result<(), TranscribeError>,
    ) -> Result<Vec<f32>, TranscribeError> {
        let expected = (self.fed * u64::from(WHISPER_RATE)).div_ceil(u64::from(SAMPLE_RATE)) as usize;
        let mut idle_passes = 0;
        while self.drained + (self.out.len() as u64) < expected as u64 {
            let before = self.out.len();
            pass(&mut self)?;
            if self.out.len() > before {
                idle_passes = 0;
                continue;
            }
            idle_passes += 1;
            if idle_passes > MAX_IDLE_FLUSH_PASSES {
                return Err(resample_error(format!(
                    "the resampler stopped producing samples ({} of {expected} written)",
                    self.drained + self.out.len() as u64
                )));
            }
        }
        self.out.truncate((expected as u64 - self.drained.min(expected as u64)) as usize);
        Ok(self.out)
    }
}

/// Decodes `parts` (the mixed recording, in order) to 16 kHz mono. `cancel` is checked once per
/// decoded block.
pub fn decode_16k(parts: &[PathBuf], cancel: &AtomicBool) -> Result<Vec<f32>, TranscribeError> {
    let mut decoder = PartsDecoder::new(parts);
    let mut down = Down16k::new()?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranscribeError::Cancelled);
        }
        let block = decoder.next_block(DECODE_BLOCK)?;
        if block.is_empty() {
            break;
        }
        down.feed(&block)?;
    }
    down.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use recorder_core::encoder::{EncoderOpts, PartRoller};
    use recorder_core::naming::TrackKind;

    const RATE: usize = SAMPLE_RATE as usize;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tr-dec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_parts(dir: &std::path::Path, samples: &[f32], opts: EncoderOpts) -> Vec<PathBuf> {
        let mut roller = PartRoller::new(dir, "in", TrackKind::Mic, opts);
        for chunk in samples.chunks(7_000) {
            roller.write(chunk).unwrap();
        }
        roller.finish().unwrap().into_iter().map(|f| f.path).collect()
    }

    fn tone(hz: f32, amplitude: f32, from: usize, to: usize) -> Vec<f32> {
        (from..to)
            .map(|i| amplitude * (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin())
            .collect()
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32
    }

    #[test]
    fn the_length_is_a_third_of_the_input_to_the_sample() {
        let dir = temp_dir();
        let parts = write_parts(&dir, &tone(440.0, 0.3, 0, 3 * RATE), EncoderOpts::default());
        let pcm = decode_16k(&parts, &AtomicBool::new(false)).unwrap();
        assert_eq!(pcm.len(), 3 * 16_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_odd_length_input_rounds_up_to_the_next_sample() {
        let dir = temp_dir();
        let n = 2 * RATE + 1_001;
        let parts = write_parts(&dir, &tone(440.0, 0.3, 0, n), EncoderOpts::default());
        let pcm = decode_16k(&parts, &AtomicBool::new(false)).unwrap();
        assert_eq!(pcm.len(), n.div_ceil(3));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parts_split_by_the_size_cap_decode_as_one_continuous_track() {
        let dir = temp_dir();
        let opts = EncoderOpts { part_cap_bytes: 4096, ..EncoderOpts::default() };
        let parts = write_parts(&dir, &tone(440.0, 0.3, 0, 4 * RATE), opts);
        assert!(parts.len() > 1, "the cap must split the track");
        let pcm = decode_16k(&parts, &AtomicBool::new(false)).unwrap();
        assert_eq!(pcm.len(), 4 * 16_000);
        for (i, second) in pcm.chunks(16_000).enumerate() {
            assert!(energy(second) > 0.02, "second {i} went quiet across a part boundary");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tone_burst_keeps_its_time() {
        // Silence for 1 s, a 1 s burst, silence to 3 s. A resampler delay that was not trimmed
        // would shift the burst by tens of milliseconds and skew every transcript time.
        let dir = temp_dir();
        let mut samples = vec![0.0f32; RATE];
        samples.extend(tone(600.0, 0.5, RATE, 2 * RATE));
        samples.extend(vec![0.0f32; RATE]);
        let parts = write_parts(&dir, &samples, EncoderOpts::default());
        let pcm = decode_16k(&parts, &AtomicBool::new(false)).unwrap();

        let first_loud = pcm.windows(16).position(|w| energy(w) > 0.01).expect("burst missing");
        let last_loud = pcm.windows(16).rposition(|w| energy(w) > 0.01).expect("burst missing") + 16;
        let onset_ms = first_loud as f64 * 1000.0 / 16_000.0;
        let offset_ms = last_loud as f64 * 1000.0 / 16_000.0;
        assert!((onset_ms - 1_000.0).abs() < 2.0, "onset at {onset_ms} ms");
        assert!((offset_ms - 2_000.0).abs() < 2.0, "offset at {offset_ms} ms");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_tone_survives_with_its_level() {
        let dir = temp_dir();
        let parts = write_parts(&dir, &tone(440.0, 0.4, 0, 2 * RATE), EncoderOpts::default());
        let pcm = decode_16k(&parts, &AtomicBool::new(false)).unwrap();
        let rms = energy(&pcm[8_000..24_000]).sqrt();
        assert!((rms - 0.4 / 2f32.sqrt()).abs() < 0.03, "rms {rms}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stalled_resampler_is_an_error_after_a_bounded_number_of_passes() {
        let mut down = Down16k::new().unwrap();
        down.feed(&vec![0.1f32; 4_800]).unwrap();
        let mut passes = 0u32;
        let err = down
            .flush_with(|_| {
                passes += 1;
                assert!(passes < 1_000, "the flush loop did not stop");
                Ok(())
            })
            .unwrap_err();
        assert!(matches!(err, TranscribeError::Resample(ref m) if m.contains("stopped producing")), "{err}");
        assert_eq!(passes, MAX_IDLE_FLUSH_PASSES + 1);
    }

    #[test]
    fn a_pass_that_makes_progress_resets_the_stall_count() {
        let mut down = Down16k::new().unwrap();
        down.feed(&vec![0.1f32; 4_800]).unwrap();
        let mut passes = 0u32;
        let pcm = down
            .flush_with(|d| {
                passes += 1;
                // Idle on most passes, then real silence flushes through.
                if passes > MAX_IDLE_FLUSH_PASSES - 1 {
                    d.silence_pass()
                } else {
                    Ok(())
                }
            })
            .unwrap();
        assert_eq!(pcm.len(), 1_600);
    }

    #[test]
    fn cancel_stops_decoding() {
        let dir = temp_dir();
        let parts = write_parts(&dir, &tone(440.0, 0.3, 0, 5 * RATE), EncoderOpts::default());
        let cancel = AtomicBool::new(true);
        assert!(matches!(decode_16k(&parts, &cancel), Err(TranscribeError::Cancelled)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_parts_decode_to_nothing_and_a_missing_file_is_an_error() {
        assert!(decode_16k(&[], &AtomicBool::new(false)).unwrap().is_empty());
        let gone = std::env::temp_dir().join(format!("tr-gone-{}.ogg", uuid::Uuid::new_v4()));
        assert!(matches!(
            decode_16k(&[gone], &AtomicBool::new(false)),
            Err(TranscribeError::Decode(_))
        ));
    }
}
