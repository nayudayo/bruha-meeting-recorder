//! `record --mic --system --secs N`: real capture through the `capture` crate.
//!
//! Each source feeds its own bounded queue. One consumer thread per track runs the blocks through
//! a `TrackAligner` (so the track keeps the recording clock through drops and idle stretches) into
//! a `PartRoller`. The main thread prints progress once a second and stops everything at the end.

use std::io::IsTerminal;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use capture::align::TrackAligner;
use capture::mic::MicSource;
use capture::silence::{DEFAULT_THRESHOLD_DBFS, DEFAULT_WINDOW_MS, SilenceDetector};
use capture::{AudioSource, BlockSink, Counters, SINK_CAPACITY_BLOCKS, default_system_source};
use recorder_core::encoder::{EncoderOpts, FinishedFile, PartRoller};
use recorder_core::naming::TrackKind;

use super::{BoxResult, Captured, print_progress, progress_text};

/// How long a consumer waits for a block before checking whether the run is over.
const POLL: Duration = Duration::from_millis(50);

/// The opened sources, ready to start.
pub struct Sources {
    items: Vec<Box<dyn AudioSource>>,
}

/// Opens the requested devices without starting them, so a missing microphone or sound server
/// fails before the recording folder exists.
pub fn prepare(mic: bool, system: bool) -> BoxResult<Sources> {
    let mut items: Vec<Box<dyn AudioSource>> = Vec::new();
    if mic {
        items.push(Box::new(MicSource::default_device()?));
    }
    if system {
        items.push(default_system_source()?);
    }
    Ok(Sources { items })
}

fn track_name(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Mic => "mic",
        TrackKind::Meeting => "meeting",
    }
}

/// Writes one track: aligner output goes to the part roller, and the meeting track also feeds the
/// silence detector.
struct TrackWriter {
    roller: PartRoller,
    silence: Option<SilenceDetector>,
    bytes: Arc<AtomicU64>,
    counters: Arc<Counters>,
    tty: bool,
}

impl TrackWriter {
    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        if samples.is_empty() {
            return Ok(());
        }
        if let Some(alert) = self.silence.as_mut().and_then(|d| d.feed(samples)) {
            let secs = alert.silent_ms / 1000;
            if self.tty {
                eprintln!();
            }
            eprintln!(
                "warning: meeting audio has been silent for {secs} s; \
                 check that sound is playing and that system audio capture is allowed"
            );
            self.counters
                .note(format!("meeting audio was silent for {secs} s"));
        }
        self.roller.write(samples).map_err(|e| e.to_string())?;
        self.bytes.store(self.roller.bytes_written(), Ordering::SeqCst);
        Ok(())
    }
}

/// `Run::done` holds this until the run ends, then the end of the track in nanoseconds after `t0`.
const NOT_DONE: u64 = u64::MAX;

struct Run {
    kind: TrackKind,
    source: Box<dyn AudioSource>,
    counters: Arc<Counters>,
    bytes: Arc<AtomicU64>,
    done: Arc<AtomicU64>,
    consumer: JoinHandle<(Vec<FinishedFile>, Option<String>)>,
}

#[allow(clippy::too_many_arguments)]
fn spawn_consumer(
    kind: TrackKind,
    rx: capture::Receiver<capture::AudioBlock>,
    dir: &Path,
    base: &str,
    t0: Instant,
    bytes: Arc<AtomicU64>,
    done: Arc<AtomicU64>,
    counters: Arc<Counters>,
    tty: bool,
) -> JoinHandle<(Vec<FinishedFile>, Option<String>)> {
    let mut writer = TrackWriter {
        roller: PartRoller::new(dir, base, kind, EncoderOpts::default()),
        silence: (kind == TrackKind::Meeting)
            .then(|| SilenceDetector::new(DEFAULT_THRESHOLD_DBFS, DEFAULT_WINDOW_MS)),
        bytes,
        counters,
        tty,
    };
    thread::spawn(move || {
        let mut aligner = TrackAligner::new(t0);
        let mut failure: Option<String> = None;
        let mut handle = |block, writer: &mut TrackWriter, failure: &mut Option<String>| {
            // After a write error keep draining the queue so the source never blocks.
            if failure.is_none() {
                let out = aligner.push(block);
                if let Err(e) = writer.write(&out) {
                    *failure = Some(format!("{} track could not be written: {e}", track_name(kind)));
                }
            }
        };
        loop {
            match rx.recv_timeout(POLL) {
                Ok(block) => handle(block, &mut writer, &mut failure),
                Err(capture::RecvTimeoutError::Timeout) => {
                    if done.load(Ordering::SeqCst) != NOT_DONE {
                        break;
                    }
                }
                // The source ended (or failed) on its own. Its track still runs to the end of the
                // recording, so wait for the stop signal like any other.
                Err(capture::RecvTimeoutError::Disconnected) => {
                    if done.load(Ordering::SeqCst) != NOT_DONE {
                        break;
                    }
                    thread::sleep(POLL);
                }
            }
        }
        while let Ok(block) = rx.try_recv() {
            handle(block, &mut writer, &mut failure);
        }
        if failure.is_none() {
            let stop = t0 + Duration::from_nanos(done.load(Ordering::SeqCst));
            let tail = aligner.finish(stop);
            if let Err(e) = writer.write(&tail) {
                failure = Some(format!("{} track could not be written: {e}", track_name(kind)));
            }
        }
        match writer.roller.finish() {
            Ok(files) => (files, failure),
            Err(e) => (
                Vec::new(),
                failure.or_else(|| Some(format!("{} track could not be finished: {e}", track_name(kind)))),
            ),
        }
    })
}

fn sleep_until(at: Instant) {
    if let Some(wait) = at.checked_duration_since(Instant::now()) {
        thread::sleep(wait);
    }
}

/// Records for `secs` seconds from `t0` and returns what was written. Progress goes to stdout:
/// one rewritten line on a terminal, plain lines when piped.
pub fn capture(
    sources: Sources,
    secs: u32,
    dir: &Path,
    base: &str,
    t0: Instant,
) -> BoxResult<Captured> {
    let stop_at = t0 + Duration::from_secs(u64::from(secs));
    let tty = std::io::stdout().is_terminal();
    let mut runs: Vec<Run> = Vec::new();
    let mut start_failure: Option<String> = None;

    for mut source in sources.items {
        let kind = source.track();
        let (sink, rx) = BlockSink::bounded(SINK_CAPACITY_BLOCKS);
        let counters = sink.counters().clone();
        let bytes = Arc::new(AtomicU64::new(0));
        let done = Arc::new(AtomicU64::new(NOT_DONE));
        let consumer = spawn_consumer(
            kind,
            rx,
            dir,
            base,
            t0,
            bytes.clone(),
            done.clone(),
            counters.clone(),
            tty,
        );
        let started = source.start(sink);
        runs.push(Run { kind, source, counters, bytes, done, consumer });
        if let Err(e) = started {
            start_failure = Some(format!("{} could not start: {e}", track_name(kind)));
            break;
        }
    }

    let mut stdout = std::io::stdout().lock();
    if start_failure.is_none() {
        for sec in 1..=secs {
            sleep_until(t0 + Duration::from_secs(u64::from(sec)));
            let tracks: Vec<(&str, u64)> = runs
                .iter()
                .map(|r| (track_name(r.kind), r.bytes.load(Ordering::SeqCst)))
                .collect();
            print_progress(&mut stdout, tty, &progress_text(tty, sec, &tracks))?;
        }
        if tty {
            use std::io::Write;
            writeln!(stdout)?;
        }
    }

    let mut captured = Captured::default();
    let mut failures: Vec<String> = start_failure.into_iter().collect();
    // A run cut short ends its tracks where it stopped, not at the planned end.
    let track_end = Instant::now().min(stop_at).saturating_duration_since(t0);
    for run in &mut runs {
        if let Err(e) = run.source.stop() {
            captured
                .warnings
                .push(format!("{} source did not stop cleanly: {e}", track_name(run.kind)));
        }
        run.done.store(track_end.as_nanos() as u64, Ordering::SeqCst);
    }
    for run in runs {
        let name = track_name(run.kind);
        let (files, failure) = run
            .consumer
            .join()
            .map_err(|_| format!("{name} writer thread panicked"))?;
        captured.warnings.extend(run.counters.take_notes());
        if run.kind == TrackKind::Mic {
            captured.mic_gaps = capture::manifest_gaps(&run.counters.gaps(), t0, t0 + track_end);
        }
        let overruns = run.counters.overruns.load(Ordering::SeqCst);
        if overruns > 0 {
            captured.warnings.push(format!(
                "{name}: {overruns} audio block(s) were dropped because the writer fell behind; the gaps are silence"
            ));
        }
        if run.counters.failed() {
            captured.warnings.push(format!(
                "{name} track failed during the recording; it is silent from that point"
            ));
        }
        failures.extend(failure);
        match run.kind {
            TrackKind::Mic => captured.mic = files,
            TrackKind::Meeting => captured.meeting = files,
        }
    }
    if !failures.is_empty() {
        captured.failure = Some(failures.join("; "));
    }
    Ok(captured)
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture::{AudioBlock, CaptureError};

    /// A source that hands over `blocks` 20 ms blocks of a tone at once, stamped as if they had
    /// arrived in real time from `t0`, skipping the indexes in `skip`.
    struct Fake {
        kind: TrackKind,
        t0: Instant,
        blocks: u64,
        skip: Vec<u64>,
        fail_start: bool,
    }

    impl Fake {
        fn new(kind: TrackKind, t0: Instant) -> Self {
            Self { kind, t0, blocks: 50, skip: Vec::new(), fail_start: false }
        }
    }

    impl AudioSource for Fake {
        fn start(&mut self, sink: BlockSink) -> capture::Result<()> {
            if self.fail_start {
                return Err(CaptureError::Device("no such device".into()));
            }
            for i in (0..self.blocks).filter(|i| !self.skip.contains(i)) {
                sink.send(AudioBlock {
                    samples: vec![0.2; 960],
                    captured_at: self.t0 + Duration::from_millis(i * 20),
                });
            }
            Ok(())
        }

        fn stop(&mut self) -> capture::Result<()> {
            Ok(())
        }

        fn track(&self) -> TrackKind {
            self.kind
        }
    }

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-live-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn total_ms(files: &[FinishedFile]) -> u64 {
        files.iter().map(|f| f.duration_ms).sum()
    }

    #[test]
    fn two_sources_make_two_full_length_tracks() {
        let dir = temp_dir();
        let t0 = Instant::now();
        let sources = Sources {
            items: vec![
                Box::new(Fake::new(TrackKind::Mic, t0)),
                Box::new(Fake::new(TrackKind::Meeting, t0)),
            ],
        };
        let captured = capture(sources, 1, &dir, "rec", t0).unwrap();
        assert_eq!(captured.failure, None);
        assert!(captured.warnings.is_empty(), "{:?}", captured.warnings);
        for files in [&captured.mic, &captured.meeting] {
            assert_eq!(files.len(), 1);
            assert!((990..=1030).contains(&total_ms(files)), "{}", total_ms(files));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_dropped_stretch_keeps_the_track_the_full_length() {
        let dir = temp_dir();
        let t0 = Instant::now();
        let mut mic = Fake::new(TrackKind::Mic, t0);
        mic.skip = (20..25).collect(); // 100 ms never arrives
        let captured = capture(Sources { items: vec![Box::new(mic)] }, 1, &dir, "rec", t0).unwrap();
        assert_eq!(captured.failure, None);
        assert!((990..=1030).contains(&total_ms(&captured.mic)), "{}", total_ms(&captured.mic));
        assert!(captured.meeting.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_source_that_cannot_start_fails_the_run_and_the_started_track_survives() {
        let dir = temp_dir();
        let t0 = Instant::now();
        let mut mic = Fake::new(TrackKind::Mic, t0);
        mic.blocks = 5; // 100 ms had arrived when the second source failed
        let mut meeting = Fake::new(TrackKind::Meeting, t0);
        meeting.fail_start = true;
        let sources = Sources { items: vec![Box::new(mic), Box::new(meeting)] };
        let captured = capture(sources, 1, &dir, "rec", t0).unwrap();
        let failure = captured.failure.expect("the run reports the failure");
        assert!(failure.contains("meeting could not start"), "{failure}");
        assert!(failure.contains("no such device"), "{failure}");
        assert_eq!(captured.mic.len(), 1, "the finished mic file is still listed");
        assert!(
            total_ms(&captured.mic) < 500,
            "a run cut short ends its track where it stopped, not at the planned end: {} ms",
            total_ms(&captured.mic)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
