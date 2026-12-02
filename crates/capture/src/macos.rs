//! macOS system audio: a Core Audio process tap (macOS 14.2+). Decisions D10 A (the whole output
//! mix) and D11 A (14.2 is the floor).
//!
//! A global stereo tap that excludes this process feeds an aggregate device; an IO proc on that
//! device hands each buffer to [`TapCtx`], which mixes it to mono, resamples it to 48 kHz and
//! pushes a stamped block into the sink.
//!
//! The app needs `NSAudioCaptureUsageDescription` in `app/src-tauri/Info.plist` (Task 13 creates
//! that file). When the user has not granted "System Audio Recording", Core Audio delivers
//! zero-filled buffers and no error (plan A8); the silence detector in the recording loop is what
//! reports it.

use std::thread::{self, JoinHandle};
use std::time::Instant;

use cidre::{cat, cf, core_audio as ca, ns, os};
use crossbeam_channel::{Receiver, Sender, bounded};
use recorder_core::naming::TrackKind;

use ca::aggregate_device_keys as agg_keys;
use ca::sub_device_keys as sub_keys;

use crate::mic::{StreamClock, To48k, downmix_to_mono, planar_to_mono};
use crate::{AudioBlock, AudioSource, BlockSink, CaptureError, Result};

/// `CATapDescription` exists from 12.0, but a process tap that works needs 14.2.
const MIN_OS: (isize, isize) = (14, 2);

fn device_error(what: &str, e: impl std::fmt::Debug) -> CaptureError {
    CaptureError::Device(format!("{what}: {e:?}"))
}

fn os_at_least(version: (isize, isize), minimum: (isize, isize)) -> bool {
    version >= minimum
}

/// The whole output mix, tapped. Opens on a worker thread that owns every Core Audio object.
pub struct ProcessTapSource {
    worker: Option<Worker>,
}

struct Worker {
    stop: Sender<()>,
    handle: JoinHandle<()>,
}

impl ProcessTapSource {
    /// Fails on a macOS older than 14.2, where the tap does not exist.
    pub fn new() -> Result<Self> {
        let version = ns::ProcessInfo::current().os_version();
        if !os_at_least((version.major, version.minor), MIN_OS) {
            return Err(CaptureError::Device(format!(
                "system audio capture needs macOS {}.{} or newer (this is {}.{})",
                MIN_OS.0, MIN_OS.1, version.major, version.minor
            )));
        }
        Ok(Self { worker: None })
    }
}

impl AudioSource for ProcessTapSource {
    fn start(&mut self, sink: BlockSink) -> Result<()> {
        if self.worker.is_some() {
            return Err(CaptureError::Device("system audio already started".into()));
        }
        let (ready_tx, ready_rx) = bounded::<Result<()>>(1);
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let handle = thread::Builder::new()
            .name("system-capture".into())
            .spawn(move || run(sink, ready_tx, stop_rx))
            .map_err(|e| device_error("could not start the capture thread", e))?;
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
                Err(CaptureError::Device("the capture thread ended before it opened".into()))
            }
        }
    }

    fn stop(&mut self) -> Result<()> {
        if let Some(worker) = self.worker.take() {
            let _ = worker.stop.send(());
            worker
                .handle
                .join()
                .map_err(|_| CaptureError::Device("the capture thread panicked".into()))?;
        }
        Ok(())
    }

    fn track(&self) -> TrackKind {
        TrackKind::Meeting
    }
}

fn run(sink: BlockSink, ready: Sender<Result<()>>, stop: Receiver<()>) {
    let session = match Session::open(sink) {
        Ok(session) => session,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    // Returns on a stop request, or when the source is dropped without one.
    let _ = stop.recv();
    drop(session);
}

/// Everything that must outlive the running device. Fields drop in declaration order: the device
/// stops first, then the callback context it was calling, then the tap.
struct Session {
    _started: ca::hardware::StartedDevice<ca::AggregateDevice>,
    _ctx: Box<TapCtx>,
    _tap: ca::hardware_tapping::TapGuard,
}

impl Session {
    fn open(sink: BlockSink) -> Result<Self> {
        let output_device = ca::System::default_output_device()
            .map_err(|e| device_error("no default output device to capture", e))?;
        let output_uid = output_device
            .uid()
            .map_err(|e| device_error("could not read the output device id", e))?;
        let sub_device =
            cf::DictionaryOf::with_keys_values(&[sub_keys::uid()], &[output_uid.as_type_ref()]);

        let tap_desc = ca::TapDesc::with_stereo_global_tap_excluding_processes(&excluded_processes());
        let tap = tap_desc
            .create_process_tap()
            .map_err(|e| device_error("could not create the system audio tap", e))?;
        let tap_uid = tap
            .uid()
            .map_err(|e| device_error("could not read the tap id", e))?;
        let sub_tap =
            cf::DictionaryOf::with_keys_values(&[sub_keys::uid()], &[tap_uid.as_type_ref()]);

        let dict = cf::DictionaryOf::with_keys_values(
            &[
                agg_keys::is_private(),
                agg_keys::is_stacked(),
                agg_keys::tap_auto_start(),
                agg_keys::name(),
                agg_keys::main_sub_device(),
                agg_keys::uid(),
                agg_keys::sub_device_list(),
                agg_keys::tap_list(),
            ],
            &[
                cf::Boolean::value_true().as_type_ref(),
                cf::Boolean::value_false(),
                cf::Boolean::value_true(),
                cf::str!(c"Bruha Recorder Tap"),
                &output_uid,
                &cf::Uuid::new().to_cf_string(),
                &cf::ArrayOf::from_slice(&[sub_device.as_ref()]),
                &cf::ArrayOf::from_slice(&[sub_tap.as_ref()]),
            ],
        );
        let agg_device = ca::AggregateDevice::with_desc(&dict)
            .map_err(|e| device_error("could not create the capture device", e))?;

        let asbd = tap
            .asbd()
            .map_err(|e| device_error("could not read the tap format", e))?;
        let is_float32 = asbd.format == cat::AudioFormat::LINEAR_PCM
            && asbd.format_flags.contains(cat::AudioFormatFlags::IS_FLOAT)
            && asbd.bits_per_channel == 32;
        if !is_float32 {
            return Err(CaptureError::Device(format!(
                "the system audio tap is not 32-bit float audio ({asbd:?})"
            )));
        }
        let mut ctx = Box::new(TapCtx {
            sink,
            clock: StreamClock::default(),
            resampler: To48k::new(asbd.sample_rate as u32)?,
            dead: false,
        });

        let proc_id = agg_device
            .create_io_proc_id(io_proc, Some(&mut *ctx))
            .map_err(|e| device_error("could not attach the audio callback", e))?;
        let started = ca::device_start(agg_device, Some(proc_id))
            .map_err(|e| device_error("could not start system audio capture", e))?;
        Ok(Self { _started: started, _ctx: ctx, _tap: tap })
    }
}

/// This app is left out of the mix. A process that has never touched Core Audio has no process
/// object (the lookup gives object 0 or an error); it plays nothing, so nothing is excluded.
fn excluded_processes() -> cidre::arc::R<ns::Array<ns::Number>> {
    let pid = std::process::id() as i32;
    match ca::Process::with_pid(pid) {
        Ok(process) if process.0.0 != 0 => {
            let id = ns::Number::with_u32(process.0.0);
            ns::Array::from_slice(&[&*id])
        }
        _ => ns::Array::new(),
    }
}

extern "C" fn io_proc(
    _device: ca::Device,
    _now: &cat::AudioTimeStamp,
    input_data: &cat::AudioBufList<1>,
    _input_time: &cat::AudioTimeStamp,
    _output_data: &mut cat::AudioBufList<1>,
    _output_time: &cat::AudioTimeStamp,
    ctx: Option<&mut TapCtx>,
) -> os::Status {
    if let Some(ctx) = ctx {
        ctx.handle(input_data, Instant::now());
    }
    Default::default()
}

/// State the IO callback owns.
struct TapCtx {
    sink: BlockSink,
    clock: StreamClock,
    resampler: To48k,
    /// The resampler failed: the track stops getting audio and the manifest says why.
    dead: bool,
}

impl TapCtx {
    fn handle(&mut self, list: &cat::AudioBufList<1>, arrived: Instant) {
        if self.dead {
            return;
        }
        let Some(mono) = mono_from(list) else { return };
        match self.resampler.process(&mono) {
            Ok(samples) if !samples.is_empty() => {
                let captured_at = self.clock.stamp(arrived, samples.len());
                self.sink.send(AudioBlock { samples, captured_at });
            }
            Ok(_) => {}
            Err(e) => {
                self.dead = true;
                self.sink
                    .counters()
                    .note(format!("system audio stopped after a resampling error: {e}"));
                self.sink.counters().mark_failed();
            }
        }
    }
}

/// Mixes a Core Audio buffer list down to one channel. One buffer is interleaved audio (its
/// `number_channels` says how many); several are one plane per channel.
fn mono_from(list: &cat::AudioBufList<1>) -> Option<Vec<f32>> {
    let count = list.number_buffers as usize;
    let first = list.buffers.as_ptr();
    let buffers: Vec<(usize, &[f32])> = (0..count)
        .filter_map(|i| {
            // SAFETY: Core Audio allocated `number_buffers` entries after the count, and `first`
            // points at the first. The type only declares room for one, so a planar list is read
            // through the pointer, never through the array.
            let buf = unsafe { &*first.add(i) };
            if buf.data.is_null() || buf.data_bytes_size == 0 {
                return None;
            }
            let frames = buf.data_bytes_size as usize / std::mem::size_of::<f32>();
            // SAFETY: the tap format was checked to be 32-bit float, and the buffer is valid for
            // this callback.
            let samples = unsafe { std::slice::from_raw_parts(buf.data as *const f32, frames) };
            Some((buf.number_channels as usize, samples))
        })
        .collect();
    match buffers.as_slice() {
        [] => None,
        [(channels, interleaved)] => Some(downmix_to_mono(interleaved, *channels)),
        planes => {
            let planes: Vec<&[f32]> = planes.iter().map(|(_, samples)| *samples).collect();
            Some(planar_to_mono(&planes))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn buf(channels: u32, samples: &mut [f32]) -> cat::AudioBuf {
        cat::AudioBuf {
            number_channels: channels,
            data_bytes_size: std::mem::size_of_val(samples) as u32,
            data: samples.as_mut_ptr().cast(),
        }
    }

    fn ctx(sink: BlockSink) -> TapCtx {
        TapCtx {
            sink,
            clock: StreamClock::default(),
            resampler: To48k::new(48_000).unwrap(),
            dead: false,
        }
    }

    #[test]
    fn the_tap_needs_macos_14_2() {
        assert!(!os_at_least((14, 1), MIN_OS));
        assert!(!os_at_least((13, 9), MIN_OS));
        assert!(os_at_least((14, 2), MIN_OS));
        assert!(os_at_least((15, 0), MIN_OS));
    }

    #[test]
    fn an_interleaved_stereo_buffer_becomes_mono() {
        let mut samples = [1.0, 0.0, 0.5, 0.5];
        let list = cat::AudioBufList::<1> {
            number_buffers: 1,
            buffers: [buf(2, &mut samples)],
        };
        assert_eq!(mono_from(&list), Some(vec![0.5, 0.5]));
    }

    #[test]
    fn one_buffer_per_channel_becomes_mono() {
        let mut left = [1.0, 0.0];
        let mut right = [0.0, 0.0];
        let list = cat::AudioBufList::<2> {
            number_buffers: 2,
            buffers: [buf(1, &mut left), buf(1, &mut right)],
        };
        // SAFETY: a two-buffer list read as a one-buffer list, the way Core Audio hands it over.
        let as_one: &cat::AudioBufList<1> = unsafe { &*std::ptr::from_ref(&list).cast() };
        assert_eq!(mono_from(as_one), Some(vec![0.5, 0.0]));
    }

    #[test]
    fn an_empty_buffer_list_makes_no_audio() {
        let list = cat::AudioBufList::<1> {
            number_buffers: 0,
            buffers: [buf(2, &mut [])],
        };
        assert_eq!(mono_from(&list), None);
    }

    #[test]
    fn a_callback_pushes_a_stamped_block_into_the_sink() {
        let (sink, rx) = BlockSink::bounded(4);
        let mut ctx = ctx(sink);
        let mut samples = [0.25f32; 960];
        let list = cat::AudioBufList::<1> {
            number_buffers: 1,
            buffers: [buf(1, &mut samples)],
        };
        let t0 = Instant::now();
        ctx.handle(&list, t0 + Duration::from_millis(20));
        let block = rx.try_recv().expect("a block");
        assert_eq!(block.samples.len(), 960);
        assert_eq!(block.captured_at, t0);
    }
}
