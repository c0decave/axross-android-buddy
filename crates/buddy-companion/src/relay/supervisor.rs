//! What keeps a phone's relay up (PROTOCOL.md section 14): a state machine
//! without sockets or a clock of its own ([`Model`]), and the steps that
//! bring one relay up and watch it ([`bring_up`], [`watch`]). The program's
//! supervisor and the tests' harness both go through these.
//!
//! **The gate is part of the state.** [`Model::gate`] is what the adb layer
//! is told about the relay's serial: it is sealed in [`Stage::Up`] and in no
//! other stage. There is no path from a relay that is not up to a transport
//! that carries anything: the serial is shut, and the program never moves a
//! page to the plaintext transport by itself.

use std::fmt;
use std::time::{Duration, Instant};

use buddy_adb::gate::Relay;
use buddy_adb::wifi::{ConnectError, Connected};
use buddy_adb::{Adb, Cancel, Ctl, Transport};

use super::carrier::{self, CarrierError, RelayConfig};
use super::codec::First;
use super::enable::{self, Agreed, EnableError};
use super::end::{Auto, EndCause, EndReason, Reconnect};
use super::host::{HostEvent, OnCnxn, RelayEnd, RelayHost};
use super::listener::{self, Listener};
use super::peer::{self, PeerPolicy};
use crate::session::{Hello, Session};

/// Why there can be no relay until something changes on the phone or here.
/// No automatic retry: each is tried again when the user acts, or the
/// network connection to the phone is new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// The companion app is not on the phone.
    NotInstalled,
    /// It is, but it is not a build this program knows.
    Untrusted,
    /// This computer holds no key of the phone, or the phone none of it.
    NotPaired,
    /// The phone's switch "adb relay" is off.
    SwitchOff,
    /// The companion is too old to have a relay.
    NeedsUpdate,
    NotificationsOff,
    /// An engineering build: adbd does not ask who connects.
    NotSecure,
    /// The network address gives no port of adbd.
    NoAdbPort,
    /// What answered through the relay is another phone.
    OtherPhone,
    /// The adb program on this computer refuses the relay's address.
    ServerRefused(String),
}

/// Why one try did not end in a relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    Blocked(Blocked),
    /// Worth another try by itself.
    Passing(String),
    /// Given up because the supervisor was told to stop.
    Cancelled,
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fail::Blocked(b) => write!(f, "{b:?}"),
            Fail::Passing(s) => f.write_str(s),
            Fail::Cancelled => f.write_str("cancelled"),
        }
    }
}

/// Where a phone's relay stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Nothing to do: the user turned it off here, or there is no network
    /// connection to the phone yet.
    Idle,
    Starting,
    Up,
    Blocked(Blocked),
    /// The phone's user said "not now" (or its word was lost, or Android
    /// limits the service): until the user acts.
    Held(Auto),
    /// Ended or failed; the next try is due at the given time.
    Waiting {
        why: String,
        at: Instant,
    },
}

/// The state of one phone's relay, fed with what happens. No sockets, no
/// threads, no clock: every time is given.
#[derive(Clone, Debug)]
pub struct Model {
    reconnect: Reconnect,
    stage: Stage,
    /// The user wants the relay (the switch on this computer).
    wanted: bool,
    /// The relay may be started without a further act: it has been up for
    /// this phone before, or the user asked for it in this run. A program
    /// nobody set it up in starts nothing on a phone.
    asked: bool,
    /// There is a network connection to the phone.
    carrier: bool,
    up_since: Option<Instant>,
}

impl Default for Model {
    fn default() -> Model {
        Model::new()
    }
}

impl Model {
    pub fn new() -> Model {
        Model {
            reconnect: Reconnect::new(),
            stage: Stage::Idle,
            wanted: true,
            asked: true,
            carrier: false,
            up_since: None,
        }
    }

    /// A model that starts held, from the word [`Model::held_word`] gave
    /// before this program was started again. `None`: a word that holds
    /// nothing.
    pub fn held(word: &str) -> Option<Model> {
        let cause = if word == EndCause::WordUnread.word() {
            EndCause::WordUnread
        } else {
            let reason = EndReason::parse(word);
            if reason.auto_reconnect() {
                return None;
            }
            EndCause::Phone(reason)
        };
        let mut m = Model::new();
        m.reconnect.ended(&cause, Duration::from_secs(0));
        Some(m)
    }

    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    pub fn wanted(&self) -> bool {
        self.wanted
    }

    /// Why the relay is held, to be kept over a restart of this program: the
    /// phone's word, or that its last message could not be read (it may have
    /// been a Stop).
    pub fn held_word(&self) -> Option<&'static str> {
        match self.reconnect.auto() {
            Auto::Held(r) => Some(r.word()),
            Auto::WordUnread => Some(EndCause::WordUnread.word()),
            Auto::Allowed | Auto::FgsExhausted => None,
        }
    }

    pub fn asked(&self) -> bool {
        self.asked
    }

    /// Whether the relay may be started unasked (see the field); given or
    /// taken before a network connection is told.
    pub fn set_asked(&mut self, asked: bool) {
        let was = self.asked;
        self.asked = asked;
        if asked && !was && self.carrier && self.stage == Stage::Idle {
            self.carrier(true);
        }
    }

    /// What the adb layer is told about the relay's serial.
    pub fn gate(&self) -> Relay {
        match self.stage {
            Stage::Up => Relay::Sealed,
            _ => Relay::Closed,
        }
    }

    /// What it is told about the network transport underneath.
    pub fn carrier_gate(&self) -> Option<Relay> {
        match self.stage {
            Stage::Up => Some(Relay::Carrier),
            _ => None,
        }
    }

    fn rest(&mut self, now: Instant, why: &str) {
        self.stage = if !self.wanted || !self.carrier {
            Stage::Idle
        } else {
            match self.reconnect.next_delay() {
                Some(d) => Stage::Waiting {
                    why: why.to_owned(),
                    at: now + d,
                },
                None => Stage::Held(self.reconnect.auto()),
            }
        };
    }

    /// A network connection to the phone is there (a new one), or is gone.
    /// A hold survives it: only the user lifts one.
    pub fn carrier(&mut self, there: bool) {
        self.carrier = there;
        self.up_since = None;
        self.stage = if !there || !self.wanted {
            Stage::Idle
        } else if !self.reconnect.may_auto_connect() {
            Stage::Held(self.reconnect.auto())
        } else if self.asked {
            Stage::Starting
        } else {
            Stage::Idle
        };
    }

    /// The user turned the relay off on this computer.
    pub fn turn_off(&mut self) {
        self.wanted = false;
        self.up_since = None;
        self.stage = Stage::Idle;
    }

    /// The user asked for the encrypted connection (turned it on, "Check
    /// again"): every hold ends and it is tried at once.
    pub fn user_acted(&mut self) {
        self.wanted = true;
        self.asked = true;
        self.reconnect.user_acted();
        if self.stage != Stage::Up {
            self.stage = if self.carrier {
                Stage::Starting
            } else {
                Stage::Idle
            };
        }
    }

    /// Looks again while something is to be changed on the phone (the setup
    /// is on screen). Lifts no hold.
    pub fn check_again(&mut self) {
        if matches!(self.stage, Stage::Blocked(_)) && self.wanted && self.carrier {
            // (the last failed try may have used up the tries Android allows)
            self.stage = if self.reconnect.may_auto_connect() {
                Stage::Starting
            } else {
                Stage::Held(self.reconnect.auto())
            };
        }
    }

    /// Whether a try is due now (and says so: the stage becomes `Starting`).
    pub fn due(&mut self, now: Instant) -> bool {
        if let Stage::Waiting { at, .. } = self.stage
            && now >= at
        {
            self.stage = Stage::Starting;
        }
        self.stage == Stage::Starting
    }

    /// The relay is up and checked. Ignored unless a try was running.
    pub fn up(&mut self, now: Instant) -> bool {
        if self.stage != Stage::Starting {
            return false;
        }
        self.stage = Stage::Up;
        self.up_since = Some(now);
        true
    }

    /// The try did not end in a relay.
    pub fn failed(&mut self, fail: &Fail, now: Instant) {
        if self.stage != Stage::Starting {
            return;
        }
        match fail {
            Fail::Blocked(b) => {
                self.reconnect.try_failed();
                self.stage = Stage::Blocked(b.clone());
            }
            Fail::Passing(why) => {
                self.reconnect.try_failed();
                self.rest(now, why);
            }
            Fail::Cancelled => self.stage = Stage::Idle,
        }
    }

    /// A try's end, the phone's word first: a "Stop" (or a word that could
    /// not be read) holds, whatever else failed and whatever cancelled it.
    pub fn failed_after(&mut self, failed: &Failed, now: Instant) {
        match &failed.end {
            Some(end) if failed.heard_from_the_phone() => self.ended(end, now),
            _ => self.failed(&failed.fail, now),
        }
    }

    /// The relay that was up (or about to be) ended. The phone's word is
    /// kept in whatever stage it arrives: a "Stop" heard after the network
    /// went away still holds.
    pub fn ended(&mut self, end: &RelayEnd, now: Instant) {
        let up_for = self
            .up_since
            .take()
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        self.reconnect.relay_ended(end, up_for);
        if !matches!(self.stage, Stage::Up | Stage::Starting) {
            if matches!(self.stage, Stage::Waiting { .. } | Stage::Blocked(_))
                && !self.reconnect.may_auto_connect()
            {
                self.stage = Stage::Held(self.reconnect.auto());
            }
            return;
        }
        if end.reason == Some(EndReason::NotificationsOff) {
            self.stage = Stage::Blocked(Blocked::NotificationsOff);
            return;
        }
        self.rest(now, end_words(end));
    }
}

/// How an ended relay is said.
pub fn end_words(end: &RelayEnd) -> &'static str {
    match end.reason {
        Some(EndReason::StoppedByUser) => "you stopped it on the phone",
        Some(EndReason::SwitchedOff) => "the switch was turned off on the phone",
        Some(EndReason::Forgotten) => "the phone forgot this computer",
        Some(EndReason::FgsTimeout) => "Android ended the time of the phone's service",
        Some(EndReason::NotificationsOff) => "the app's notifications are blocked on the phone",
        Some(EndReason::Shutdown) => "the phone's app stopped",
        None => match end.cause {
            EndCause::Local => "stopped on this computer",
            EndCause::Mux(_) => "the phone stopped answering",
            EndCause::WordUnread => "the phone's last message could not be read",
            EndCause::IdsUsed => "the relay is started again after very many connections",
            EndCause::TransportEnded | EndCause::Phone(_) => "the connection to the phone ended",
        },
    }
}

/// How the link is, for the sizes: `None` for a link that was not measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub kbit_s: Option<u32>,
    /// The program's factor for calls on a slow link (1: not slow).
    pub factor: u32,
}

impl Link {
    /// About half a second of the link's speed ([`enable::window_for_link`]);
    /// the protocol's default for an unmeasured fast one.
    pub fn window(self) -> u32 {
        match self.kbit_s {
            Some(k) => enable::window_for_link(u64::from(k) * 1000),
            None if self.factor > 1 => 65_536,
            None => enable::WINDOW_DEFAULT,
        }
    }

    pub fn silence(self) -> Duration {
        (enable::SILENCE_DEFAULT * self.factor.max(1)).min(super::mux::SILENCE_MAX)
    }
}

/// What one try needs.
pub struct Plan<'a> {
    pub adb: &'a Adb,
    /// The phone's serial number (the pinned key's phone): what must answer
    /// through the relay.
    pub phone: &'a str,
    /// adbd's port on the phone.
    pub adbd_port: u16,
    pub link: Link,
    pub cancel: &'a Cancel,
}

/// A relay that is up and checked.
pub struct Up {
    pub host: RelayHost,
    /// The relay's transport in the adb server.
    pub transport: Transport,
    pub agreed: Agreed,
}

/// What the phone said at `hello` rules the relay out, if it does.
pub fn precheck(hello: &Hello) -> Result<(), Blocked> {
    if hello.has("relay") {
        Ok(())
    } else if hello.optins.relay == Some(false) {
        Err(Blocked::SwitchOff)
    } else {
        Err(Blocked::NeedsUpdate)
    }
}

fn carrier_fail(e: CarrierError) -> Fail {
    match e {
        CarrierError::NotSealed => Fail::Blocked(Blocked::NotPaired),
        CarrierError::Refused(e) => match e {
            EnableError::OptInRequired => Fail::Blocked(Blocked::SwitchOff),
            EnableError::NotificationsOff => Fail::Blocked(Blocked::NotificationsOff),
            EnableError::AdbdNotSecure => Fail::Blocked(Blocked::NotSecure),
            EnableError::Denied => Fail::Blocked(Blocked::NotPaired),
            e => Fail::Passing(e.to_string()),
        },
        CarrierError::Session(e) => Fail::Passing(e.to_string()),
    }
}

/// The owner check the listener demands now: the adb server's own process
/// where exactly one can be named.
pub fn peer_policy(adb: &Adb) -> PeerPolicy {
    match peer::listening_pid(adb.server.addr.port()) {
        Some(pid) => PeerPolicy::SameUserAndProcess(pid),
        None => PeerPolicy::SameUser,
    }
}

/// A try that did not end in a relay: why, and - where a relay had been
/// enabled - how it ended, with the phone's word if it gave one.
#[derive(Debug)]
pub struct Failed {
    pub fail: Fail,
    pub end: Option<Box<RelayEnd>>,
}

impl From<Fail> for Failed {
    fn from(fail: Fail) -> Failed {
        Failed { fail, end: None }
    }
}

impl Failed {
    /// Whether the phone's word (or one that could not be read) came with it.
    pub fn heard_from_the_phone(&self) -> bool {
        self.end
            .as_ref()
            .is_some_and(|e| e.reason.is_some() || e.cause == EndCause::WordUnread)
    }
}

/// `relay.enable` on `session`, the listener registered with the adb server,
/// and the phone behind the new transport checked. `serial_gate` is told the
/// relay serial's state on the way (`Verifying`, never `Sealed`: that is the
/// caller's word, once the state machine agreed).
pub fn bring_up(plan: &Plan<'_>, session: Session, listener: &Listener) -> Result<Up, Failed> {
    precheck(&session.hello).map_err(Fail::Blocked)?;
    let serial = listener.addr().to_string();
    buddy_adb::gate::set_relay(&serial, Some(Relay::Closed));
    listener.set_policy(peer_policy(plan.adb));
    let stretch = |s: u64| Duration::from_secs(s * u64::from(plan.link.factor.max(1)));
    let ctl = |s: u64| Ctl::timeout(stretch(s)).with_cancel(plan.cancel);
    // (a transport an earlier relay, or an earlier owner of the port, left
    // under this serial)
    let _ = plan.adb.disconnect(&serial, &ctl(5));
    let cfg = RelayConfig {
        silence: plan.link.silence(),
        on_cnxn: OnCnxn::Refuse,
        gate: Some(listener.gate.clone()),
        ..RelayConfig::new(plan.link.window(), plan.adbd_port)
    };
    let (host, agreed) =
        carrier::start(session, cfg, listener.accepted().clone()).map_err(carrier_fail)?;
    listener.gate.set_up(true);
    // (the phone's word travels with every failure: a Stop pressed while
    // the relay was coming up is a Stop)
    let fail = |host: RelayHost, fail: Fail| {
        let end = teardown(plan.adb, &serial, host);
        Err(Failed {
            fail,
            end: Some(Box::new(end)),
        })
    };
    // (a local program's flood can miss a window: tried three times)
    let mut tries = 0;
    loop {
        tries += 1;
        if plan.cancel.is_cancelled() {
            return fail(host, Fail::Cancelled);
        }
        match listener::register(plan.adb, &ctl(15), listener) {
            Ok((_, Connected::Now | Connected::Already)) => break,
            Err(ConnectError::Failed(m)) if tries >= 3 => {
                return fail(host, Fail::Blocked(Blocked::ServerRefused(m)));
            }
            Err(e) if tries >= 3 => return fail(host, Fail::Passing(e.to_string())),
            Err(e) => log::info!("relay: the adb server did not connect yet ({e})"),
        }
        if let Some(f) = host_failure(&host) {
            return fail(host, f);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    buddy_adb::gate::set_relay(&serial, Some(Relay::Verifying));
    let until = Instant::now() + stretch(15);
    let transport = loop {
        if plan.cancel.is_cancelled() {
            return fail(host, Fail::Cancelled);
        }
        if let Some(f) = host_failure(&host) {
            return fail(host, f);
        }
        let listed = plan.adb.devices(&ctl(5)).ok().and_then(|l| {
            l.into_iter()
                .find(|e| e.serial == serial && e.state.usable())
        });
        if let Some(e) = listed {
            break Transport {
                serial: serial.clone(),
                transport_id: e.transport_id,
            };
        }
        if Instant::now() > until {
            return fail(
                host,
                Fail::Passing(
                    "the phone's adb did not answer through the relay (is the USB debugging question open on the phone?)"
                        .into(),
                ),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    match phone_serial(plan.adb, &transport, &ctl(10)) {
        Ok(s) if s == plan.phone => {}
        Ok(_) => return fail(host, Fail::Blocked(Blocked::OtherPhone)),
        Err(e) => {
            let f = host_failure(&host).unwrap_or(Fail::Passing(e));
            return fail(host, f);
        }
    }
    Ok(Up {
        host,
        transport,
        agreed,
    })
}

/// What the running host has already said that dooms this try.
fn host_failure(host: &RelayHost) -> Option<Fail> {
    for ev in host.events().try_iter() {
        match ev {
            HostEvent::Opened {
                first: First::Cnxn, ..
            } => return Some(Fail::Blocked(Blocked::NotSecure)),
            HostEvent::Ended(end) => return Some(Fail::Passing(end_words(&end).into())),
            _ => {}
        }
    }
    (!host.is_running()).then(|| Fail::Passing("the connection to the phone ended".into()))
}

/// `getprop ro.serialno` on a transport.
fn phone_serial(adb: &Adb, t: &Transport, ctl: &Ctl) -> Result<String, String> {
    let mut c = adb
        .open(t, b"exec:getprop ro.serialno", ctl)
        .map_err(|e| e.to_string())?;
    let out = c
        .read_to_end(256, "the serial number")
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// Takes a relay down: the serial shut first, then the streams reset, the
/// host joined and the server told to forget the transport.
pub fn teardown(adb: &Adb, serial: &str, host: RelayHost) -> RelayEnd {
    buddy_adb::gate::set_relay(serial, Some(Relay::Closed));
    host.stop();
    let end = host.wait();
    let _ = adb.disconnect(serial, &Ctl::timeout(Duration::from_secs(5)));
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::mux::{MuxError, Stats};

    fn end(cause: EndCause, reason: Option<EndReason>) -> RelayEnd {
        RelayEnd {
            cause,
            reason,
            stats: Stats::default(),
        }
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    fn any_end(r: &mut Rng) -> RelayEnd {
        let cause = match r.next(5) {
            0 => EndCause::Local,
            1 => EndCause::TransportEnded,
            2 => EndCause::IdsUsed,
            3 => EndCause::WordUnread,
            _ => EndCause::Mux(MuxError::DeadPeer),
        };
        let reason = EndReason::ALL.get(r.next(12) as usize).copied();
        end(cause, reason)
    }

    fn any_fail(r: &mut Rng) -> Fail {
        match r.next(4) {
            0 => Fail::Blocked(Blocked::SwitchOff),
            1 => Fail::Blocked(Blocked::NotPaired),
            2 => Fail::Passing("x".into()),
            _ => Fail::Cancelled,
        }
    }

    /// Random events: the serial is sealed only in `Up`, `Up` is reached only
    /// by a try, and after "not now" on the phone nothing starts again until
    /// the user acts here.
    #[test]
    fn random_sequences_keep_the_rules() {
        for seed in 1..=3000u64 {
            let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut m = Model::new();
            let mut now = Instant::now();
            let mut held = false;
            let mut carrier = false;
            for step in 0..200 {
                let before = m.stage().clone();
                let what = r.next(9);
                match what {
                    0 => {
                        carrier = r.next(3) != 0;
                        m.carrier(carrier);
                    }
                    1 => m.turn_off(),
                    2 => {
                        m.user_acted();
                        held = false;
                    }
                    3 => m.check_again(),
                    4 => {
                        now += Duration::from_secs(r.next(700));
                        m.due(now);
                    }
                    5 => {
                        let was = before == Stage::Starting;
                        assert_eq!(m.up(now), was, "seed {seed} step {step}");
                    }
                    6 => m.failed(&any_fail(&mut r), now),
                    _ => {
                        let e = any_end(&mut r);
                        if e.reason.is_some_and(|x| !x.auto_reconnect()) {
                            held = true;
                        }
                        m.ended(&e, now);
                    }
                }
                let at = format!(
                    "seed {seed} step {step} {what}: {before:?} -> {:?}",
                    m.stage()
                );
                let up = *m.stage() == Stage::Up;
                assert_eq!(m.gate() == Relay::Sealed, up, "{at}");
                assert_eq!(m.carrier_gate().is_some(), up, "{at}");
                if up && before != Stage::Up {
                    assert_eq!((what, &before), (5, &Stage::Starting), "{at}");
                }
                if held && before != Stage::Up && before != Stage::Starting {
                    assert!(!matches!(m.stage(), Stage::Starting | Stage::Up), "{at}");
                }
                if !m.wanted() {
                    assert_eq!(*m.stage(), Stage::Idle, "{at}");
                }
                if !carrier {
                    assert!(!matches!(m.stage(), Stage::Starting | Stage::Up), "{at}");
                }
                if let Stage::Waiting { at: t, .. } = m.stage() {
                    assert!(*t > now || before == *m.stage(), "{at}");
                }
            }
        }
    }

    #[test]
    fn the_stages_of_an_ordinary_day() {
        let now = Instant::now();
        let mut m = Model::new();
        assert_eq!(*m.stage(), Stage::Idle);
        m.carrier(true);
        assert!(m.due(now));
        assert!(m.up(now));
        assert_eq!(m.gate(), Relay::Sealed);
        // the link breaks: another try after a second
        m.ended(&end(EndCause::TransportEnded, None), now);
        assert_eq!(m.gate(), Relay::Closed);
        assert!(!m.due(now));
        assert!(m.due(now + Duration::from_secs(1)));
        assert!(m.up(now));
        // Stop on the phone: held, through a new network connection too
        m.ended(
            &end(EndCause::TransportEnded, Some(EndReason::StoppedByUser)),
            now,
        );
        assert_eq!(
            *m.stage(),
            Stage::Held(Auto::Held(EndReason::StoppedByUser))
        );
        m.carrier(false);
        m.carrier(true);
        assert!(!m.due(now + Duration::from_secs(3600)));
        assert_eq!(m.held_word(), Some(EndReason::StoppedByUser.word()));
        m.user_acted();
        assert!(m.due(now));
    }

    #[test]
    fn a_stop_heard_after_the_network_went_still_holds() {
        let now = Instant::now();
        let mut m = Model::new();
        m.carrier(true);
        assert!(m.up(now));
        m.carrier(false);
        m.ended(&end(EndCause::Local, Some(EndReason::Forgotten)), now);
        m.carrier(true);
        assert_eq!(*m.stage(), Stage::Held(Auto::Held(EndReason::Forgotten)));
    }

    #[test]
    fn a_held_model_from_an_earlier_run_does_not_start() {
        let mut m = Model::held(EndReason::SwitchedOff.word()).unwrap();
        m.carrier(true);
        assert!(!m.due(Instant::now()));
        m.check_again();
        assert!(!m.due(Instant::now()));
    }

    #[test]
    fn a_last_word_that_could_not_be_read_is_kept_over_a_restart() {
        let mut m = Model::new();
        m.carrier(true);
        assert!(m.up(Instant::now()));
        m.ended(&end(EndCause::WordUnread, None), Instant::now());
        let word = m.held_word().expect("nothing kept");
        let mut again = Model::held(word).expect("the kept word holds nothing");
        again.carrier(true);
        assert!(!again.due(Instant::now() + Duration::from_secs(3600)));
        assert_eq!(again.held_word(), Some(word));
    }

    /// Every state a user's decision can meet.
    fn every_state() -> Vec<(&'static str, Model)> {
        let now = Instant::now();
        let new = || {
            let mut m = Model::new();
            m.carrier(true);
            m
        };
        let with = |f: &dyn Fn(&mut Model)| {
            let mut m = new();
            f(&mut m);
            m
        };
        vec![
            ("no network", Model::new()),
            ("not asked", {
                let mut m = Model::new();
                m.set_asked(false);
                m.carrier(true);
                m
            }),
            ("turned off", with(&|m| m.turn_off())),
            ("starting", new()),
            ("up", with(&|m| assert!(m.up(now)))),
            (
                "blocked",
                with(&|m| m.failed(&Fail::Blocked(Blocked::SwitchOff), now)),
            ),
            (
                "waiting",
                with(&|m| m.failed(&Fail::Passing("x".into()), now)),
            ),
        ]
    }

    /// What can happen without the user asking for the relay again.
    const UNASKED: usize = 11;

    fn unasked(m: &mut Model, what: usize, now: Instant) {
        match what {
            0 => m.turn_off(),
            // (also: a build accepted, a new pairing, the setup on screen)
            1 => m.check_again(),
            2 => m.set_asked(true),
            3 => m.carrier(false),
            4 => m.carrier(true),
            5 => {
                m.due(now + Duration::from_secs(3600));
            }
            6 => {
                m.up(now);
            }
            7 => m.failed(&Fail::Blocked(Blocked::NotPaired), now),
            8 => m.failed(&Fail::Passing("x".into()), now),
            9 => m.failed(&Fail::Cancelled, now),
            _ => m.ended(&end(EndCause::TransportEnded, None), now),
        }
    }

    /// Every sequence of four of them: nothing is started.
    fn stays_down(m: &Model, depth: u32, path: &str) {
        for what in 0..UNASKED {
            let mut n = m.clone();
            unasked(&mut n, what, Instant::now());
            let at = format!("{path} {what}: {:?} -> {:?}", m.stage(), n.stage());
            assert!(!matches!(n.stage(), Stage::Starting | Stage::Up), "{at}");
            assert_eq!(n.gate(), Relay::Closed, "{at}");
            if depth > 1 {
                stays_down(&n, depth - 1, &at);
            }
        }
    }

    /// State by action: the phone's word (in whatever state it arrives) and
    /// "Turn off" hold against everything but the user asking again, which
    /// then works from every state.
    #[test]
    fn every_decision_in_every_state_holds() {
        let now = Instant::now();
        let words = [
            end(EndCause::Local, Some(EndReason::StoppedByUser)),
            end(EndCause::TransportEnded, Some(EndReason::SwitchedOff)),
            end(EndCause::Local, Some(EndReason::Forgotten)),
            end(EndCause::WordUnread, None),
        ];
        for (name, state) in every_state() {
            for word in &words {
                // heard by a running relay or try, or as a try's failure
                let mut heard = state.clone();
                heard.ended(word, now);
                let mut failed = state.clone();
                failed.failed_after(
                    &Failed {
                        fail: Fail::Cancelled,
                        end: Some(Box::new(word.clone())),
                    },
                    now,
                );
                for (how, m) in [("ended", heard), ("failed", failed)] {
                    let at = format!("{name}, {how} {:?} {:?}", word.cause, word.reason);
                    assert!(m.held_word().is_some(), "{at}");
                    stays_down(&m, 4, &at);
                }
            }
            let mut off = state.clone();
            off.turn_off();
            stays_down(&off, 4, &format!("{name}, turned off"));
        }
        for (name, state) in every_state() {
            for stopped in [false, true] {
                let mut m = state.clone();
                if stopped {
                    m.ended(&words[0], now);
                }
                let (was_up, there) = (*m.stage() == Stage::Up, m.carrier);
                m.user_acted();
                let want = match (was_up, there) {
                    (true, _) => Stage::Up,
                    (false, true) => Stage::Starting,
                    (false, false) => Stage::Idle,
                };
                assert_eq!(*m.stage(), want, "{name} {stopped}: asked again");
                assert_eq!(m.held_word(), None, "{name} {stopped}");
            }
        }
    }

    /// Three starts refused after Android ended the service: looking again
    /// does not try a fourth time.
    #[test]
    fn looking_again_does_not_pass_androids_limit() {
        let now = Instant::now();
        let mut m = Model::new();
        m.carrier(true);
        assert!(m.up(now));
        m.ended(
            &end(EndCause::TransportEnded, Some(EndReason::FgsTimeout)),
            now,
        );
        for i in 0..3 {
            assert!(m.due(now + Duration::from_secs(700)), "try {i}");
            m.failed(&Fail::Blocked(Blocked::SwitchOff), now);
            m.check_again();
        }
        assert_eq!(*m.stage(), Stage::Held(Auto::FgsExhausted));
        m.user_acted();
        assert!(m.due(now));
    }

    #[test]
    fn the_sizes_follow_the_measured_link() {
        let slow = Link {
            kbit_s: Some(1000),
            factor: 4,
        };
        assert_eq!(slow.window(), 62_500);
        assert_eq!(slow.silence(), Duration::from_secs(40));
        assert_eq!(Link::default().window(), enable::WINDOW_DEFAULT);
        assert_eq!(Link::default().silence(), enable::SILENCE_DEFAULT);
        let unmeasured_slow = Link {
            kbit_s: None,
            factor: 100,
        };
        assert_eq!(unmeasured_slow.window(), 65_536);
        assert_eq!(unmeasured_slow.silence(), Duration::from_secs(120));
    }

    #[test]
    fn what_hello_rules_out() {
        let mut h = Hello::default();
        assert_eq!(precheck(&h), Err(Blocked::NeedsUpdate));
        h.optins.relay = Some(false);
        assert_eq!(precheck(&h), Err(Blocked::SwitchOff));
        h.capabilities.push("relay".into());
        assert_eq!(precheck(&h), Ok(()));
    }
}
