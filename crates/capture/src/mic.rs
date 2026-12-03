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

/// Averages one slice per channel (non-interleaved audio) down to one channel. Planes of unequal
/// length are cut to the shortest.
pub fn planar_to_mono(planes: &[&[f32]]) -> Vec<f32> {
    let Some(frames) = planes.iter().map(|p| p.len()).min() else {
        return Vec::new();
    };
    (0..frames)
        .map(|i| planes.iter().map(|p| p[i]).sum::<f32>() / planes.len() as f32)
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

/// The cpal backend behind the microphone and the Windows loopback, run by
/// [`SupervisedSource`](crate::recover::SupervisedSource). `pub(crate)` so
/// `windows::LoopbackSource` reuses the reopen and stall handling instead of copying it.
#[cfg(feature = "mic")]
pub(crate) mod device {
    use std::time::Instant;

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{
        ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig,
    };
    use crossbeam_channel::Sender;
    use recorder_core::naming::TrackKind;

    use super::{StreamClock, To48k, downmix_to_mono};
    use crate::recover::{Backend, Device, StreamEvent, SupervisedSource};
    use crate::{AudioBlock, BlockSink, CaptureError, Result};

    /// Which cpal device a worker records from.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Endpoint {
        /// The default input device (the microphone).
        Microphone,
        /// The default output device opened as an input. On WASAPI cpal turns that into loopback
        /// capture of everything the machine plays.
        Loopback,
    }

    impl Endpoint {
        /// What the user would call the device, for messages and manifest warnings.
        fn noun(self) -> &'static str {
            match self {
                Endpoint::Microphone => "microphone",
                Endpoint::Loopback => "system audio",
            }
        }

        fn track(self) -> TrackKind {
            match self {
                Endpoint::Microphone => TrackKind::Mic,
                Endpoint::Loopback => TrackKind::Meeting,
            }
        }

        fn device(self) -> Result<cpal::Device> {
            let host = cpal::default_host();
            let device = match self {
                Endpoint::Microphone => host.default_input_device(),
                Endpoint::Loopback => host.default_output_device(),
            };
            device.ok_or(match self {
                Endpoint::Microphone => CaptureError::NoMicrophone,
                Endpoint::Loopback => {
                    CaptureError::Device("no default output device to capture".into())
                }
            })
        }

        fn config(self, device: &cpal::Device) -> Result<SupportedStreamConfig> {
            let supported = match self {
                Endpoint::Microphone => device.default_input_config(),
                Endpoint::Loopback => device.default_output_config(),
            };
            supported.map_err(|e| CaptureError::Device(format!("{} config: {e}", self.noun())))
        }
    }

    /// A cpal device, opened by the supervisor on its worker thread (a cpal stream is not `Send`
    /// on every platform) and reopened whenever it goes away.
    pub struct CpalBackend {
        endpoint: Endpoint,
    }

    pub type CpalSource = SupervisedSource<CpalBackend>;

    /// The default microphone.
    pub type MicSource = CpalSource;

    impl CpalSource {
        /// Checks that a default input device exists and can report a configuration, so a missing
        /// or unusable microphone fails before the recording starts.
        pub fn default_device() -> Result<Self> {
            Self::checked(Endpoint::Microphone)
        }

        /// The same check for the default output device opened as a loopback input.
        #[cfg_attr(not(all(feature = "system", target_os = "windows")), allow(dead_code))]
        pub(crate) fn default_loopback() -> Result<Self> {
            Self::checked(Endpoint::Loopback)
        }

        fn checked(endpoint: Endpoint) -> Result<Self> {
            let device = endpoint.device()?;
            endpoint.config(&device)?;
            Ok(SupervisedSource::new(CpalBackend { endpoint }))
        }
    }

    /// The device as the supervisor tells devices apart: by cpal's id, shown by its name.
    fn describe(device: &cpal::Device) -> Option<Device> {
        let id = device.id().ok()?.to_string();
        let name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| id.clone());
        Some(Device { id, name })
    }

    /// The device a stream on `endpoint` records from. On Linux cpal's ALSA host names the input
    /// "alsa:default" whichever source the user picked in PulseAudio (or PipeWire), so the
    /// microphone is identified by the sound server's default source when it can be read; a stream
    /// already open stays on the source it started on, and this is how the worker sees the change.
    fn identify(endpoint: Endpoint, device: &cpal::Device) -> Option<Device> {
        #[cfg(all(feature = "system", target_os = "linux"))]
        if endpoint == Endpoint::Microphone {
            if let Some(source) = crate::linux::default_source_name() {
                return Some(Device { id: format!("pulse:{source}"), name: source });
            }
        }
        let _ = endpoint;
        describe(device)
    }

    impl Backend for CpalBackend {
        type Stream = Stream;

        fn noun(&self) -> &'static str {
            self.endpoint.noun()
        }

        fn track(&self) -> TrackKind {
            self.endpoint.track()
        }

        fn open(
            &mut self,
            sink: &BlockSink,
            events: &Sender<StreamEvent>,
        ) -> Result<(Stream, Option<Device>)> {
            let device = self.endpoint.device()?;
            let supported = self.endpoint.config(&device)?;
            let format = supported.sample_format();
            let config: StreamConfig = supported.into();
            let noun = self.endpoint.noun();
            let stream = match format {
                SampleFormat::F32 => build::<f32>(noun, &device, config, sink, events),
                SampleFormat::I16 => build::<i16>(noun, &device, config, sink, events),
                SampleFormat::U16 => build::<u16>(noun, &device, config, sink, events),
                other => Err(CaptureError::Device(format!(
                    "{noun} sample format {other} is not supported"
                ))),
            }?;
            stream
                .play()
                .map_err(|e| CaptureError::Device(format!("{noun} could not start: {e}")))?;
            Ok((stream, identify(self.endpoint, &device)))
        }

        fn default_device(&mut self) -> Option<Device> {
            self.endpoint.device().ok().and_then(|d| identify(self.endpoint, &d))
        }
    }

    fn build<T>(
        noun: &str,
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
                    // An xrun or a refused real-time promotion leaves the stream running. A reroute
                    // moves it to the new default by itself; the worker only notes the change.
                    match err.kind() {
                        ErrorKind::Xrun | ErrorKind::RealtimeDenied => {}
                        ErrorKind::DeviceChanged => {
                            let _ = error_events.send(StreamEvent::Rerouted);
                        }
                        _ => {
                            let _ = error_events.send(StreamEvent::Fatal(err.to_string()));
                        }
                    }
                },
                None,
            )
            .map_err(|e| CaptureError::Device(format!("{noun} stream: {e}")))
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
    fn planar_channels_average_to_mono() {
        let left = [1.0, 0.0, 0.5];
        let right = [0.0, 0.0, 0.5];
        assert_eq!(planar_to_mono(&[&left, &right]), vec![0.5, 0.0, 0.5]);
    }

    #[test]
    fn planar_planes_of_unequal_length_use_the_shortest() {
        let long: &[f32] = &[1.0, 1.0, 1.0];
        let short: &[f32] = &[1.0, 1.0];
        assert_eq!(planar_to_mono(&[long, short]), vec![1.0, 1.0]);
    }

    #[test]
    fn no_planes_make_no_samples() {
        assert!(planar_to_mono(&[]).is_empty());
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

    /// cpal's ALSA host calls the input "alsa:default" whichever PulseAudio source is the default
    /// (observed 2026-12-04 in the `--audio` container), so only the sound server's own default
    /// source shows the user's switch. Run with
    /// `scripts/docker-run.sh --audio -- cargo test -p capture --features mic,system -- --ignored pulse_default`.
    #[cfg(all(feature = "mic", feature = "system", target_os = "linux"))]
    #[test]
    #[ignore = "needs the PulseAudio test server that scripts/docker-run.sh --audio starts"]
    fn pulse_default_source_switch_is_noticed_and_the_mic_reopens_on_it() {
        use crate::{AudioSource, BlockSink};

        let pactl = |args: &[&str]| {
            let out = std::process::Command::new("pactl").args(args).output().expect("pactl runs");
            assert!(out.status.success(), "pactl {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        pactl(&["load-module", "module-null-sink", "sink_name=second"]);
        pactl(&["set-default-source", "rec_test.monitor"]);

        let (sink, rx) = BlockSink::bounded(1000);
        let mut mic = MicSource::default_device().expect("a default input in the test server");
        mic.start(sink.clone()).expect("the mic opens");
        rx.recv_timeout(Duration::from_secs(5)).expect("audio flows from the first source");

        pactl(&["set-default-source", "second.monitor"]);
        let limit = Instant::now() + Duration::from_secs(20);
        while sink.counters().gaps().first().is_none_or(|g| g.end.is_none()) {
            assert!(Instant::now() < limit, "the poll never noticed the new default: {:?}", sink.counters().gaps());
            std::thread::sleep(Duration::from_millis(100));
        }
        let gap = sink.counters().gaps().remove(0);
        assert_eq!(gap.from_device.as_deref(), Some("rec_test.monitor"));
        assert_eq!(gap.to_device.as_deref(), Some("second.monitor"));
        while rx.try_recv().is_ok() {}
        rx.recv_timeout(Duration::from_secs(5)).expect("audio flows from the new source");
        mic.stop().unwrap();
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
