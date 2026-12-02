//! The app's end of the Chrome bridge (plan Task 14, D6 A): a local socket the native host
//! connects to, one line of JSON per extension message, and the liveness rule that stops a
//! Meet-started recording when Chrome goes away.
//!
//! [`Bridge`] holds the rules and is generic over [`BridgeEngine`], so the tests run it against a
//! fake engine. [`serve`] is the socket plumbing around it. Neither takes a lock of its own: the
//! caller (`lib.rs`) runs every call with the app's shared state locked, and never refreshes the
//! tray from inside one.

use std::collections::HashSet;
use std::io::{self, BufRead, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::Listener as _;
use interprocess::local_socket::{Listener, Stream};
use recorder_core::liveness::HostLiveness;
use recorder_core::messages::{ExtensionMessage, MAX_LINE_BYTES, MsgKind, parse_line};
use recorder_core::state::{ActiveMeets, Effect, Event};

use crate::engine::Engine;

/// A Meet recording started by the extension ends this long after Chrome's host connection drops
/// (unless the extension reconnects and re-announces the call first).
pub const GRACE: Duration = Duration::from_secs(30);
/// How often the app checks for sessions whose grace ran out.
pub const LIVENESS_POLL: Duration = Duration::from_millis(500);

const FALLBACK_TITLE: &str = "Meeting";
const REPLY_OK: &[u8] = b"{\"ok\":true}\n";
const REPLY_INVALID: &[u8] = b"{\"ok\":false,\"error\":\"invalid_message\"}\n";

/// What the bridge needs from the recording engine.
pub trait BridgeEngine {
    fn meets_mut(&mut self) -> &mut ActiveMeets;
    fn handle(&mut self, event: Event) -> Vec<Effect>;
    fn handle_host_gone(&mut self, meet_session: String) -> Vec<Effect>;
    fn push_speaker(&mut self, msg: &ExtensionMessage, receipt: Instant);
    /// Records whether the extension's call detector is broken for one call. Each call owns its
    /// own flag, so one call's heartbeat never clears another's warning.
    fn set_detector_broken(&mut self, meet_session: &str, broken: bool);
    /// Shows "Chrome closed — recording stopped and saved." and counts the automatic stop.
    fn chrome_closed(&mut self);
    fn count(&mut self, counter: &str, n: u64);
    fn warn(&self, message: &str);
}

impl BridgeEngine for Engine {
    fn meets_mut(&mut self) -> &mut ActiveMeets {
        &mut self.meets
    }
    fn handle(&mut self, event: Event) -> Vec<Effect> {
        Engine::handle(self, event)
    }
    fn handle_host_gone(&mut self, meet_session: String) -> Vec<Effect> {
        Engine::handle_host_gone(self, meet_session)
    }
    fn push_speaker(&mut self, msg: &ExtensionMessage, receipt: Instant) {
        Engine::push_speaker(self, msg, receipt);
    }
    fn set_detector_broken(&mut self, meet_session: &str, broken: bool) {
        Engine::set_call_detector_broken(self, meet_session, broken);
    }
    fn chrome_closed(&mut self) {
        Engine::chrome_closed(self);
    }
    fn count(&mut self, counter: &str, n: u64) {
        self.usage.record(counter, n);
    }
    fn warn(&self, message: &str) {
        self.log().warn(message);
    }
}

/// The answer written back to the host for one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Ok,
    Invalid,
}

#[derive(Debug)]
pub struct Bridge {
    liveness: HostLiveness,
    open: HashSet<u64>,
    /// Lines that were dropped: malformed, over the size limit, or missing a required field.
    pub invalid_lines: u64,
}

impl Default for Bridge {
    fn default() -> Self {
        Self::new()
    }
}

impl Bridge {
    pub fn new() -> Self {
        Self { liveness: HostLiveness::new(GRACE), open: HashSet::new(), invalid_lines: 0 }
    }

    /// True while at least one native host (so, one Chrome with the extension) is connected.
    pub fn connected(&self) -> bool {
        !self.open.is_empty()
    }

    pub fn opened(&mut self, conn: u64) {
        self.open.insert(conn);
    }

    /// Connection `conn` closed. Its calls leave the open list now; a recording bound to one keeps
    /// running until its grace period ends (see [`Bridge::poll_due`]).
    pub fn closed<E: BridgeEngine>(&mut self, engine: &mut E, conn: u64, now: Instant) {
        self.open.remove(&conn);
        for session in self.liveness.closed(conn, now) {
            engine.meets_mut().ended(&session);
        }
    }

    /// Ends every call whose grace ran out. The notification and the counter only fire when a
    /// Meet-sourced recording was actually stopped, never for a manual recording or an idle app.
    pub fn poll_due<E: BridgeEngine>(&mut self, engine: &mut E, now: Instant) {
        for session in self.liveness.due(now) {
            engine.meets_mut().call_ended(&session);
            engine.set_detector_broken(&session, false);
            let effects = engine.handle_host_gone(session);
            if effects.contains(&Effect::StopAndSave) {
                engine.chrome_closed();
            }
        }
    }

    /// A line that could not be read at all (too long, not UTF-8).
    pub fn invalid<E: BridgeEngine>(&mut self, engine: &mut E, why: &str) -> Reply {
        self.invalid_lines += 1;
        engine.count("extension_invalid_lines", 1);
        engine.warn(&format!("extension line dropped: {why}"));
        Reply::Invalid
    }

    /// One line from the extension, received at `receipt`.
    pub fn line<E: BridgeEngine>(
        &mut self,
        engine: &mut E,
        conn: u64,
        line: &str,
        receipt: Instant,
    ) -> Reply {
        let msg = match parse_line(line) {
            Ok(msg) => msg,
            Err(e) => return self.invalid(engine, &e.to_string()),
        };
        if msg.text_dropped {
            engine.count("caption_text_dropped", 1);
        }
        let session = msg.meet_session.clone();
        match msg.kind {
            MsgKind::CallStarted => {
                self.liveness.announced(conn, &session);
                self.liveness.reannounced(&session);
                engine.meets_mut().started(&session, msg.title.as_deref(), receipt);
                engine.set_detector_broken(&session, false);
                let title = msg.title.clone().unwrap_or_else(|| FALLBACK_TITLE.to_string());
                engine.handle(Event::MeetStarted { meet_session: session, title });
            }
            MsgKind::CallEnded => {
                self.liveness.ended(&session);
                engine.meets_mut().call_ended(&session);
                engine.set_detector_broken(&session, false);
                engine.handle(Event::MeetEnded { meet_session: session });
            }
            MsgKind::Title => {
                let Some(title) = msg.title.clone() else {
                    return self.invalid(engine, "title message without a title");
                };
                engine.meets_mut().title(&session, &title, receipt);
                engine.handle(Event::TitleChanged { meet_session: session, title });
            }
            MsgKind::SpeakerChanged | MsgKind::CaptionBlock => engine.push_speaker(&msg, receipt),
            MsgKind::DetectorHealth => engine.set_detector_broken(&session, true),
        }
        Reply::Ok
    }
}

/// One event from a host connection, for the handler `lib.rs` supplies.
#[derive(Debug)]
pub enum ConnEvent {
    Opened(u64),
    Line { conn: u64, line: String, receipt: Instant },
    /// A line that was over the size limit or not UTF-8.
    Unreadable { conn: u64, why: String },
    Closed(u64),
}

pub type Handler = Arc<dyn Fn(ConnEvent) -> Reply + Send + Sync>;

#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    Line(String),
    TooLong,
    NotUtf8,
}

/// Reads one `\n`-ended line of at most [`MAX_LINE_BYTES`] bytes. A longer line is consumed to its
/// end and reported as [`LineRead::TooLong`], so one bad line never desynchronises the stream.
/// `None` is the end of the stream (a partial last line without `\n` is dropped).
pub fn read_bounded_line<R: BufRead>(reader: &mut R) -> io::Result<Option<LineRead>> {
    let mut buf = Vec::new();
    let limit = MAX_LINE_BYTES as u64 + 2;
    let read = reader.by_ref().take(limit).read_until(b'\n', &mut buf)?;
    if read == 0 {
        return Ok(None);
    }
    if buf.last() != Some(&b'\n') {
        if read as u64 == limit {
            skip_to_newline(reader)?;
            return Ok(Some(LineRead::TooLong));
        }
        return Ok(None);
    }
    buf.pop();
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    if buf.len() > MAX_LINE_BYTES {
        return Ok(Some(LineRead::TooLong));
    }
    Ok(Some(match String::from_utf8(buf) {
        Ok(line) => LineRead::Line(line),
        Err(_) => LineRead::NotUtf8,
    }))
}

fn skip_to_newline<R: BufRead>(reader: &mut R) -> io::Result<()> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(());
        }
        match available.iter().position(|b| *b == b'\n') {
            Some(at) => {
                reader.consume(at + 1);
                return Ok(());
            }
            None => {
                let all = available.len();
                reader.consume(all);
            }
        }
    }
}

fn serve_connection(conn: u64, stream: Stream, handler: &Handler) {
    handler(ConnEvent::Opened(conn));
    let mut reader = io::BufReader::new(stream);
    loop {
        let reply = match read_bounded_line(&mut reader) {
            Ok(Some(LineRead::Line(line))) => {
                handler(ConnEvent::Line { conn, line, receipt: Instant::now() })
            }
            Ok(Some(LineRead::TooLong)) => {
                handler(ConnEvent::Unreadable { conn, why: "line over the size limit".into() })
            }
            Ok(Some(LineRead::NotUtf8)) => {
                handler(ConnEvent::Unreadable { conn, why: "line is not UTF-8".into() })
            }
            Ok(None) | Err(_) => break,
        };
        let bytes = if reply == Reply::Ok { REPLY_OK } else { REPLY_INVALID };
        let writer = reader.get_mut();
        if writer.write_all(bytes).and_then(|()| writer.flush()).is_err() {
            break;
        }
    }
    handler(ConnEvent::Closed(conn));
}

/// Open host connections allowed at once. Chrome starts one host process per extension port, so a
/// handful is normal; the cap only stops a client that opens connections and never closes them
/// from pinning one thread each. A connection is not timed out when idle: the host holds it open
/// for as long as Chrome runs, and that is the liveness signal.
pub const MAX_CONNECTIONS: usize = 16;

/// One of the [`MAX_CONNECTIONS`] places; the place frees when this drops.
struct ConnSlot(Arc<AtomicUsize>);

impl ConnSlot {
    fn take(open: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let slot = Self(Arc::clone(open));
        // Only the accept thread takes slots; a failed take hands its count back when `slot` drops.
        if open.fetch_add(1, Ordering::SeqCst) < max { Some(slot) } else { None }
    }
}

impl Drop for ConnSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Accepts host connections forever on its own thread, one more thread per connection, at most
/// [`MAX_CONNECTIONS`] at a time (a further one is closed at once). The connections are numbered
/// from 1.
pub fn serve(listener: Listener, handler: Handler) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let next = AtomicU64::new(1);
        let open = Arc::new(AtomicUsize::new(0));
        loop {
            let stream = match listener.accept() {
                Ok(stream) => stream,
                Err(e) => {
                    eprintln!("native host connection not accepted: {e}");
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };
            let Some(slot) = ConnSlot::take(&open, MAX_CONNECTIONS) else {
                eprintln!("native host connection refused: {MAX_CONNECTIONS} are already open");
                drop(stream);
                continue;
            };
            let conn = next.fetch_add(1, Ordering::SeqCst);
            let handler = handler.clone();
            thread::spawn(move || {
                let _slot = slot;
                serve_connection(conn, stream, &handler);
            });
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn connections_past_the_cap_get_no_slot_and_a_freed_slot_is_reused() {
        let open = Arc::new(AtomicUsize::new(0));
        let held: Vec<ConnSlot> =
            (0..3).map(|_| ConnSlot::take(&open, 3).expect("under the cap")).collect();
        assert!(ConnSlot::take(&open, 3).is_none(), "the fourth is refused");
        assert_eq!(open.load(Ordering::SeqCst), 3, "a refusal takes nothing");
        drop(held);
        assert_eq!(open.load(Ordering::SeqCst), 0);
        assert!(ConnSlot::take(&open, 3).is_some());
    }

    #[derive(Default)]
    struct FakeEngine {
        meets: ActiveMeets,
        events: Vec<Event>,
        speakers: Vec<(MsgKind, String)>,
        broken: Vec<(String, bool)>,
        notifications: u32,
        counters: Vec<(String, u64)>,
        /// What `handle_host_gone` answers.
        host_gone_effects: Vec<Effect>,
        host_gone_calls: Vec<String>,
    }

    impl BridgeEngine for FakeEngine {
        fn meets_mut(&mut self) -> &mut ActiveMeets {
            &mut self.meets
        }
        fn handle(&mut self, event: Event) -> Vec<Effect> {
            self.events.push(event);
            vec![]
        }
        fn handle_host_gone(&mut self, meet_session: String) -> Vec<Effect> {
            self.host_gone_calls.push(meet_session);
            self.host_gone_effects.clone()
        }
        fn push_speaker(&mut self, msg: &ExtensionMessage, _receipt: Instant) {
            self.speakers.push((msg.kind, msg.name.clone().unwrap_or_default()));
        }
        fn set_detector_broken(&mut self, meet_session: &str, broken: bool) {
            self.broken.push((meet_session.to_string(), broken));
        }
        fn chrome_closed(&mut self) {
            self.notifications += 1;
            self.counters.push(("auto_stops.host_gone".into(), 1));
        }
        fn count(&mut self, counter: &str, n: u64) {
            self.counters.push((counter.to_string(), n));
        }
        fn warn(&self, _message: &str) {}
    }

    fn msg(kind: &str, extra: &str) -> String {
        format!(r#"{{"v":1,"kind":"{kind}","meet_session":"abc-defg-hij","at":1{extra}}}"#)
    }

    fn send(bridge: &mut Bridge, engine: &mut FakeEngine, conn: u64, line: &str) -> Reply {
        bridge.line(engine, conn, line, Instant::now())
    }

    #[test]
    fn call_started_registers_the_call_and_tells_the_state_machine() {
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        bridge.opened(1);
        let reply = send(&mut bridge, &mut engine, 1, &msg("call_started", r#","title":"Weekly sync""#));
        assert_eq!(reply, Reply::Ok);
        assert_eq!(engine.meets.latest_title().as_deref(), Some("Weekly sync"));
        assert_eq!(
            engine.events,
            vec![Event::MeetStarted { meet_session: "abc-defg-hij".into(), title: "Weekly sync".into() }]
        );
        assert!(bridge.connected());
    }

    #[test]
    fn call_started_without_a_title_uses_the_fallback_title() {
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        assert_eq!(
            engine.events,
            vec![Event::MeetStarted { meet_session: "abc-defg-hij".into(), title: "Meeting".into() }]
        );
    }

    #[test]
    fn call_ended_and_title_map_to_their_events() {
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        send(&mut bridge, &mut engine, 1, &msg("title", r#","title":"Renamed""#));
        send(&mut bridge, &mut engine, 1, &msg("call_ended", ""));
        assert_eq!(
            engine.events[1..],
            [
                Event::TitleChanged { meet_session: "abc-defg-hij".into(), title: "Renamed".into() },
                Event::MeetEnded { meet_session: "abc-defg-hij".into() },
            ]
        );
        assert_eq!(engine.meets.latest_title(), None, "the ended call leaves the open list");
    }

    #[test]
    fn speaker_events_go_to_push_speaker_and_detector_health_raises_the_warning() {
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        send(&mut bridge, &mut engine, 1, &msg("speaker_changed", r#","name":"Ana""#));
        send(&mut bridge, &mut engine, 1, &msg("caption_block", r#","name":"Ben","duration_ms":900"#));
        send(&mut bridge, &mut engine, 1, &msg("detector_health", ""));
        assert_eq!(
            engine.speakers,
            vec![(MsgKind::SpeakerChanged, "Ana".to_string()), (MsgKind::CaptionBlock, "Ben".to_string())]
        );
        let call = "abc-defg-hij".to_string();
        assert_eq!(engine.broken, vec![(call.clone(), true)]);
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        assert_eq!(engine.broken, vec![(call.clone(), true), (call, false)], "a detected call clears its warning");
    }

    #[test]
    fn a_call_clears_only_its_own_detector_warning() {
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        let other = |kind: &str| {
            format!(r#"{{"v":1,"kind":"{kind}","meet_session":"zzz-yyyy-xxx","at":1}}"#)
        };
        send(&mut bridge, &mut engine, 1, &msg("detector_health", ""));
        send(&mut bridge, &mut engine, 2, &other("call_started"));
        send(&mut bridge, &mut engine, 2, &other("call_ended"));
        assert_eq!(
            engine.broken,
            vec![
                ("abc-defg-hij".to_string(), true),
                ("zzz-yyyy-xxx".to_string(), false),
                ("zzz-yyyy-xxx".to_string(), false),
            ],
            "every flag change names the call it came from"
        );
    }

    #[test]
    fn a_call_that_never_returns_drops_its_detector_warning_with_its_grace() {
        let t0 = Instant::now();
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        send(&mut bridge, &mut engine, 1, &msg("detector_health", ""));
        bridge.closed(&mut engine, 1, t0);
        bridge.poll_due(&mut engine, t0 + Duration::from_secs(31));
        assert_eq!(engine.broken.last(), Some(&("abc-defg-hij".to_string(), false)));
    }

    #[test]
    fn invalid_lines_are_dropped_counted_and_answered_invalid() {
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        assert_eq!(send(&mut bridge, &mut engine, 1, "not json"), Reply::Invalid);
        assert_eq!(send(&mut bridge, &mut engine, 1, &msg("title", "")), Reply::Invalid);
        assert_eq!(bridge.invalid_lines, 2);
        assert!(engine.events.is_empty());
        assert_eq!(engine.counters.iter().filter(|(c, _)| c == "extension_invalid_lines").count(), 2);
    }

    #[test]
    fn caption_text_is_counted_when_it_is_dropped() {
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        send(&mut bridge, &mut engine, 1, &msg("caption_block", r#","name":"Ana","text":"hello""#));
        assert!(engine.counters.contains(&("caption_text_dropped".to_string(), 1)));
    }

    #[test]
    fn a_due_session_with_a_stopped_meet_recording_notifies_once_and_counts_once() {
        let t0 = Instant::now();
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        engine.host_gone_effects = vec![Effect::StopAndSave];
        bridge.opened(1);
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        bridge.closed(&mut engine, 1, t0);
        assert!(!bridge.connected());

        bridge.poll_due(&mut engine, t0 + Duration::from_secs(29));
        assert_eq!((engine.notifications, engine.host_gone_calls.len()), (0, 0), "still in grace");
        bridge.poll_due(&mut engine, t0 + Duration::from_secs(30));
        assert_eq!(engine.host_gone_calls, vec!["abc-defg-hij"]);
        assert_eq!(engine.notifications, 1);
        assert_eq!(engine.counters.iter().filter(|(c, _)| c == "auto_stops.host_gone").count(), 1);
        bridge.poll_due(&mut engine, t0 + Duration::from_secs(60));
        assert_eq!(engine.notifications, 1, "a session comes due once");
    }

    #[test]
    fn a_due_session_the_state_machine_ignores_sends_nothing() {
        let t0 = Instant::now();
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        engine.host_gone_effects = vec![Effect::Ignore(recorder_core::state::Reason::ManualStopsManually)];
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        bridge.closed(&mut engine, 1, t0);
        bridge.poll_due(&mut engine, t0 + Duration::from_secs(31));
        assert_eq!(engine.host_gone_calls.len(), 1);
        assert_eq!(engine.notifications, 0);
        assert!(engine.counters.iter().all(|(c, _)| c != "auto_stops.host_gone"));
    }

    #[test]
    fn a_reconnect_inside_the_grace_keeps_the_recording() {
        let t0 = Instant::now();
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        engine.host_gone_effects = vec![Effect::StopAndSave];
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        bridge.closed(&mut engine, 1, t0);
        bridge.opened(2);
        send(&mut bridge, &mut engine, 2, &msg("call_started", ""));
        bridge.poll_due(&mut engine, t0 + Duration::from_secs(120));
        assert!(engine.host_gone_calls.is_empty());
        assert_eq!(engine.notifications, 0);
    }

    #[test]
    fn a_stop_mark_outlives_a_closed_connection_and_ends_with_the_call_or_its_grace() {
        let t0 = Instant::now();
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        send(&mut bridge, &mut engine, 1, &msg("call_started", ""));
        engine.meets.stop_by_user("abc-defg-hij");
        bridge.closed(&mut engine, 1, t0);
        assert!(engine.meets.is_stopped_by_user("abc-defg-hij"), "a service-worker restart keeps it");

        bridge.poll_due(&mut engine, t0 + Duration::from_secs(31));
        assert!(!engine.meets.is_stopped_by_user("abc-defg-hij"), "the grace ran out: the call is gone");

        engine.meets.stop_by_user("abc-defg-hij");
        send(&mut bridge, &mut engine, 2, &msg("call_ended", ""));
        assert!(!engine.meets.is_stopped_by_user("abc-defg-hij"), "call_ended clears it");
    }

    #[test]
    fn closing_a_connection_removes_its_calls_from_the_open_list_at_once() {
        let t0 = Instant::now();
        let (mut bridge, mut engine) = (Bridge::new(), FakeEngine::default());
        send(&mut bridge, &mut engine, 1, &msg("call_started", r#","title":"Weekly sync""#));
        bridge.closed(&mut engine, 1, t0);
        assert_eq!(engine.meets.latest_title(), None);
    }

    fn read_all(input: &[u8]) -> Vec<LineRead> {
        let mut reader = Cursor::new(input.to_vec());
        let mut out = Vec::new();
        while let Some(read) = read_bounded_line(&mut reader).unwrap() {
            out.push(read);
        }
        out
    }

    #[test]
    fn lines_are_split_on_newlines_and_a_trailing_cr_is_dropped() {
        assert_eq!(
            read_all(b"one\ntwo\r\n"),
            vec![LineRead::Line("one".into()), LineRead::Line("two".into())]
        );
    }

    #[test]
    fn a_partial_last_line_is_dropped() {
        assert_eq!(read_all(b"one\npartial"), vec![LineRead::Line("one".into())]);
    }

    #[test]
    fn an_over_long_line_is_skipped_and_the_next_one_is_read() {
        let mut input = vec![b'x'; MAX_LINE_BYTES + 500];
        input.extend_from_slice(b"\nnext\n");
        assert_eq!(read_all(&input), vec![LineRead::TooLong, LineRead::Line("next".into())]);
        let mut just_over = vec![b'y'; MAX_LINE_BYTES + 1];
        just_over.extend_from_slice(b"\nnext\n");
        assert_eq!(read_all(&just_over), vec![LineRead::TooLong, LineRead::Line("next".into())]);
    }

    #[test]
    fn a_line_at_the_limit_is_read() {
        let mut input = vec![b'x'; MAX_LINE_BYTES];
        input.push(b'\n');
        assert_eq!(read_all(&input).len(), 1);
        assert!(matches!(read_all(&input)[0], LineRead::Line(_)));
    }

    #[test]
    fn a_line_that_is_not_utf8_is_reported() {
        assert_eq!(read_all(&[0xff, 0xfe, b'\n']), vec![LineRead::NotUtf8]);
    }

    /// The real socket plumbing with a recording handler: lines in, replies out, events in order.
    #[test]
    #[cfg(unix)]
    fn serve_numbers_connections_answers_each_line_and_reports_the_close() {
        use interprocess::local_socket::traits::Stream as _;
        use std::sync::Mutex;
        let path = std::env::temp_dir().join(format!("bruha-ipc-test-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let name = native_host::socket::name_from(path.to_str().unwrap()).unwrap();
        let listener = native_host::socket::listen_custom(path.to_str().unwrap()).unwrap();

        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let handler: Handler = Arc::new(move |event| {
            let (text, reply) = match event {
                ConnEvent::Opened(c) => (format!("open {c}"), Reply::Ok),
                ConnEvent::Line { conn, line, .. } => {
                    let reply = if line == "bad" { Reply::Invalid } else { Reply::Ok };
                    (format!("line {conn} {line}"), reply)
                }
                ConnEvent::Unreadable { conn, why } => (format!("unreadable {conn} {why}"), Reply::Invalid),
                ConnEvent::Closed(c) => (format!("close {c}"), Reply::Ok),
            };
            log.lock().unwrap().push(text);
            reply
        });
        serve(listener, handler);

        let mut client = io::BufReader::new(Stream::connect(name).unwrap());
        for (line, expected) in [("hello", "{\"ok\":true}\n"), ("bad", "{\"ok\":false,\"error\":\"invalid_message\"}\n")] {
            let writer = client.get_mut();
            writer.write_all(format!("{line}\n").as_bytes()).unwrap();
            writer.flush().unwrap();
            let mut reply = String::new();
            client.read_line(&mut reply).unwrap();
            assert_eq!(reply, expected);
        }
        drop(client);

        let deadline = Instant::now() + Duration::from_secs(10);
        while !seen.lock().unwrap().iter().any(|s| s == "close 1") && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            *seen.lock().unwrap(),
            vec!["open 1", "line 1 hello", "line 1 bad", "close 1"]
        );
        let _ = std::fs::remove_file(&path);
    }
}
