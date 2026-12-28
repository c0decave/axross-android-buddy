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

    /// From `session.closing`'s `reason`: `relay_<word>` of a relay session,
    /// or the bare `forgotten` of a sealed session that is not a relay (a
    /// forget closes every sealed session; both mean `forgotten`). Other
    /// reasons (`protocol_error`...) are not a relay end: `None`.
    pub fn from_closing(reason: &str) -> Option<EndReason> {
        if reason == "forgotten" {
            return Some(EndReason::Forgotten);
        }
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
            // (by the user on the phone, or by this computer itself: not said)
            EndReason::Forgotten => "This computer is no longer paired with the phone.",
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

/// After `fgs_timeout`: the waits before the first, second and third try
/// (PROTOCOL.md section 14, "The backoff after fgs_timeout"). Never faster.
pub const FGS_DELAYS: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
];
/// A try failed when the relay ends with `fgs_timeout` again within this
/// of its `relay.enable`.
pub const FGS_FAILED_WITHIN: Duration = Duration::from_secs(60);
/// The count starts again after a relay that stayed up this long.
pub const FGS_RESET_AFTER_UP: Duration = Duration::from_secs(600);

/// Whether the supervisor may bring the relay up by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auto {
    Allowed,
    /// The user said "not now" on the phone: until the user acts again.
    Held(EndReason),
    /// Three tries after `fgs_timeout` failed: "Android limits the phone's
    /// service for now". Until the user acts again.
    FgsExhausted,
}

/// The supervisor's memory of why it must not retry, and its backoff.
#[derive(Clone, Debug, Default)]
pub struct Reconnect {
    held: Option<EndReason>,
    next: Option<Duration>,
    /// The last end was `fgs_timeout`: its schedule applies.
    fgs: bool,
    /// Tries after `fgs_timeout` that failed, in a row.
    fgs_failed: usize,
}

impl Reconnect {
    pub fn new() -> Reconnect {
        Reconnect::default()
    }

    /// The relay ended; `up_for` is how long it had been up since its
    /// `relay.enable`.
    pub fn ended(&mut self, cause: &EndCause, up_for: Duration) {
        if up_for >= STABLE {
            self.next = None;
        }
        if up_for >= FGS_RESET_AFTER_UP {
            self.fgs_failed = 0;
        }
        let after_try = self.fgs;
        self.fgs = false;
        if let EndCause::Phone(r) = cause {
            if !r.auto_reconnect() {
                self.held = Some(*r);
            }
            if *r == EndReason::FgsTimeout {
                // (ending again soon after a try is that try failing; the
                // first end is no try)
                if after_try && up_for < FGS_FAILED_WITHIN {
                    self.fgs_failed += 1;
                }
                self.fgs = true;
            }
        }
    }

    /// A try after `fgs_timeout` failed before a relay was up: the service
    /// start was refused, or `relay.enable` answered `unavailable`.
    pub fn try_failed(&mut self) {
        if self.fgs {
            self.fgs_failed += 1;
        }
    }

    pub fn auto(&self) -> Auto {
        if let Some(r) = self.held {
            Auto::Held(r)
        } else if self.fgs && self.fgs_failed >= FGS_DELAYS.len() {
            Auto::FgsExhausted
        } else {
            Auto::Allowed
        }
    }

    /// Whether the supervisor may bring the relay up by itself. Only the
    /// user's next act ([`Reconnect::user_acted`]) lifts a hold.
    pub fn may_auto_connect(&self) -> bool {
        self.auto() == Auto::Allowed
    }

    /// Why it may not, for the Companion tab.
    pub fn held_for(&self) -> Option<EndReason> {
        self.held
    }

    /// The user asked for adb through the phone, or started the relay by
    /// hand: every hold and every schedule ends, and the command itself is
    /// never delayed by a backoff.
    pub fn user_acted(&mut self) {
        *self = Reconnect::default();
    }

    /// The wait before the next automatic try: 1, 2, 4 ... 30 s, or after
    /// `fgs_timeout` 30 s, 120 s, 600 s (three tries). `None` while held or
    /// exhausted.
    pub fn next_delay(&mut self) -> Option<Duration> {
        if !self.may_auto_connect() {
            return None;
        }
        if self.fgs {
            return Some(FGS_DELAYS[self.fgs_failed.min(FGS_DELAYS.len() - 1)]);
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
        // (a forget closes the sealed sessions that are not relays with the bare word)
        assert_eq!(
            EndReason::from_closing("forgotten"),
            Some(EndReason::Forgotten)
        );
        assert_eq!(EndReason::from_closing("protocol_error"), None);
    }

    #[test]
    fn after_fgs_timeout_the_schedule_is_30_120_600_and_three_tries_at_most() {
        let mut c = Reconnect::new();
        // the service's time ran out after two hours: the first try after 30 s
        c.ended(
            &EndCause::Phone(EndReason::FgsTimeout),
            Duration::from_secs(7200),
        );
        assert!(c.may_auto_connect());
        assert_eq!(c.next_delay(), Some(Duration::from_secs(30)));
        // it ends with fgs_timeout again soon after relay.enable: that try failed
        c.ended(
            &EndCause::Phone(EndReason::FgsTimeout),
            Duration::from_secs(5),
        );
        assert_eq!(c.next_delay(), Some(Duration::from_secs(120)));
        // a start that is refused is a failed try too
        c.try_failed();
        assert_eq!(c.next_delay(), Some(Duration::from_secs(600)));
        c.try_failed();
        assert_eq!(c.auto(), Auto::FgsExhausted);
        assert_eq!(c.next_delay(), None);
        // the user's command lifts it and starts the schedule again, undelayed
        c.user_acted();
        assert!(c.may_auto_connect());
        c.ended(
            &EndCause::Phone(EndReason::FgsTimeout),
            Duration::from_secs(20),
        );
        assert_eq!(
            c.next_delay(),
            Some(Duration::from_secs(30)),
            "the first end is no failed try"
        );
        c.ended(
            &EndCause::Phone(EndReason::FgsTimeout),
            Duration::from_secs(20),
        );
        assert_eq!(
            c.next_delay(),
            Some(Duration::from_secs(120)),
            "one failed try"
        );
        // a relay that stayed up for ten minutes starts the count again
        c.ended(&EndCause::Phone(EndReason::FgsTimeout), FGS_RESET_AFTER_UP);
        assert_eq!(c.next_delay(), Some(Duration::from_secs(30)));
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
