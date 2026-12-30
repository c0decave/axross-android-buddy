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

use super::host::RelayEnd;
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
    /// A send failed and what the phone had sent was not read to the end in
    /// time: it may have said "Stop". Treated as if it had.
    WordUnread,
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
            EndCause::WordUnread => "word_unread",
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
    /// The phone's word could not be read ([`EndCause::WordUnread`]): it may
    /// have been a Stop, so until the user acts again.
    WordUnread,
    /// Three tries after `fgs_timeout` failed: "Android limits the phone's
    /// service for now". Until the user acts again.
    FgsExhausted,
}

/// The supervisor's memory of why it must not retry, and its backoff
/// (PROTOCOL.md section 14: "Why the phone ended the relay" and "The
/// backoff after fgs_timeout").
///
/// The state, and what changes it:
///
/// - `stopped` (set by `stopped_by_user`, `switched_off`, `forgotten`):
///   cleared **only** by [`Reconnect::user_acted`]. No end, no timer, no
///   up time lifts it.
/// - the `fgs_timeout` schedule (`fgs`, `fgs_failed`): started by an end with
///   `fgs_timeout`; **kept** across every later end (a link loss, a dead
///   peer, a `shutdown`): an end only closes the current try. A try failed
///   when the relay ends with `fgs_timeout` again within
///   [`FGS_FAILED_WITHIN`] of its `relay.enable`, or [`Reconnect::try_failed`]
///   says the start was refused. Three failed tries: [`Auto::FgsExhausted`].
///   Cleared by the user's act or by a relay that stayed up
///   [`FGS_RESET_AFTER_UP`].
/// - the plain backoff 1, 2, 4 ... 30 s: back to 1 s after a relay that stayed
///   up [`STABLE`], or the user's act.
#[derive(Clone, Debug, Default)]
pub struct Reconnect {
    stopped: Option<EndReason>,
    /// An [`EndCause::WordUnread`]: cleared only by the user, like a Stop.
    unread: bool,
    next: Option<Duration>,
    /// An `fgs_timeout` end started the schedule and nothing has cleared it.
    fgs: bool,
    /// Tries of that schedule that failed, in a row (at most [`FGS_DELAYS`]`.len()`).
    fgs_failed: usize,
}

impl Reconnect {
    pub fn new() -> Reconnect {
        Reconnect::default()
    }

    /// The relay ended; `up_for` is how long it had been up since its
    /// `relay.enable`. The phone's word counts only when `cause` carries it:
    /// use [`Reconnect::relay_ended`] with a [`RelayEnd`], which never loses it.
    pub fn ended(&mut self, cause: &EndCause, up_for: Duration) {
        if up_for >= STABLE {
            self.next = None;
        }
        if up_for >= FGS_RESET_AFTER_UP {
            // (only a long run starts the count and the schedule again)
            self.fgs = false;
            self.fgs_failed = 0;
        }
        if *cause == EndCause::WordUnread {
            self.unread = true;
        }
        if let EndCause::Phone(r) = cause {
            if !r.auto_reconnect() {
                self.stopped.get_or_insert(*r);
            }
            if *r == EndReason::FgsTimeout {
                // (ending again soon after a try is that try failing; the
                // first end is no try)
                if self.fgs && up_for < FGS_FAILED_WITHIN {
                    self.fail_try();
                }
                self.fgs = true;
            }
        }
    }

    /// The same for a finished relay as the host reports it: the phone's end
    /// reason counts whatever ended the session (the carrier may have gone
    /// first, or this side stopped).
    pub fn relay_ended(&mut self, end: &RelayEnd, up_for: Duration) {
        match end.reason {
            Some(r) => self.ended(&EndCause::Phone(r), up_for),
            None => self.ended(&end.cause, up_for),
        }
    }

    fn fail_try(&mut self) {
        self.fgs_failed = (self.fgs_failed + 1).min(FGS_DELAYS.len());
    }

    /// A try after `fgs_timeout` failed before a relay was up: the service
    /// start was refused, or `relay.enable` answered `unavailable`.
    pub fn try_failed(&mut self) {
        if self.fgs {
            self.fail_try();
        }
    }

    pub fn auto(&self) -> Auto {
        if let Some(r) = self.stopped {
            Auto::Held(r)
        } else if self.unread {
            Auto::WordUnread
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
        self.stopped
    }

    /// The user asked for adb through the phone, or started the relay by
    /// hand: every hold and every schedule ends.
    pub fn user_acted(&mut self) {
        *self = Reconnect::default();
    }

    /// A command of the user: [`Reconnect::user_acted`], and the wait is
    /// **never** more than none (the backoff is for automatic tries only).
    pub fn user_command(&mut self) -> Duration {
        self.user_acted();
        Duration::ZERO
    }

    /// The wait before the next automatic try: 1, 2, 4 ... 30 s, or after
    /// `fgs_timeout` 30 s, 120 s, 600 s (three tries). `None` while stopped or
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

    fn fgs_end(c: &mut Reconnect, up: u64) {
        c.ended(
            &EndCause::Phone(EndReason::FgsTimeout),
            Duration::from_secs(up),
        );
    }

    /// Review probe: the exhausted state survives a later end with no word.
    #[test]
    fn exhausted_stays_exhausted_after_a_link_loss() {
        let mut r = Reconnect::new();
        fgs_end(&mut r, 5);
        for _ in 0..3 {
            r.try_failed();
        }
        assert_eq!(r.auto(), Auto::FgsExhausted);
        r.ended(&EndCause::TransportEnded, Duration::from_secs(1));
        r.ended(&EndCause::Mux(MuxError::DeadPeer), Duration::from_secs(1));
        r.ended(
            &EndCause::Phone(EndReason::Shutdown),
            Duration::from_secs(1),
        );
        r.ended(&EndCause::Local, Duration::from_secs(59));
        assert_eq!(
            r.auto(),
            Auto::FgsExhausted,
            "the restart loop of section 14"
        );
        assert_eq!(r.next_delay(), None);
        // (not even a relay that was up for a minute: only 600 s start it again)
        r.ended(&EndCause::TransportEnded, Duration::from_secs(599));
        assert_eq!(r.auto(), Auto::FgsExhausted);
    }

    /// Review probe: the schedule survives a later end with no word.
    #[test]
    fn the_schedule_survives_a_link_loss() {
        let mut r = Reconnect::new();
        fgs_end(&mut r, 5);
        r.ended(&EndCause::TransportEnded, Duration::from_secs(1));
        assert_eq!(r.next_delay(), Some(Duration::from_secs(30)));
        // a failed try, then a link loss, then the second try's wait
        fgs_end(&mut r, 5);
        r.ended(&EndCause::TransportEnded, Duration::from_secs(70));
        assert_eq!(r.next_delay(), Some(Duration::from_secs(120)));
    }

    #[test]
    fn only_six_hundred_seconds_up_start_the_count_again() {
        let mut r = Reconnect::new();
        fgs_end(&mut r, 5);
        r.try_failed();
        r.try_failed();
        // (up for 599 s then a plain end: nothing is forgotten)
        r.ended(&EndCause::TransportEnded, Duration::from_secs(599));
        assert_eq!(r.next_delay(), Some(Duration::from_secs(600)));
        r.ended(&EndCause::TransportEnded, FGS_RESET_AFTER_UP);
        assert_eq!(r.auto(), Auto::Allowed);
        // (the plain backoff, no fgs schedule)
        assert_eq!(r.next_delay(), Some(BACKOFF_FIRST));
    }

    #[test]
    fn a_try_that_ends_with_fgs_timeout_after_a_minute_is_not_a_failed_one() {
        let mut r = Reconnect::new();
        fgs_end(&mut r, 3600);
        fgs_end(&mut r, FGS_FAILED_WITHIN.as_secs() - 1);
        assert_eq!(r.next_delay(), Some(Duration::from_secs(120)));
        fgs_end(&mut r, FGS_FAILED_WITHIN.as_secs());
        assert_eq!(
            r.next_delay(),
            Some(Duration::from_secs(120)),
            "60 s is not within 60 s"
        );
    }

    #[test]
    fn stopped_is_lifted_by_nothing_but_the_user() {
        for w in [
            EndReason::StoppedByUser,
            EndReason::SwitchedOff,
            EndReason::Forgotten,
        ] {
            let mut r = Reconnect::new();
            r.ended(&EndCause::Phone(w), Duration::from_secs(1));
            for up in [0, 59, 60, 599, 600, 100_000] {
                for c in [
                    EndCause::TransportEnded,
                    EndCause::Local,
                    EndCause::IdsUsed,
                    EndCause::Mux(MuxError::DeadPeer),
                    EndCause::Phone(EndReason::Shutdown),
                    EndCause::Phone(EndReason::FgsTimeout),
                ] {
                    r.ended(&c, Duration::from_secs(up));
                    r.try_failed();
                    assert_eq!(r.auto(), Auto::Held(w), "{w:?} after {c:?} up {up}");
                    assert_eq!(r.next_delay(), None);
                }
            }
            assert_eq!(r.user_command(), Duration::ZERO);
            assert_eq!(r.auto(), Auto::Allowed);
        }
    }

    #[test]
    fn a_users_command_is_never_delayed_in_any_state() {
        let mut r = Reconnect::new();
        fgs_end(&mut r, 5);
        for _ in 0..3 {
            r.try_failed();
        }
        assert_eq!(r.next_delay(), None);
        assert_eq!(r.user_command(), Duration::ZERO);
        // and the schedule starts again from the first try
        fgs_end(&mut r, 3600);
        assert_eq!(r.next_delay(), Some(FGS_DELAYS[0]));
    }

    #[test]
    fn the_end_the_host_reports_carries_the_phones_word_whatever_the_cause() {
        use crate::relay::mux::Stats;
        let end = |cause: EndCause, reason: Option<EndReason>| RelayEnd {
            cause,
            reason,
            stats: Stats::default(),
        };
        for cause in [
            EndCause::Local,
            EndCause::Mux(MuxError::DeadPeer),
            EndCause::Mux(MuxError::Protocol("x".into())),
            EndCause::TransportEnded,
            EndCause::IdsUsed,
        ] {
            let mut r = Reconnect::new();
            r.relay_ended(
                &end(cause.clone(), Some(EndReason::StoppedByUser)),
                Duration::from_secs(2),
            );
            assert_eq!(r.held_for(), Some(EndReason::StoppedByUser), "{cause:?}");
            // (no word: the cause alone, as before)
            let mut r = Reconnect::new();
            r.relay_ended(&end(cause.clone(), None), Duration::from_secs(2));
            assert!(r.may_auto_connect(), "{cause:?}");
        }
    }

    // ---- the state machine against a plain model, on random events --------

    #[derive(Clone, Copy, Debug)]
    enum Ev {
        End(EndCause2, u64),
        TryFailed,
        Next,
        User,
    }

    #[derive(Clone, Copy, Debug)]
    enum EndCause2 {
        Phone(EndReason),
        Transport,
        Dead,
        Local,
    }

    impl EndCause2 {
        fn cause(self) -> EndCause {
            match self {
                EndCause2::Phone(r) => EndCause::Phone(r),
                EndCause2::Transport => EndCause::TransportEnded,
                EndCause2::Dead => EndCause::Mux(MuxError::DeadPeer),
                EndCause2::Local => EndCause::Local,
            }
        }
    }

    /// xorshift64*: no crate, a seed per run, reproducible.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn pick<T: Copy>(&mut self, v: &[T]) -> T {
            v[(self.next() % v.len() as u64) as usize]
        }
    }

    fn random_event(r: &mut Rng) -> Ev {
        let ups = [0, 1, 30, 59, 60, 61, 120, 599, 600, 601, 7200];
        match r.next() % 10 {
            0..=4 => {
                let c = match r.next() % 9 {
                    0..=5 => EndCause2::Phone(r.pick(&EndReason::ALL)),
                    6 => EndCause2::Transport,
                    7 => EndCause2::Dead,
                    _ => EndCause2::Local,
                };
                Ev::End(c, r.pick(&ups))
            }
            5 | 6 => Ev::TryFailed,
            7 | 8 => Ev::Next,
            _ => Ev::User,
        }
    }

    /// Section 14, written plainly and separately from the implementation.
    #[derive(Default)]
    struct Model {
        stopped: bool,
        fgs: bool,
        failed: usize,
        plain: Option<u64>,
    }

    impl Model {
        fn step(&mut self, e: Ev) -> Option<Option<u64>> {
            match e {
                Ev::User => *self = Model::default(),
                Ev::TryFailed => {
                    if self.fgs {
                        self.failed = (self.failed + 1).min(3);
                    }
                }
                Ev::End(c, up) => {
                    if up >= 60 {
                        self.plain = None;
                    }
                    if up >= 600 {
                        self.fgs = false;
                        self.failed = 0;
                    }
                    if let EndCause2::Phone(r) = c {
                        if matches!(
                            r,
                            EndReason::StoppedByUser
                                | EndReason::SwitchedOff
                                | EndReason::Forgotten
                        ) {
                            self.stopped = true;
                        }
                        if r == EndReason::FgsTimeout {
                            if self.fgs && up < 60 {
                                self.failed = (self.failed + 1).min(3);
                            }
                            self.fgs = true;
                        }
                    }
                }
                Ev::Next => {
                    if self.stopped || (self.fgs && self.failed >= 3) {
                        return Some(None);
                    }
                    if self.fgs {
                        return Some(Some([30, 120, 600][self.failed]));
                    }
                    let d = self.plain.unwrap_or(1);
                    self.plain = Some((d * 2).min(30));
                    return Some(Some(d));
                }
            }
            None
        }
    }

    #[test]
    fn random_events_follow_the_model_and_the_rules_of_section_14() {
        for seed in 1..=300u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut c = Reconnect::new();
            let mut m = Model::default();
            let mut log = vec![];
            for _ in 0..80 {
                let e = random_event(&mut rng);
                log.push(e);
                let want = m.step(e);
                match e {
                    Ev::End(k, up) => c.ended(&k.cause(), Duration::from_secs(up)),
                    Ev::TryFailed => c.try_failed(),
                    Ev::User => assert_eq!(c.user_command(), Duration::ZERO),
                    Ev::Next => {
                        let got = c.next_delay().map(|d| d.as_secs());
                        assert_eq!(Some(got), want, "seed {seed}: {log:?}");
                        if let Some(d) = got
                            && m.fgs
                        {
                            // never faster than the schedule says
                            assert!(d >= 30, "seed {seed}: {log:?}");
                        }
                    }
                }
                // the invariants, whatever the model says
                assert_eq!(c.held_for().is_some(), m.stopped, "seed {seed}: {log:?}");
                if m.stopped {
                    assert!(!c.may_auto_connect(), "seed {seed}: {log:?}");
                }
                assert_eq!(
                    c.auto() == Auto::FgsExhausted,
                    !m.stopped && m.fgs && m.failed >= 3,
                    "seed {seed}: {log:?}"
                );
            }
        }
    }

    /// However link losses are mixed in, a supervisor that retries after
    /// every wait and sees each try fail (an `fgs_timeout` again at once)
    /// makes exactly three tries, at 30, 120 and 600 s, and then waits.
    #[test]
    fn three_tries_at_30_120_600_whatever_ends_come_in_between() {
        for seed in 1..=200u64 {
            let mut rng = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
            let mut c = Reconnect::new();
            fgs_end(&mut c, 7200);
            let mut waits = vec![];
            while let Some(d) = c.next_delay() {
                waits.push(d.as_secs());
                assert!(waits.len() <= 3, "seed {seed}: {waits:?}");
                // (ends of other kinds that do not make a try fail, short of 600 s up)
                for _ in 0..rng.next() % 4 {
                    let k = match rng.next() % 3 {
                        0 => EndCause::TransportEnded,
                        1 => EndCause::Local,
                        _ => EndCause::Mux(MuxError::DeadPeer),
                    };
                    c.ended(&k, Duration::from_secs(rng.next() % 600));
                }
                if rng.next().is_multiple_of(2) {
                    fgs_end(&mut c, rng.next() % 60);
                } else {
                    c.try_failed();
                }
            }
            assert_eq!(waits, [30, 120, 600], "seed {seed}");
            assert_eq!(c.auto(), Auto::FgsExhausted);
        }
    }
}
