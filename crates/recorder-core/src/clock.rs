use std::time::Instant;

use crate::manifest::Pause;

/// Measures recorded time: wall time since the start minus every paused stretch. All instants are
/// injected, so tests never sleep. Pause offsets are wall-clock offsets from the recording start
/// (the manifest's `Pause` meaning), not offsets into the paused-out track.
#[derive(Debug, Clone)]
pub struct RecordingClock {
    start: Instant,
    closed: Vec<Pause>,
    open_since_ms: Option<u64>,
}

impl RecordingClock {
    pub fn start(now: Instant) -> Self {
        Self {
            start: now,
            closed: Vec::new(),
            open_since_ms: None,
        }
    }

    fn offset_ms(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.start).as_millis() as u64
    }

    /// A second `pause` while already paused is ignored.
    pub fn pause(&mut self, now: Instant) {
        if self.open_since_ms.is_none() {
            self.open_since_ms = Some(self.offset_ms(now));
        }
    }

    /// A `resume` while not paused is ignored.
    pub fn resume(&mut self, now: Instant) {
        if let Some(start_ms) = self.open_since_ms.take() {
            let end_ms = self.offset_ms(now).max(start_ms);
            self.closed.push(Pause { start_ms, end_ms });
        }
    }

    pub fn is_paused(&self) -> bool {
        self.open_since_ms.is_some()
    }

    /// Whether `now` falls inside a paused stretch (closed or still open).
    pub fn paused_at(&self, now: Instant) -> bool {
        let at = self.offset_ms(now);
        self.closed.iter().any(|p| p.start_ms <= at && at < p.end_ms)
            || self.open_since_ms.is_some_and(|s| s <= at)
    }

    /// Recorded milliseconds at `now`, paused time excluded. Valid for past instants too.
    pub fn elapsed_ms(&self, now: Instant) -> u64 {
        let at = self.offset_ms(now);
        let overlap = |start: u64, end: u64| end.min(at).saturating_sub(start);
        let paused: u64 = self
            .closed
            .iter()
            .map(|p| overlap(p.start_ms, p.end_ms))
            .sum::<u64>()
            + self.open_since_ms.map_or(0, |s| overlap(s, at));
        at - paused
    }

    /// Finished pauses only; an open pause appears once `resume` closes it.
    pub fn pauses(&self) -> Vec<Pause> {
        self.closed.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn pause_time_is_excluded_from_elapsed() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start(t0);
        clock.pause(at(t0, 10));
        clock.resume(at(t0, 25));
        assert_eq!(clock.elapsed_ms(at(t0, 40)), 25_000);
    }

    #[test]
    fn elapsed_freezes_while_paused() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start(t0);
        clock.pause(at(t0, 10));
        assert_eq!(clock.elapsed_ms(at(t0, 10)), 10_000);
        assert_eq!(clock.elapsed_ms(at(t0, 99)), 10_000);
        assert!(clock.is_paused());
    }

    #[test]
    fn pauses_lists_finished_stretches_as_wall_offsets() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start(t0);
        clock.pause(at(t0, 2));
        clock.resume(at(t0, 4));
        clock.pause(at(t0, 6));
        assert_eq!(
            clock.pauses(),
            vec![Pause {
                start_ms: 2000,
                end_ms: 4000
            }]
        );
        clock.resume(at(t0, 7));
        assert_eq!(clock.pauses().len(), 2);
    }

    #[test]
    fn double_pause_and_stray_resume_are_ignored() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start(t0);
        clock.resume(at(t0, 1));
        clock.pause(at(t0, 2));
        clock.pause(at(t0, 5));
        clock.resume(at(t0, 6));
        assert_eq!(
            clock.pauses(),
            vec![Pause {
                start_ms: 2000,
                end_ms: 6000
            }]
        );
        assert_eq!(clock.elapsed_ms(at(t0, 10)), 6000);
    }

    #[test]
    fn past_instants_are_measured_against_the_history_at_that_time() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start(t0);
        clock.pause(at(t0, 2));
        clock.resume(at(t0, 4));
        assert_eq!(clock.elapsed_ms(at(t0, 1)), 1000);
        assert_eq!(clock.elapsed_ms(at(t0, 3)), 2000);
        assert_eq!(clock.elapsed_ms(at(t0, 5)), 3000);
    }

    #[test]
    fn paused_at_covers_closed_and_open_stretches() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start(t0);
        clock.pause(at(t0, 2));
        clock.resume(at(t0, 4));
        clock.pause(at(t0, 8));
        assert!(!clock.paused_at(at(t0, 1)));
        assert!(clock.paused_at(at(t0, 2)));
        assert!(clock.paused_at(at(t0, 3)));
        assert!(!clock.paused_at(at(t0, 4)));
        assert!(clock.paused_at(at(t0, 9)));
    }
}
