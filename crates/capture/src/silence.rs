//! Flags a track that stays silent for a whole window, once per recording.

use crate::SAMPLE_RATE;

/// Quieter than this counts as silence.
pub const DEFAULT_THRESHOLD_DBFS: f32 = -70.0;
/// How long the track must stay silent before the alert fires.
pub const DEFAULT_WINDOW_MS: u64 = 30_000;

/// Loudness is measured over fixed 100 ms frames, whatever size the incoming chunks are.
const FRAME_SAMPLES: usize = (SAMPLE_RATE / 10) as usize;
const FRAME_MS: u64 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilenceAlert {
    pub silent_ms: u64,
}

#[derive(Debug, Clone)]
pub struct SilenceDetector {
    threshold_dbfs: f32,
    window_ms: u64,
    sum_squares: f64,
    in_frame: usize,
    silent_ms: u64,
    fired: bool,
}

impl SilenceDetector {
    pub fn new(threshold_dbfs: f32, window_ms: u64) -> Self {
        Self {
            threshold_dbfs,
            window_ms,
            sum_squares: 0.0,
            in_frame: 0,
            silent_ms: 0,
            fired: false,
        }
    }

    /// Feeds more samples. Returns the alert the first time the silent stretch reaches the window;
    /// never again for this detector.
    pub fn feed(&mut self, samples: &[f32]) -> Option<SilenceAlert> {
        let mut alert = None;
        for s in samples {
            self.sum_squares += f64::from(*s) * f64::from(*s);
            self.in_frame += 1;
            if self.in_frame == FRAME_SAMPLES {
                alert = alert.or(self.close_frame());
            }
        }
        alert
    }

    fn close_frame(&mut self) -> Option<SilenceAlert> {
        let rms = (self.sum_squares / FRAME_SAMPLES as f64).sqrt();
        self.sum_squares = 0.0;
        self.in_frame = 0;
        let dbfs = if rms > 0.0 { 20.0 * rms.log10() } else { f64::NEG_INFINITY };
        if dbfs >= f64::from(self.threshold_dbfs) {
            self.silent_ms = 0;
            return None;
        }
        self.silent_ms += FRAME_MS;
        if !self.fired && self.silent_ms >= self.window_ms {
            self.fired = true;
            return Some(SilenceAlert { silent_ms: self.silent_ms });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: usize = SAMPLE_RATE as usize;

    fn detector() -> SilenceDetector {
        SilenceDetector::new(DEFAULT_THRESHOLD_DBFS, DEFAULT_WINDOW_MS)
    }

    /// A constant DC level of `dbfs` has that RMS level too.
    fn level(dbfs: f32, seconds: usize) -> Vec<f32> {
        vec![10f32.powf(dbfs / 20.0); seconds * SECOND]
    }

    #[test]
    fn thirty_one_seconds_of_zeros_fire_once() {
        let mut d = detector();
        let alert = d.feed(&vec![0.0; 31 * SECOND]);
        assert_eq!(alert, Some(SilenceAlert { silent_ms: 30_000 }));
    }

    #[test]
    fn sixty_two_seconds_of_zeros_still_fire_only_once() {
        let mut d = detector();
        let mut alerts = 0;
        for _ in 0..62 {
            alerts += usize::from(d.feed(&vec![0.0; SECOND]).is_some());
        }
        assert_eq!(alerts, 1);
        assert_eq!(d.feed(&vec![0.0; SECOND]), None, "never again, even much later");
    }

    #[test]
    fn quiet_noise_above_the_threshold_never_fires() {
        let mut d = detector();
        assert_eq!(d.feed(&level(-40.0, 62)), None);
    }

    #[test]
    fn under_the_window_does_not_fire() {
        let mut d = detector();
        assert_eq!(d.feed(&vec![0.0; 29 * SECOND]), None);
    }

    #[test]
    fn sound_in_the_middle_restarts_the_window() {
        let mut d = detector();
        assert_eq!(d.feed(&vec![0.0; 20 * SECOND]), None);
        assert_eq!(d.feed(&level(-30.0, 1)), None);
        assert_eq!(d.feed(&vec![0.0; 20 * SECOND]), None, "20 s + 20 s with sound between is no 30 s");
        assert!(d.feed(&vec![0.0; 11 * SECOND]).is_some());
    }

    #[test]
    fn odd_chunk_sizes_measure_the_same_as_whole_seconds() {
        let mut d = detector();
        let silence = vec![0.0; 31 * SECOND];
        let alerts = silence.chunks(777).filter_map(|c| d.feed(c)).count();
        assert_eq!(alerts, 1);
    }
}
