//! The supervisor of the encrypted connection (docs/PHONE-NETWORK.md, "The
//! sealed relay"): one long-running worker a paired phone. The window says
//! what it sees ([`Cmd`]) and reads where things stand ([`Snapshot`]); it
//! never waits. The rules are [`buddy_companion::relay::supervisor::Model`]'s
//! and the steps are that module's; this is the loop around them.
//!
//! The worker alone says what the adb layer is told about the relay's serial
//! (sealed only while the model is up). The network transport underneath is
//! shut as the "carrier" here too, and given back only by the window, which
//! first withdraws the answer the user once gave for it: a relay that ends
//! never leads back to the clear connection by itself.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::gate::Relay;
use buddy_adb::wifi::ServiceKind;
use buddy_adb::{Adb, Cancel, Ctl, Transport};
use buddy_companion::Token;
use buddy_companion::relay::codec;
use buddy_companion::relay::host::HostEvent;
use buddy_companion::relay::listener::Listener;
use buddy_companion::relay::supervisor::{
    self, Blocked, Fail, Failed, Link, Model, Plan, Stage, Up,
};
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_device::Device;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use crate::jobs::Jobs;
use crate::netlink::{self, LinkKind, LinkNote};

/// The loop's step.
const STEP: Duration = Duration::from_millis(100);
/// How often the relay's transport is looked for in the server's list.
const LOOK: Duration = Duration::from_secs(3);
/// While something is to be changed on the phone and the setup is on screen:
/// looked at again this often.
pub const RECHECK_WATCHED: Duration = Duration::from_secs(3);

/// The network connection a relay goes over.
#[derive(Clone, Debug)]
pub struct Carrier {
    pub serial: String,
    pub transport_id: Option<u64>,
    /// adbd's port on the phone, where the address says it.
    pub adbd_port: Option<u16>,
    pub kind: LinkKind,
    pub trust: Trust,
    /// The pinned key this computer holds for the phone.
    pub pin: String,
}

impl Carrier {
    fn same(&self, o: &Carrier) -> bool {
        self.serial == o.serial && self.transport_id == o.transport_id
    }
}

#[derive(Debug)]
pub enum Cmd {
    /// The network connection to this phone now, if there is one.
    Carrier(Option<Box<Carrier>>),
    /// The user turned the encrypted connection on (or asked for it again):
    /// every hold ends.
    TurnOn,
    TurnOff,
    /// Whether the setup is on screen.
    Watched(bool),
    Quit,
}

/// Where one phone's encrypted connection stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub stage: Stage,
    pub wanted: bool,
    /// It may be started unasked: set up before, or asked for in this run.
    pub asked: bool,
    /// The phone's word that holds it.
    pub held: Option<&'static str>,
    /// The relay's serial, once a listener exists.
    pub relay_serial: Option<String>,
    /// The network connection it goes over (or last went over).
    pub carrier: Option<String>,
    /// How often it has come up.
    pub ups: u64,
    /// The link's quality, where the worker measured it.
    pub kbit_s: Option<u32>,
    /// Another program on this computer that keeps connecting.
    pub interference: Option<String>,
}

impl Snapshot {
    fn new() -> Snapshot {
        Snapshot {
            stage: Stage::Idle,
            wanted: true,
            asked: false,
            held: None,
            relay_serial: None,
            carrier: None,
            ups: 0,
            kbit_s: None,
            interference: None,
        }
    }
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    /// The running try's cancel.
    trying: Mutex<Cancel>,
}

/// The window's end of one phone's worker.
pub struct Handle {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
}

impl Handle {
    pub fn snapshot(&self) -> Snapshot {
        self.shared
            .snapshot
            .lock() // gui-ok: a short lock, a copy taken, nothing held across a call
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn send(&self, cmd: Cmd) {
        if matches!(cmd, Cmd::TurnOff | Cmd::Quit | Cmd::Carrier(None)) {
            // (a try under way is given up: the word is not kept waiting)
            self.shared
                .trying
                .lock() // gui-ok: a short lock, a cancel flag set
                .unwrap_or_else(|e| e.into_inner())
                .cancel();
        }
        let _ = self.tx.send(cmd);
    }
}

/// What the worker starts with.
pub struct Start {
    pub adb: Adb,
    /// The phone's serial number (the pinned key's phone).
    pub phone: String,
    pub wanted: bool,
    /// The relay has been up for this phone before.
    pub ready: bool,
    /// The phone's "not now" from an earlier run.
    pub held: Option<String>,
}

pub fn start(jobs: &Jobs, start: Start) -> Handle {
    let (tx, rx) = unbounded();
    let mut snapshot = Snapshot::new();
    snapshot.wanted = start.wanted;
    snapshot.asked = start.ready;
    snapshot.held = start
        .held
        .as_deref()
        .and_then(|w| Model::held(w)?.held_word());
    let shared = Arc::new(Shared {
        snapshot: Mutex::new(snapshot),
        trying: Mutex::new(Cancel::new()),
    });
    let s = shared.clone();
    jobs.spawn("relay", move |jobs| Worker::new(start, s, rx).run(jobs));
    Handle { tx, shared }
}

struct Worker {
    adb: Adb,
    phone: String,
    shared: Arc<Shared>,
    rx: Receiver<Cmd>,
    model: Model,
    carrier: Option<Carrier>,
    listener: Option<Listener>,
    up: Option<Up>,
    ups: u64,
    watched: bool,
    looked: Instant,
    missing: u32,
    checked: Instant,
    kbit_s: Option<u32>,
    interference: Option<String>,
    quit: bool,
}

/// However the worker ends (a panic included), its relay's serial is shut.
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(l) = &self.listener {
            buddy_adb::gate::set_relay(&l.addr().to_string(), Some(Relay::Closed));
        }
    }
}

impl Worker {
    fn new(start: Start, shared: Arc<Shared>, rx: Receiver<Cmd>) -> Worker {
        let mut model = start
            .held
            .as_deref()
            .and_then(Model::held)
            .unwrap_or_default();
        model.set_asked(start.ready);
        if !start.wanted {
            model.turn_off();
        }
        Worker {
            adb: start.adb,
            phone: start.phone,
            shared,
            rx,
            model,
            carrier: None,
            listener: None,
            up: None,
            ups: 0,
            watched: false,
            looked: Instant::now(),
            missing: 0,
            checked: Instant::now(),
            kbit_s: None,
            interference: None,
            quit: false,
        }
    }

    fn run(mut self, jobs: &Jobs) {
        loop {
            let cmd = self.rx.recv_timeout(STEP); // gui-ok: worker thread
            match cmd {
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(cmd) => self.command(cmd),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if jobs.scheduler().shutting_down() {
                break;
            }
            self.step(jobs);
            if self.quit {
                break;
            }
        }
        self.down();
        self.model.turn_off();
        self.publish(jobs);
    }

    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Carrier(c) => {
                let same = match (&self.carrier, &c) {
                    (Some(a), Some(b)) => a.same(b),
                    (None, None) => true,
                    _ => false,
                };
                let there = c.is_some();
                let changed = match (&self.carrier, &c) {
                    (Some(a), Some(b)) => a.trust != b.trust || a.pin != b.pin,
                    _ => false,
                };
                self.carrier = c.map(|c| *c);
                if !same {
                    self.down();
                    self.model.carrier(there);
                    self.kbit_s = None;
                } else if changed {
                    // (the user accepted the build, or paired again: what
                    // stood in the way may be gone)
                    self.model.check_again();
                }
            }
            Cmd::TurnOn => {
                self.model.user_acted();
                if let Some(up) = &self.up {
                    up.host.user_acted();
                }
            }
            Cmd::TurnOff => self.model.turn_off(),
            // (the setup on screen is the user asking for it; it lifts no hold)
            Cmd::Watched(w) => {
                self.watched = w;
                if w {
                    self.model.set_asked(true);
                    self.model.check_again();
                }
            }
            Cmd::Quit => {}
        }
    }

    fn step(&mut self, jobs: &Jobs) {
        let now = Instant::now();
        if self.up.is_some() {
            self.watch(now);
        }
        if let Stage::Blocked(b) = self.model.stage() {
            // (these change when the user does something on the phone: looked
            // at again while the setup is on screen only - on a timer behind
            // the user's back nothing is started on the phone)
            if self.watched
                && !matches!(b, Blocked::OtherPhone | Blocked::NotSecure)
                && now.duration_since(self.checked) >= RECHECK_WATCHED
            {
                self.model.check_again();
            }
        }
        if self.up.is_none() && self.model.due(now) {
            self.publish(jobs);
            match self.attempt() {
                Ok(up) => {
                    self.up = Some(up);
                    // (commands that came while it was tried decide first)
                    self.take_commands(false);
                    if self.up.is_some() && self.model.up(Instant::now()) {
                        self.ups += 1;
                        self.missing = 0;
                        self.looked = Instant::now();
                        log::info!("relay: up, through the companion");
                    } else {
                        self.down();
                    }
                }
                Err(f) => {
                    log::info!("relay: not up: {}", f.fail);
                    let heard = f.heard_from_the_phone();
                    self.model.failed_after(&f, Instant::now());
                    // (a "Start again" pressed before the phone's word was
                    // known does not lift it)
                    self.take_commands(heard);
                }
            }
            self.checked = Instant::now();
        }
        // (a model that left `Up` by a command)
        if self.up.is_some() && *self.model.stage() != Stage::Up {
            self.down();
        }
        self.publish(jobs);
    }

    /// The commands that waited while a try ran. `held`: the try ended with
    /// the phone's word, which a "turn on" sent before it must not undo.
    fn take_commands(&mut self, held: bool) {
        while let Ok(cmd) = self.rx.try_recv() {
            match cmd {
                Cmd::Quit => {
                    self.quit = true;
                    self.model.turn_off();
                }
                Cmd::TurnOn if held => {}
                cmd => self.command(cmd),
            }
        }
    }

    /// The relay that is up: has it ended, does the adb server still have it?
    fn watch(&mut self, now: Instant) {
        let Some(up) = &self.up else { return };
        let mut over = !up.host.is_running();
        for ev in up.host.events().try_iter() {
            match ev {
                HostEvent::Ended(_) | HostEvent::IdsExhausted => {}
                HostEvent::PhoneRefuses => log::warn!("relay: the phone refuses connections"),
                HostEvent::Opened {
                    first: codec::First::Cnxn,
                    ..
                } => log::warn!("relay: the phone's adbd asks for no authentication"),
                _ => {}
            }
        }
        if let Some(l) = &self.listener {
            self.interference = l.gate.interference();
        }
        if !over && now.duration_since(self.looked) >= LOOK {
            self.looked = now;
            let serial = &up.transport.serial;
            match self.adb.devices(&Ctl::timeout(Duration::from_secs(5))) {
                Ok(l) if l.iter().any(|e| &e.serial == serial && e.state.usable()) => {
                    self.missing = 0
                }
                // (an adb server started again, or one that dropped it)
                Ok(_) => self.missing += 1,
                Err(e) => log::debug!("relay: the adb server's list: {e}"),
            }
            over = self.missing >= 3;
        }
        if over {
            self.down();
        }
    }

    /// Takes the relay down, if one is, and tells the model how it ended.
    fn down(&mut self) {
        let Some(up) = self.up.take() else { return };
        let serial = up.transport.serial.clone();
        let end = supervisor::teardown(&self.adb, &serial, up.host);
        log::info!("relay: down: {}", supervisor::end_words(&end));
        self.model.ended(&end, Instant::now());
        self.checked = Instant::now();
    }

    fn cancel(&self) -> Cancel {
        let c = Cancel::new();
        *self.shared.trying.lock().unwrap_or_else(|e| e.into_inner()) = c.clone(); // gui-ok: worker thread
        c
    }

    fn attempt(&mut self) -> Result<Up, Failed> {
        let cancel = self.cancel();
        let Some(c) = self.carrier.clone() else {
            return Err(Fail::Cancelled.into());
        };
        let passing = |e: &dyn std::fmt::Display| {
            if cancel.is_cancelled() {
                Fail::Cancelled
            } else {
                Fail::Passing(e.to_string())
            }
        };
        let setup_fail = |e: SetupError| match e {
            SetupError::NotInstalled => Fail::Blocked(Blocked::NotInstalled),
            SetupError::NotTrusted { .. } => Fail::Blocked(Blocked::Untrusted),
            SetupError::Companion(buddy_companion::Error::NotAuthenticated(_)) => {
                Fail::Blocked(Blocked::NotPaired)
            }
            e => passing(&e),
        };
        let factor = buddy_adb::ctl::link_factor(&c.serial);
        let stretch = |s: u64| Duration::from_secs(s * u64::from(factor.max(1)));
        let t = Transport {
            serial: c.serial.clone(),
            transport_id: c.transport_id,
        };
        let ctl = Ctl::timeout(stretch(10)).with_cancel(&cancel);
        let dev = Device::open(&self.adb, &t, &ctl).map_err(|e| passing(&e))?;
        let inst = setup::find_with(&dev, c.trust, &cancel).map_err(setup_fail)?;
        let token = Token::generate();
        setup::start(&dev, &inst, &token).map_err(setup_fail)?;
        let session = setup::connect(&dev, &inst, &token, env!("CARGO_PKG_VERSION"), stretch(10))
            .map_err(setup_fail)?;
        if session.authenticated().is_none() {
            return Err(Fail::Blocked(Blocked::NotPaired).into());
        }
        supervisor::precheck(&session.hello).map_err(Fail::Blocked)?;
        let port = c
            .adbd_port
            .or_else(|| self.port_by_mdns(&c.serial, &cancel))
            .ok_or(Fail::Blocked(Blocked::NoAdbPort))?;
        // (the sizes follow the link: measured here, once a connection)
        if self.kbit_s.is_none() {
            match netlink::measure_now(&dev, &cancel) {
                Ok(q) => self.kbit_s = q.kbit_s,
                Err(e) => log::debug!("relay: the link was not measured: {e}"),
            }
        }
        let note = LinkNote {
            kind: c.kind,
            quality: self.kbit_s.map(|k| netlink::Quality::sample(0, Some(k))),
        };
        let link = Link {
            kbit_s: self.kbit_s,
            factor: factor.max(netlink::time_factor_of(Some(&note))),
        };
        if self.listener.is_none() {
            let l = Listener::bind(supervisor::peer_policy(&self.adb)).map_err(|e| passing(&e))?; // gui-ok: worker thread
            let serial = l.addr().to_string();
            buddy_adb::gate::set_relay(&serial, Some(Relay::Closed));
            buddy_adb::ctl::set_link_factor(&serial, link.factor);
            // (before anyone can see the serial listed)
            self.set_serial(serial);
            self.listener = Some(l);
        }
        let Some(listener) = &self.listener else {
            return Err(passing(&"no listener").into());
        };
        supervisor::bring_up(
            &Plan {
                adb: &self.adb,
                phone: &self.phone,
                adbd_port: port,
                link,
                cancel: &cancel,
            },
            session,
            listener,
        )
    }

    fn set_serial(&self, serial: String) {
        let mut s = self
            .shared
            .snapshot
            .lock() // gui-ok: worker thread
            .unwrap_or_else(|e| e.into_inner());
        s.relay_serial = Some(serial);
    }

    /// The port of a transport the adb server named by itself (Wireless
    /// debugging announced by mDNS).
    fn port_by_mdns(&self, serial: &str, cancel: &Cancel) -> Option<u16> {
        let guid = buddy_adb::wifi::guid_of_serial(serial)?;
        self.adb
            .mdns_services(&Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel))
            .ok()?
            .into_iter()
            .find(|s| s.kind == ServiceKind::Connect && s.name == guid)
            .map(|s| s.addr.port())
    }

    fn publish(&mut self, jobs: &Jobs) {
        let relay_serial = self.listener.as_ref().map(|l| l.addr().to_string());
        let now = Snapshot {
            stage: self.model.stage().clone(),
            wanted: self.model.wanted(),
            asked: self.model.asked(),
            held: self.model.held_word(),
            relay_serial: relay_serial.clone(),
            carrier: self.carrier.as_ref().map(|c| c.serial.clone()),
            ups: self.ups,
            kbit_s: self.kbit_s,
            interference: self.interference.clone(),
        };
        let mut s = self
            .shared
            .snapshot
            .lock() // gui-ok: worker thread
            .unwrap_or_else(|e| e.into_inner());
        if *s == now {
            return;
        }
        // (the gate first, then what the window reads)
        if let Some(r) = &relay_serial {
            buddy_adb::gate::set_relay(r, Some(self.model.gate()));
        }
        if let (Some(state), Some(c)) = (self.model.carrier_gate(), &self.carrier) {
            buddy_adb::gate::set_relay(&c.serial, Some(state));
        }
        *s = now;
        drop(s);
        jobs.repaint();
    }
}
