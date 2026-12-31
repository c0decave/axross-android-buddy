//! The window's side of the encrypted connection (docs/PHONE-NETWORK.md,
//! "The sealed relay"): one worker a paired phone on the network
//! ([`crate::relaysup`]), the words for where it stands - the same on every
//! page - and the guided setup, one step at a time.

use crate::nextstep::{Msg, Step as Step_};
use std::collections::{BTreeMap, BTreeSet};

use buddy_adb::gate::Relay;
use buddy_companion::relay::end::{Auto, EndReason};
use buddy_companion::relay::supervisor::{Blocked, Stage};
use buddy_companion::setup::{self, Trust};
use egui::{RichText, Ui};

use super::wifi::{self, WifiTab};
use super::{App, Tab, kit};
use crate::jobs::DeviceKey;
use crate::relaysup::{self, Carrier, Cmd, Handle, Snapshot, Start};

/// The title of the setup's window and of the card on the Companion tab.
pub const TITLE: &str = "Encrypted connection";

struct Worker {
    handle: Handle,
    sent: Option<Sent>,
    watched: bool,
    ups_seen: u64,
    /// The page on the network connection goes over to the encrypted one.
    follow: bool,
    /// The phone's other network connections seen while the relay is up:
    /// nothing answered for them before counts any more.
    beside: BTreeSet<String>,
}

/// What a worker was last told of its network connection.
#[derive(Clone, PartialEq, Eq)]
struct Sent {
    serial: String,
    transport_id: Option<u64>,
    trust: Trust,
    pin: String,
}

#[derive(Default)]
pub struct RelayPanel {
    workers: BTreeMap<String, Worker>,
    /// The setup's window, for the phone shown under this transport.
    pub setup: Option<String>,
    /// The companion builds the user accepted this run, by phone, newest
    /// last: an accept holds for each of the phone's connections.
    accepted: BTreeMap<String, Vec<[u8; 32]>>,
}

impl RelayPanel {
    /// The window closes: the workers take their relays down.
    pub fn quit(&mut self) {
        for w in self.workers.values() {
            w.handle.send(Cmd::Quit);
        }
    }

    /// Whether `serial` is a network connection of a phone whose relay is up,
    /// but not the one it goes over: it is not covered by it.
    pub fn is_beside(&self, serial: &str) -> bool {
        self.workers.values().any(|w| w.beside.contains(serial))
    }

    pub fn snapshot(&self, phone: &str) -> Option<Snapshot> {
        self.workers.get(phone).map(|w| w.handle.snapshot())
    }

    fn by_relay_serial(&self, serial: &str) -> Option<(&String, Snapshot)> {
        self.workers.iter().find_map(|(p, w)| {
            let s = w.handle.snapshot();
            (s.relay_serial.as_deref() == Some(serial)).then_some((p, s))
        })
    }
}

/// The phone behind a relay's serial.
pub fn phone_of_relay(app: &App, serial: &str) -> Option<String> {
    app.relay.by_relay_serial(serial).map(|(p, _)| p.clone())
}

/// The phone a transport is believed to be: the relay's, else what the pins
/// and the connection say ([`wifi`]), else what the phone itself said.
pub fn phone_of(app: &App, serial: &str) -> Option<String> {
    phone_of_relay(app, serial)
        .or_else(|| {
            app.relay.workers.iter().find_map(|(p, w)| {
                (w.handle.snapshot().carrier.as_deref() == Some(serial)).then(|| p.clone())
            })
        })
        .or_else(|| wifi::hw_serial(app, serial))
}

/// The relay's serial of the phone, while the relay is up and listed.
pub fn sealed_key(app: &App, phone: &str) -> Option<DeviceKey> {
    let serial = app.relay.snapshot(phone)?.relay_serial?;
    (buddy_adb::gate::relay(&serial) == Some(Relay::Sealed))
        .then(|| {
            app.devices
                .iter()
                .find(|e| e.serial == serial && e.state.usable())
        })
        .flatten()
        .map(DeviceKey::of)
}

/// Whether `serial` is a relay's own (up or not).
pub fn is_relay_serial(app: &App, serial: &str) -> bool {
    matches!(
        buddy_adb::gate::relay(serial),
        Some(Relay::Sealed | Relay::Verifying | Relay::Closed)
    ) && app.relay.by_relay_serial(serial).is_some()
}

fn pinned(app: &App, phone: &str) -> bool {
    app.settings.companion_pins.contains_key(phone)
}

/// Whether the phone shown under `serial` has its encrypted connection up.
pub fn up_for(app: &App, serial: &str) -> bool {
    phone_of(app, serial)
        .and_then(|p| app.relay.snapshot(&p))
        .is_some_and(|s| s.stage == Stage::Up)
}

/// An accept given on one connection of a phone is given to its others (and
/// to the ones that appear later, in this run).
fn share_accepts(app: &mut App) {
    for s in app.sessions.values() {
        if let (Some(i), Some(d)) = (&s.identity, s.trust().accept) {
            let list = app.relay.accepted.entry(i.serialno.clone()).or_default();
            if !list.contains(&d) {
                list.push(d);
            }
        }
    }
    for s in app.sessions.values_mut() {
        let Some(d) = s
            .identity
            .as_ref()
            .and_then(|i| app.relay.accepted.get(&i.serialno))
            .and_then(|l| l.last().copied())
        else {
            continue;
        };
        if s.screen.accept.is_none() && s.messages.accept.is_none() {
            s.screen.accept = Some(d);
            s.messages.accept = Some(d);
            s.companion.hello = None;
            s.companion.stale = true;
        }
    }
}

/// What the companion is trusted as for this phone: what its pages say.
fn trust_of(app: &App, phone: &str) -> Trust {
    let mut t = Trust {
        allow_unpinned: setup::test_unpinned(),
        ..Trust::default()
    };
    for s in app.sessions.values() {
        if s.identity.as_ref().is_some_and(|i| i.serialno == phone) {
            let o = s.trust();
            t.allow_unpinned |= o.allow_unpinned;
            t.allow_debug |= o.allow_debug;
        }
    }
    t.accept = app
        .relay
        .accepted
        .get(phone)
        .and_then(|l| l.last().copied());
    t
}

/// The network connections that can carry a relay, by phone.
fn carriers(app: &App) -> BTreeMap<String, Vec<Carrier>> {
    let mut out: BTreeMap<String, Vec<Carrier>> = BTreeMap::new();
    for e in &app.devices {
        if !e.state.usable()
            || !crate::wifi::is_wireless(&e.serial)
            || wifi::usb_listed(app, &e.serial) == Some(true)
            || is_relay_serial(app, &e.serial)
        {
            continue;
        }
        let Some(phone) = wifi::hw_serial(app, &e.serial)
            .filter(|p| pinned(app, p))
            .or_else(|| wifi::pinned_phone(app, &e.serial))
        else {
            continue;
        };
        let adbd_port = buddy_adb::wifi::tcp_addr(&e.serial)
            .or_else(|| {
                app.wifi
                    .origin
                    .get(&e.serial)
                    .and_then(|o| o.reached.addr.as_deref())
                    .and_then(buddy_adb::wifi::parse_addr)
            })
            .map(|a| a.port());
        let carrier = Carrier {
            serial: e.serial.clone(),
            transport_id: e.transport_id,
            adbd_port,
            kind: super::netlink::kind_of(app, &e.serial),
            trust: trust_of(app, &phone),
            pin: app
                .settings
                .companion_pins
                .get(&phone)
                .cloned()
                .unwrap_or_default(),
        };
        out.entry(phone).or_default().push(carrier);
    }
    out
}

/// Everything but drawing: the workers started, told and read.
pub fn logic(app: &mut App) {
    share_accepts(app);
    let mut found = carriers(app);
    // (a phone that is not paired any more has no relay)
    let gone: Vec<String> = app
        .relay
        .workers
        .keys()
        .filter(|p| !pinned(app, p))
        .cloned()
        .collect();
    for p in gone {
        if let Some(w) = app.relay.workers.remove(&p) {
            let s = w.handle.snapshot();
            w.handle.send(Cmd::Quit);
            release(app, s.carrier.as_deref());
        }
        app.settings.relay_held.remove(&p);
        app.settings.relay_off.retain(|x| x != &p);
        app.settings.relay_ready.retain(|x| x != &p);
    }
    for phone in found.keys() {
        if !app.relay.workers.contains_key(phone) {
            let handle = relaysup::start(
                &app.jobs,
                Start {
                    adb: app.adb.clone(),
                    phone: phone.clone(),
                    wanted: !app.settings.relay_off.contains(phone),
                    ready: app.settings.relay_ready.contains(phone),
                    held: app.settings.relay_held.get(phone).cloned(),
                },
            );
            app.relay.workers.insert(
                phone.clone(),
                Worker {
                    handle,
                    sent: None,
                    watched: false,
                    ups_seen: 0,
                    follow: false,
                    beside: BTreeSet::new(),
                },
            );
        }
    }
    let watched = app.relay.setup.clone().and_then(|s| phone_of(app, &s));
    let mut released = Vec::new();
    let mut switch = Vec::new();
    let mut links = Vec::new();
    for (phone, w) in &mut app.relay.workers {
        // (the connection it uses is kept while it is there)
        let mut list = found.remove(phone).unwrap_or_default();
        let at = list
            .iter()
            .position(|c| w.sent.as_ref().is_some_and(|s| s.serial == c.serial))
            .unwrap_or(0);
        let carrier = (at < list.len()).then(|| list.swap_remove(at));
        let now = carrier.as_ref().map(|c| Sent {
            serial: c.serial.clone(),
            transport_id: c.transport_id,
            trust: c.trust,
            pin: c.pin.clone(),
        });
        if now != w.sent {
            if let Some(Sent { serial: old, .. }) = &w.sent
                && now.as_ref().is_none_or(|n| &n.serial != old)
            {
                released.push(old.clone());
            }
            w.sent = now;
            w.handle.send(Cmd::Carrier(carrier.map(Box::new)));
        }
        let here = watched.as_deref() == Some(phone);
        if here != w.watched {
            w.watched = here;
            w.handle.send(Cmd::Watched(here));
        }
        let s = w.handle.snapshot();
        let up = s.stage == Stage::Up;
        // (the phone's other network connections: asked again when the relay
        // comes up, and as they appear while it is)
        if up {
            for c in &list {
                if w.beside.insert(c.serial.clone()) {
                    switch.push((None, c.serial.clone()));
                }
            }
            if let Some(c) = &s.carrier {
                w.beside.remove(c);
            }
        } else {
            w.beside.clear();
        }
        if s.ups > 0 && !app.settings.relay_ready.contains(phone) {
            app.settings.relay_ready.push(phone.clone());
        }
        if s.ups > w.ups_seen {
            w.ups_seen = s.ups;
            w.follow = true;
            // (the answer once given for the clear connection is withdrawn:
            // when the relay ends it asks again)
            if let Some(c) = &s.carrier {
                switch.push((None, c.clone()));
            }
        }
        if !up
            && let Some(c) = &s.carrier
            && buddy_adb::gate::relay(c) == Some(Relay::Carrier)
        {
            released.push(c.clone());
        }
        if up && w.follow {
            switch.push((Some(phone.clone()), s.carrier.clone().unwrap_or_default()));
        }
        match s.held {
            Some(r) => {
                app.settings.relay_held.insert(phone.clone(), r.to_owned());
            }
            None => {
                app.settings.relay_held.remove(phone);
            }
        }
        if let (Some(r), Some(c)) = (&s.relay_serial, &s.carrier) {
            links.push((r.clone(), c.clone(), s.kbit_s));
        }
    }
    for (relay, carrier, kbit) in links {
        super::netlink::relay_link(app, &relay, &carrier, kbit);
    }
    for (phone, carrier) in switch {
        match phone {
            None => wifi::withdraw_ack(app, &carrier),
            Some(p) => follow(app, &p, &carrier),
        }
    }
    for c in released {
        release(app, Some(&c));
    }
}

/// The page that shows the network connection goes to the encrypted one
/// (from the clear to sealed; never the other way by itself).
fn follow(app: &mut App, phone: &str, carrier: &str) {
    let Some(key) = sealed_key(app, phone) else {
        return;
    };
    if let Some(w) = app.relay.workers.get_mut(phone) {
        w.follow = false;
    }
    let tab = app
        .selected
        .as_ref()
        .filter(|k| k.serial == carrier || app.relay.is_beside(&k.serial))
        .and_then(|k| app.sessions.get(k))
        .map(|s| s.tab);
    let Some(tab) = tab else { return };
    if let Some(s) = app.sessions.get_mut(&key) {
        s.tab = tab;
        app.selected = Some(key);
    }
}

/// The network connection stops being a carrier: its question is asked
/// again, then the gate gets the window's word back.
fn release(app: &mut App, carrier: Option<&str>) {
    let Some(c) = carrier else { return };
    if buddy_adb::gate::relay(c) == Some(Relay::Carrier) {
        wifi::withdraw_ack(app, c);
        buddy_adb::gate::set_relay(c, None);
    }
}

pub fn turn_on(app: &mut App, phone: &str) {
    app.settings.relay_off.retain(|x| x != phone);
    app.settings.relay_held.remove(phone);
    if let Some(w) = app.relay.workers.get_mut(phone) {
        w.follow = true;
        w.handle.send(Cmd::TurnOn);
    }
}

pub fn turn_off(app: &mut App, phone: &str) {
    if !app.settings.relay_off.contains(&phone.to_owned()) {
        app.settings.relay_off.push(phone.to_owned());
    }
    if let Some(w) = app.relay.workers.get(phone) {
        w.handle.send(Cmd::TurnOff);
    }
}

// --- words ------------------------------------------------------------------------------------

/// Where one phone's encrypted connection stands, in one of five words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Starting,
    On,
    Stopped,
    NotPossible,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Starting => "starting",
            State::On => "on, encrypted and verified",
            State::Stopped => "stopped on the phone",
            State::NotPossible => "not possible",
        }
    }
}

/// The state, and why and what to do next as a message of the one catalog
/// ([`Msg::Relay`]; the next step is never empty but where it is on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    pub state: State,
    pub msg: Msg,
}

impl Words {
    /// What happened.
    pub fn why(&self) -> String {
        self.msg.text()
    }

    /// What to do next (empty where the connection is on).
    pub fn next(&self) -> String {
        self.msg
            .steps()
            .into_iter()
            .filter_map(|s| match s {
                Step_::Say(t) => Some(t),
                Step_::Do(_) => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// One line for a row or a card.
    pub fn line(&self) -> String {
        format!("{TITLE}: {}. {}", self.state.word(), self.why())
    }
}

fn words_of(state: State, why: impl Into<String>, next: impl Into<String>) -> Words {
    Words {
        state,
        msg: Msg::Relay {
            what: why.into(),
            next: next.into(),
        },
    }
}

/// What to do after a phone restarted, or lost its network.
pub const NO_NETWORK_NEXT: &str = "Connect the phone over the network. After the phone restarted: on Android 11 and newer switch Wireless debugging on again; on older phones plug in the cable once and press Switch to Wi-Fi; over Bluetooth or the phone's hotspot plug it in and press Switch to port 5555 and connect.";

fn blocked(b: &Blocked) -> (&'static str, String) {
    let (why, next): (&str, &str) = match b {
        Blocked::NotInstalled => (
            "The companion app is not on the phone.",
            "Install it by cable, or on the phone itself (Companion tab).",
        ),
        Blocked::Untrusted => (
            "The companion app on the phone is not a build this program knows.",
            "Open the Companion tab: install the release, or accept this build for this phone there.",
        ),
        Blocked::NotPaired => (
            "The phone and this computer are not paired.",
            "Open the Companion tab, press Pair and compare the number on both screens.",
        ),
        Blocked::SwitchOff => (
            "The switch \"adb relay\" is off on the phone.",
            "On the phone open the axross app and turn on \"adb relay\", then press Start again (or keep Set up open: it looks by itself).",
        ),
        Blocked::NeedsUpdate => (
            "The companion app on the phone is too old for this: it needs 0.5.0 or newer.",
            "Update the companion app (Companion tab).",
        ),
        Blocked::NotificationsOff => (
            "The axross app's notifications are blocked on the phone.",
            "Allow its notifications on the phone: the notice with the Stop button is required.",
        ),
        Blocked::NotSecure => (
            "This phone is an engineering build whose adb does not ask who connects.",
            "Use a cable for this phone.",
        ),
        Blocked::NoAdbPort => (
            "The port of the phone's adb is not known from this connection.",
            "Connect the phone by its address and port (Connect over Wi-Fi), then press Start again.",
        ),
        Blocked::OtherPhone => (
            "What answered is another phone than the one you paired: nothing was sent to it.",
            "Check which phone is at this address; pair it, or connect the right one.",
        ),
        Blocked::ServerRefused(m) => {
            return (
                "The adb program on this computer did not connect.",
                format!(
                    "Restart the adb server (connection doctor), then press Start again. It said: {}",
                    buddy_adb::text::clean_line(m, 120)
                ),
            );
        }
    };
    (why, next.to_owned())
}

fn held(a: Auto) -> (&'static str, &'static str) {
    match a {
        Auto::Held(EndReason::StoppedByUser) => (
            "Stop was pressed on the phone.",
            "Press Start again when you want it back.",
        ),
        Auto::Held(EndReason::SwitchedOff) => (
            "The switch \"adb relay\" was turned off on the phone.",
            "Turn it on there, then press Start again.",
        ),
        Auto::Held(EndReason::Forgotten) => (
            "The phone forgot this computer.",
            "Pair again (Companion tab), turn on \"adb relay\", then press Start again.",
        ),
        Auto::Held(_) => ("The phone ended it.", "Press Start again to bring it up."),
        Auto::WordUnread => (
            "The phone's last message could not be read; it may have been a Stop.",
            "Press Start again if you did not press Stop, or when you want it back.",
        ),
        Auto::FgsExhausted => (
            "Android limits the phone's service for now.",
            "Open the axross app on the phone once, then press Start again.",
        ),
        Auto::Allowed => ("It is not running.", "Press Start again to bring it up."),
    }
}

/// Where the phone's connection stands. `paired`: this computer holds the
/// phone's key; `s`: its worker's word, where one runs.
pub fn words(paired: bool, s: Option<&Snapshot>) -> Words {
    if !paired {
        return words_of(
            State::NotPossible,
            "This computer and the phone are not paired.",
            "Open the Companion tab, press Pair and compare the number on both screens.",
        );
    }
    let Some(s) = s else {
        return words_of(
            State::NotPossible,
            "There is no network connection to this phone.",
            NO_NETWORK_NEXT,
        );
    };
    let mut w = match &s.stage {
        _ if !s.wanted => words_of(
            State::Off,
            "Turned off on this computer.",
            "Press Turn on to use it again.",
        ),
        Stage::Up => words_of(
            State::On,
            "Every page of this phone goes through the companion's channel.",
            "",
        ),
        Stage::Starting => words_of(
            State::Starting,
            "It is being brought up.",
            "Wait a moment: it comes up by itself.",
        ),
        Stage::Waiting { why, .. } => words_of(
            State::Starting,
            format!("Not up: {}.", why.trim_end_matches('.')),
            "It is tried again by itself. If it stays so, open the axross app on the phone and check the network.",
        ),
        Stage::Idle if !s.asked && s.carrier.is_some() => words_of(
            State::Off,
            "It is not set up for this phone.",
            "Press Set up the encrypted connection.",
        ),
        Stage::Idle => words_of(
            State::NotPossible,
            "There is no network connection to this phone.",
            NO_NETWORK_NEXT,
        ),
        Stage::Blocked(b) => {
            let (why, next) = blocked(b);
            words_of(State::NotPossible, why, next)
        }
        Stage::Held(a) => {
            let (why, next) = held(*a);
            let state = if matches!(a, Auto::FgsExhausted) {
                State::NotPossible
            } else {
                State::Stopped
            };
            words_of(state, why, next)
        }
    };
    if let Some(i) = &s.interference {
        let why = format!("{} {i}", w.why());
        let next = format!(
            "{} Another program on this computer keeps connecting to the relay's port: close it.",
            w.next()
        );
        w = words_of(w.state, why, next.trim().to_owned());
    }
    w
}

/// Added to the words while a Stop or a "Turn off" of this phone could not
/// be written to the settings: after a restart it would be forgotten.
pub const UNSAVED: &str =
    "This Stop or \"Turn off\" could not be saved: after a restart of buddy it would be forgotten.";
const UNSAVED_NEXT: &str = "Check that buddy's settings folder can be written (disk full, read-only, another owner); buddy tries to save again by itself.";

fn say_unsaved(app: &App, phone: &str, w: Words) -> Words {
    let kept = app.settings.relay_held.contains_key(phone)
        || app.settings.relay_off.iter().any(|p| p == phone);
    if !kept || !crate::settings::save_failed() {
        return w;
    }
    let why = format!("{} {UNSAVED}", w.why());
    let next = format!("{} {UNSAVED_NEXT}", w.next());
    words_of(w.state, why, next.trim().to_owned())
}

/// The words for the phone shown under `serial`.
pub fn words_for(app: &App, serial: &str) -> Words {
    let Some(p) = phone_of(app, serial) else {
        return words(false, None);
    };
    let s = app.relay.snapshot(&p);
    let mut w = words(pinned(app, &p), s.as_ref());
    // (the truth for the page it is said on: another connection of the same
    // phone does not go through it)
    if w.state == State::On
        && s.is_some_and(|s| {
            s.relay_serial.as_deref() != Some(serial) && s.carrier.as_deref() != Some(serial)
        })
    {
        w = words_of(
            w.state,
            "It runs over another connection of this phone; what this page sends does not go through it.",
            "For the encrypted one choose the phone's entry marked encrypted channel.",
        );
    }
    say_unsaved(app, &p, w)
}

// --- the guided setup -------------------------------------------------------------------------

/// The setup's steps, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Install,
    Pair,
    Network,
    Switch,
    Start,
    Done,
}

impl Step {
    pub const LIST: [Step; 5] = [
        Step::Install,
        Step::Pair,
        Step::Network,
        Step::Switch,
        Step::Start,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Step::Install => "The companion app on the phone",
            Step::Pair => "Pair this computer and the phone",
            Step::Network => "The phone on the network",
            Step::Switch => "\"adb relay\" turned on in the app",
            Step::Start => "Start",
            Step::Done => "Done",
        }
    }

    /// What the current step asks for.
    pub fn text(self) -> &'static str {
        match self {
            Step::Install => {
                "Install the companion app. The first install is the one thing the encrypted connection cannot protect: use the cable, or install it on the phone itself (F-Droid or the GitHub release)."
            }
            Step::Pair => {
                "Open the Companion tab and press Pair. The phone and this window show the same number: compare them, then confirm on both."
            }
            Step::Network => {
                "Android 11 or newer on Wi-Fi: switch Wireless debugging on and connect. Android 10 or older on Wi-Fi: plug in the cable once, press Switch to Wi-Fi, unplug. Bluetooth or the phone's hotspot: plug in the cable once, press Switch to port 5555 and connect, unplug. Know what port 5555 is: it is not encrypted and it stays open to every network the phone is on until the phone restarts or you press Back to USB; only what this program sends through the companion is protected."
            }
            Step::Switch => {
                "On the phone open the axross app and turn on \"adb relay\". Only you can turn it on, there."
            }
            Step::Start => "This program brings it up by itself.",
            Step::Done => "Everything is set up.",
        }
    }
}

/// The first step that is not done. `network`: a network connection to the
/// phone is there.
pub fn step_of(paired: bool, network: bool, stage: Option<&Stage>) -> Step {
    match stage {
        Some(Stage::Up) => Step::Done,
        Some(Stage::Blocked(Blocked::NotInstalled | Blocked::Untrusted | Blocked::NeedsUpdate)) => {
            Step::Install
        }
        Some(Stage::Blocked(Blocked::NotPaired)) => Step::Pair,
        _ if !paired => Step::Pair,
        _ if !network => Step::Network,
        Some(Stage::Blocked(Blocked::SwitchOff)) => Step::Switch,
        _ => Step::Start,
    }
}

/// What a button of the setup asks the window to do.
#[derive(Clone, Copy)]
enum Do {
    Companion,
    Network(WifiTab),
    ShowSwitch,
    TurnOn,
    TurnOff,
}

/// The setup's window.
pub fn setup_window(app: &mut App, ctx: &egui::Context) {
    let Some(serial) = app.relay.setup.clone() else {
        return;
    };
    let phone = phone_of(app, &serial);
    let paired = phone.as_deref().is_some_and(|p| pinned(app, p));
    let snap = phone.as_deref().and_then(|p| app.relay.snapshot(p));
    let network = snap.as_ref().is_some_and(|s| s.carrier.is_some());
    let mut w = words(paired, snap.as_ref());
    if let Some(p) = phone.as_deref() {
        w = say_unsaved(app, p, w);
    }
    let step = step_of(paired, network, snap.as_ref().map(|s| &s.stage));
    let mut open = true;
    let mut todo = None;
    egui::Window::new(TITLE)
        .open(&mut open)
        .collapsible(false)
        .default_width(520.0)
        // the steps open one after another: the height follows them (a
        // height remembered from a shorter step would hide the buttons)
        .default_height(640.0)
        .vscroll(true)
        .show(ctx, |ui| {
            let pal = kit::pal(ui);
            let colour = match w.state {
                State::On => pal.ok,
                State::NotPossible | State::Stopped => pal.warn,
                _ => pal.ink,
            };
            ui.label(
                RichText::new(format!("Now: {}", w.state.word()))
                    .strong()
                    .color(colour),
            );
            ui.add(egui::Label::new(w.why()).wrap());
            if !w.next().is_empty() {
                ui.add(egui::Label::new(RichText::new(w.next()).weak()).wrap());
            }
            ui.separator();
            for (n, s) in Step::LIST.into_iter().enumerate() {
                let mark = if s < step {
                    "done"
                } else if s == step {
                    "now"
                } else {
                    "later"
                };
                let line = RichText::new(format!("{}. {} ({mark})", n + 1, s.title()));
                ui.label(if s == step { line.strong() } else { line.weak() });
                if s != step {
                    continue;
                }
                ui.indent("relay-step", |ui| {
                    let text = match (s, snap.as_ref().map(|x| &x.stage)) {
                        (Step::Start, Some(Stage::Held(_) | Stage::Blocked(_))) => {
                            "Do what is said above, then press Start again."
                        }
                        (Step::Start, Some(Stage::Idle)) => "Press Turn on.",
                        _ => s.text(),
                    };
                    ui.add(egui::Label::new(text).wrap());
                    ui.horizontal_wrapped(|ui| match s {
                        Step::Install | Step::Pair => {
                            if ui.button("Open the Companion tab").clicked() {
                                todo = Some(Do::Companion);
                            }
                        }
                        Step::Network => {
                            if ui.button("Wireless debugging").clicked() {
                                todo = Some(Do::Network(WifiTab::Qr));
                            }
                            if ui.button("Switch by cable (port 5555)").clicked() {
                                todo = Some(Do::Network(WifiTab::Tcpip));
                            }
                            if ui.button("Bluetooth or hotspot").clicked() {
                                todo = Some(Do::Network(WifiTab::NoWifi));
                            }
                        }
                        Step::Switch => {
                            if ui.button("Show the switch on the phone").clicked() {
                                todo = Some(Do::ShowSwitch);
                            }
                        }
                        Step::Start | Step::Done => {}
                    });
                });
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if snap.as_ref().is_some_and(|s| s.wanted) {
                    let can_start = matches!(w.state, State::Stopped)
                        || matches!(
                            snap.as_ref().map(|s| &s.stage),
                            Some(Stage::Blocked(_) | Stage::Held(_) | Stage::Waiting { .. })
                        );
                    if can_start && ui.button("Start again").clicked() {
                        todo = Some(Do::TurnOn);
                    }
                    if ui
                        .button("Turn off")
                        .on_hover_text(
                            "The network connection stays; it asks before anything goes over it in the clear",
                        )
                        .clicked()
                    {
                        todo = Some(Do::TurnOff);
                    }
                } else if snap.is_some() && ui.button("Turn on").clicked() {
                    todo = Some(Do::TurnOn);
                }
            });
        });
    if !open {
        app.relay.setup = None;
    }
    let Some(todo) = todo else { return };
    match todo {
        Do::Companion => {
            // (from the page of a relay that is down: its own entry is gone,
            // the network connection's page is the one that exists)
            let there = |app: &App, k: &DeviceKey| app.sessions.get(k).is_some_and(|s| s.present);
            let key = app.selected.clone().filter(|k| there(app, k)).or_else(|| {
                let c = phone
                    .as_deref()
                    .and_then(|p| app.relay.snapshot(p))?
                    .carrier?;
                app.devices
                    .iter()
                    .find(|e| e.serial == c)
                    .map(DeviceKey::of)
                    .filter(|k| there(app, k))
            });
            if let Some(k) = key
                && let Some(s) = app.sessions.get_mut(&k)
            {
                s.tab = Tab::Companion;
                app.selected = Some(k);
            }
            app.relay.setup = None;
        }
        Do::Network(tab) => {
            wifi::open(app);
            app.wifi.tab = tab;
            app.relay.setup = None;
        }
        Do::ShowSwitch => show_switch(app, phone.as_deref()),
        Do::TurnOn => {
            if let Some(p) = &phone {
                turn_on(app, p);
            }
        }
        Do::TurnOff => {
            if let Some(p) = &phone {
                turn_off(app, p);
            }
        }
    }
}

/// The companion's screen opened at the switch, over any connection to the
/// phone that is open.
fn show_switch(app: &mut App, phone: Option<&str>) {
    let Some(phone) = phone else { return };
    let found = app.sessions.values().find_map(|s| {
        s.identity
            .as_ref()
            .is_some_and(|i| i.serialno == phone)
            .then(|| s.ready().cloned().map(|d| (s.key.clone(), d, s.trust())))
            .flatten()
    });
    if let Some((key, dev, trust)) = found {
        crate::companion_status::open_switch(&app.jobs, key, dev, trust, setup::RELAY_SWITCH);
    }
}

/// The card on the Companion tab and on the phone's pages: the state and
/// the way to the setup.
pub fn card(ui: &mut Ui, w: &Words) -> bool {
    let mut open = false;
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::Label::new(w.line()).wrap());
        open = ui.button("Set up the encrypted connection").clicked();
    });
    open
}

/// The page of the encrypted connection's own transport while it is not up:
/// what is missing; the network connection only by the user's own choice.
pub fn down_page(app: &mut App, ui: &mut Ui, serial: &str) {
    let w = words_for(app, serial);
    let phone = phone_of(app, serial);
    let carrier = phone
        .as_deref()
        .and_then(|p| app.relay.snapshot(p))
        .and_then(|s| s.carrier)
        .and_then(|c| {
            app.devices
                .iter()
                .find(|e| e.serial == c)
                .map(DeviceKey::of)
        });
    ui.group(|ui| {
        ui.label(RichText::new(crate::nextstep::Msg::RelayDown.text()).strong());
        ui.add(egui::Label::new(w.line()).wrap());
        ui.add(egui::Label::new(w.next()).wrap());
        ui.horizontal_wrapped(|ui| {
            if ui.button("Set up the encrypted connection").clicked() {
                app.relay.setup = Some(serial.to_owned());
            }
            if let Some(k) = &carrier
                && ui
                    .button("Use the network connection (it asks first)")
                    .clicked()
            {
                if let Some(s) = app.sessions.get_mut(k) {
                    s.tab = Tab::Companion;
                }
                app.selected = Some(k.clone());
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(stage: Stage, wanted: bool) -> Snapshot {
        Snapshot {
            stage,
            wanted,
            asked: true,
            held: None,
            relay_serial: None,
            carrier: None,
            ups: 0,
            kbit_s: None,
            interference: None,
        }
    }

    /// Every stage has words, and every state but "on" a next step.
    #[test]
    fn every_state_says_what_to_do_next() {
        let mut stages = vec![
            Stage::Idle,
            Stage::Starting,
            Stage::Up,
            Stage::Waiting {
                why: "x".into(),
                at: std::time::Instant::now(),
            },
        ];
        for b in [
            Blocked::NotInstalled,
            Blocked::Untrusted,
            Blocked::NotPaired,
            Blocked::SwitchOff,
            Blocked::NeedsUpdate,
            Blocked::NotificationsOff,
            Blocked::NotSecure,
            Blocked::NoAdbPort,
            Blocked::OtherPhone,
            Blocked::ServerRefused("no".into()),
        ] {
            stages.push(Stage::Blocked(b));
        }
        let mut holds = vec![Auto::Allowed, Auto::WordUnread, Auto::FgsExhausted];
        holds.extend(EndReason::ALL.map(Auto::Held));
        stages.extend(holds.into_iter().map(Stage::Held));
        for stage in stages {
            for wanted in [true, false] {
                let w = words(true, Some(&snap(stage.clone(), wanted)));
                assert!(!w.why().is_empty(), "{stage:?}");
                assert_eq!(w.next().is_empty(), w.state == State::On, "{stage:?}");
                assert_eq!(w.state == State::On, wanted && stage == Stage::Up);
            }
        }
        for w in [words(false, None), words(true, None)] {
            assert_eq!(w.state, State::NotPossible);
            assert!(!w.next().is_empty());
        }
    }

    #[test]
    fn the_setup_goes_one_step_at_a_time() {
        assert_eq!(step_of(false, false, None), Step::Pair);
        assert_eq!(step_of(true, false, None), Step::Network);
        assert_eq!(
            step_of(true, true, Some(&Stage::Blocked(Blocked::NotInstalled))),
            Step::Install
        );
        assert_eq!(
            step_of(true, true, Some(&Stage::Blocked(Blocked::SwitchOff))),
            Step::Switch
        );
        assert_eq!(step_of(true, true, Some(&Stage::Starting)), Step::Start);
        assert_eq!(step_of(true, true, Some(&Stage::Up)), Step::Done);
    }
}
