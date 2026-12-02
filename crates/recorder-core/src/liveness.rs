//! Tracks which native-host connection announced which Meet call, so a recording the extension
//! started cannot outlive Chrome by more than the grace period.
//!
//! Each Chrome connection runs one host process and holds one socket connection. When the
//! connection closes, Chrome (or its extension worker) is gone. The call may still be live, since
//! an extension reload opens a new connection a moment later, so the sessions that connection
//! announced get a grace period. A re-announce on any connection cancels it; otherwise the session
//! is due and the caller ends it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct HostLiveness {
    grace: Duration,
    /// Meet session → the connection that last announced it.
    owner: HashMap<String, u64>,
    /// Meet session → when its grace runs out.
    pending: HashMap<String, Instant>,
}

impl HostLiveness {
    pub fn new(grace: Duration) -> Self {
        Self { grace, owner: HashMap::new(), pending: HashMap::new() }
    }

    /// Connection `conn` reports `meet_session` as an open call.
    pub fn announced(&mut self, conn: u64, meet_session: &str) {
        self.owner.insert(meet_session.to_string(), conn);
    }

    /// The call is known to be live: cancels a running grace timer for it.
    pub fn reannounced(&mut self, meet_session: &str) {
        self.pending.remove(meet_session);
    }

    /// The extension said the call ended: nothing left to watch.
    pub fn ended(&mut self, meet_session: &str) {
        self.owner.remove(meet_session);
        self.pending.remove(meet_session);
    }

    /// Connection `conn` closed. Returns the sessions it had announced (sorted), each now on a
    /// grace timer that started at `now`. A session another connection announced since is not
    /// returned.
    pub fn closed(&mut self, conn: u64, now: Instant) -> Vec<String> {
        let mut gone: Vec<String> = self
            .owner
            .iter()
            .filter(|(_, owner)| **owner == conn)
            .map(|(session, _)| session.clone())
            .collect();
        gone.sort();
        for session in &gone {
            self.owner.remove(session);
            self.pending.insert(session.clone(), now + self.grace);
        }
        gone
    }

    /// Sessions whose grace ran out without a re-announce (sorted). Each is returned once.
    pub fn due(&mut self, now: Instant) -> Vec<String> {
        let mut due: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(session, _)| session.clone())
            .collect();
        due.sort();
        for session in &due {
            self.pending.remove(session);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRACE: Duration = Duration::from_secs(30);

    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }

    #[test]
    fn a_closed_connection_makes_its_call_due_after_the_grace() {
        let t0 = Instant::now();
        let mut live = HostLiveness::new(GRACE);
        live.announced(1, "abc-defg-hij");
        assert_eq!(live.closed(1, t0), vec!["abc-defg-hij"]);
        assert!(live.due(at(t0, 29)).is_empty());
        assert_eq!(live.due(at(t0, 30)), vec!["abc-defg-hij"]);
    }

    #[test]
    fn a_session_comes_due_only_once() {
        let t0 = Instant::now();
        let mut live = HostLiveness::new(GRACE);
        live.announced(1, "a");
        live.closed(1, t0);
        assert_eq!(live.due(at(t0, 31)).len(), 1);
        assert!(live.due(at(t0, 60)).is_empty());
    }

    #[test]
    fn a_reannounce_inside_the_grace_cancels_the_timeout() {
        let t0 = Instant::now();
        let mut live = HostLiveness::new(GRACE);
        live.announced(1, "a");
        live.closed(1, t0);
        live.announced(2, "a");
        live.reannounced("a");
        assert!(live.due(at(t0, 300)).is_empty());
    }

    #[test]
    fn closing_one_connection_only_affects_its_own_sessions() {
        let t0 = Instant::now();
        let mut live = HostLiveness::new(GRACE);
        live.announced(1, "one");
        live.announced(2, "two");
        assert_eq!(live.closed(1, t0), vec!["one"]);
        assert_eq!(live.due(at(t0, 31)), vec!["one"]);
        assert!(live.closed(1, at(t0, 40)).is_empty());
    }

    #[test]
    fn a_session_taken_over_by_a_new_connection_is_not_lost_when_the_old_one_closes() {
        let t0 = Instant::now();
        let mut live = HostLiveness::new(GRACE);
        live.announced(1, "a");
        live.announced(2, "a");
        assert!(live.closed(1, t0).is_empty());
        assert!(live.due(at(t0, 300)).is_empty());
    }

    #[test]
    fn an_ended_call_is_forgotten() {
        let t0 = Instant::now();
        let mut live = HostLiveness::new(GRACE);
        live.announced(1, "a");
        live.ended("a");
        assert!(live.closed(1, t0).is_empty());
        live.announced(1, "b");
        live.closed(1, t0);
        live.ended("b");
        assert!(live.due(at(t0, 300)).is_empty());
    }
}
