//! Live audio sources and the per-track aligner.
//!
//! Every source produces 48 kHz mono `f32` blocks stamped with the instant of their first sample,
//! pushes them into a bounded [`BlockSink`], and leaves the rest to [`align::TrackAligner`], which
//! keeps a track on the recording clock through dropped blocks, idle loopbacks and pauses.
//!
//! The microphone (`mic` feature, cpal) and the system-audio backend (`system` feature: PulseAudio
//! on Linux, a Core Audio process tap on macOS, WASAPI loopback on Windows) link native libraries
//! and are off by default.

#[cfg(all(feature = "system", target_os = "windows", not(feature = "mic")))]
compile_error!(
    "the `system` feature on Windows records through cpal: enable the `mic` feature as well"
);

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crossbeam_channel::{TrySendError, bounded};
pub use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use recorder_core::manifest::MicGap;
use recorder_core::naming::TrackKind;

pub mod align;
pub mod mic;
pub mod recover;
pub mod silence;

#[cfg(all(feature = "system", target_os = "linux"))]
pub mod linux;
#[cfg(all(feature = "system", target_os = "macos"))]
pub mod macos;
#[cfg(all(feature = "system", target_os = "windows"))]
pub mod windows;

/// Every source delivers, and every track is written at, this rate.
pub const SAMPLE_RATE: u32 = 48_000;

/// Blocks a sink holds before it drops the oldest. Sources make blocks of 10 ms (a cpal callback
/// after the resampler) to 20 ms (PulseAudio), so 200 blocks hold at least 2 s.
pub const SINK_CAPACITY_BLOCKS: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("no microphone found")]
    NoMicrophone,
    #[error("{0}")]
    Device(String),
    #[error("resampler: {0}")]
    Resample(String),
    #[error("{0}")]
    Unsupported(&'static str),
}

pub type Result<T> = std::result::Result<T, CaptureError>;

/// 48 kHz mono samples. `captured_at` is the instant of the first sample.
#[derive(Debug, Clone)]
pub struct AudioBlock {
    pub samples: Vec<f32>,
    pub captured_at: Instant,
}

/// A stretch where a source had no working device: it was unplugged, switched away from, or its
/// stream failed. The track carries silence for it. `end` is `None` while the gap lasts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceGap {
    pub start: Instant,
    pub end: Option<Instant>,
    /// The device that was lost, when its name could be read.
    pub from_device: Option<String>,
    /// The device the source reopened on, once the gap is closed.
    pub to_device: Option<String>,
    /// Why the gap opened.
    pub reason: String,
    /// Why the latest reopen attempt failed, when that is not `reason`: a gap that began with an
    /// unplug can go on because a permission was revoked.
    pub last_reason: Option<String>,
}

/// A reopen failure with the same reason as the last one logged is logged again only after this.
pub const RETRY_LOG_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Default)]
struct RetryLog {
    reason: Option<String>,
    at: Option<Instant>,
    lines: Vec<String>,
}

/// The gaps as `recording.json` records them: offsets in milliseconds from `t0`, a gap still open
/// closed at `stop`, and no `to_device` for it (the device never came back).
pub fn manifest_gaps(gaps: &[DeviceGap], t0: Instant, stop: Instant) -> Vec<MicGap> {
    // Nothing ends after `stop`: a gap that closed while the source was still stopping is cut there.
    let ms = |at: Instant| at.min(stop).saturating_duration_since(t0).as_millis() as u64;
    gaps.iter()
        .map(|g| {
            let start_ms = ms(g.start);
            MicGap {
                start_ms,
                end_ms: ms(g.end.unwrap_or(stop)).max(start_ms),
                from_device: g.from_device.clone(),
                to_device: g.to_device.clone(),
                reason: g.reason.clone(),
                last_reason: g.last_reason.clone(),
            }
        })
        .collect()
}

/// What a source reports back besides audio. The recording reads it while the source runs (the
/// gaps, for notices) and once it has stopped.
#[derive(Debug, Default)]
pub struct Counters {
    /// Blocks dropped because the consumer fell behind (the aligner fills the span with silence).
    pub overruns: AtomicU64,
    /// Times a source reopened its device after a stream error.
    pub reopens: AtomicU64,
    failed: AtomicBool,
    notes: Mutex<Vec<String>>,
    gaps: Mutex<Vec<DeviceGap>>,
    retry_log: Mutex<RetryLog>,
}

impl Counters {
    /// The device is gone as of `at`. A second call while a gap is open changes nothing: one gap,
    /// however many times the source retries.
    pub fn open_gap(&self, at: Instant, from_device: Option<String>, reason: impl Into<String>) {
        let mut gaps = self.gaps.lock().expect("capture gaps lock poisoned");
        if gaps.last().is_some_and(|g| g.end.is_none()) {
            return;
        }
        gaps.push(DeviceGap {
            start: at,
            end: None,
            from_device,
            to_device: None,
            reason: reason.into(),
            last_reason: None,
        });
        let mut log = self.retry_log.lock().expect("capture retry log lock poisoned");
        log.reason = None;
        log.at = None;
    }

    /// A reopen attempt failed at `at`. The gap keeps the reason if it differs from the one it
    /// opened with, and the failure is queued for the log when its reason is new or the same one
    /// was last logged [`RETRY_LOG_EVERY`] ago. Nothing here is a notice: the gap has its two.
    pub fn reopen_failed(&self, at: Instant, reason: impl Into<String>) {
        let reason = reason.into();
        if let Some(gap) = self.gaps.lock().expect("capture gaps lock poisoned").last_mut().filter(|g| g.end.is_none()) {
            gap.last_reason = (gap.reason != reason).then(|| reason.clone());
        }
        let mut log = self.retry_log.lock().expect("capture retry log lock poisoned");
        let due = log.reason.as_ref() != Some(&reason)
            || log.at.is_none_or(|last| at.saturating_duration_since(last) >= RETRY_LOG_EVERY);
        if due {
            log.reason = Some(reason.clone());
            log.at = Some(at);
            log.lines.push(reason);
        }
    }

    /// The reopen failures to log, oldest first; each is handed over once.
    pub fn take_retry_log(&self) -> Vec<String> {
        std::mem::take(&mut self.retry_log.lock().expect("capture retry log lock poisoned").lines)
    }

    /// Audio flows again as of `at`, from `to_device`. Does nothing when no gap is open.
    pub fn close_gap(&self, at: Instant, to_device: Option<String>) {
        let mut gaps = self.gaps.lock().expect("capture gaps lock poisoned");
        if let Some(gap) = gaps.last_mut().filter(|g| g.end.is_none()) {
            gap.end = Some(at.max(gap.start));
            gap.to_device = to_device;
        }
    }

    /// Every gap so far, oldest first. The last one may still be open.
    pub fn gaps(&self) -> Vec<DeviceGap> {
        self.gaps.lock().expect("capture gaps lock poisoned").clone()
    }


    /// A human-readable event for the manifest warnings.
    pub fn note(&self, message: impl Into<String>) {
        self.notes
            .lock()
            .expect("capture notes lock poisoned")
            .push(message.into());
    }

    pub fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut *self.notes.lock().expect("capture notes lock poisoned"))
    }

    /// The source gave up (a second device failure); its track stops getting audio.
    pub fn mark_failed(&self) {
        self.failed.store(true, Ordering::SeqCst);
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

/// The producer side of a bounded block queue. When the queue is full the oldest block is dropped
/// and `overruns` goes up, so a slow consumer loses audio instead of stalling the device callback.
#[derive(Clone)]
pub struct BlockSink {
    tx: Sender<AudioBlock>,
    oldest: Receiver<AudioBlock>,
    counters: Arc<Counters>,
}

impl BlockSink {
    pub fn bounded(capacity_blocks: usize) -> (Self, Receiver<AudioBlock>) {
        let (tx, rx) = bounded(capacity_blocks.max(1));
        let sink = Self {
            tx,
            oldest: rx.clone(),
            counters: Arc::new(Counters::default()),
        };
        (sink, rx)
    }

    pub fn counters(&self) -> &Arc<Counters> {
        &self.counters
    }

    pub fn send(&self, mut block: AudioBlock) {
        loop {
            match self.tx.try_send(block) {
                Ok(()) => return,
                Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(back)) => {
                    block = back;
                    if self.oldest.try_recv().is_ok() {
                        self.counters.overruns.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
        }
    }
}

pub trait AudioSource: Send {
    /// Opens the device and starts delivering blocks to `sink`. Returns once audio is flowing or
    /// the device could not be opened.
    fn start(&mut self, sink: BlockSink) -> Result<()>;
    /// Stops delivering blocks. Safe to call twice.
    fn stop(&mut self) -> Result<()>;
    fn track(&self) -> TrackKind;
}

/// The system-audio source for this OS. Every backend needs the `system` feature.
pub fn default_system_source() -> Result<Box<dyn AudioSource>> {
    #[cfg(all(feature = "system", target_os = "linux"))]
    {
        Ok(Box::new(linux::LinuxSystemSource::default_sink_monitor()?))
    }
    #[cfg(all(feature = "system", target_os = "macos"))]
    {
        Ok(Box::new(macos::ProcessTapSource::new()?))
    }
    #[cfg(all(feature = "system", target_os = "windows"))]
    {
        Ok(Box::new(windows::LoopbackSource::default_output()?))
    }
    #[cfg(not(all(
        feature = "system",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    )))]
    {
        Err(CaptureError::Unsupported(
            "system audio capture is not built into this binary",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(tag: f32) -> AudioBlock {
        AudioBlock {
            samples: vec![tag],
            captured_at: Instant::now(),
        }
    }

    #[test]
    fn a_full_sink_drops_the_oldest_block_and_counts_it() {
        let (sink, rx) = BlockSink::bounded(2);
        for tag in [1.0, 2.0, 3.0, 4.0] {
            sink.send(block(tag));
        }
        let kept: Vec<f32> = rx.try_iter().map(|b| b.samples[0]).collect();
        assert_eq!(kept, vec![3.0, 4.0]);
        assert_eq!(sink.counters().overruns.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_sink_with_room_drops_nothing() {
        let (sink, rx) = BlockSink::bounded(4);
        sink.send(block(1.0));
        sink.send(block(2.0));
        assert_eq!(rx.try_iter().count(), 2);
        assert_eq!(sink.counters().overruns.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_gap_opens_once_however_often_it_is_reported_and_closes_with_the_new_device() {
        let counters = Counters::default();
        let t0 = Instant::now();
        counters.open_gap(t0, Some("USB mic".into()), "stream failed");
        counters.open_gap(t0 + std::time::Duration::from_secs(1), Some("other".into()), "again");
        let open = counters.gaps();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].from_device.as_deref(), Some("USB mic"));
        assert_eq!(open[0].reason, "stream failed");
        assert_eq!(open[0].end, None);

        let back = t0 + std::time::Duration::from_secs(3);
        counters.close_gap(back, Some("Built-in mic".into()));
        counters.close_gap(back + std::time::Duration::from_secs(9), Some("ignored".into()));
        let closed = counters.gaps();
        assert_eq!(closed[0].end, Some(back));
        assert_eq!(closed[0].to_device.as_deref(), Some("Built-in mic"));

        counters.open_gap(back + std::time::Duration::from_secs(10), None, "second");
        assert_eq!(counters.gaps().len(), 2, "a closed gap makes room for the next");
    }

    #[test]
    fn manifest_gaps_are_offsets_from_the_start_and_an_open_gap_ends_at_the_stop() {
        use std::time::Duration;
        let t0 = Instant::now();
        let s = |secs: u64| t0 + Duration::from_secs(secs);
        let gaps = vec![
            DeviceGap {
                start: s(10),
                end: Some(s(14)),
                from_device: Some("USB mic".into()),
                to_device: Some("Built-in mic".into()),
                reason: "unplugged".into(),
                last_reason: None,
            },
            DeviceGap {
                start: s(50),
                end: None,
                from_device: Some("Built-in mic".into()),
                to_device: None,
                reason: "failed".into(),
                last_reason: Some("permission denied".into()),
            },
        ];
        let out = manifest_gaps(&gaps, t0, s(60));
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].start_ms, out[0].end_ms), (10_000, 14_000));
        assert_eq!(out[0].to_device.as_deref(), Some("Built-in mic"));
        assert_eq!((out[1].start_ms, out[1].end_ms), (50_000, 60_000), "closed at the stop time");
        assert_eq!(out[1].to_device, None);
        assert_eq!(out[1].reason, "failed");
        assert_eq!(out[0].last_reason, None);
        assert_eq!(out[1].last_reason.as_deref(), Some("permission denied"));
    }

    #[test]
    fn a_gap_that_closed_after_the_stop_time_ends_at_the_stop_time() {
        use std::time::Duration;
        let t0 = Instant::now();
        let s = |secs: u64| t0 + Duration::from_secs(secs);
        let gap = DeviceGap {
            start: s(8),
            end: Some(s(12)),
            from_device: None,
            to_device: Some("Headset".into()),
            reason: "unplugged".into(),
            last_reason: None,
        };
        let late = DeviceGap { start: s(11), end: Some(s(13)), ..gap.clone() };
        let out = manifest_gaps(&[gap, late], t0, s(10));
        assert_eq!((out[0].start_ms, out[0].end_ms), (8_000, 10_000), "cut at the stop");
        assert_eq!((out[1].start_ms, out[1].end_ms), (10_000, 10_000), "one that began after it is empty, never inverted");
    }

    #[test]
    fn a_gap_whose_reason_changes_keeps_both_reasons() {
        let counters = Counters::default();
        let t0 = Instant::now();
        counters.open_gap(t0, Some("USB mic".into()), "device unplugged");
        counters.reopen_failed(t0, "no microphone found");
        counters.reopen_failed(t0, "permission denied");
        let gap = &counters.gaps()[0];
        assert_eq!(gap.reason, "device unplugged", "the first reason stays");
        assert_eq!(gap.last_reason.as_deref(), Some("permission denied"), "the latest is kept beside it");
        counters.reopen_failed(t0, "device unplugged");
        assert_eq!(counters.gaps()[0].last_reason, None, "back to the first reason: nothing else to say");
    }

    #[test]
    fn reopen_failures_are_logged_when_the_reason_changes_and_once_a_minute_otherwise() {
        use std::time::Duration;
        let counters = Counters::default();
        let t0 = Instant::now();
        counters.open_gap(t0, None, "device unplugged");
        for n in 0..100 {
            counters.reopen_failed(t0 + Duration::from_millis(n * 500), "no microphone found");
        }
        assert_eq!(counters.take_retry_log(), vec!["no microphone found"], "100 retries in 50 s: one line");
        assert!(counters.take_retry_log().is_empty(), "handed over once");

        counters.reopen_failed(t0 + Duration::from_secs(51), "permission denied");
        counters.reopen_failed(t0 + Duration::from_secs(52), "permission denied");
        assert_eq!(counters.take_retry_log(), vec!["permission denied"], "a new reason is logged at once");

        counters.reopen_failed(t0 + Duration::from_secs(52) + RETRY_LOG_EVERY, "permission denied");
        assert_eq!(counters.take_retry_log(), vec!["permission denied"], "the same reason again after a minute");
        counters.reopen_failed(t0 + Duration::from_secs(53) + RETRY_LOG_EVERY, "no microphone found");
        assert_eq!(counters.take_retry_log(), vec!["no microphone found"], "going back to an old reason is a change");
    }

    #[test]
    fn a_new_gap_starts_its_retry_log_afresh() {
        let counters = Counters::default();
        let t0 = Instant::now();
        counters.open_gap(t0, None, "first");
        counters.reopen_failed(t0, "no microphone found");
        counters.close_gap(t0, None);
        counters.open_gap(t0, None, "second");
        counters.reopen_failed(t0, "no microphone found");
        assert_eq!(counters.take_retry_log(), vec!["no microphone found", "no microphone found"]);
    }

    #[test]
    fn closing_with_no_open_gap_does_nothing() {
        let counters = Counters::default();
        counters.close_gap(Instant::now(), Some("x".into()));
        assert!(counters.gaps().is_empty());
    }

    #[test]
    fn counters_hand_over_their_notes_once() {
        let counters = Counters::default();
        counters.note("mic restarted");
        counters.note("second");
        assert_eq!(counters.take_notes(), vec!["mic restarted", "second"]);
        assert!(counters.take_notes().is_empty());
        assert!(!counters.failed());
        counters.mark_failed();
        assert!(counters.failed());
    }
}
