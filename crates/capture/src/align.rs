//! Keeps one track on the recording clock.
//!
//! A source stamps each block with the instant of its first sample. The aligner compares that
//! stamp with where the track's own sample count says the block should start, pads silence over a
//! gap, trims an overlap, and leaves out anything captured while paused. Small disagreements
//! (timer jitter) are ignored, so a healthy stream passes through untouched.

use std::time::{Duration, Instant};

use crate::{AudioBlock, SAMPLE_RATE};

/// A block that starts this many samples (20 ms) away from where the track expects it is
/// corrected; anything closer is jitter and passes through as is.
pub const TOLERANCE_SAMPLES: i64 = 960;

const NANOS_PER_SECOND: u128 = 1_000_000_000;

fn samples_in(d: Duration) -> i64 {
    (d.as_nanos() * u128::from(SAMPLE_RATE) / NANOS_PER_SECOND) as i64
}

fn duration_of(samples: usize) -> Duration {
    Duration::from_nanos((samples as u128 * NANOS_PER_SECOND / u128::from(SAMPLE_RATE)) as u64)
}

#[derive(Debug, Clone)]
pub struct TrackAligner {
    start: Instant,
    /// Paused stretches as offsets from `start`; the last one is open while `to` is `None`.
    pauses: Vec<(Duration, Option<Duration>)>,
    written: i64,
}

impl TrackAligner {
    pub fn new(start: Instant) -> Self {
        Self {
            start,
            pauses: Vec::new(),
            written: 0,
        }
    }

    fn offset(&self, at: Instant) -> Duration {
        at.saturating_duration_since(self.start)
    }

    /// A second `pause` while already paused is ignored.
    pub fn pause(&mut self, now: Instant) {
        if self.pauses.last().is_none_or(|(_, to)| to.is_some()) {
            self.pauses.push((self.offset(now), None));
        }
    }

    /// A `resume` while not paused is ignored.
    pub fn resume(&mut self, now: Instant) {
        let at = self.offset(now);
        if let Some((from, to @ None)) = self.pauses.last_mut() {
            *to = Some(at.max(*from));
        }
    }

    /// Recorded time up to offset `at`: wall time minus every paused stretch.
    fn active(&self, at: Duration) -> Duration {
        let paused: Duration = self
            .pauses
            .iter()
            .map(|(from, to)| {
                let end = to.unwrap_or(at).min(at);
                end.saturating_sub(*from)
            })
            .sum();
        at - paused
    }

    /// Where the track should stand, in samples, once everything up to `at` is written.
    fn target_at(&self, at: Duration) -> i64 {
        samples_in(self.active(at))
    }

    /// Sample ranges of a block that fall outside every paused stretch.
    fn kept_ranges(&self, block_start: Duration, len: usize) -> Vec<(usize, usize)> {
        let block_end = block_start + duration_of(len);
        let mut ranges = Vec::new();
        let mut cursor = 0usize;
        for (from, to) in &self.pauses {
            let to = to.unwrap_or(Duration::MAX);
            if to <= block_start || *from >= block_end {
                continue;
            }
            let cut_from = samples_in(from.saturating_sub(block_start)).clamp(0, len as i64) as usize;
            let cut_to = samples_in(to.min(block_end) - block_start).clamp(0, len as i64) as usize;
            if cut_from > cursor {
                ranges.push((cursor, cut_from));
            }
            cursor = cursor.max(cut_to);
        }
        if cursor < len {
            ranges.push((cursor, len));
        }
        ranges
    }

    /// Returns the samples to append to the track for this block: silence over a gap, then the
    /// block (less any overlap and any part captured while paused).
    pub fn push(&mut self, block: AudioBlock) -> Vec<f32> {
        let block_start = self.offset(block.captured_at);
        let mut out = Vec::new();
        for (a, b) in self.kept_ranges(block_start, block.samples.len()) {
            let piece_start = block_start + duration_of(a);
            let gap = self.target_at(piece_start) - self.written;
            let mut piece = &block.samples[a..b];
            if gap > TOLERANCE_SAMPLES {
                out.resize(out.len() + gap as usize, 0.0);
                self.written += gap;
            } else if -gap > TOLERANCE_SAMPLES {
                piece = &piece[((-gap) as usize).min(piece.len())..];
            }
            out.extend_from_slice(piece);
            self.written += piece.len() as i64;
        }
        out
    }

    /// Silence that brings the track up to the recorded time at `stop`.
    pub fn finish(&mut self, stop: Instant) -> Vec<f32> {
        let pad = self.target_at(self.offset(stop)) - self.written;
        if pad <= 0 {
            return Vec::new();
        }
        self.written += pad;
        vec![0.0; pad as usize]
    }

    pub fn written_samples(&self) -> u64 {
        self.written.max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: usize = 960; // 20 ms

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    fn block(base: Instant, ms: u64, len: usize) -> AudioBlock {
        AudioBlock {
            samples: vec![1.0; len],
            captured_at: at(base, ms),
        }
    }

    /// Feeds 20 ms blocks of 1.0 for `from_ms..to_ms`, skipping the block indexes in `skip`.
    fn feed(a: &mut TrackAligner, base: Instant, from_ms: u64, to_ms: u64, skip: &[u64]) -> Vec<f32> {
        let mut out = Vec::new();
        let mut ms = from_ms;
        while ms < to_ms {
            if !skip.contains(&(ms / 20)) {
                out.extend(a.push(block(base, ms, BLOCK)));
            }
            ms += 20;
        }
        out
    }

    fn zeros(samples: &[f32]) -> usize {
        samples.iter().filter(|s| **s == 0.0).count()
    }

    #[test]
    fn continuous_blocks_pass_through_at_elapsed_times_the_rate() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = feed(&mut a, t0, 0, 1000, &[]);
        out.extend(a.finish(at(t0, 1000)));
        assert_eq!(out.len(), 48_000);
        assert_eq!(zeros(&out), 0);
    }

    #[test]
    fn a_dropped_block_becomes_zeros_and_the_total_does_not_shrink() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        // Ten 100 ms blocks over 1 s; the fifth (400 to 500 ms) never arrives.
        let mut out = Vec::new();
        for i in (0..10u64).filter(|i| *i != 4) {
            out.extend(a.push(block(t0, i * 100, 4_800)));
        }
        out.extend(a.finish(at(t0, 1000)));
        assert_eq!(out.len(), 48_000, "same duration as without the drop");
        assert_eq!(zeros(&out), 4_800);
        assert!(out[19_200..24_000].iter().all(|s| *s == 0.0), "the gap sits where the block was");
    }

    #[test]
    fn a_single_20ms_drop_is_inside_the_tolerance_and_the_total_still_holds() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = feed(&mut a, t0, 0, 1000, &[10]);
        out.extend(a.finish(at(t0, 1000)));
        assert_eq!(out.len(), 48_000);
        assert_eq!(zeros(&out), BLOCK, "the missing 20 ms is padded once, at the end");
    }

    #[test]
    fn three_idle_seconds_are_filled_when_the_next_block_arrives() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = feed(&mut a, t0, 0, 200, &[]);
        out.extend(feed(&mut a, t0, 3200, 3400, &[]));
        out.extend(a.finish(at(t0, 3400)));
        assert_eq!(out.len(), 3400 * 48);
        assert_eq!(zeros(&out), 3000 * 48);
        assert!(out[200 * 48..3200 * 48].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn a_pause_leaves_its_span_out_and_drops_blocks_captured_inside_it() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = feed(&mut a, t0, 0, 1000, &[]);
        a.pause(at(t0, 1000));
        // Blocks keep arriving while paused; they are dropped.
        out.extend(feed(&mut a, t0, 1000, 3000, &[]));
        a.resume(at(t0, 3000));
        out.extend(feed(&mut a, t0, 3000, 4000, &[]));
        out.extend(a.finish(at(t0, 4000)));
        assert_eq!(out.len(), 2000 * 48, "2 s paused out of 4 s");
        assert_eq!(zeros(&out), 0);
    }

    #[test]
    fn a_block_straddling_the_pause_start_keeps_only_its_recorded_part() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        a.pause(at(t0, 500));
        a.resume(at(t0, 2000));
        // One 1 s block from 0 to 1000 ms: 500 ms before the pause, 500 ms inside it.
        let out = a.push(block(t0, 0, 48_000));
        assert_eq!(out.len(), 500 * 48);
    }

    #[test]
    fn a_block_straddling_the_resume_keeps_only_its_recorded_part() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = feed(&mut a, t0, 0, 1000, &[]);
        a.pause(at(t0, 1000));
        a.resume(at(t0, 1500));
        // A 1 s block from 1000 to 2000 ms: the first 500 ms are inside the pause.
        out.extend(a.push(block(t0, 1000, 48_000)));
        out.extend(a.finish(at(t0, 2000)));
        assert_eq!(out.len(), 1500 * 48);
        assert_eq!(zeros(&out), 0);
    }

    #[test]
    fn finishing_while_paused_does_not_pad_the_paused_time() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = feed(&mut a, t0, 0, 1000, &[]);
        a.pause(at(t0, 1000));
        out.extend(a.finish(at(t0, 5000)));
        assert_eq!(out.len(), 1000 * 48);
    }

    #[test]
    fn finish_pads_silence_up_to_the_stop_time() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = feed(&mut a, t0, 0, 1000, &[]);
        out.extend(a.finish(at(t0, 1500)));
        assert_eq!(out.len(), 1500 * 48);
        assert_eq!(zeros(&out), 500 * 48);
    }

    #[test]
    fn a_block_late_by_less_than_the_tolerance_is_not_padded() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let mut out = a.push(block(t0, 0, BLOCK));
        out.extend(a.push(block(t0, 30, BLOCK))); // expected at 20 ms, 10 ms late
        assert_eq!(out.len(), 2 * BLOCK);
        assert_eq!(zeros(&out), 0);
    }

    #[test]
    fn a_block_overlapping_by_more_than_the_tolerance_is_trimmed() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        let first = a.push(block(t0, 0, 48_000)); // 0 to 1000 ms
        // Stamped 500 ms too early, so its first 24000 samples repeat time already written.
        let second = a.push(block(t0, 500, 48_000));
        assert_eq!(first.len(), 48_000);
        assert_eq!(second.len(), 24_000);
    }

    #[test]
    fn a_resume_before_any_pause_and_a_double_pause_are_ignored() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        a.resume(at(t0, 100));
        a.pause(at(t0, 1000));
        a.pause(at(t0, 1500));
        a.resume(at(t0, 2000));
        let mut out = a.push(block(t0, 0, 48_000));
        out.extend(a.finish(at(t0, 3000)));
        assert_eq!(out.len(), 2000 * 48, "pause counted from the first pause call");
    }

    #[test]
    fn a_pre_pause_block_delivered_after_the_pause_call_still_counts() {
        let t0 = Instant::now();
        let mut a = TrackAligner::new(t0);
        a.pause(at(t0, 1000));
        // The block was captured from 800 to 1000 ms but only reaches the aligner now.
        let out = a.push(block(t0, 800, 9_600));
        assert_eq!(out.len(), 9_600 + 800 * 48);
        assert_eq!(zeros(&out), 800 * 48, "the 800 ms before it were never captured");
    }
}
