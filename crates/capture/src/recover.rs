//! A device worker that outlives its device.
//!
//! A microphone gets unplugged, a headset is switched on, the OS moves the default input. None of
//! that may end the recording. [`SupervisedSource`] runs a [`Backend`] on its own thread and, when
//! the stream dies, closes it, waits (with backoff) and opens the stream again on whatever input
//! is the default by then, for as long as the recording runs. The time in between is one
//! [`DeviceGap`](crate::DeviceGap) in the source's [`Counters`](crate::Counters); the aligner fills
//! it with silence, so the track stays on the recording clock.
//!
//! The backend is a trait so the logic runs in tests without a sound card. The cpal backend is in
//! [`crate::mic`].
//!
//! How each OS tells us the device changed:
//! - macOS: cpal's Core Audio host registers property listeners for the default input and for the
//!   device being alive. A change of default reroutes the stream ([`StreamEvent::Rerouted`]);
//!   losing the device ends it ([`StreamEvent::Fatal`]).
//! - Windows: cpal's WASAPI host registers an `IMMNotificationClient` and ends the stream with
//!   `StreamInvalidated` or `DeviceNotAvailable` when the default changes or the endpoint goes.
//! - Linux: cpal's ALSA host has no listener. A stream that dies is reopened, and the worker also
//!   asks for the default input every [`Policy::poll_every`] and reopens when it has changed.
//!
//! The poll runs on every OS as a safety net for a change the backend did not report.

use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use recorder_core::naming::TrackKind;

use crate::{AudioSource, BlockSink, CaptureError, Result};

/// What a stream callback tells the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// The stream is dead (device gone, stream invalidated, backend error) and must be rebuilt.
    Fatal(String),
    /// The OS moved the stream to another device by itself. Audio keeps flowing.
    Rerouted,
}

/// An audio device: `id` tells devices apart, `name` is what the user would call it.
#[derive(Debug, Clone, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

impl PartialEq for Device {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

/// Opens one kind of device. `Stream` is whatever keeps audio flowing while it is alive; dropping
/// it stops the audio. It is created and dropped on the worker thread, so it need not be `Send`.
pub trait Backend: Send + 'static {
    type Stream;

    /// What the user would call the device, for messages ("microphone", "system audio").
    fn noun(&self) -> &'static str;

    fn track(&self) -> TrackKind;

    /// Opens the default device and starts delivering blocks to `sink`. The stream's callbacks
    /// report through `events`.
    fn open(
        &mut self,
        sink: &BlockSink,
        events: &Sender<StreamEvent>,
    ) -> Result<(Self::Stream, Option<Device>)>;

    /// The device a new stream would open on right now, `None` when there is none.
    fn default_device(&mut self) -> Option<Device>;
}

/// How patient the worker is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Wait before the first retry after a failure; each retry waits twice as long.
    pub first_retry: Duration,
    /// The longest wait between two retries.
    pub max_retry: Duration,
    /// How often a healthy stream compares its device with the default.
    pub poll_every: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            first_retry: Duration::from_millis(250),
            max_retry: Duration::from_secs(5),
            poll_every: Duration::from_secs(2),
        }
    }
}

impl Policy {
    /// The wait before retry number `attempt` (0 is the first).
    pub fn retry_delay(&self, attempt: u32) -> Duration {
        self.first_retry
            .saturating_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
            .min(self.max_retry)
    }
}

struct Worker {
    stop: Sender<()>,
    handle: JoinHandle<()>,
}

/// A device recorded on a worker thread, because a cpal stream is not `Send` on every platform.
pub struct SupervisedSource<B: Backend> {
    backend: Option<B>,
    track: TrackKind,
    noun: &'static str,
    policy: Policy,
    worker: Option<Worker>,
}

impl<B: Backend> SupervisedSource<B> {
    pub fn new(backend: B) -> Self {
        Self::with_policy(backend, Policy::default())
    }

    pub fn with_policy(backend: B, policy: Policy) -> Self {
        Self { track: backend.track(), noun: backend.noun(), backend: Some(backend), policy, worker: None }
    }
}

impl<B: Backend> AudioSource for SupervisedSource<B> {
    fn start(&mut self, sink: BlockSink) -> Result<()> {
        let noun = self.noun;
        let Some(mut backend) = self.backend.take() else {
            return Err(CaptureError::Device(format!("{noun} already started")));
        };
        let policy = self.policy;
        let (ready_tx, ready_rx) = bounded::<Result<()>>(1);
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let handle = thread::Builder::new()
            .name(format!("{}-capture", noun.replace(' ', "-")))
            .spawn(move || supervise(&mut backend, &sink, policy, &ready_tx, &stop_rx))
            .map_err(|e| CaptureError::Device(format!("could not start the {noun} thread: {e}")))?;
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
                Err(CaptureError::Device(format!("the {noun} thread ended before it opened")))
            }
        }
    }

    fn stop(&mut self) -> Result<()> {
        if let Some(worker) = self.worker.take() {
            let _ = worker.stop.send(());
            worker
                .handle
                .join()
                .map_err(|_| CaptureError::Device(format!("the {} thread panicked", self.noun)))?;
        }
        Ok(())
    }

    fn track(&self) -> TrackKind {
        self.track
    }
}

fn label(device: &Option<Device>) -> Option<String> {
    device.as_ref().map(|d| d.name.clone())
}

/// The worker loop. Returns when `stop` fires. Opening the first stream failing is reported
/// through `ready`; after that nothing here ends the loop but `stop`.
fn supervise<B: Backend>(
    backend: &mut B,
    sink: &BlockSink,
    policy: Policy,
    ready: &Sender<Result<()>>,
    stop: &Receiver<()>,
) {
    let (event_tx, event_rx) = unbounded::<StreamEvent>();
    let counters = sink.counters();
    let (first, device) = match backend.open(sink, &event_tx) {
        Ok(opened) => opened,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let _ = ready.send(Ok(()));

    let mut stream = Some(first);
    let mut bound = device;
    let mut attempt: u32 = 0;
    let mut retry_at = Instant::now();
    loop {
        if stream.is_some() {
            select! {
                recv(stop) -> _ => return,
                recv(event_rx) -> event => match event {
                    Ok(StreamEvent::Fatal(reason)) => {
                        stream = None;
                        counters.open_gap(Instant::now(), label(&bound), reason);
                        attempt = 0;
                        retry_at = Instant::now() + policy.retry_delay(0);
                    }
                    Ok(StreamEvent::Rerouted) => {
                        if let Some(now) = backend.default_device() {
                            bound = Some(now);
                        }
                    }
                    Err(_) => return,
                },
                default(policy.poll_every) => {
                    let changed = match (&bound, backend.default_device()) {
                        (Some(old), Some(new)) if switched(old, &new) => Some(new),
                        _ => None,
                    };
                    if let Some(new) = changed {
                        stream = None;
                        counters.open_gap(
                            Instant::now(),
                            label(&bound),
                            format!("the default {} changed to {}", backend.noun(), new.name),
                        );
                        attempt = 0;
                        retry_at = Instant::now();
                    }
                }
            }
        } else {
            // Down: wait out the backoff (a stop ends it at once), then try the default again.
            let wait = retry_at.saturating_duration_since(Instant::now());
            select! {
                recv(stop) -> _ => return,
                default(wait) => {}
            }
            // Events from the stream that just died are stale.
            while event_rx.try_recv().is_ok() {}
            match backend.open(sink, &event_tx) {
                Ok((opened, device)) => {
                    while event_rx.try_recv().is_ok() {}
                    counters.reopens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    counters.close_gap(Instant::now(), label(&device));
                    bound = device;
                    stream = Some(opened);
                }
                Err(e) => {
                    counters.reopen_failed(Instant::now(), e.to_string());
                    attempt = attempt.saturating_add(1);
                    retry_at = Instant::now() + policy.retry_delay(attempt);
                }
            }
        }
    }
}

/// The part of a device id before its first ':' (`pulse`, `alsa`, `coreaudio`): which way of
/// naming devices produced it.
fn scheme(id: &str) -> &str {
    id.split_once(':').map_or("", |(scheme, _)| scheme)
}

/// Whether the poll's answer shows the user picked another device. Ids from different schemes
/// cannot be compared (on Linux the PulseAudio probe names the default source and cpal's ALSA
/// fallback always says "alsa:default", so one failed probe would look like a switch and close a
/// healthy stream): such an answer means "unchanged".
fn switched(bound: &Device, now: &Device) -> bool {
    bound.id != now.id && scheme(&bound.id) == scheme(&now.id)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::AudioBlock;

    use super::*;

    const FAST: Policy = Policy {
        first_retry: Duration::from_millis(10),
        max_retry: Duration::from_millis(40),
        poll_every: Duration::from_millis(30),
    };

    fn dev(name: &str) -> Device {
        Device { id: format!("id-{name}"), name: name.into() }
    }

    /// Sends a 20 ms block every 20 ms until dropped.
    struct Feeder {
        run: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl Feeder {
        fn start(sink: BlockSink) -> Self {
            let run = Arc::new(AtomicBool::new(true));
            let flag = run.clone();
            let handle = thread::spawn(move || {
                while flag.load(Ordering::SeqCst) {
                    sink.send(AudioBlock { samples: vec![0.1; 960], captured_at: Instant::now() });
                    thread::sleep(Duration::from_millis(20));
                }
            });
            Self { run, handle: Some(handle) }
        }
    }

    impl Drop for Feeder {
        fn drop(&mut self) {
            self.run.store(false, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    /// What a test changes while the worker runs.
    #[derive(Clone)]
    struct Handle {
        default: Arc<Mutex<Option<Device>>>,
        events: Arc<Mutex<Option<Sender<StreamEvent>>>>,
        opens: Arc<AtomicUsize>,
        /// When set, every open fails with this message (a refusal other than "no microphone").
        refuse: Arc<Mutex<Option<String>>>,
    }

    impl Handle {
        fn new(default: Option<Device>) -> Self {
            Self {
                default: Arc::new(Mutex::new(default)),
                events: Arc::new(Mutex::new(None)),
                opens: Arc::new(AtomicUsize::new(0)),
                refuse: Arc::new(Mutex::new(None)),
            }
        }

        fn set_default(&self, device: Option<Device>) {
            *self.default.lock().unwrap() = device;
        }

        fn send(&self, event: StreamEvent) {
            let tx = self.events.lock().unwrap().clone().expect("the stream was opened");
            tx.send(event).unwrap();
        }
    }

    struct Fake(Handle);

    impl Backend for Fake {
        type Stream = Feeder;

        fn noun(&self) -> &'static str {
            "microphone"
        }

        fn track(&self) -> TrackKind {
            TrackKind::Mic
        }

        fn open(
            &mut self,
            sink: &BlockSink,
            events: &Sender<StreamEvent>,
        ) -> Result<(Feeder, Option<Device>)> {
            self.0.opens.fetch_add(1, Ordering::SeqCst);
            if let Some(why) = self.0.refuse.lock().unwrap().clone() {
                return Err(CaptureError::Device(why));
            }
            let Some(device) = self.0.default.lock().unwrap().clone() else {
                return Err(CaptureError::NoMicrophone);
            };
            *self.0.events.lock().unwrap() = Some(events.clone());
            Ok((Feeder::start(sink.clone()), Some(device)))
        }

        fn default_device(&mut self) -> Option<Device> {
            self.0.default.lock().unwrap().clone()
        }
    }

    fn until(what: &str, mut ok: impl FnMut() -> bool) {
        let limit = Instant::now() + Duration::from_secs(10);
        while !ok() {
            assert!(Instant::now() < limit, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn started(default: Option<Device>) -> (SupervisedSource<Fake>, Handle, BlockSink, Receiver<AudioBlock>) {
        let handle = Handle::new(default);
        let (sink, rx) = BlockSink::bounded(1000);
        let mut source = SupervisedSource::with_policy(Fake(handle.clone()), FAST);
        source.start(sink.clone()).expect("the first open works");
        until("the first block", || rx.recv_timeout(Duration::from_millis(100)).is_ok());
        (source, handle, sink, rx)
    }

    fn flowing(rx: &Receiver<AudioBlock>) {
        while rx.try_recv().is_ok() {}
        until("fresh audio", || rx.recv_timeout(Duration::from_millis(100)).is_ok());
    }

    #[test]
    fn retry_waits_double_up_to_the_cap() {
        let p = Policy::default();
        let secs: Vec<u128> = (0..7).map(|n| p.retry_delay(n).as_millis()).collect();
        assert_eq!(secs, vec![250, 500, 1000, 2000, 4000, 5000, 5000]);
        assert_eq!(p.retry_delay(200), Duration::from_secs(5), "a huge attempt count must not overflow");
    }

    #[test]
    fn a_microphone_that_cannot_open_at_the_start_fails_the_start() {
        let (sink, _rx) = BlockSink::bounded(10);
        let mut source = SupervisedSource::with_policy(Fake(Handle::new(None)), FAST);
        assert!(matches!(source.start(sink), Err(CaptureError::NoMicrophone)));
    }

    #[test]
    fn a_failing_stream_that_comes_back_is_one_gap_and_audio_flows_again() {
        let (mut source, handle, sink, rx) = started(Some(dev("USB mic")));
        handle.set_default(None);
        handle.send(StreamEvent::Fatal("device unplugged".into()));

        until("the gap to open", || sink.counters().gaps().len() == 1);
        // Several retries run against the missing device: still one gap.
        let before = handle.opens.load(Ordering::SeqCst);
        until("a few retries", || handle.opens.load(Ordering::SeqCst) >= before + 3);
        let down = sink.counters().gaps();
        assert_eq!(down.len(), 1, "retries must not make more gaps: {down:?}");
        assert_eq!(down[0].from_device.as_deref(), Some("USB mic"));
        assert_eq!(down[0].reason, "device unplugged");
        assert_eq!(down[0].end, None);

        handle.set_default(Some(dev("Built-in mic")));
        until("the gap to close", || sink.counters().gaps()[0].end.is_some());
        let closed = sink.counters().gaps();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].to_device.as_deref(), Some("Built-in mic"));
        assert!(closed[0].end.unwrap() >= closed[0].start);
        flowing(&rx);
        assert_eq!(sink.counters().reopens.load(Ordering::SeqCst), 1);
        source.stop().unwrap();
    }

    #[test]
    fn a_gap_that_goes_on_for_another_reason_records_both_and_logs_each_change_once() {
        let (mut source, handle, sink, _rx) = started(Some(dev("USB mic")));
        handle.set_default(None);
        handle.send(StreamEvent::Fatal("device unplugged".into()));
        until("the unplugged mic to be missed", || {
            sink.counters().gaps().first().and_then(|g| g.last_reason.clone()).as_deref()
                == Some("no microphone found")
        });

        *handle.refuse.lock().unwrap() = Some("microphone access denied".into());
        handle.set_default(Some(dev("USB mic")));
        until("the new reason", || {
            sink.counters().gaps()[0].last_reason.as_deref() == Some("microphone access denied")
        });
        let gap = &sink.counters().gaps()[0];
        assert_eq!(gap.reason, "device unplugged", "the first reason stays");
        assert_eq!(gap.end, None);

        // Dozens of retries ran, and the log holds one line per change.
        let lines = sink.counters().take_retry_log();
        assert_eq!(lines, vec!["no microphone found", "microphone access denied"], "{lines:?}");

        *handle.refuse.lock().unwrap() = None;
        until("the gap to close", || sink.counters().gaps()[0].end.is_some());
        assert_eq!(sink.counters().gaps().len(), 1, "still one gap, so still one notice");
        source.stop().unwrap();
    }

    #[test]
    fn a_second_failure_after_recovering_is_a_second_gap_not_the_end() {
        let (mut source, handle, sink, rx) = started(Some(dev("USB mic")));
        for round in 1..=3 {
            handle.send(StreamEvent::Fatal(format!("failure {round}")));
            until("the gap to close", || {
                let gaps = sink.counters().gaps();
                gaps.len() == round && gaps[round - 1].end.is_some()
            });
            flowing(&rx);
        }
        let gaps = sink.counters().gaps();
        assert_eq!(gaps.iter().map(|g| g.reason.as_str()).collect::<Vec<_>>(), ["failure 1", "failure 2", "failure 3"]);
        assert!(!sink.counters().failed(), "a mic error never marks the source failed");
        source.stop().unwrap();
    }

    #[test]
    fn the_default_input_changing_reopens_on_the_new_default() {
        let (mut source, handle, sink, rx) = started(Some(dev("Built-in mic")));
        handle.set_default(Some(dev("Headset")));

        until("the switch", || sink.counters().gaps().first().is_some_and(|g| g.end.is_some()));
        let gaps = sink.counters().gaps();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].from_device.as_deref(), Some("Built-in mic"));
        assert_eq!(gaps[0].to_device.as_deref(), Some("Headset"));
        assert!(gaps[0].reason.contains("Headset"), "{}", gaps[0].reason);
        flowing(&rx);
        assert_eq!(handle.opens.load(Ordering::SeqCst), 2);
        source.stop().unwrap();
    }

    #[test]
    fn an_answer_in_another_naming_scheme_is_not_a_switch_but_a_same_scheme_change_is() {
        let pulse = |name: &str| Device { id: format!("pulse:{name}"), name: name.into() };
        let (mut source, handle, sink, rx) = started(Some(pulse("rec_test.monitor")));
        // The sound server probe fails now and then, so the backend alternates schemes.
        for _ in 0..4 {
            handle.set_default(Some(Device { id: "alsa:default".into(), name: "default".into() }));
            thread::sleep(FAST.poll_every * 2);
            handle.set_default(Some(pulse("rec_test.monitor")));
            thread::sleep(FAST.poll_every * 2);
        }
        assert!(sink.counters().gaps().is_empty(), "{:?}", sink.counters().gaps());
        assert_eq!(handle.opens.load(Ordering::SeqCst), 1);
        flowing(&rx);

        handle.set_default(Some(pulse("second.monitor")));
        until("the real switch", || sink.counters().gaps().first().is_some_and(|g| g.end.is_some()));
        assert_eq!(sink.counters().gaps().len(), 1);
        source.stop().unwrap();
    }

    #[test]
    fn a_reroute_the_os_did_itself_is_not_a_gap_and_is_not_reopened() {
        let (mut source, handle, sink, rx) = started(Some(dev("Built-in mic")));
        handle.set_default(Some(dev("Headset")));
        handle.send(StreamEvent::Rerouted);
        // Many polls pass; the worker has taken the new default as its own.
        thread::sleep(FAST.poll_every * 6);
        assert!(sink.counters().gaps().is_empty(), "{:?}", sink.counters().gaps());
        assert_eq!(handle.opens.load(Ordering::SeqCst), 1);
        flowing(&rx);
        source.stop().unwrap();
    }

    #[test]
    fn stopping_while_the_device_is_down_returns_at_once_and_leaves_the_gap_open() {
        let (mut source, handle, sink, _rx) = started(Some(dev("USB mic")));
        handle.set_default(None);
        handle.send(StreamEvent::Fatal("unplugged".into()));
        until("the gap to open", || sink.counters().gaps().len() == 1);

        let t = Instant::now();
        source.stop().unwrap();
        assert!(t.elapsed() < Duration::from_secs(2), "stop took {:?}", t.elapsed());
        let gaps = sink.counters().gaps();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].end, None, "the engine closes it at the stop time");
        source.stop().unwrap();
    }

    #[test]
    fn a_source_cannot_be_started_twice() {
        let (mut source, _handle, sink, _rx) = started(Some(dev("USB mic")));
        assert!(matches!(source.start(sink), Err(CaptureError::Device(_))));
        source.stop().unwrap();
    }
}
