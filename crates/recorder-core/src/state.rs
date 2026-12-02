use std::collections::HashSet;
use std::time::Instant;

use uuid::Uuid;

use crate::manifest::Source;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub client_recording_id: Uuid,
    pub source: Source,
    /// The bound Meet session: the call itself for a Meet-started recording; for a manual one,
    /// whatever [`ActiveMeets::bind_for_manual`] chose at start (possibly `None`).
    pub meet_session: Option<String>,
    pub title: String,
}

impl Session {
    fn new(source: Source, meet_session: Option<String>, title: String) -> Self {
        Self {
            client_recording_id: Uuid::new_v4(),
            source,
            meet_session,
            title,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Idle,
    Recording { session: Session },
    Paused { session: Session },
    Stopping { session: Session },
}

impl State {
    pub fn session(&self) -> Option<&Session> {
        match self {
            State::Idle => None,
            State::Recording { session }
            | State::Paused { session }
            | State::Stopping { session } => Some(session),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ManualStart { title: String },
    MeetStarted { meet_session: String, title: String },
    MeetEnded { meet_session: String },
    Pause,
    Resume,
    Stop,
    TitleChanged { meet_session: String, title: String },
    /// The app finished writing the files after `StopAndSave`.
    Saved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    Started,
    SecondCallIgnored,
    FinishSetup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    ConsentMissing,
    AutoStartOff,
    AlreadyRecording,
    AlreadyBound,
    NotRecording,
    NotPaused,
    OtherSession,
    ManualStopsManually,
    /// The user stopped this Meet call's recording; the extension keeps re-announcing the open call.
    StoppedByUser,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    StartCapture,
    PauseCapture,
    ResumeCapture,
    StopAndSave,
    Notify(NotifyKind),
    Ignore(Reason),
    BindSession(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub meet_auto_start: bool,
    pub consent_acknowledged: bool,
}

fn ignore(state: &State, reason: Reason) -> (State, Vec<Effect>) {
    (state.clone(), vec![Effect::Ignore(reason)])
}

fn needs_setup(state: &State) -> (State, Vec<Effect>) {
    (
        state.clone(),
        vec![
            Effect::Ignore(Reason::ConsentMissing),
            Effect::Notify(NotifyKind::FinishSetup),
        ],
    )
}

fn start(source: Source, meet_session: Option<String>, title: String) -> (State, Vec<Effect>) {
    (
        State::Recording {
            session: Session::new(source, meet_session, title),
        },
        vec![Effect::StartCapture, Effect::Notify(NotifyKind::Started)],
    )
}

fn with_bound_meet(state: &State, code: &str) -> State {
    let bind = |s: &Session| Session {
        meet_session: Some(code.to_string()),
        ..s.clone()
    };
    match state {
        State::Recording { session } => State::Recording { session: bind(session) },
        State::Paused { session } => State::Paused { session: bind(session) },
        other => other.clone(),
    }
}

fn meet_started(
    state: &State,
    code: String,
    title: String,
    settings: &Settings,
) -> (State, Vec<Effect>) {
    match state {
        State::Idle => {
            if !settings.meet_auto_start {
                ignore(state, Reason::AutoStartOff)
            } else if !settings.consent_acknowledged {
                needs_setup(state)
            } else {
                start(Source::Meet, Some(code), title)
            }
        }
        State::Recording { session } | State::Paused { session } => {
            if session.meet_session.as_deref() == Some(code.as_str()) {
                ignore(state, Reason::AlreadyBound)
            } else if session.meet_session.is_none() && session.source == Source::Manual {
                (
                    with_bound_meet(state, &code),
                    vec![Effect::BindSession(code)],
                )
            } else {
                (
                    state.clone(),
                    vec![
                        Effect::Ignore(Reason::AlreadyRecording),
                        Effect::Notify(NotifyKind::SecondCallIgnored),
                    ],
                )
            }
        }
        State::Stopping { .. } => ignore(state, Reason::AlreadyRecording),
    }
}

fn meet_ended(state: &State, code: &str) -> (State, Vec<Effect>) {
    match state {
        State::Recording { session } | State::Paused { session } => {
            if session.meet_session.as_deref() != Some(code) {
                ignore(state, Reason::OtherSession)
            } else if session.source == Source::Manual {
                ignore(state, Reason::ManualStopsManually)
            } else {
                (
                    State::Stopping {
                        session: session.clone(),
                    },
                    vec![Effect::StopAndSave],
                )
            }
        }
        _ => ignore(state, Reason::NotRecording),
    }
}

/// The whole recording lifecycle as a pure function. The consent gate lives here: nothing starts
/// capture unless `consent_acknowledged`, and a Meet call only starts one when `meet_auto_start`.
pub fn step(state: &State, event: Event, settings: &Settings) -> (State, Vec<Effect>) {
    match event {
        Event::ManualStart { title } => match state {
            State::Idle if !settings.consent_acknowledged => needs_setup(state),
            State::Idle => start(Source::Manual, None, title),
            _ => ignore(state, Reason::AlreadyRecording),
        },
        Event::MeetStarted { meet_session, title } => {
            meet_started(state, meet_session, title, settings)
        }
        Event::MeetEnded { meet_session } => meet_ended(state, &meet_session),
        Event::Pause => match state {
            State::Recording { session } => (
                State::Paused {
                    session: session.clone(),
                },
                vec![Effect::PauseCapture],
            ),
            _ => ignore(state, Reason::NotRecording),
        },
        Event::Resume => match state {
            State::Paused { session } => (
                State::Recording {
                    session: session.clone(),
                },
                vec![Effect::ResumeCapture],
            ),
            _ => ignore(state, Reason::NotPaused),
        },
        Event::Stop => match state {
            State::Recording { session } | State::Paused { session } => (
                State::Stopping {
                    session: session.clone(),
                },
                vec![Effect::StopAndSave],
            ),
            _ => ignore(state, Reason::NotRecording),
        },
        Event::TitleChanged { meet_session, title } => match state {
            State::Recording { session } | State::Paused { session }
                if session.meet_session.as_deref() == Some(meet_session.as_str()) =>
            {
                let renamed = Session {
                    title,
                    ..session.clone()
                };
                let next = if matches!(state, State::Paused { .. }) {
                    State::Paused { session: renamed }
                } else {
                    State::Recording { session: renamed }
                };
                (next, vec![])
            }
            State::Idle => ignore(state, Reason::NotRecording),
            _ => ignore(state, Reason::OtherSession),
        },
        Event::Saved => match state {
            State::Stopping { .. } => (State::Idle, vec![]),
            _ => ignore(state, Reason::NotRecording),
        },
    }
}

/// Speaker events are only accepted while audio is being recorded for the bound call: never while
/// paused, stopping or idle, and never from another Meet call.
pub fn accept_speaker_event(state: &State, msg_session: &str) -> bool {
    matches!(
        state,
        State::Recording { session } if session.meet_session.as_deref() == Some(msg_session)
    )
}

#[derive(Debug, Clone)]
struct OpenMeet {
    session: String,
    title: Option<String>,
    started_at: Instant,
    title_at: Option<Instant>,
}

/// The Meet calls the extension reports as open right now.
#[derive(Debug, Clone, Default)]
pub struct ActiveMeets {
    open: Vec<OpenMeet>,
    /// Calls whose recording the user stopped while the call was still open. The extension re-sends
    /// `call_started` while a call stays open, so without this a Stop would be undone by the next
    /// heartbeat. Cleared only when the call really ends, not when a connection drops.
    stopped_by_user: HashSet<String>,
}

impl ActiveMeets {
    pub fn new() -> Self {
        Self::default()
    }

    /// Idempotent for a known session: a repeat keeps one entry (and only adds a title).
    pub fn started(&mut self, meet_session: &str, title: Option<&str>, at: Instant) {
        if self.open.iter().any(|m| m.session == meet_session) {
            if let Some(title) = title {
                self.title(meet_session, title, at);
            }
            return;
        }
        self.open.push(OpenMeet {
            session: meet_session.to_string(),
            title: title.map(str::to_string),
            started_at: at,
            title_at: title.map(|_| at),
        });
    }

    /// Ignored for a session that was never reported as started.
    pub fn title(&mut self, meet_session: &str, title: &str, at: Instant) {
        if let Some(m) = self.open.iter_mut().find(|m| m.session == meet_session) {
            m.title = Some(title.to_string());
            m.title_at = Some(at);
        }
    }

    /// Takes the call off the open list. Keeps the stopped-by-user mark: a dropped connection is not
    /// the end of the call (the extension re-announces after a service-worker restart).
    pub fn ended(&mut self, meet_session: &str) {
        self.open.retain(|m| m.session != meet_session);
    }

    /// The call really ended (the extension said so, or the host stayed gone past its grace).
    /// Forgets the call completely, so the same code can start a recording again later.
    pub fn call_ended(&mut self, meet_session: &str) {
        self.ended(meet_session);
        self.stopped_by_user.remove(meet_session);
    }

    /// The user stopped the recording bound to this call.
    pub fn stop_by_user(&mut self, meet_session: &str) {
        self.stopped_by_user.insert(meet_session.to_string());
    }

    pub fn is_stopped_by_user(&self, meet_session: &str) -> bool {
        self.stopped_by_user.contains(meet_session)
    }

    /// The title most recently reported by any open session.
    pub fn latest_title(&self) -> Option<String> {
        self.open
            .iter()
            .filter_map(|m| Some((m.title_at?, m.title.as_ref()?)))
            .reduce(|best, next| if next.0 >= best.0 { next } else { best })
            .map(|(_, title)| title.clone())
    }

    /// Which open call a manual recording takes speaker names from, plus a warning when several
    /// calls are open.
    pub fn bind_for_manual(&self) -> (Option<String>, Option<String>) {
        let newest = self
            .open
            .iter()
            .reduce(|best, next| if next.started_at >= best.started_at { next } else { best });
        match (newest, self.open.len()) {
            (None, _) => (None, None),
            (Some(m), 1) => (Some(m.session.clone()), None),
            (Some(m), _) => (
                Some(m.session.clone()),
                Some(format!(
                    "several Meet calls open; speaker names taken from {}",
                    m.session
                )),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const SETUP_DONE: Settings = Settings {
        meet_auto_start: true,
        consent_acknowledged: true,
    };

    fn recording(source: Source, meet: Option<&str>) -> State {
        State::Recording {
            session: Session::new(source, meet.map(str::to_string), "Weekly sync".into()),
        }
    }

    fn paused(source: Source, meet: Option<&str>) -> State {
        match recording(source, meet) {
            State::Recording { session } => State::Paused { session },
            _ => unreachable!(),
        }
    }

    fn meet_started_ev(code: &str) -> Event {
        Event::MeetStarted {
            meet_session: code.into(),
            title: "Weekly sync".into(),
        }
    }

    fn manual_ev() -> Event {
        Event::ManualStart {
            title: "Notes".into(),
        }
    }

    #[test]
    fn manual_start_without_consent_asks_to_finish_setup() {
        let settings = Settings {
            consent_acknowledged: false,
            ..SETUP_DONE
        };
        let (next, fx) = step(&State::Idle, manual_ev(), &settings);
        assert_eq!(next, State::Idle);
        assert_eq!(
            fx,
            vec![
                Effect::Ignore(Reason::ConsentMissing),
                Effect::Notify(NotifyKind::FinishSetup)
            ]
        );
    }

    #[test]
    fn meet_start_without_consent_never_records_even_with_auto_start_on() {
        let settings = Settings {
            consent_acknowledged: false,
            meet_auto_start: true,
        };
        let (next, fx) = step(&State::Idle, meet_started_ev("abc"), &settings);
        assert_eq!(next, State::Idle);
        assert!(!fx.contains(&Effect::StartCapture));
        assert!(fx.contains(&Effect::Notify(NotifyKind::FinishSetup)));
    }

    #[test]
    fn manual_start_with_consent_records() {
        let (next, fx) = step(&State::Idle, manual_ev(), &SETUP_DONE);
        let session = next.session().expect("recording");
        assert!(matches!(next, State::Recording { .. }));
        assert_eq!(session.source, Source::Manual);
        assert_eq!(session.meet_session, None);
        assert_eq!(session.title, "Notes");
        assert_eq!(
            fx,
            vec![Effect::StartCapture, Effect::Notify(NotifyKind::Started)]
        );
    }

    #[test]
    fn meet_start_with_auto_start_off_is_ignored() {
        let settings = Settings {
            meet_auto_start: false,
            ..SETUP_DONE
        };
        let (next, fx) = step(&State::Idle, meet_started_ev("abc"), &settings);
        assert_eq!(next, State::Idle);
        assert_eq!(fx, vec![Effect::Ignore(Reason::AutoStartOff)]);
    }

    #[test]
    fn meet_start_with_auto_start_on_records_the_call() {
        let (next, fx) = step(&State::Idle, meet_started_ev("abc"), &SETUP_DONE);
        let session = next.session().expect("recording");
        assert!(matches!(next, State::Recording { .. }));
        assert_eq!(session.source, Source::Meet);
        assert_eq!(session.meet_session.as_deref(), Some("abc"));
        assert_eq!(
            fx,
            vec![Effect::StartCapture, Effect::Notify(NotifyKind::Started)]
        );
    }

    #[test]
    fn second_call_while_recording_is_ignored_with_a_notice() {
        let state = recording(Source::Meet, Some("abc"));
        let (next, fx) = step(&state, meet_started_ev("xyz"), &SETUP_DONE);
        assert_eq!(next, state);
        assert_eq!(
            fx,
            vec![
                Effect::Ignore(Reason::AlreadyRecording),
                Effect::Notify(NotifyKind::SecondCallIgnored)
            ]
        );
    }

    #[test]
    fn re_announce_of_the_bound_session_is_silent() {
        for state in [
            recording(Source::Meet, Some("abc")),
            paused(Source::Meet, Some("abc")),
        ] {
            let (next, fx) = step(&state, meet_started_ev("abc"), &SETUP_DONE);
            assert_eq!(next, state);
            assert_eq!(fx, vec![Effect::Ignore(Reason::AlreadyBound)]);
        }
    }

    #[test]
    fn a_call_joining_a_manual_recording_without_one_gets_bound() {
        let state = recording(Source::Manual, None);
        let (next, fx) = step(&state, meet_started_ev("abc"), &SETUP_DONE);
        assert_eq!(fx, vec![Effect::BindSession("abc".into())]);
        assert!(matches!(next, State::Recording { .. }));
        let session = next.session().unwrap();
        assert_eq!(session.meet_session.as_deref(), Some("abc"));
        assert_eq!(session.source, Source::Manual);
        assert_eq!(session.client_recording_id, state.session().unwrap().client_recording_id);
    }

    #[test]
    fn a_manual_recording_already_bound_ignores_a_second_call() {
        let state = recording(Source::Manual, Some("abc"));
        let (next, fx) = step(&state, meet_started_ev("xyz"), &SETUP_DONE);
        assert_eq!(next, state);
        assert!(fx.contains(&Effect::Notify(NotifyKind::SecondCallIgnored)));
    }

    #[test]
    fn meet_end_for_the_bound_call_stops_and_saves() {
        for state in [
            recording(Source::Meet, Some("abc")),
            paused(Source::Meet, Some("abc")),
        ] {
            let ended = Event::MeetEnded {
                meet_session: "abc".into(),
            };
            let (next, fx) = step(&state, ended, &SETUP_DONE);
            assert!(matches!(next, State::Stopping { .. }));
            assert_eq!(fx, vec![Effect::StopAndSave]);
        }
    }

    #[test]
    fn meet_end_for_another_call_is_ignored() {
        let state = recording(Source::Meet, Some("abc"));
        let ended = Event::MeetEnded {
            meet_session: "xyz".into(),
        };
        let (next, fx) = step(&state, ended, &SETUP_DONE);
        assert_eq!(next, state);
        assert_eq!(fx, vec![Effect::Ignore(Reason::OtherSession)]);
    }

    #[test]
    fn meet_end_never_stops_a_manual_recording() {
        let state = recording(Source::Manual, Some("abc"));
        let ended = Event::MeetEnded {
            meet_session: "abc".into(),
        };
        let (next, fx) = step(&state, ended, &SETUP_DONE);
        assert_eq!(next, state);
        assert_eq!(fx, vec![Effect::Ignore(Reason::ManualStopsManually)]);
    }

    #[test]
    fn meet_end_while_idle_is_ignored() {
        let ended = Event::MeetEnded {
            meet_session: "abc".into(),
        };
        let (next, fx) = step(&State::Idle, ended, &SETUP_DONE);
        assert_eq!(next, State::Idle);
        assert_eq!(fx, vec![Effect::Ignore(Reason::NotRecording)]);
    }

    #[test]
    fn pause_and_resume_swap_between_recording_and_paused() {
        let state = recording(Source::Manual, None);
        let (paused_state, fx) = step(&state, Event::Pause, &SETUP_DONE);
        assert!(matches!(paused_state, State::Paused { .. }));
        assert_eq!(fx, vec![Effect::PauseCapture]);
        let (back, fx) = step(&paused_state, Event::Resume, &SETUP_DONE);
        assert_eq!(back, state);
        assert_eq!(fx, vec![Effect::ResumeCapture]);
    }

    #[test]
    fn pause_resume_outside_their_states_are_ignored() {
        let (_, fx) = step(&State::Idle, Event::Pause, &SETUP_DONE);
        assert_eq!(fx, vec![Effect::Ignore(Reason::NotRecording)]);
        let (_, fx) = step(&paused(Source::Manual, None), Event::Pause, &SETUP_DONE);
        assert_eq!(fx, vec![Effect::Ignore(Reason::NotRecording)]);
        let (_, fx) = step(&recording(Source::Manual, None), Event::Resume, &SETUP_DONE);
        assert_eq!(fx, vec![Effect::Ignore(Reason::NotPaused)]);
    }

    #[test]
    fn stop_from_recording_or_paused_saves_and_idle_stop_is_ignored() {
        for state in [recording(Source::Manual, None), paused(Source::Manual, None)] {
            let (next, fx) = step(&state, Event::Stop, &SETUP_DONE);
            assert!(matches!(next, State::Stopping { .. }));
            assert_eq!(fx, vec![Effect::StopAndSave]);
        }
        let (next, fx) = step(&State::Idle, Event::Stop, &SETUP_DONE);
        assert_eq!(next, State::Idle);
        assert_eq!(fx, vec![Effect::Ignore(Reason::NotRecording)]);
    }

    #[test]
    fn a_second_start_while_recording_is_ignored() {
        let state = recording(Source::Meet, Some("abc"));
        let (next, fx) = step(&state, manual_ev(), &SETUP_DONE);
        assert_eq!(next, state);
        assert_eq!(fx, vec![Effect::Ignore(Reason::AlreadyRecording)]);
    }

    #[test]
    fn title_change_applies_only_to_the_bound_session() {
        let state = recording(Source::Meet, Some("abc"));
        let renamed = Event::TitleChanged {
            meet_session: "abc".into(),
            title: "Renamed".into(),
        };
        let (next, fx) = step(&state, renamed, &SETUP_DONE);
        assert_eq!(next.session().unwrap().title, "Renamed");
        assert!(fx.is_empty());

        let other = Event::TitleChanged {
            meet_session: "xyz".into(),
            title: "Nope".into(),
        };
        let (next, fx) = step(&state, other, &SETUP_DONE);
        assert_eq!(next, state);
        assert_eq!(fx, vec![Effect::Ignore(Reason::OtherSession)]);
    }

    #[test]
    fn title_change_keeps_a_paused_recording_paused() {
        let state = paused(Source::Meet, Some("abc"));
        let renamed = Event::TitleChanged {
            meet_session: "abc".into(),
            title: "Renamed".into(),
        };
        let (next, _) = step(&state, renamed, &SETUP_DONE);
        assert!(matches!(next, State::Paused { .. }));
    }

    #[test]
    fn saved_returns_a_stopping_state_to_idle() {
        let stopping = State::Stopping {
            session: Session::new(Source::Manual, None, "x".into()),
        };
        let (next, fx) = step(&stopping, Event::Saved, &SETUP_DONE);
        assert_eq!(next, State::Idle);
        assert!(fx.is_empty());
        let (_, fx) = step(&State::Idle, Event::Saved, &SETUP_DONE);
        assert_eq!(fx, vec![Effect::Ignore(Reason::NotRecording)]);
    }

    #[test]
    fn nothing_starts_without_consent_for_any_start_event() {
        let settings = Settings {
            meet_auto_start: true,
            consent_acknowledged: false,
        };
        for event in [manual_ev(), meet_started_ev("abc")] {
            let (next, fx) = step(&State::Idle, event, &settings);
            assert_eq!(next, State::Idle);
            assert!(!fx.contains(&Effect::StartCapture));
        }
    }

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn bind_for_manual_with_no_open_call_binds_nothing() {
        assert_eq!(ActiveMeets::new().bind_for_manual(), (None, None));
    }

    #[test]
    fn bind_for_manual_with_one_call_binds_it_quietly() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.started("abc-defg-hij", None, t0);
        assert_eq!(
            meets.bind_for_manual(),
            (Some("abc-defg-hij".to_string()), None)
        );
    }

    #[test]
    fn bind_for_manual_with_two_calls_takes_the_newest_and_warns() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.started("old-call", None, t0);
        meets.started("new-call", None, at(t0, 30));
        let (bound, warning) = meets.bind_for_manual();
        assert_eq!(bound.as_deref(), Some("new-call"));
        assert_eq!(
            warning.as_deref(),
            Some("several Meet calls open; speaker names taken from new-call")
        );
    }

    #[test]
    fn bind_for_manual_ignores_ended_calls() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.started("a", None, t0);
        meets.started("b", None, at(t0, 5));
        meets.ended("b");
        assert_eq!(meets.bind_for_manual(), (Some("a".to_string()), None));
    }

    #[test]
    fn starting_a_known_session_twice_keeps_one_entry() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.started("a", None, t0);
        meets.started("a", None, at(t0, 9));
        assert_eq!(meets.bind_for_manual(), (Some("a".to_string()), None));
    }

    #[test]
    fn latest_title_is_the_newest_among_open_sessions() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.started("a", Some("First"), t0);
        meets.started("b", Some("Second"), at(t0, 5));
        assert_eq!(meets.latest_title().as_deref(), Some("Second"));
        meets.title("a", "First renamed", at(t0, 9));
        assert_eq!(meets.latest_title().as_deref(), Some("First renamed"));
    }

    #[test]
    fn latest_title_is_none_after_every_call_ends_or_without_titles() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.started("a", None, t0);
        assert_eq!(meets.latest_title(), None);
        meets.title("a", "Named", at(t0, 1));
        meets.ended("a");
        assert_eq!(meets.latest_title(), None);
    }

    #[test]
    fn a_title_for_an_unknown_session_is_ignored() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.title("ghost", "Boo", t0);
        assert_eq!(meets.latest_title(), None);
        assert_eq!(meets.bind_for_manual(), (None, None));
    }

    #[test]
    fn a_stop_mark_survives_a_dropped_connection_but_not_the_end_of_the_call() {
        let t0 = Instant::now();
        let mut meets = ActiveMeets::new();
        meets.started("abc-defg-hij", None, t0);
        meets.stop_by_user("abc-defg-hij");
        meets.ended("abc-defg-hij");
        assert!(meets.is_stopped_by_user("abc-defg-hij"), "a closed connection keeps the mark");
        meets.call_ended("abc-defg-hij");
        assert!(!meets.is_stopped_by_user("abc-defg-hij"));
    }

    #[test]
    fn a_stop_mark_is_per_call() {
        let mut meets = ActiveMeets::new();
        meets.stop_by_user("abc-defg-hij");
        assert!(!meets.is_stopped_by_user("zzz-yyyy-xxx"));
    }

    #[test]
    fn speaker_events_are_accepted_only_while_recording_the_bound_call() {
        let rec = recording(Source::Meet, Some("abc"));
        assert!(accept_speaker_event(&rec, "abc"));
        assert!(!accept_speaker_event(&rec, "other"));
    }

    #[test]
    fn speaker_events_are_refused_when_paused_stopping_or_idle() {
        let session = Session::new(Source::Meet, Some("abc".into()), "t".into());
        assert!(!accept_speaker_event(&paused(Source::Meet, Some("abc")), "abc"));
        assert!(!accept_speaker_event(&State::Stopping { session }, "abc"));
        assert!(!accept_speaker_event(&State::Idle, "abc"));
    }

    #[test]
    fn a_manual_recording_with_no_bound_call_accepts_no_speaker_events() {
        assert!(!accept_speaker_event(&recording(Source::Manual, None), "abc"));
    }

    #[test]
    fn a_manual_recording_bound_to_a_call_accepts_its_events() {
        assert!(accept_speaker_event(
            &recording(Source::Manual, Some("abc")),
            "abc"
        ));
    }
}
