use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, Local, SecondsFormat};
use recorder_core::clock::RecordingClock;
use recorder_core::encoder::{EncoderOpts, FinishedFile, PartRoller};
use recorder_core::manifest::{
    self, ManifestStatus, RecordingManifest, SCHEMA_VERSION, Source, SpeakerSource, TrackEntry,
};
use recorder_core::messages::{self, ExtensionMessage, MsgKind};
use recorder_core::naming::{self, TrackKind};
use recorder_core::sidecar::{SpeakerFiles, SpeakerLog};
use recorder_core::state::{ActiveMeets, Session, State, accept_speaker_event};
use recorder_core::upload::{
    self, ItemState, RunOutcome, Timeouts, UploadEvent, UploadProgress, UploadQueue, WorkerSettings,
};
use std::time::SystemTime;
use uuid::Uuid;

const USAGE: &str = "usage: recorder-cli record (--synthetic <secs> | --secs <n> [--mic] [--system]) \
--out <dir> [--title <t>] [--pause-at <s> --resume-at <s>] [--events <jsonl>]\n\
  --synthetic: two generated tones instead of real audio\n\
  --secs/--mic/--system: record real audio for <n> seconds (needs a build with `--features live`)\n\
  --pause-at/--resume-at: seconds into a synthetic run; the paused stretch is left out of both tracks\n\
  --events: extension messages, one JSON object per line; `at` is milliseconds from the start\n\
       recorder-cli upload <dir> --server <url> --key <key>\n\
  upload: sends a saved recording folder with the same worker as the app; the last line is \
`ready <id>` or `failed <reason>`\n\
       recorder-cli transcribe <dir> --model <ggml-*.bin> --vad <ggml-silero-*.bin> [--threads <n>] [--cpu]\n\
  transcribe: writes `<base> - transcript.txt/.vtt/.json` beside the finished mixed recording; the \
last line is `done <txt path> ...`";
const SAMPLES_PER_SECOND: usize = 48_000;
const MIC_HZ: f32 = 440.0;
const MEETING_HZ: f32 = 660.0;
const FALLBACK_TITLE: &str = "Recording";

type BoxResult<T> = Result<T, Box<dyn std::error::Error>>;

// Real capture links ALSA and PulseAudio, so it only builds with `--features live`; without the
// feature a stub answers `record --mic/--system` with a clear error.
#[cfg_attr(not(feature = "live"), path = "live_stub.rs")]
mod live;

/// Where the audio comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    Synthetic,
    Live { mic: bool, system: bool },
}

#[derive(Debug, PartialEq, Eq)]
struct RecordArgs {
    input: Input,
    secs: u32,
    out: PathBuf,
    title: String,
    pause_at: Option<u32>,
    resume_at: Option<u32>,
    events: Option<PathBuf>,
}

fn parse_secs(flag: &str, raw: &str) -> Result<u32, String> {
    raw.parse()
        .map_err(|_| format!("{flag} wants whole seconds, got `{raw}`"))
}

fn parse_args(args: &[String]) -> Result<RecordArgs, String> {
    let mut it = args.iter();
    match it.next().map(String::as_str) {
        Some("record") => {}
        Some(other) => return Err(format!("unknown command `{other}`")),
        None => return Err("missing command".into()),
    }
    let (mut synthetic, mut live_secs, mut out, mut title) = (None, None, None, String::new());
    let (mut mic, mut system) = (false, false);
    let (mut pause_at, mut resume_at, mut events) = (None, None, None);
    while let Some(flag) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--synthetic" => {
                let n = parse_secs("--synthetic", &value("--synthetic")?)?;
                if n == 0 {
                    return Err("--synthetic must be at least 1 second".into());
                }
                synthetic = Some(n);
            }
            "--secs" => {
                let n = parse_secs("--secs", &value("--secs")?)?;
                if n == 0 {
                    return Err("--secs must be at least 1 second".into());
                }
                live_secs = Some(n);
            }
            "--mic" => mic = true,
            "--system" => system = true,
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--title" => title = value("--title")?,
            "--pause-at" => pause_at = Some(parse_secs("--pause-at", &value("--pause-at")?)?),
            "--resume-at" => resume_at = Some(parse_secs("--resume-at", &value("--resume-at")?)?),
            "--events" => events = Some(PathBuf::from(value("--events")?)),
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    let (input, secs) = match (synthetic, live_secs) {
        (Some(_), Some(_)) => return Err("--synthetic and --secs cannot be combined".into()),
        (Some(_), None) if mic || system => {
            return Err("--mic and --system record real audio; drop --synthetic".into());
        }
        (Some(n), None) => (Input::Synthetic, n),
        (None, Some(n)) if mic || system => (Input::Live { mic, system }, n),
        (None, Some(_)) => return Err("--secs needs --mic, --system or both".into()),
        (None, None) if mic || system => return Err("--mic and --system need --secs <n>".into()),
        (None, None) => return Err("--synthetic <secs> or --secs <n> with --mic/--system is required".into()),
    };
    if matches!(input, Input::Live { .. }) && (pause_at.is_some() || resume_at.is_some()) {
        return Err("--pause-at and --resume-at only work with --synthetic".into());
    }
    match (pause_at, resume_at) {
        (None, Some(_)) => return Err("--resume-at needs --pause-at".into()),
        (Some(p), _) if p >= secs => {
            return Err("--pause-at must fall inside the run".into());
        }
        (Some(p), Some(r)) if r <= p => {
            return Err("--resume-at must be after --pause-at".into());
        }
        (Some(_), Some(r)) if r > secs => {
            return Err("--resume-at must fall inside the run".into());
        }
        _ => {}
    }
    Ok(RecordArgs {
        input,
        secs,
        out: out.ok_or("--out is required")?,
        title,
        pause_at,
        resume_at,
        events,
    })
}

fn mmss(secs: u32) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn human_bytes(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if bytes < MB {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

/// One progress update: `(track name, bytes written so far)` per track. On a terminal it is one
/// line the caller rewrites in place; piped, it is one plain line per track, so a log never
/// holds a carriage return.
fn progress_text(tty: bool, secs: u32, tracks: &[(&str, u64)]) -> String {
    let at = mmss(secs);
    let parts = tracks
        .iter()
        .map(|(name, bytes)| format!("[{name}] {at} {}", human_bytes(*bytes)));
    if tty {
        parts.collect::<Vec<_>>().join("  ")
    } else {
        parts.collect::<Vec<_>>().join("\n")
    }
}

/// Prints `line` as a progress update: rewritten in place on a terminal, appended when piped.
fn print_progress(out: &mut impl Write, tty: bool, line: &str) -> std::io::Result<()> {
    if tty {
        write!(out, "\r{line}")?;
    } else {
        writeln!(out, "{line}")?;
    }
    out.flush()
}

fn sine_block(hz: f32, first_sample: u64) -> Vec<f32> {
    (0..SAMPLES_PER_SECOND as u64)
        .map(|i| {
            let t = (first_sample + i) as f32 / SAMPLES_PER_SECOND as f32;
            0.3 * (2.0 * std::f32::consts::PI * hz * t).sin()
        })
        .collect()
}

fn track_entries(kind: TrackKind, files: &[FinishedFile]) -> Vec<TrackEntry> {
    files
        .iter()
        .enumerate()
        .map(|(i, f)| TrackEntry {
            kind,
            part: i as u32 + 1,
            filename: f
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            bytes: f.bytes,
            duration_ms: f.duration_ms,
        })
        .collect()
}

fn rfc3339(t: DateTime<FixedOffset>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn at_offset(t0: Instant, at_ms: i64) -> Instant {
    t0 + Duration::from_millis(at_ms.max(0) as u64)
}

fn load_events(path: &Path) -> BoxResult<Vec<ExtensionMessage>> {
    let text = fs::read_to_string(path)?;
    let mut events = Vec::new();
    for (i, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let n = i + 1;
        let msg = messages::parse_line(line).map_err(|e| format!("{}:{n}: {e}", path.display()))?;
        let speaker_kind = matches!(msg.kind, MsgKind::SpeakerChanged | MsgKind::CaptionBlock);
        if speaker_kind && msg.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
            return Err(format!("{}:{n}: speaker event without a name", path.display()).into());
        }
        if msg.kind == MsgKind::CaptionBlock && msg.duration_ms.is_none() {
            return Err(format!("{}:{n}: caption_block without duration_ms", path.display()).into());
        }
        events.push(msg);
    }
    events.sort_by_key(|m| m.at);
    Ok(events)
}

/// Which open call a manual recording takes names from, as the app would bind it at Start: only
/// messages at or before the recording start (`at <= 0`) count, so a call that ends later stays
/// bound.
fn bind_session(events: &[ExtensionMessage], t0: Instant) -> (Option<String>, Option<String>) {
    let mut meets = ActiveMeets::new();
    for msg in events.iter().filter(|m| m.at <= 0) {
        let at = at_offset(t0, msg.at);
        match msg.kind {
            MsgKind::CallStarted => meets.started(&msg.meet_session, msg.title.as_deref(), at),
            MsgKind::Title => {
                if let Some(title) = &msg.title {
                    meets.title(&msg.meet_session, title, at);
                }
            }
            MsgKind::CallEnded => meets.ended(&msg.meet_session),
            _ => {}
        }
    }
    meets.bind_for_manual()
}

/// Replays speaker events against the finished clock. An event is logged at the recorded time of
/// its receipt and only when the state machine would accept it, so none lands inside a pause.
/// Events received after `end` are refused too. Returns the files and how many events were refused.
fn log_speaker_events(
    dir: &Path,
    base: &str,
    events: &[ExtensionMessage],
    bound: Option<&str>,
    clock: &RecordingClock,
    t0: Instant,
    end: Instant,
) -> BoxResult<(Option<SpeakerFiles>, usize)> {
    let session = Session {
        client_recording_id: Uuid::nil(),
        source: Source::Manual,
        meet_session: bound.map(str::to_string),
        title: String::new(),
    };
    let mut log = SpeakerLog::create(dir, base);
    let mut refused = 0;
    for msg in events {
        if !matches!(msg.kind, MsgKind::SpeakerChanged | MsgKind::CaptionBlock) {
            continue;
        }
        let when = at_offset(t0, msg.at);
        let state = if clock.paused_at(when) {
            State::Paused { session: session.clone() }
        } else {
            State::Recording { session: session.clone() }
        };
        if when > end || !accept_speaker_event(&state, &msg.meet_session) {
            refused += 1;
            continue;
        }
        let t_ms = clock.elapsed_ms(when);
        let name = msg.name.as_deref().unwrap_or_default();
        match msg.kind {
            MsgKind::SpeakerChanged => log.speaker_changed(t_ms, name)?,
            _ => log.caption_block(t_ms, msg.duration_ms.unwrap_or_default(), name, None)?,
        }
    }
    Ok((log.finish()?, refused))
}

/// What a capture run leaves behind. `failure` is set when the run broke off: the finished files
/// are still listed so the manifest can say what survived.
#[derive(Default)]
struct Captured {
    mic: Vec<FinishedFile>,
    meeting: Vec<FinishedFile>,
    warnings: Vec<String>,
    /// The stretches the mic was down and came back from (only a live capture has any).
    mic_gaps: Vec<recorder_core::manifest::MicGap>,
    failure: Option<String>,
}

/// Writes the synthetic audio. A second whose index is inside `[pause_at, resume_at)` is skipped
/// for both tracks, so the pause shortens them.
fn capture(
    args: &RecordArgs,
    dir: &Path,
    base: &str,
    clock: &mut RecordingClock,
    t0: Instant,
) -> BoxResult<Captured> {
    let opts = EncoderOpts::default();
    let mut mic = PartRoller::new(dir, base, TrackKind::Mic, opts);
    let mut meeting = PartRoller::new(dir, base, TrackKind::Meeting, opts);
    let tty = std::io::stdout().is_terminal();
    let mut stdout = std::io::stdout().lock();
    let mut recorded: u32 = 0;

    for sec in 0..args.secs {
        let now = t0 + Duration::from_secs(u64::from(sec));
        if args.pause_at == Some(sec) {
            clock.pause(now);
        }
        if args.resume_at == Some(sec) {
            clock.resume(now);
        }
        let line = if clock.is_paused() {
            format!("[paused] {}", mmss(recorded))
        } else {
            let first = u64::from(recorded) * SAMPLES_PER_SECOND as u64;
            mic.write(&sine_block(MIC_HZ, first))?;
            meeting.write(&sine_block(MEETING_HZ, first))?;
            recorded += 1;
            progress_text(
                tty,
                recorded,
                &[("mic", mic.bytes_written()), ("meeting", meeting.bytes_written())],
            )
        };
        print_progress(&mut stdout, tty, &line)?;
    }
    if tty {
        writeln!(stdout)?;
    }
    clock.resume(t0 + Duration::from_secs(u64::from(args.secs)));
    Ok(Captured {
        mic: mic.finish()?,
        meeting: meeting.finish()?,
        ..Captured::default()
    })
}

fn record(args: &RecordArgs) -> BoxResult<PathBuf> {
    // Open the devices before anything is written, so a missing microphone leaves no folder.
    let sources = match args.input {
        Input::Synthetic => None,
        Input::Live { mic, system } => Some(live::prepare(mic, system)?),
    };
    let started = Local::now().fixed_offset();
    let t0 = Instant::now();
    let title = naming::sanitize_title(&args.title, FALLBACK_TITLE);
    let events = match &args.events {
        Some(path) => load_events(path)?,
        None => Vec::new(),
    };
    let (bound, bind_warning) = bind_session(&events, t0);
    fs::create_dir_all(&args.out)?;
    let dir = naming::unique_dir(&args.out, &naming::folder_name(started, &title));
    fs::create_dir(&dir)?;
    let base = dir
        .file_name()
        .expect("unique_dir returns a named directory")
        .to_string_lossy()
        .into_owned();

    let manifest_path = dir.join(naming::manifest_file(&base));
    let mut manifest = RecordingManifest {
        schema_version: SCHEMA_VERSION,
        client_recording_id: Uuid::new_v4(),
        title,
        source: Source::Manual,
        meet_session: bound.clone(),
        started_at: rfc3339(started),
        ended_at: None,
        duration_ms: 0,
        pauses: vec![],
        tracks: vec![],
        mixed: vec![],
        mic_gaps: vec![],
        speaker_source: SpeakerSource::None,
        warnings: bind_warning.into_iter().collect(),
        status: ManifestStatus::Recording,
    };
    manifest::write_atomic(&manifest_path, &manifest)?;

    let mut clock = RecordingClock::start(t0);
    let end = t0 + Duration::from_secs(u64::from(args.secs));
    let mark_interrupted = |manifest: &mut RecordingManifest| {
        manifest.status = ManifestStatus::Interrupted;
        manifest.ended_at = Some(rfc3339(Local::now().fixed_offset()));
        if let Err(write_err) = manifest::write_atomic(&manifest_path, manifest) {
            eprintln!("warning: could not mark the recording interrupted: {write_err}");
        }
    };
    let ran = match sources {
        None => capture(args, &dir, &base, &mut clock, t0),
        Some(sources) => live::capture(sources, args.secs, &dir, &base, t0),
    };
    let captured = match ran {
        Ok(c) => c,
        Err(e) => {
            mark_interrupted(&mut manifest);
            return Err(e);
        }
    };

    let total = |files: &[FinishedFile]| files.iter().map(|f| f.duration_ms).sum::<u64>();
    manifest.duration_ms = total(&captured.mic).max(total(&captured.meeting));
    manifest.tracks = [
        track_entries(TrackKind::Mic, &captured.mic),
        track_entries(TrackKind::Meeting, &captured.meeting),
    ]
    .concat();
    manifest.pauses = clock.pauses();
    manifest.mic_gaps = captured.mic_gaps;
    manifest.warnings.extend(captured.warnings);
    if let Some(failure) = captured.failure {
        manifest.warnings.push(failure.clone());
        mark_interrupted(&mut manifest);
        return Err(failure.into());
    }

    let (speaker_files, refused) =
        match log_speaker_events(&dir, &base, &events, bound.as_deref(), &clock, t0, end) {
            Ok(done) => done,
            Err(e) => {
                mark_interrupted(&mut manifest);
                return Err(e);
            }
        };
    let dropped = events.iter().filter(|m| m.text_dropped).count();
    if dropped > 0 {
        manifest
            .warnings
            .push(format!("caption text on {dropped} message(s) was dropped, not stored"));
    }
    if refused > 0 {
        manifest.warnings.push(format!(
            "{refused} speaker event(s) ignored (paused, or from another call)"
        ));
    }
    manifest.speaker_source = if speaker_files.is_some() {
        SpeakerSource::Captions
    } else {
        SpeakerSource::None
    };
    manifest.ended_at = Some(rfc3339(Local::now().fixed_offset()));
    manifest.status = ManifestStatus::Complete;
    manifest::write_atomic(&manifest_path, &manifest)?;

    println!("saved {}", dir.display());
    Ok(dir)
}

/// The queue file `upload` keeps inside the recording folder, so a run can be repeated.
const QUEUE_FILE: &str = "upload-queue.json";

#[derive(Debug, PartialEq, Eq)]
struct UploadArgs {
    dir: PathBuf,
    server: String,
    key: String,
}

fn parse_upload_args(args: &[String]) -> Result<UploadArgs, String> {
    let mut it = args.iter();
    if it.next().map(String::as_str) != Some("upload") {
        return Err("missing command".into());
    }
    let (mut dir, mut server, mut key) = (None, None, None);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--server" => server = Some(value("--server")?),
            "--key" => key = Some(value("--key")?),
            flag if flag.starts_with("--") => return Err(format!("unknown option `{flag}`")),
            folder if dir.is_none() => dir = Some(PathBuf::from(folder)),
            _ => return Err("upload takes one recording folder".into()),
        }
    }
    let key = key.ok_or("--key is required")?;
    if key.trim().is_empty() {
        return Err("--key must not be empty".into());
    }
    Ok(UploadArgs {
        dir: dir.ok_or("a recording folder is required")?,
        server: server.ok_or("--server is required")?,
        key,
    })
}

/// The recording's `<base> - recording.json`: named after the folder when it is there, else the
/// only `* - recording.json` in it (a folder that was renamed).
fn manifest_in(dir: &Path) -> BoxResult<PathBuf> {
    if let Some(base) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) {
        let named = dir.join(naming::manifest_file(&base));
        if named.is_file() {
            return Ok(named);
        }
    }
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(" - recording.json"))
        })
        .collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("no recording.json in {}", dir.display()).into()),
        _ => Err(format!("more than one recording.json in {}", dir.display()).into()),
    }
}

/// The last line of an upload and whether it counts as success.
fn upload_result(outcome: &RunOutcome) -> (String, bool) {
    match outcome {
        RunOutcome::Uploaded(id) => (format!("ready {id}"), true),
        RunOutcome::Failed(_, reason) | RunOutcome::Dropped(_, reason) => {
            (format!("failed {reason}"), false)
        }
        RunOutcome::QueueNotSaved(_, why) => {
            (format!("failed the upload queue could not be saved: {why}"), false)
        }
        RunOutcome::WaitingForServer => {
            ("failed the server address is missing or not allowed".into(), false)
        }
        RunOutcome::WaitingForKey => ("failed no key was given".into(), false),
        RunOutcome::Idle => ("failed nothing was due to upload".into(), false),
    }
}

/// One line when a file starts (`seen` is the last file index printed), none for the ticks between.
fn file_line(seen: &mut usize, p: &UploadProgress) -> Option<String> {
    if p.file_index <= *seen {
        return None;
    }
    *seen = p.file_index;
    Some(format!(
        "[{}/{}] sending ({} in total)",
        p.file_index,
        p.file_count,
        human_bytes(p.bytes_total)
    ))
}

/// What the worker says while it prepares the audio: the two tracks are mixed into one file before
/// anything is sent, and a mix that fails sends the two tracks instead.
fn event_line(event: &UploadEvent) -> String {
    match event {
        UploadEvent::Mixing(_) => "mixing the two tracks into one file".into(),
        UploadEvent::MixFailed { error, .. } => {
            format!("mix failed, sending the two tracks instead: {error}")
        }
        UploadEvent::MixWorkFolderLeft { path, .. } => {
            format!("could not remove the mix work folder {}", path.display())
        }
        UploadEvent::MicTrackDamaged { issue, .. } => {
            format!("the mic track is damaged, the mix has silence for the rest of it: {issue}")
        }
        UploadEvent::ServerIdNotSaved { error, .. } => {
            format!("the server id could not be saved, so a transcript will stay on this computer: {error}")
        }
    }
}

/// How long until a failed item is due again; `None` when it needs a manual retry (or is not failed).
fn retry_wait(queue: &UploadQueue, id: Uuid) -> Option<Duration> {
    queue.items().iter().find(|i| i.id == id).and_then(|i| match &i.state {
        ItemState::Failed { next_at: Some(at), .. } => {
            Some(at.duration_since(SystemTime::now()).unwrap_or_default())
        }
        _ => None,
    })
}

/// Uploads one recording folder with the app's own worker. Returns whether it ended `ready`.
fn upload_dir(args: &UploadArgs) -> BoxResult<bool> {
    let manifest = manifest_in(&args.dir)?;
    let mut queue = UploadQueue::load(&args.dir.join(QUEUE_FILE))?;
    queue.enqueue(manifest.clone());
    queue.retry_failed();
    let id = queue
        .items()
        .iter()
        .find(|i| i.manifest_path == manifest)
        .map(|i| i.id)
        .ok_or("the recording could not be queued")?;
    let client = upload::http_client(Timeouts::default());
    let settings = WorkerSettings {
        server_url: Some(args.server.clone()),
        key: Some(args.key.clone()),
    };
    let mut seen = 0;
    loop {
        let mut on_progress = |p: UploadProgress| {
            if let Some(line) = file_line(&mut seen, &p) {
                println!("{line}");
            }
        };
        let outcome = upload::run_once_observed(
            &mut queue,
            &client,
            &settings,
            SystemTime::now(),
            &mut on_progress,
            &mut |event| println!("{}", event_line(&event)),
        );
        if let (RunOutcome::Failed(_, reason), Some(wait)) = (&outcome, retry_wait(&queue, id)) {
            println!("retrying in {}s: {reason}", wait.as_secs());
            std::thread::sleep(wait);
            seen = 0;
            continue;
        }
        let already_done = queue
            .items()
            .iter()
            .any(|i| i.id == id && i.state == ItemState::Done);
        if outcome == RunOutcome::Idle && already_done {
            println!("ready {id}");
            return Ok(true);
        }
        let (line, ok) = upload_result(&outcome);
        println!("{line}");
        return Ok(ok);
    }
}

#[derive(Debug, PartialEq, Eq)]
struct TranscribeArgs {
    dir: PathBuf,
    model: PathBuf,
    vad: PathBuf,
    threads: Option<i32>,
    cpu_only: bool,
}

fn parse_transcribe_args(args: &[String]) -> Result<TranscribeArgs, String> {
    let mut it = args.iter();
    if it.next().map(String::as_str) != Some("transcribe") {
        return Err("missing command".into());
    }
    let (mut dir, mut model, mut vad, mut threads, mut cpu_only) = (None, None, None, None, false);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--model" => model = Some(PathBuf::from(value("--model")?)),
            "--vad" => vad = Some(PathBuf::from(value("--vad")?)),
            "--threads" => {
                let raw = value("--threads")?;
                let n: i32 = raw
                    .parse()
                    .map_err(|_| format!("--threads wants a whole number, got `{raw}`"))?;
                if n < 1 {
                    return Err("--threads must be at least 1".into());
                }
                threads = Some(n);
            }
            "--cpu" => cpu_only = true,
            flag if flag.starts_with("--") => return Err(format!("unknown option `{flag}`")),
            folder if dir.is_none() => dir = Some(PathBuf::from(folder)),
            _ => return Err("transcribe takes one recording folder".into()),
        }
    }
    Ok(TranscribeArgs {
        dir: dir.ok_or("a recording folder is required")?,
        model: model.ok_or("--model is required")?,
        vad: vad.ok_or("--vad is required")?,
        threads,
        cpu_only,
    })
}

/// The catalogue id a model file stands for: `ggml-small-q8_0.bin` is `small-q8_0`.
fn model_id_of(model: &Path) -> String {
    let stem = model
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    stem.strip_prefix("ggml-").unwrap_or(&stem).to_string()
}

/// The recording's base name: its manifest file name without the ` - recording.json` ending.
fn base_of(manifest: &Path) -> BoxResult<String> {
    let name = manifest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.strip_suffix(naming::MANIFEST_SUFFIX)
        .map(str::to_string)
        .ok_or_else(|| format!("{} is not a recording manifest", manifest.display()).into())
}

/// Transcribes the mixed recording in a folder and writes the three transcript files beside it.
fn transcribe_dir(args: &TranscribeArgs) -> BoxResult<()> {
    let manifest = manifest_in(&args.dir)?;
    let base = base_of(&manifest)?;
    let parts = recorder_core::mix::complete_parts(&args.dir, &base).ok_or_else(|| {
        format!(
            "{} has no finished mixed recording; the app mixes it when you open the recording",
            args.dir.display()
        )
    })?;
    let sidecar = args.dir.join(recorder_core::sidecar::jsonl_file(&base));
    let speakers = sidecar.is_file().then_some(sidecar);

    let mut opts = transcribe::TranscribeOpts::new(model_id_of(&args.model));
    if let Some(threads) = args.threads {
        opts.threads = threads;
    }
    opts.use_gpu = !args.cpu_only;

    println!("transcribing {} parts with {}", parts.len(), opts.model_id);
    let last_step = std::cell::Cell::new(None::<u32>);
    let progress = |fraction: f32| {
        let step = (fraction * 10.0) as u32 * 10;
        if last_step.get() != Some(step) {
            last_step.set(Some(step));
            println!("transcribing {step}%");
        }
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let transcript = transcribe::transcribe_file(
        &parts,
        speakers.as_deref(),
        &args.model,
        &args.vad,
        &opts,
        &progress,
        &cancel,
    )?;
    let outputs = transcribe::write_outputs(&args.dir, &base, &transcript)?;
    println!(
        "done {} ({} segments, {:.2}x real time)",
        outputs.txt.display(),
        transcript.segments.len(),
        transcript.rtf
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("transcribe") {
        let parsed = match parse_transcribe_args(&args) {
            Ok(p) => p,
            Err(msg) => {
                eprintln!("error: {msg}\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        return match transcribe_dir(&parsed) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("upload") {
        let parsed = match parse_upload_args(&args) {
            Ok(p) => p,
            Err(msg) => {
                eprintln!("error: {msg}\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        return match upload_dir(&parsed) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let parsed = match parse_args(&args) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("error: {msg}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match record(&parsed) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn base_args() -> RecordArgs {
        RecordArgs {
            input: Input::Synthetic,
            secs: 5,
            out: PathBuf::from("d"),
            title: String::new(),
            pause_at: None,
            resume_at: None,
            events: None,
        }
    }

    #[test]
    fn parses_a_full_record_command() {
        let parsed = parse_args(&args(&[
            "record", "--synthetic", "5", "--out", "d", "--title", "Weekly sync",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            RecordArgs {
                title: "Weekly sync".into(),
                ..base_args()
            }
        );
    }

    #[test]
    fn parses_pause_resume_and_events() {
        let parsed = parse_args(&args(&[
            "record", "--synthetic", "6", "--out", "d", "--pause-at", "2", "--resume-at", "4",
            "--events", "e.jsonl",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            RecordArgs {
                secs: 6,
                pause_at: Some(2),
                resume_at: Some(4),
                events: Some(PathBuf::from("e.jsonl")),
                ..base_args()
            }
        );
    }

    #[test]
    fn rejects_bad_input_with_a_reason() {
        for bad in [
            args(&[]),
            args(&["play"]),
            args(&["record", "--out", "d"]),
            args(&["record", "--synthetic", "5"]),
            args(&["record", "--synthetic", "0", "--out", "d"]),
            args(&["record", "--synthetic", "x", "--out", "d"]),
            args(&["record", "--synthetic", "5", "--out"]),
            args(&["record", "--synthetic", "5", "--out", "d", "--loud"]),
            args(&["record", "--synthetic", "5", "--out", "d", "--resume-at", "3"]),
            args(&["record", "--synthetic", "5", "--out", "d", "--pause-at", "5"]),
            args(&[
                "record", "--synthetic", "5", "--out", "d", "--pause-at", "3", "--resume-at", "3",
            ]),
            args(&["record", "--synthetic", "5", "--out", "d", "--events"]),
            // R3-C1: a resume past the end of the run.
            args(&[
                "record", "--synthetic", "5", "--out", "d", "--pause-at", "3", "--resume-at", "6",
            ]),
        ] {
            assert!(parse_args(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_resume_at_the_very_end_is_a_pause_to_the_end() {
        let parsed = parse_args(&args(&[
            "record", "--synthetic", "5", "--out", "d", "--pause-at", "3", "--resume-at", "5",
        ]))
        .unwrap();
        assert_eq!((parsed.pause_at, parsed.resume_at), (Some(3), Some(5)));
    }

    #[test]
    fn parses_live_capture_commands() {
        let both = parse_args(&args(&[
            "record", "--mic", "--system", "--secs", "5", "--out", "d",
        ]))
        .unwrap();
        assert_eq!(
            both,
            RecordArgs {
                input: Input::Live { mic: true, system: true },
                ..base_args()
            }
        );
        let system_only =
            parse_args(&args(&["record", "--system", "--secs", "9", "--out", "d"])).unwrap();
        assert_eq!(system_only.input, Input::Live { mic: false, system: true });
        assert_eq!(system_only.secs, 9);
    }

    #[test]
    fn rejects_inconsistent_live_flags() {
        for bad in [
            args(&["record", "--secs", "5", "--out", "d"]),
            args(&["record", "--mic", "--out", "d"]),
            args(&["record", "--mic", "--secs", "0", "--out", "d"]),
            args(&["record", "--mic", "--secs", "5", "--synthetic", "5", "--out", "d"]),
            args(&["record", "--synthetic", "5", "--mic", "--out", "d"]),
            args(&["record", "--mic", "--secs", "5", "--out", "d", "--pause-at", "2"]),
        ] {
            assert!(parse_args(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn progress_is_one_line_on_a_terminal_and_one_line_per_track_when_piped() {
        let tracks = [("mic", 1_258_291), ("meeting", 4_200)];
        assert_eq!(
            progress_text(true, 5, &tracks),
            "[mic] 00:05 1.2 MB  [meeting] 00:05 5 KB"
        );
        let piped = progress_text(false, 5, &tracks);
        assert_eq!(piped, "[mic] 00:05 1.2 MB\n[meeting] 00:05 5 KB");
        assert!(!piped.contains('\r'));
        assert_eq!(progress_text(false, 5, &[("mic", 0)]), "[mic] 00:05 0 KB");
    }

    #[cfg(not(feature = "live"))]
    #[test]
    fn a_build_without_live_capture_refuses_real_audio_up_front() {
        let out = temp_dir();
        let parsed =
            parse_args(&args(&["record", "--mic", "--secs", "1", "--out", out.to_str().unwrap()]))
                .unwrap();
        let err = record(&parsed).unwrap_err().to_string();
        assert!(err.contains("no live capture"), "{err}");
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0, "no folder was created");
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn parses_a_transcribe_command() {
        let parsed = parse_transcribe_args(&args(&[
            "transcribe", "rec dir", "--model", "m/ggml-small-q8_0.bin", "--vad", "m/v.bin", "--threads", "6", "--cpu",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            TranscribeArgs {
                dir: PathBuf::from("rec dir"),
                model: PathBuf::from("m/ggml-small-q8_0.bin"),
                vad: PathBuf::from("m/v.bin"),
                threads: Some(6),
                cpu_only: true,
            }
        );
        let plain = parse_transcribe_args(&args(&["transcribe", "d", "--model", "m", "--vad", "v"])).unwrap();
        assert_eq!((plain.threads, plain.cpu_only), (None, false));
    }

    #[test]
    fn rejects_bad_transcribe_input_with_a_reason() {
        for (bad, reason) in [
            (args(&["transcribe", "--model", "m", "--vad", "v"]), "folder"),
            (args(&["transcribe", "d", "--vad", "v"]), "--model"),
            (args(&["transcribe", "d", "--model", "m"]), "--vad"),
            (args(&["transcribe", "d", "--model", "m", "--vad", "v", "--threads", "0"]), "at least 1"),
            (args(&["transcribe", "d", "--model", "m", "--vad", "v", "--threads", "x"]), "whole number"),
            (args(&["transcribe", "d", "e", "--model", "m", "--vad", "v"]), "one recording folder"),
            (args(&["transcribe", "d", "--model", "m", "--vad", "v", "--gpu"]), "unknown option"),
            (args(&["transcribe", "d", "--model"]), "needs a value"),
        ] {
            let err = parse_transcribe_args(&bad).unwrap_err();
            assert!(err.contains(reason), "{bad:?} gave {err}");
        }
    }

    #[test]
    fn a_model_file_name_gives_its_catalogue_id() {
        assert_eq!(model_id_of(Path::new("/x/ggml-small-q8_0.bin")), "small-q8_0");
        assert_eq!(model_id_of(Path::new("/x/ggml-large-v3-turbo-q5_0.bin")), "large-v3-turbo-q5_0");
        assert_eq!(model_id_of(Path::new("/x/custom.bin")), "custom");
    }

    #[test]
    fn the_base_name_comes_from_the_manifest_name() {
        assert_eq!(
            base_of(Path::new("/r/2026-12-03 10.00 Sync - recording.json")).unwrap(),
            "2026-12-03 10.00 Sync"
        );
        assert!(base_of(Path::new("/r/notes.json")).is_err());
    }

    #[test]
    fn a_folder_without_a_finished_mix_is_refused_with_the_reason() {
        let dir = temp_dir();
        fs::write(dir.join("A - recording.json"), b"{}").unwrap();
        let err = transcribe_dir(&TranscribeArgs {
            dir: dir.clone(),
            model: PathBuf::from("m"),
            vad: PathBuf::from("v"),
            threads: None,
            cpu_only: true,
        })
        .unwrap_err();
        assert!(err.to_string().contains("no finished mixed recording"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parses_an_upload_command() {
        let parsed = parse_upload_args(&args(&[
            "upload", "some dir", "--server", "http://os.localhost:3201", "--key", "k",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            UploadArgs {
                dir: PathBuf::from("some dir"),
                server: "http://os.localhost:3201".into(),
                key: "k".into(),
            }
        );
    }

    #[test]
    fn rejects_bad_upload_input_without_echoing_the_key() {
        for bad in [
            args(&["upload"]),
            args(&["upload", "d", "--key", "k"]),
            args(&["upload", "d", "--server", "http://x"]),
            args(&["upload", "--server", "http://x", "--key", "k"]),
            args(&["upload", "d", "--server"]),
            args(&["upload", "d", "--server", "http://x", "--key", "k", "--loud"]),
            args(&["upload", "d", "e", "--server", "http://x", "--key", "k"]),
            args(&["upload", "d", "--server", "http://x", "--key", "  "]),
        ] {
            let err = parse_upload_args(&bad).unwrap_err();
            assert!(!err.contains("--key k"), "{err}");
            assert!(!err.is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn upload_ends_in_one_ready_or_failed_line() {
        let id = Uuid::nil();
        assert_eq!(upload_result(&RunOutcome::Uploaded(id)), (format!("ready {id}"), true));
        let failed = upload_result(&RunOutcome::Failed(id, upload::ERR_KEY_REJECTED.into()));
        assert_eq!(failed, (format!("failed {}", upload::ERR_KEY_REJECTED), false));
        let dropped = upload_result(&RunOutcome::Dropped(id, upload::MSG_DELETED.into()));
        assert_eq!(dropped, (format!("failed {}", upload::MSG_DELETED), false));
        for outcome in [
            RunOutcome::Idle,
            RunOutcome::WaitingForServer,
            RunOutcome::WaitingForKey,
            RunOutcome::QueueNotSaved(id, "disk full".into()),
        ] {
            let (line, ok) = upload_result(&outcome);
            assert!(line.starts_with("failed "), "{line}");
            assert!(!ok);
        }
    }

    #[test]
    fn upload_progress_prints_one_line_per_file_not_per_tick() {
        let mut seen = 0;
        let place = |index, sent| UploadProgress {
            recording: Uuid::nil(),
            file_index: index,
            file_count: 3,
            bytes_sent: sent,
            bytes_total: 3 * 1024 * 1024,
        };
        assert_eq!(
            file_line(&mut seen, &place(1, 0)).as_deref(),
            Some("[1/3] sending (3.0 MB in total)")
        );
        assert_eq!(file_line(&mut seen, &place(1, 500_000)), None);
        assert_eq!(
            file_line(&mut seen, &place(2, 1_000_000)).as_deref(),
            Some("[2/3] sending (3.0 MB in total)")
        );
    }

    #[test]
    fn upload_says_when_it_mixes_and_when_a_failed_mix_sends_the_two_tracks() {
        assert_eq!(
            event_line(&UploadEvent::Mixing(Uuid::nil())),
            "mixing the two tracks into one file"
        );
        let failed = UploadEvent::MixFailed { recording: Uuid::nil(), error: "mic.ogg cannot be decoded".into() };
        assert_eq!(
            event_line(&failed),
            "mix failed, sending the two tracks instead: mic.ogg cannot be decoded"
        );
        let left = UploadEvent::MixWorkFolderLeft { recording: Uuid::nil(), path: PathBuf::from("/x/.mix-1") };
        assert!(event_line(&left).contains("/x/.mix-1"));
    }

    #[test]
    fn the_manifest_is_found_by_the_folder_name_or_the_only_recording_json() {
        let dir = temp_dir();
        let named = dir.join("2026-12-02 10.00 Sync");
        fs::create_dir_all(&named).unwrap();
        assert!(manifest_in(&named).is_err());
        fs::write(named.join("2026-12-02 10.00 Sync - recording.json"), "{}").unwrap();
        assert_eq!(
            manifest_in(&named).unwrap(),
            named.join("2026-12-02 10.00 Sync - recording.json")
        );
        let renamed = dir.join("moved");
        fs::create_dir_all(&renamed).unwrap();
        fs::write(renamed.join("a - recording.json"), "{}").unwrap();
        assert_eq!(manifest_in(&renamed).unwrap(), renamed.join("a - recording.json"));
        fs::write(renamed.join("b - recording.json"), "{}").unwrap();
        assert!(manifest_in(&renamed).is_err(), "two manifests are ambiguous");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn formats_progress_values() {
        assert_eq!(mmss(5), "00:05");
        assert_eq!(mmss(754), "12:34");
        assert_eq!(human_bytes(0), "0 KB");
        assert_eq!(human_bytes(4200), "5 KB");
        assert_eq!(human_bytes(1_258_291), "1.2 MB");
    }

    fn msg(kind: &str, session: &str, at: i64, extra: &str) -> ExtensionMessage {
        messages::parse_line(&format!(
            r#"{{"v":1,"kind":"{kind}","meet_session":"{session}","at":{at}{extra}}}"#
        ))
        .unwrap()
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-cli-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn speaker_events_inside_a_pause_or_from_another_call_are_refused() {
        let t0 = Instant::now();
        let mut clock = RecordingClock::start(t0);
        clock.pause(t0 + Duration::from_secs(2));
        clock.resume(t0 + Duration::from_secs(4));
        let events = vec![
            msg("speaker_changed", "abc", 1_000, r#","name":"Ana""#),
            msg("speaker_changed", "abc", 3_000, r#","name":"Ben""#),
            msg("speaker_changed", "zzz", 4_500, r#","name":"Cy""#),
            msg("caption_block", "abc", 5_000, r#","name":"Ana","duration_ms":500"#),
        ];
        let dir = temp_dir();
        let end = t0 + Duration::from_secs(6);
        let (files, refused) =
            log_speaker_events(&dir, "x", &events, Some("abc"), &clock, t0, end).unwrap();
        let jsonl = fs::read_to_string(files.unwrap().jsonl).unwrap();
        assert_eq!(refused, 2);
        assert_eq!(jsonl.lines().count(), 2);
        assert!(jsonl.contains(r#""t_ms":1000"#), "{jsonl}");
        assert!(jsonl.contains(r#""t_end_ms":3000"#), "{jsonl}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_bound_call_means_no_sidecar_files() {
        let t0 = Instant::now();
        let clock = RecordingClock::start(t0);
        let events = vec![msg("speaker_changed", "abc", 1_000, r#","name":"Ana""#)];
        let dir = temp_dir();
        let end = t0 + Duration::from_secs(6);
        let (files, refused) =
            log_speaker_events(&dir, "x", &events, None, &clock, t0, end).unwrap();
        assert_eq!(files, None);
        assert_eq!(refused, 1);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn events_after_the_end_of_the_run_are_refused() {
        let t0 = Instant::now();
        let clock = RecordingClock::start(t0);
        let events = vec![
            msg("speaker_changed", "abc", 5_000, r#","name":"Ana""#),
            msg("speaker_changed", "abc", 9_000, r#","name":"Ben""#),
        ];
        let dir = temp_dir();
        let end = t0 + Duration::from_secs(6);
        let (files, refused) =
            log_speaker_events(&dir, "x", &events, Some("abc"), &clock, t0, end).unwrap();
        assert_eq!(refused, 1);
        let jsonl = fs::read_to_string(files.unwrap().jsonl).unwrap();
        assert_eq!(jsonl.lines().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_ended_call_is_not_counted_as_open() {
        let t0 = Instant::now();
        let events = vec![
            msg("call_started", "a", 0, ""),
            msg("call_ended", "a", 0, ""),
            msg("call_started", "b", 0, ""),
        ];
        assert_eq!(bind_session(&events, t0), (Some("b".to_string()), None));
    }

    #[test]
    fn a_call_that_ends_mid_run_stays_bound_and_keeps_its_earlier_speakers() {
        let t0 = Instant::now();
        let events = vec![
            msg("call_started", "a", 0, ""),
            msg("speaker_changed", "a", 1_000, r#","name":"Ana""#),
            msg("call_ended", "a", 3_000, ""),
        ];
        let (bound, warning) = bind_session(&events, t0);
        assert_eq!((bound.as_deref(), warning), (Some("a"), None));
        let clock = RecordingClock::start(t0);
        let dir = temp_dir();
        let end = t0 + Duration::from_secs(6);
        let (files, refused) =
            log_speaker_events(&dir, "x", &events, bound.as_deref(), &clock, t0, end).unwrap();
        assert_eq!(refused, 0);
        assert!(files.is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_blank_speaker_name_is_rejected_when_loading() {
        let dir = temp_dir();
        let p = dir.join("e.jsonl");
        fs::write(
            &p,
            r#"{"v":1,"kind":"caption_block","meet_session":"a","at":1,"name":"  ","duration_ms":5}"#,
        )
        .unwrap();
        assert!(load_events(&p).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_call_in_the_events_file_is_bound_with_a_warning_when_several_are_open() {
        let t0 = Instant::now();
        let events = vec![
            msg("call_started", "old-call", 0, ""),
            msg("call_started", "new-call", 0, ""),
        ];
        let (bound, warning) = bind_session(&events, t0);
        assert_eq!(bound.as_deref(), Some("new-call"));
        assert!(warning.unwrap().contains("new-call"));
        assert_eq!(bind_session(&[], t0), (None, None));
    }

    #[test]
    fn events_files_must_carry_what_the_sidecar_needs() {
        let dir = temp_dir();
        let write = |name: &str, body: &str| {
            let p = dir.join(name);
            fs::write(&p, body).unwrap();
            p
        };
        let no_name = write(
            "a.jsonl",
            r#"{"v":1,"kind":"speaker_changed","meet_session":"a","at":1}"#,
        );
        assert!(load_events(&no_name).is_err());
        let no_duration = write(
            "b.jsonl",
            r#"{"v":1,"kind":"caption_block","meet_session":"a","at":1,"name":"Ana"}"#,
        );
        assert!(load_events(&no_duration).is_err());
        let garbage = write("c.jsonl", "not json\n");
        assert!(load_events(&garbage).is_err());
        let ok = write(
            "d.jsonl",
            "\n{\"v\":1,\"kind\":\"call_started\",\"meet_session\":\"a\",\"at\":9}\n{\"v\":1,\"kind\":\"title\",\"meet_session\":\"a\",\"at\":2}\n",
        );
        let loaded = load_events(&ok).unwrap();
        assert_eq!(loaded.iter().map(|m| m.at).collect::<Vec<_>>(), vec![2, 9]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
