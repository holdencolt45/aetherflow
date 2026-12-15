//! When a peer has gone quiet for long enough to treat the session as dead.
//!
//! Both sides send `Ping` every [`PING_INTERVAL`] and answer `Ping` with
//! `Pong`. Any envelope from the peer resets the silence timer. The session
//! ends only after the peer has shown it understands keepalive (it has sent
//! at least one `Ping` or `Pong`) and then nothing arrives for
//! [`LIVENESS_TIMEOUT`]. An older peer never sends those messages, so
//! silence alone does not drop it.

use std::time::Duration;

/// How often each side sends `Ping`.
pub const PING_INTERVAL: Duration = Duration::from_secs(1);

/// Missed ping intervals of total silence that end the session.
pub const MISSED_PINGS: u32 = 3;

/// [`PING_INTERVAL`] times [`MISSED_PINGS`]. No envelope for this long,
/// after the peer has sent a `Ping` or `Pong`, ends the session.
pub const LIVENESS_TIMEOUT: Duration = Duration::from_secs(3);

/// What just arrived, for the keepalive rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerMessage {
    /// `Ping` or `Pong`. Arms the silence timeout.
    Keepalive,
    /// Any other envelope. Resets silence, and does not arm the timeout.
    Other,
}

/// Silence so far, and whether this peer has ever spoken keepalive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Liveness {
    pub peer_speaks_keepalive: bool,
    pub silent_for: Duration,
}

impl Liveness {
    pub fn new() -> Self {
        Self {
            peer_speaks_keepalive: false,
            silent_for: Duration::ZERO,
        }
    }

    /// A message arrived. Silence starts over. A keepalive message is what
    /// allows a later silence to end the session.
    pub fn on_message(&mut self, kind: PeerMessage) {
        self.silent_for = Duration::ZERO;
        if kind == PeerMessage::Keepalive {
            self.peer_speaks_keepalive = true;
        }
    }

    pub fn advance(&mut self, by: Duration) {
        self.silent_for = self.silent_for.saturating_add(by);
    }

    /// True only for a peer that has sent `Ping` or `Pong` and then gone
    /// quiet for at least `timeout`.
    pub fn is_dead(&self, timeout: Duration) -> bool {
        self.peer_speaks_keepalive && self.silent_for >= timeout
    }
}

impl Default for Liveness {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_peer_is_not_dropped_for_silence() {
        let mut live = Liveness::new();
        live.on_message(PeerMessage::Other);
        live.advance(Duration::from_secs(60));
        assert!(!live.is_dead(LIVENESS_TIMEOUT));
        assert!(!live.peer_speaks_keepalive);
    }

    #[test]
    fn silence_after_a_ping_ends_the_session_at_three_missed_pings() {
        let mut live = Liveness::new();
        live.on_message(PeerMessage::Keepalive);
        live.advance(LIVENESS_TIMEOUT - Duration::from_millis(1));
        assert!(!live.is_dead(LIVENESS_TIMEOUT));
        live.advance(Duration::from_millis(1));
        assert!(live.is_dead(LIVENESS_TIMEOUT));
        assert_eq!(LIVENESS_TIMEOUT, PING_INTERVAL * MISSED_PINGS);
    }

    #[test]
    fn any_later_message_resets_silence_without_forgetting_keepalive() {
        let mut live = Liveness::new();
        live.on_message(PeerMessage::Keepalive);
        live.advance(Duration::from_secs(2));
        live.on_message(PeerMessage::Other);
        assert_eq!(live.silent_for, Duration::ZERO);
        assert!(live.peer_speaks_keepalive);
        assert!(!live.is_dead(LIVENESS_TIMEOUT));
    }
}
