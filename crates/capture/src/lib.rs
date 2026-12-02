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

pub use crossbeam_channel::{Receiver, RecvTimeoutError};
use crossbeam_channel::{Sender, TrySendError, bounded};
use recorder_core::naming::TrackKind;

pub mod align;
pub mod mic;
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

/// What a source reports back besides audio. The recording reads it once the source has stopped.
#[derive(Debug, Default)]
pub struct Counters {
    /// Blocks dropped because the consumer fell behind (the aligner fills the span with silence).
    pub overruns: AtomicU64,
    /// Times a source reopened its device after a stream error.
    pub reopens: AtomicU64,
    failed: AtomicBool,
    notes: Mutex<Vec<String>>,
}

impl Counters {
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
