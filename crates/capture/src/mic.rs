//! Microphone capture, and the sample helpers every source shares.
//!
//! The helpers (downmix, resample to 48 kHz, stamping) have no native dependency and are always
//! built. [`MicSource`] needs the `mic` feature (cpal).

use std::time::{Duration, Instant};

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

use crate::{CaptureError, Result, SAMPLE_RATE};

/// Averages interleaved frames down to one channel.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    let channels = channels.max(1);
    if channels == 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Input frames the resampler takes per call.
const RESAMPLE_CHUNK_FRAMES: usize = 480;

/// Streaming mono resampler to 48 kHz. A 48 kHz input passes through unchanged. Output lags the
/// input by under a chunk, and the first chunk includes the resampler's own start-up delay.
pub struct To48k {
    inner: Option<Inner>,
}

struct Inner {
    resampler: Fft<f32>,
    pending: Vec<f32>,
    out: Vec<f32>,
}

impl To48k {
    pub fn new(rate_in: u32) -> Result<Self> {
        if rate_in == SAMPLE_RATE {
            return Ok(Self { inner: None });
        }
        let resampler = Fft::<f32>::new(
            rate_in as usize,
            SAMPLE_RATE as usize,
            RESAMPLE_CHUNK_FRAMES,
            1,
            FixedSync::Input,
        )
        .map_err(|e| CaptureError::Resample(e.to_string()))?;
        Ok(Self {
            inner: Some(Inner {
                resampler,
                pending: Vec::new(),
                out: Vec::new(),
            }),
        })
    }

    pub fn process(&mut self, mono: &[f32]) -> Result<Vec<f32>> {
        let Some(inner) = self.inner.as_mut() else {
            return Ok(mono.to_vec());
        };
        inner.pending.extend_from_slice(mono);
        let mut produced_all = Vec::new();
        loop {
            let need = inner.resampler.input_frames_next();
            if inner.pending.len() < need {
                return Ok(produced_all);
            }
            let capacity = inner.resampler.output_frames_max();
            inner.out.resize(capacity, 0.0);
            let input = InterleavedSlice::new(&inner.pending[..need], 1, need)
                .map_err(|e| CaptureError::Resample(e.to_string()))?;
            let mut output = InterleavedSlice::new_mut(&mut inner.out[..], 1, capacity)
                .map_err(|e| CaptureError::Resample(e.to_string()))?;
            let (used, produced) = inner
                .resampler
                .process_into_buffer(&input, &mut output, None)
                .map_err(|e| CaptureError::Resample(e.to_string()))?;
            produced_all.extend_from_slice(&inner.out[..produced]);
            inner.pending.drain(..used);
        }
    }
}

/// A gap this long between where a stream's sample count says a block ends and when it arrived
/// means the device stalled; the clock re-anchors there and the aligner fills the gap.
const RESYNC_AFTER: Duration = Duration::from_millis(200);

fn duration_of(samples: u64) -> Duration {
    Duration::from_nanos((u128::from(samples) * 1_000_000_000 / u128::from(SAMPLE_RATE)) as u64)
}

/// Stamps a stream's blocks with the instant of their first sample. Arrival times jitter by a
/// callback or two, which would read as tiny gaps and overlaps, so blocks are stamped from the
/// stream's own sample count instead and only re-anchored to the wall clock after a stall.
#[derive(Debug, Default)]
pub struct StreamClock {
    anchor: Option<Instant>,
    emitted: u64,
}

impl StreamClock {
    /// `now` is when a block of `samples` samples arrived.
    pub fn stamp(&mut self, now: Instant, samples: usize) -> Instant {
        let end_samples = self.emitted + samples as u64;
        let expected_end = self.anchor.map(|a| a + duration_of(end_samples));
        let stalled = expected_end.is_none_or(|end| {
            now.saturating_duration_since(end) > RESYNC_AFTER
                || end.saturating_duration_since(now) > RESYNC_AFTER
        });
        if stalled {
            self.anchor = Some(
                now.checked_sub(duration_of(end_samples)).unwrap_or(now),
            );
        }
        let start = self.anchor.expect("anchor set above") + duration_of(self.emitted);
        self.emitted = end_samples;
        start
    }
}

#[cfg(feature = "mic")]
pub use device::MicSource;

#[cfg(feature = "mic")]
mod device {
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
    use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
    use recorder_core::naming::TrackKind;

    use super::{StreamClock, To48k, downmix_to_mono};
    use crate::{AudioBlock, AudioSource, BlockSink, CaptureError, Result};

    /// The default input device. Opens on a worker thread, because a cpal stream is not `Send` on
    /// every platform.
    #[derive(Default)]
    pub struct MicSource {
        worker: Option<Worker>,
    }

    struct Worker {
        stop: Sender<()>,
        handle: JoinHandle<()>,
    }

    /// What the stream callbacks tell the worker.
    enum StreamEvent {
        Fatal(String),
    }

    impl MicSource {
        /// Checks that a default input device exists and can report a configuration, so a missing
        /// or unusable microphone fails before the recording starts.
        pub fn default_device() -> Result<Self> {
            let device = cpal::default_host()
                .default_input_device()
                .ok_or(CaptureError::NoMicrophone)?;
            device
                .default_input_config()
                .map_err(|e| CaptureError::Device(format!("microphone config: {e}")))?;
            Ok(Self::default())
        }
    }

    impl AudioSource for MicSource {
        fn start(&mut self, sink: BlockSink) -> Result<()> {
            if self.worker.is_some() {
                return Err(CaptureError::Device("microphone already started".into()));
            }
            let (ready_tx, ready_rx) = bounded::<Result<()>>(1);
            let (stop_tx, stop_rx) = bounded::<()>(1);
            let handle = thread::Builder::new()
                .name("mic-capture".into())
                .spawn(move || run(sink, ready_tx, stop_rx))
                .map_err(|e| CaptureError::Device(format!("could not start the mic thread: {e}")))?;
            match ready_rx.recv() {
                Ok(Ok(())) => {
                    self.worker = Some(Worker { stop: stop_tx, handle });
                    Ok(())
                }
                Ok(Err(e)) => {
                    let _ = handle.join();
                    Err(e)
                }
                Err(_) => {
                    let _ = handle.join();
                    Err(CaptureError::Device("the mic thread ended before it opened".into()))
                }
            }
        }

        fn stop(&mut self) -> Result<()> {
            if let Some(worker) = self.worker.take() {
                let _ = worker.stop.send(());
                worker
                    .handle
                    .join()
                    .map_err(|_| CaptureError::Device("the mic thread panicked".into()))?;
            }
            Ok(())
        }

        fn track(&self) -> TrackKind {
            TrackKind::Mic
        }
    }

    fn run(sink: BlockSink, ready: Sender<Result<()>>, stop: Receiver<()>) {
        let (event_tx, event_rx) = unbounded::<StreamEvent>();
        let mut stream = match open(&sink, &event_tx) {
            Ok(stream) => stream,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let _ = ready.send(Ok(()));

        let mut reopened = false;
        loop {
            select! {
                recv(stop) -> _ => return,
                recv(event_rx) -> event => {
                    let Ok(StreamEvent::Fatal(reason)) = event else { return };
                    drop(stream);
                    if reopened {
                        sink.counters().note(format!("mic stopped after a second device error: {reason}"));
                        sink.counters().mark_failed();
                        return;
                    }
                    reopened = true;
                    sink.counters().reopens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    sink.counters().note(format!(
                        "mic stream restarted after an error ({reason}); the gap is silence"
                    ));
                    // Events queued from the failed stream are stale now.
                    while event_rx.try_recv().is_ok() {}
                    stream = match open(&sink, &event_tx) {
                        Ok(stream) => stream,
                        Err(e) => {
                            sink.counters().note(format!("mic could not be reopened: {e}"));
                            sink.counters().mark_failed();
                            return;
                        }
                    };
                }
            }
        }
    }

    fn open(sink: &BlockSink, events: &Sender<StreamEvent>) -> Result<Stream> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or(CaptureError::NoMicrophone)?;
        let supported = device
            .default_input_config()
            .map_err(|e| CaptureError::Device(format!("microphone config: {e}")))?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, config, sink, events),
            SampleFormat::I16 => build::<i16>(&device, config, sink, events),
            SampleFormat::U16 => build::<u16>(&device, config, sink, events),
            other => Err(CaptureError::Device(format!(
                "microphone sample format {other} is not supported"
            ))),
        }?;
        stream
            .play()
            .map_err(|e| CaptureError::Device(format!("microphone could not start: {e}")))?;
        Ok(stream)
    }

    fn build<T>(
        device: &cpal::Device,
        config: StreamConfig,
        sink: &BlockSink,
        events: &Sender<StreamEvent>,
    ) -> Result<Stream>
    where
        T: SizedSample + Send + 'static,
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels);
        let mut resampler = To48k::new(config.sample_rate)?;
        let mut clock = StreamClock::default();
        let data_sink = sink.clone();
        let data_events = events.clone();
        let error_events = events.clone();
        device
            .build_input_stream::<T, _, _>(
                config,
                move |data: &[T], _| {
                    let arrived = Instant::now();
                    let floats: Vec<f32> = data.iter().map(|s| f32::from_sample_(*s)).collect();
                    let mono = downmix_to_mono(&floats, channels);
                    match resampler.process(&mono) {
                        Ok(samples) if !samples.is_empty() => {
                            let captured_at = clock.stamp(arrived, samples.len());
                            data_sink.send(AudioBlock { samples, captured_at });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            let _ = data_events.send(StreamEvent::Fatal(e.to_string()));
                        }
                    }
                },
                move |err| {
                    // A reroute, an xrun or a refused real-time promotion leaves the stream running.
                    if !matches!(
                        err.kind(),
                        ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied
                    ) {
                        let _ = error_events.send(StreamEvent::Fatal(err.to_string()));
                    }
                },
                None,
            )
            .map_err(|e| CaptureError::Device(format!("microphone stream: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, rate: u32, seconds: f32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin())
            .collect()
    }

    /// Single-bin DFT magnitude at `hz`, scaled to the amplitude of a pure tone there.
    fn tone_amplitude(samples: &[f32], rate: u32, hz: f32) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, s) in samples.iter().enumerate() {
            let phase = 2.0 * std::f64::consts::PI * f64::from(hz) * i as f64 / f64::from(rate);
            re += f64::from(*s) * phase.cos();
            im -= f64::from(*s) * phase.sin();
        }
        (2.0 * (re * re + im * im).sqrt() / samples.len() as f64) as f32
    }

    #[test]
    fn stereo_frames_average_to_mono() {
        assert_eq!(downmix_to_mono(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], 2), vec![0.5, 0.5, 0.0]);
    }

    #[test]
    fn mono_input_and_zero_channels_pass_through() {
        assert_eq!(downmix_to_mono(&[0.1, 0.2], 1), vec![0.1, 0.2]);
        assert_eq!(downmix_to_mono(&[0.1, 0.2], 0), vec![0.1, 0.2]);
    }

    #[test]
    fn a_trailing_partial_frame_is_dropped_not_misread() {
        assert_eq!(downmix_to_mono(&[1.0, 1.0, 0.5], 2), vec![1.0]);
    }

    #[test]
    fn a_48k_input_passes_through_unchanged() {
        let mut r = To48k::new(48_000).unwrap();
        let input = sine(440.0, 48_000, 0.1);
        assert_eq!(r.process(&input).unwrap(), input);
    }

    #[test]
    fn a_44k1_second_comes_out_as_about_a_second_of_the_same_tone() {
        let mut r = To48k::new(44_100).unwrap();
        let out = r.process(&sine(1_000.0, 44_100, 1.0)).unwrap();
        assert!(
            (46_000..=48_000).contains(&out.len()),
            "1 s in gave {} samples out (less than one chunk stays buffered)",
            out.len()
        );
        // Skip the start-up delay when measuring the tone.
        let tail = &out[4_800..];
        let amplitude = tone_amplitude(tail, 48_000, 1_000.0);
        assert!((amplitude - 0.5).abs() < 0.05, "1 kHz amplitude {amplitude}");
    }

    #[test]
    fn a_16k_input_is_upsampled_and_keeps_its_tone() {
        let mut r = To48k::new(16_000).unwrap();
        let out = r.process(&sine(500.0, 16_000, 1.0)).unwrap();
        assert!((44_000..=48_000).contains(&out.len()), "{}", out.len());
        let amplitude = tone_amplitude(&out[4_800..], 48_000, 500.0);
        assert!((amplitude - 0.5).abs() < 0.05, "500 Hz amplitude {amplitude}");
    }

    #[test]
    fn feeding_odd_chunk_sizes_gives_the_same_length_as_one_big_feed() {
        let input = sine(440.0, 44_100, 1.0);
        let mut whole = To48k::new(44_100).unwrap();
        let big = whole.process(&input).unwrap().len();
        let mut chunked = To48k::new(44_100).unwrap();
        let small: usize = input
            .chunks(333)
            .map(|c| chunked.process(c).unwrap().len())
            .sum();
        assert_eq!(big, small);
    }

    #[test]
    fn an_unsupported_rate_is_a_resample_error_not_a_panic() {
        assert!(matches!(To48k::new(0), Err(CaptureError::Resample(_))));
    }

    #[test]
    fn the_stream_clock_ignores_arrival_jitter() {
        let t0 = Instant::now();
        let mut clock = StreamClock::default();
        let block = 960;
        // 20 ms blocks arriving 0, 25, 38, 80 ms: jitter, not stalls.
        let first = clock.stamp(t0 + Duration::from_millis(20), block);
        let second = clock.stamp(t0 + Duration::from_millis(45), block);
        let third = clock.stamp(t0 + Duration::from_millis(58), block);
        assert_eq!(second - first, Duration::from_millis(20));
        assert_eq!(third - second, Duration::from_millis(20));
    }

    #[test]
    fn the_stream_clock_reanchors_after_a_stall() {
        let t0 = Instant::now();
        let mut clock = StreamClock::default();
        let first = clock.stamp(t0 + Duration::from_millis(20), 960);
        // The next 20 ms block arrives 3 s later: the stream stalled and the span is a gap.
        let after = clock.stamp(t0 + Duration::from_millis(3_040), 960);
        assert_eq!(first, t0);
        assert_eq!(after, t0 + Duration::from_millis(3_020));
    }
}
