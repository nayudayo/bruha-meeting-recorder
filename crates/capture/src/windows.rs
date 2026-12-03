//! Windows system audio: WASAPI loopback of the default output device. Decision D10 A: the whole
//! output mix.
//!
//! cpal turns on loopback by itself when an output device is opened as an input (cpal 0.18.2
//! `host/wasapi/device.rs`: `AUDCLNT_STREAMFLAGS_LOOPBACK` is added when the device's data flow is
//! render), so this reuses the cpal worker the microphone runs on, including its reopen and
//! stall handling. WASAPI loopback delivers no packets while nothing plays; the stream clock
//! re-anchors after that gap and the aligner fills it with silence.
//!
//! The plan names the `wasapi` crate as the fallback if cpal refuses. It is not built: the cpal
//! source shows no refusal path, and a second backend nobody can run is dead weight until the
//! Windows smoke (Task 12 step 4) shows cpal failing.
//!
//! The worker is [`crate::recover::SupervisedSource`]: when the default output changes or goes
//! away, cpal ends the stream and the worker reopens it on the new default, for the whole
//! recording. The span between is silence in the meeting track.

use recorder_core::naming::TrackKind;

use crate::mic::device::CpalSource;
use crate::{AudioSource, BlockSink, Result};

/// The default output device, recorded as it plays.
pub struct LoopbackSource(CpalSource);

impl LoopbackSource {
    /// Checks that a default output device exists and reports a configuration, so a machine with
    /// no output fails before the recording starts.
    pub fn default_output() -> Result<Self> {
        CpalSource::default_loopback().map(Self)
    }
}

impl AudioSource for LoopbackSource {
    fn start(&mut self, sink: BlockSink) -> Result<()> {
        self.0.start(sink)
    }

    fn stop(&mut self) -> Result<()> {
        self.0.stop()
    }

    fn track(&self) -> TrackKind {
        TrackKind::Meeting
    }
}
