//! Linux system audio: the PulseAudio (or PipeWire's PulseAudio server) monitor of the default
//! sink, which carries everything the machine plays. Decision D10 A: the whole output mix.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded};
use libpulse_binding::context::{Context, FlagSet as ContextFlags, State as ContextState};
use libpulse_binding::def::BufferAttr;
use libpulse_binding::mainloop::standard::{IterateResult, Mainloop};
use libpulse_binding::operation::State as OperationState;
use libpulse_binding::proplist::{Proplist, properties};
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;
use recorder_core::naming::TrackKind;

use crate::mic::StreamClock;
use crate::{AudioBlock, AudioSource, BlockSink, CaptureError, Result, SAMPLE_RATE};

const APP_NAME: &str = "Bruha Recorder";
/// Each read returns this much audio.
const BLOCK_MS: u32 = 20;
const BLOCK_SAMPLES: usize = (SAMPLE_RATE * BLOCK_MS / 1000) as usize;
const BYTES_PER_SAMPLE: usize = 4;
/// How long `stop` waits for the capture thread. A read on a suspended sink can block until audio
/// plays again, so the wait is bounded.
const STOP_WAIT: Duration = Duration::from_secs(2);

fn pulse_error(what: &str, e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Device(format!("{what}: {e}"))
}

pub struct LinuxSystemSource {
    monitor: String,
    worker: Option<Worker>,
}

struct Worker {
    stop: Arc<AtomicBool>,
    done: Receiver<()>,
    handle: JoinHandle<()>,
    counters: Arc<crate::Counters>,
}

impl LinuxSystemSource {
    /// Looks up the default sink and targets its monitor source.
    pub fn default_sink_monitor() -> Result<Self> {
        let sink = default_sink_name()?;
        Ok(Self {
            monitor: format!("{sink}.monitor"),
            worker: None,
        })
    }

    pub fn monitor_name(&self) -> &str {
        &self.monitor
    }
}

/// Asks the server for its default sink with a short-lived connection.
fn default_sink_name() -> Result<String> {
    server_defaults()?
        .0
        .filter(|n| !n.is_empty())
        .ok_or_else(|| CaptureError::Device("PulseAudio reports no default output device".into()))
}

/// The PulseAudio server's default source (the input a new recording stream gets), `None` when the
/// server cannot be reached. cpal's ALSA host calls the input "alsa:default" whatever the user
/// picks, so the microphone worker asks the server to see a change of default input.
pub(crate) fn default_source_name() -> Option<String> {
    server_defaults().ok()?.1.filter(|n| !n.is_empty())
}

/// The server's default sink and default source, over a short-lived connection.
fn server_defaults() -> Result<(Option<String>, Option<String>)> {
    let mut proplist = Proplist::new().ok_or_else(|| CaptureError::Device("PulseAudio proplist".into()))?;
    proplist
        .set_str(properties::APPLICATION_NAME, APP_NAME)
        .map_err(|_| CaptureError::Device("PulseAudio proplist".into()))?;
    let mut mainloop =
        Mainloop::new().ok_or_else(|| CaptureError::Device("PulseAudio mainloop".into()))?;
    let mut context = Context::new_with_proplist(&mainloop, "bruha-recorder-probe", &proplist)
        .ok_or_else(|| CaptureError::Device("PulseAudio context".into()))?;
    context
        .connect(None, ContextFlags::NOFLAGS, None)
        .map_err(|e| pulse_error("could not reach PulseAudio", e))?;

    let deadline = Instant::now() + PROBE_DEADLINE;
    loop {
        iterate(&mut mainloop, deadline)?;
        match context.get_state() {
            ContextState::Ready => break,
            ContextState::Failed | ContextState::Terminated => {
                return Err(CaptureError::Device(
                    "PulseAudio is not running or refused the connection".into(),
                ));
            }
            _ => {}
        }
    }

    let answer = std::rc::Rc::new(std::cell::RefCell::new((None::<String>, None::<String>)));
    let slot = answer.clone();
    let operation = context.introspect().get_server_info(move |info| {
        *slot.borrow_mut() = (
            info.default_sink_name.as_ref().map(|n| n.to_string()),
            info.default_source_name.as_ref().map(|n| n.to_string()),
        );
    });
    while operation.get_state() == OperationState::Running {
        iterate(&mut mainloop, deadline)?;
    }
    context.disconnect();

    let defaults = answer.borrow().clone();
    Ok(defaults)
}

/// How long one probe of the server may take. The microphone worker probes every few seconds and
/// Stop joins that worker, so a stalled sound server must cost at most this, never a hang.
const PROBE_DEADLINE: Duration = Duration::from_millis(500);
const PROBE_STEP: Duration = Duration::from_millis(5);

/// One non-blocking turn of the main loop, giving up once `deadline` has passed.
fn iterate(mainloop: &mut Mainloop, deadline: Instant) -> Result<()> {
    if Instant::now() >= deadline {
        return Err(CaptureError::Device("PulseAudio did not answer in time".into()));
    }
    match mainloop.iterate(false) {
        IterateResult::Success(0) => {
            thread::sleep(PROBE_STEP);
            Ok(())
        }
        IterateResult::Success(_) => Ok(()),
        IterateResult::Quit(_) | IterateResult::Err(_) => {
            Err(CaptureError::Device("the PulseAudio connection closed".into()))
        }
    }
}

impl AudioSource for LinuxSystemSource {
    fn start(&mut self, sink: BlockSink) -> Result<()> {
        if self.worker.is_some() {
            return Err(CaptureError::Device("system audio already started".into()));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = bounded::<Result<()>>(1);
        let (done_tx, done_rx) = bounded::<()>(1);
        let monitor = self.monitor.clone();
        let counters = sink.counters().clone();
        let thread_stop = stop.clone();
        let handle = thread::Builder::new()
            .name("system-capture".into())
            .spawn(move || {
                run(&monitor, &sink, &thread_stop, &ready_tx);
                let _ = done_tx.send(());
            })
            .map_err(|e| pulse_error("could not start the capture thread", e))?;
        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.worker = Some(Worker { stop, done: done_rx, handle, counters });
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
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        worker.stop.store(true, Ordering::SeqCst);
        if worker.done.recv_timeout(STOP_WAIT).is_ok() {
            worker
                .handle
                .join()
                .map_err(|_| CaptureError::Device("the capture thread panicked".into()))
        } else {
            // The read is blocked on a suspended sink. The thread ends with the process; waiting
            // for it here would hang the stop. Say so in the manifest warnings.
            worker.counters.note(format!(
                "system audio capture did not stop within {} s; its thread was left to end with the process",
                STOP_WAIT.as_secs()
            ));
            Ok(())
        }
    }

    fn track(&self) -> TrackKind {
        TrackKind::Meeting
    }
}

fn run(monitor: &str, sink: &BlockSink, stop: &AtomicBool, ready: &Sender<Result<()>>) {
    let spec = Spec {
        format: Format::F32le,
        channels: 1,
        rate: SAMPLE_RATE,
    };
    let fragment_bytes = (BLOCK_SAMPLES * BYTES_PER_SAMPLE) as u32;
    let attr = BufferAttr {
        maxlength: u32::MAX,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: fragment_bytes,
    };
    let opened = Simple::new(
        None,
        APP_NAME,
        Direction::Record,
        Some(monitor),
        "meeting audio",
        &spec,
        None,
        Some(&attr),
    );
    let simple = match opened {
        Ok(simple) => simple,
        Err(e) => {
            let _ = ready.send(Err(pulse_error(
                &format!("could not record from {monitor}"),
                e,
            )));
            return;
        }
    };
    let _ = ready.send(Ok(()));

    let mut clock = StreamClock::default();
    let mut bytes = vec![0u8; fragment_bytes as usize];
    while !stop.load(Ordering::SeqCst) {
        if let Err(e) = simple.read(&mut bytes) {
            sink.counters().note(format!("system audio read failed: {e}"));
            sink.counters().mark_failed();
            return;
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let samples: Vec<f32> = bytes
            .chunks_exact(BYTES_PER_SAMPLE)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let captured_at = clock.stamp(Instant::now(), samples.len());
        sink.send(AudioBlock { samples, captured_at });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run with `scripts/docker-run.sh --audio -- cargo test -p capture --features mic,system -- --ignored --test-threads=1 probe`.
    #[test]
    #[ignore = "needs the PulseAudio test server that scripts/docker-run.sh --audio starts"]
    fn probe_of_a_reachable_server_answers_within_its_deadline() {
        let started = Instant::now();
        let (_, source) = server_defaults().expect("the test server answers");
        assert!(started.elapsed() < PROBE_DEADLINE, "took {:?}", started.elapsed());
        assert!(source.is_some_and(|s| !s.is_empty()), "the test server has a default source");
    }

    #[test]
    #[ignore = "sets PULSE_SERVER; run alone with --test-threads=1"]
    fn probe_of_a_server_that_never_answers_gives_up_at_the_deadline() {
        let dir = std::env::temp_dir().join(format!("probe-stall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("native");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let _held = thread::spawn(move || listener.accept().map(|(stream, _)| stream));
        let before = std::env::var_os("PULSE_SERVER");
        // SAFETY: the test is ignored by default and run single-threaded, so nothing reads the
        // environment concurrently.
        unsafe { std::env::set_var("PULSE_SERVER", format!("unix:{}", path.display())) };

        let started = Instant::now();
        let result = server_defaults();
        let took = started.elapsed();

        unsafe {
            match before {
                Some(v) => std::env::set_var("PULSE_SERVER", v),
                None => std::env::remove_var("PULSE_SERVER"),
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(result.is_err(), "a silent server cannot answer: {result:?}");
        assert!(took < PROBE_DEADLINE + Duration::from_millis(300), "gave up after {took:?}");
    }

    #[test]
    fn probe_without_a_reachable_server_returns_inside_its_deadline() {
        // No PulseAudio server in the plain test container: the connect is refused. With one
        // present the probe answers. Either way it returns inside its deadline.
        let started = Instant::now();
        let _ = server_defaults();
        assert!(started.elapsed() < PROBE_DEADLINE + Duration::from_millis(300), "took {:?}", started.elapsed());
    }
}
