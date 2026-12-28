//! Why a relay ended, and whether this side may bring it back by itself
//! (PROTOCOL.md section 14, "Why the phone ended the relay").
//!
//! **Normative:** after `stopped_by_user`, `switched_off` or `forgotten` the
//! computer must NOT reconnect the relay by itself. The user said "not now"
//! or "not this computer" on the phone; the relay comes back only when the
//! user acts again on the computer (asks for adb through the phone, or
//! starts the relay by hand). [`Reconnect`] is that rule, and the backoff
//! of the ones that may be retried.

use std::time::Duration;

use super::mux::MuxError;

/// The phone's word for an orderly end (the text of `RST(shutdown)` and the
/// tail of `session.closing`'s `relay_<reason>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    StoppedByUser,
    SwitchedOff,
    Forgotten,
    FgsTimeout,
    NotificationsOff,
    Shutdown,
}

impl EndReason {
    pub const ALL: [EndReason; 6] = [
        EndReason::StoppedByUser,
        EndReason::SwitchedOff,
        EndReason::Forgotten,
        EndReason::FgsTimeout,
        EndReason::NotificationsOff,
        EndReason::Shutdown,
    ];

    pub fn word(self) -> &'static str {
        match self {
            EndReason::StoppedByUser => "stopped_by_user",
            EndReason::SwitchedOff => "switched_off",
            EndReason::Forgotten => "forgotten",
            EndReason::FgsTimeout => "fgs_timeout",
            EndReason::NotificationsOff => "notifications_off",
            EndReason::Shutdown => "shutdown",
        }
    }

    /// From an `RST(shutdown)` text. **An unknown reason (a newer phone) is
    /// `shutdown`.**
    pub fn parse(text: &str) -> EndReason {
        EndReason::ALL
            .into_iter()
            .find(|r| r.word() == text)
            .unwrap_or(EndReason::Shutdown)
    }

    /// From `session.closing`'s `reason`: `relay_<word>`. Other reasons
    /// (`forgotten` of another sealed session, `protocol_error`...) are not
    /// a relay end: `None`.
    pub fn from_closing(reason: &str) -> Option<EndReason> {
        reason.strip_prefix("relay_").map(EndReason::parse)
    }

    /// Whether the computer may start the relay again by itself, after the
    /// usual backoff. `false`: the user's "not now" stands until the user
    /// acts again on the computer.
    pub fn auto_reconnect(self) -> bool {
        !matches!(
            self,
            EndReason::StoppedByUser | EndReason::SwitchedOff | EndReason::Forgotten
        )
    }

    /// What the computer tells the user ("the phone stopped the relay").
    pub fn says(self) -> &'static str {
        match self {
            EndReason::StoppedByUser => "The relay was stopped on the phone (Stop).",
            EndReason::SwitchedOff => "The relay was switched off on the phone.",
            EndReason::Forgotten => "The phone forgot this computer.",
            EndReason::FgsTimeout => "Android ended the app's service time on the phone.",
            EndReason::NotificationsOff => {
                "Notifications were turned off on the phone; the relay needs its notice."
            }
            EndReason::Shutdown => "The app on the phone stopped the relay.",
        }
    }
}

/// How a relay session ended, as the computer saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndCause {
    /// The phone said why (`RST(shutdown)` text, or `session.closing`).
    Phone(EndReason),
    /// The computer's own stop.
    Local,
    /// A broken rule: the peer's (`protocol_error`) or the other side
    /// stopped answering (`dead_peer`).
    Mux(MuxError),
    /// The carrier ended with no word: the app was killed, the link broke.
    TransportEnded,
    /// 65535 stream ids used: a new relay session starts at once.
    IdsUsed,
}

impl EndCause {
    /// The reason word for the log and the Companion tab.
    pub fn word(&self) -> &'static str {
        match self {
            EndCause::Phone(r) => r.word(),
            EndCause::Local => "stopped_here",
            EndCause::Mux(e) => e.reason(),
            EndCause::TransportEnded => "transport_ended",
            EndCause::IdsUsed => "ids_used",
        }
    }
}

/// The first backoff, doubled up to [`BACKOFF_MAX`], back to the first after
/// the relay was up for [`STABLE`].
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
pub const BACKOFF_MAX: Duration = Duration::from_secs(30);
pub const STABLE: Duration = Duration::from_secs(60);

/// The supervisor's memory of why it must not retry, and its backoff.
#[derive(Clone, Debug, Default)]
pub struct Reconnect {
    held: Option<EndReason>,
    next: Option<Duration>,
}

impl Reconnect {
    pub fn new() -> Reconnect {
        Reconnect::default()
    }

    /// The relay ended; `up_for` is how long it had been up.
    pub fn ended(&mut self, cause: &EndCause, up_for: Duration) {
        if up_for >= STABLE {
            self.next = None;
        }
        if let EndCause::Phone(r) = cause {
            if !r.auto_reconnect() {
                self.held = Some(*r);
            }
        }
    }

    /// Whether the supervisor may bring the relay up by itself. Only the
    /// user's next act ([`Reconnect::user_acted`]) lifts a hold.
    pub fn may_auto_connect(&self) -> bool {
        self.held.is_none()
    }

    /// Why it may not, for the Companion tab.
    pub fn held_for(&self) -> Option<EndReason> {
        self.held
    }

    /// The user asked for adb through the phone, or started the relay by
    /// hand: the hold ends.
    pub fn user_acted(&mut self) {
        self.held = None;
        self.next = None;
    }

    /// The wait before the next automatic try: 1, 2, 4 ... 30 s. `None`
    /// while held.
    pub fn next_delay(&mut self) -> Option<Duration> {
        if self.held.is_some() {
            return None;
        }
        let d = self.next.unwrap_or(BACKOFF_FIRST);
        self.next = Some((d * 2).min(BACKOFF_MAX));
        Some(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_words_hold_the_relay_and_only_the_user_lifts_it() {
        for r in [
            EndReason::StoppedByUser,
            EndReason::SwitchedOff,
            EndReason::Forgotten,
        ] {
            let mut c = Reconnect::new();
            assert!(c.may_auto_connect());
            c.ended(&EndCause::Phone(r), Duration::from_secs(3));
            assert!(!c.may_auto_connect(), "{r:?}");
            assert_eq!(c.next_delay(), None);
            // (a link loss or a timer does not lift it)
            c.ended(&EndCause::TransportEnded, Duration::from_secs(0));
            c.ended(&EndCause::Mux(MuxError::DeadPeer), Duration::from_secs(0));
            assert!(!c.may_auto_connect());
            c.user_acted();
            assert!(c.may_auto_connect());
            assert_eq!(c.next_delay(), Some(BACKOFF_FIRST));
        }
    }

    #[test]
    fn the_others_may_be_retried_and_unknown_is_shutdown() {
        for r in [
            EndReason::FgsTimeout,
            EndReason::NotificationsOff,
            EndReason::Shutdown,
        ] {
            let mut c = Reconnect::new();
            c.ended(&EndCause::Phone(r), Duration::from_secs(3));
            assert!(c.may_auto_connect(), "{r:?}");
        }
        assert_eq!(EndReason::parse("something_newer"), EndReason::Shutdown);
        assert_eq!(EndReason::parse(""), EndReason::Shutdown);
        assert_eq!(
            EndReason::from_closing("relay_forgotten"),
            Some(EndReason::Forgotten)
        );
        assert_eq!(
            EndReason::from_closing("relay_future"),
            Some(EndReason::Shutdown)
        );
        assert_eq!(EndReason::from_closing("forgotten"), None);
    }

    #[test]
    fn backoff_doubles_to_thirty_seconds_and_resets_after_a_stable_run() {
        let mut c = Reconnect::new();
        let ds: Vec<u64> = (0..7).map(|_| c.next_delay().unwrap().as_secs()).collect();
        assert_eq!(ds, [1, 2, 4, 8, 16, 30, 30]);
        c.ended(&EndCause::TransportEnded, Duration::from_secs(5));
        assert_eq!(c.next_delay().unwrap().as_secs(), 30);
        c.ended(&EndCause::TransportEnded, STABLE);
        assert_eq!(c.next_delay().unwrap().as_secs(), 1);
    }
}
