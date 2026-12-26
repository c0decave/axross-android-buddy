//! "Connect over Wi-Fi…": pairing by QR code or pairing code (Android 11+),
//! known phones with one-click reconnect, and the classic `adb tcpip` for
//! older phones - plus what the device list shows of it (Wi-Fi or USB,
//! the signal, the same phone on both) and the reconnect after a Wi-Fi
//! drop. The window only draws and starts work (crate::wifi's jobs).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use buddy_adb::wifi::{MdnsService, MdnsStatus, Secret, ServiceKind};
use buddy_adb::{Cancel, DeviceEntry, DeviceState};
use egui::{RichText, Ui};

use super::App;
use crate::jobs::DeviceKey;
use crate::wifi::{self, KnownPhone, QrPairing, Reached, WifiEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiTab {
    Qr,
    Code,
    Known,
    Tcpip,
    /// Through the phone's own network: Bluetooth tethering or its hotspot
    /// (ui::netlink).
    NoWifi,
}

impl WifiTab {
    pub const ALL: [WifiTab; 5] = [
        WifiTab::Qr,
        WifiTab::Code,
        WifiTab::Known,
        WifiTab::Tcpip,
        WifiTab::NoWifi,
    ];

    pub fn label(self) -> &'static str {
        match self {
            WifiTab::Qr => "QR code",
            WifiTab::Code => "Pairing code",
            WifiTab::Known => "Known phones",
            WifiTab::Tcpip => "Older phones (adb tcpip)",
            WifiTab::NoWifi => "No shared Wi-Fi?",
        }
    }
}

/// One known phone's reconnect state (this run only).
#[derive(Debug)]
struct Watch {
    /// It was connected over Wi-Fi in this run and not let go by the user:
    /// a drop is reconnected.
    wanted: bool,
    backoff: crate::backoff::Backoff,
    /// The next try (None while it is connected).
    next: Option<Instant>,
    inflight: bool,
    tries: u32,
    /// Let go by the user (Disconnect, Back to USB): not wanted again until
    /// connected by the user again.
    released: bool,
}

impl Watch {
    fn new() -> Watch {
        Watch {
            wanted: false,
            backoff: crate::backoff::Backoff::new(),
            next: None,
            inflight: false,
            tries: 0,
            released: false,
        }
    }
}

/// What a network transport is, as this run learnt it - of that
/// connection only: it goes when the transport leaves the list or comes
/// back as another one (an address is reused by whatever phone has it).
#[derive(Clone, Debug)]
pub struct Origin {
    pub reached: Reached,
    /// Switched by `adb tcpip` (the connection is not encrypted, and the
    /// phone does not prove itself to this computer, until it restarts).
    pub tcpip: bool,
    /// The transport id first seen in the server's list under this serial.
    transport_id: Option<u64>,
    /// Since when the serial was not in the list.
    absent: Option<Instant>,
}

/// An origin whose transport has been out of the list this long is
/// forgotten.
const ORIGIN_GRACE: Duration = Duration::from_secs(10);

pub struct WifiPanel {
    pub open: bool,
    pub tab: WifiTab,
    poll: Option<Cancel>,
    /// Whether the server's mDNS runs (as it said last).
    pub mdns: Option<Result<MdnsStatus, String>>,
    pub services: Vec<MdnsService>,
    pub services_error: Option<String>,
    /// The QR code shown (one pairing; dropped with the window).
    pub qr: Option<QrPairing>,
    qr_error: Option<String>,
    /// The QR code's pairing runs (its service name).
    qr_pairing: Option<String>,
    /// Typed: the phone's pairing `ip:port`, the code (never saved; wiped
    /// once sent), the connect `ip:port`.
    pub pair_addr: String,
    pub pair_code: String,
    pub connect_addr: String,
    /// The action running: (its number, what, since).
    pub busy: Option<(u64, String, Instant)>,
    seq: u64,
    /// The last outcome (text, is an error).
    pub status: Option<(String, bool)>,
    pub tcpip_port: u16,
    /// The USB phone `adb tcpip` is for.
    pub tcpip_phone: Option<DeviceKey>,
    /// Network transports this run reached, by serial.
    pub origin: HashMap<String, Origin>,
    watch: BTreeMap<String, Watch>,
    /// A Wi-Fi phone's signal (dBm) and when it was read.
    pub signal: HashMap<DeviceKey, (Option<i32>, Instant)>,
    signal_busy: HashSet<DeviceKey>,
    pub disconnecting: BTreeSet<String>,
    /// The pairing running (closing the window cancels it).
    pair_cancel: Option<Cancel>,
    /// What connects, the `adb tcpip` switch and the reconnects of this
    /// opening of the window run under: closing the window cancels it.
    jobs_cancel: Cancel,
    /// The reconnect tries in flight: they go on with the window closed
    /// (the phone's own switch decides), and end when the user lets a
    /// phone go.
    reconnect_cancel: Cancel,
}

impl Default for WifiPanel {
    fn default() -> Self {
        WifiPanel {
            open: false,
            tab: WifiTab::Qr,
            poll: None,
            mdns: None,
            services: Vec::new(),
            services_error: None,
            qr: None,
            qr_error: None,
            qr_pairing: None,
            pair_addr: String::new(),
            pair_code: String::new(),
            connect_addr: String::new(),
            busy: None,
            seq: 0,
            status: None,
            tcpip_port: buddy_adb::wifi::TCPIP_PORT,
            tcpip_phone: None,
            origin: HashMap::new(),
            watch: BTreeMap::new(),
            signal: HashMap::new(),
            signal_busy: HashSet::new(),
            disconnecting: BTreeSet::new(),
            pair_cancel: None,
            jobs_cancel: Cancel::new(),
            reconnect_cancel: Cancel::new(),
        }
    }
}

/// The pairing code field's id (its state is removed with the code).
fn code_id() -> egui::Id {
    egui::Id::unique("wifi-pair-code")
}

/// A typed secret's text overwritten before it goes.
fn wipe(s: &mut String) {
    let mut b = std::mem::take(s).into_bytes();
    b.iter_mut().for_each(|c| *c = 0);
    std::hint::black_box(&b);
}

impl WifiPanel {
    pub(crate) fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// What this opening of the window's connects run under.
    pub(crate) fn jobs_cancel(&self) -> &Cancel {
        &self.jobs_cancel
    }

    /// The reconnect watch of a known phone (for the tests: whether a drop
    /// is reconnected).
    pub fn wanted(&self, id: &str) -> bool {
        self.watch.get(id).is_some_and(|w| w.wanted)
    }

    /// Reconnect tries made since the phone was lost.
    pub fn tries(&self, id: &str) -> u32 {
        self.watch.get(id).map_or(0, |w| w.tries)
    }
}

/// Opens the window (and the mDNS follower).
pub fn open(app: &mut App) {
    if !app.wifi.open {
        app.wifi.jobs_cancel = Cancel::new();
    }
    app.wifi.open = true;
}

/// Closes it: the follower stops, the QR code and a typed code go.
pub fn close(app: &mut App, ctx: &egui::Context) {
    let p = &mut app.wifi;
    p.open = false;
    if let Some(c) = p.poll.take() {
        c.cancel();
    }
    p.qr = None;
    if let Some(c) = p.pair_cancel.take() {
        c.cancel();
    }
    // (what was started under the window ends with it, and what it was
    // waiting for is not waited for: the event of a cancelled job may not
    // come - review wifi F9; the server's lists go stale with the window)
    p.jobs_cancel.cancel();
    p.busy = None;
    p.qr_pairing = None;
    p.services.clear();
    p.mdns = None;
    wipe(&mut p.pair_code);
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(code_id()));
}

/// The phone's own serial behind a transport: from its GUID, what this run
/// read from it, or its opened session.
pub fn hw_serial(app: &App, serial: &str) -> Option<String> {
    if let Some(s) =
        buddy_adb::wifi::guid_of_serial(serial).and_then(buddy_adb::wifi::serial_in_guid)
    {
        return Some(s.to_owned());
    }
    // (what the opened session read from the phone itself comes before
    // what this run was told when it connected - review wifi F3)
    if let Some(s) = app
        .sessions
        .values()
        .find(|s| s.key.serial == serial)
        .and_then(|s| s.identity.as_ref())
        .map(|i| i.serialno.clone())
        .filter(|s| !s.is_empty() && !buddy_adb::devices::placeholder_serial(s))
    {
        return Some(s);
    }
    app.wifi
        .origin
        .get(serial)
        .and_then(|o| o.reached.hw_serial.clone())
}

/// Whether two network transports are one phone (its address changed):
/// the selection follows it, and its identity is checked once it is
/// opened (ui::App::follow_up).
pub fn same_wireless_phone(app: &App, old: &str, new: &str) -> bool {
    wifi::is_wireless(old)
        && wifi::is_wireless(new)
        && hw_serial(app, old).is_some_and(|a| Some(a) == hw_serial(app, new))
}

/// A phone's cache id noted in its Wi-Fi entry (the worker opened its
/// cache): Forget then forgets that cache.
pub fn note_cache_id(app: &mut App, key: &crate::jobs::DeviceKey, id: &str) {
    let Some(e) = app.sessions.get(key).map(|s| s.entry.clone()) else {
        return;
    };
    let Some(k) = known_of(app, &e).cloned() else {
        return;
    };
    if let Some(x) = app
        .settings
        .wifi_phones
        .iter_mut()
        .find(|x| x.guid == k.guid && x.serial == k.serial)
        && x.cache_id.as_deref() != Some(id)
    {
        x.cache_id = Some(id.to_owned());
    }
}

/// Which known phone a transport is.
fn known_of<'a>(app: &'a App, e: &DeviceEntry) -> Option<&'a KnownPhone> {
    if !wifi::is_wireless(&e.serial) {
        return None;
    }
    let guid = buddy_adb::wifi::guid_of_serial(&e.serial)
        .map(str::to_owned)
        .or_else(|| {
            app.wifi
                .origin
                .get(&e.serial)
                .and_then(|o| o.reached.guid.clone())
        });
    let hw = hw_serial(app, &e.serial);
    app.settings.wifi_phones.iter().find(|k| {
        (guid.is_some() && k.guid == guid)
            || (k.guid.is_none() && hw.as_deref() == Some(k.serial.as_str()))
            || (guid.is_none() && hw.as_deref() == Some(k.serial.as_str()))
    })
}

/// A phone reached: remembered (by GUID or serial), watched for drops.
pub(crate) fn remember(app: &mut App, r: &Reached, tcpip: bool) {
    app.wifi.origin.insert(
        r.serial.clone(),
        Origin {
            reached: r.clone(),
            tcpip,
            transport_id: None,
            absent: None,
        },
    );
    let Some(hw) = r.hw_serial.clone() else {
        return;
    };
    let k = KnownPhone {
        serial: hw,
        guid: r.guid.clone(),
        model: r.model.clone(),
        last_addr: r.addr.clone(),
        reconnect: true,
        tcpip,
        cache_id: None,
        proof: r.proof.clone(),
    };
    if !k.valid() {
        return;
    }
    let list = &mut app.settings.wifi_phones;
    let at = list.iter().position(|x| match (&x.guid, &k.guid) {
        (Some(a), Some(b)) => a == b,
        (None, None) => x.serial == k.serial,
        _ => false,
    });
    let id = k.id();
    match at {
        Some(i) => {
            let x = &mut list[i];
            if !k.model.is_empty() {
                x.model = k.model;
            }
            if k.last_addr.is_some() {
                x.last_addr = k.last_addr;
            }
            // (the first Android ID read is the one kept: a reconnect
            // that did not match never gets here)
            if x.proof.is_none() {
                x.proof = k.proof;
            }
            x.tcpip = k.tcpip;
        }
        None if list.len() < 64 => list.push(k),
        None => {}
    }
    let w = app.wifi.watch.entry(id).or_insert_with(Watch::new);
    w.wanted = true;
    w.released = false;
    w.next = None;
    w.tries = 0;
    w.backoff.up();
}

pub(crate) fn said(app: &mut App, text: impl Into<String>, error: bool) {
    app.wifi.status = Some((text.into(), error));
}

/// A worker's result.
pub fn event(app: &mut App, ev: WifiEvent) {
    match ev {
        WifiEvent::Mdns { status, services } => {
            if let Some(s) = status {
                app.wifi.mdns = Some(s);
            }
            match services {
                Ok(v) => {
                    app.wifi.services = v;
                    app.wifi.services_error = None;
                }
                Err(e) => {
                    // (a list that could not be read is not the last good
                    // one - review wifi F11)
                    app.wifi.services.clear();
                    app.wifi.services_error = Some(e);
                }
            }
        }
        WifiEvent::Paired { seq, result } => {
            let from_qr = app.wifi.qr_pairing.take().is_some();
            app.wifi.pair_cancel = None;
            if app.wifi.busy.as_ref().is_some_and(|b| b.0 == seq) {
                app.wifi.busy = None;
            }
            match result {
                Ok(p) => {
                    if from_qr {
                        // (one pairing: the code is used up)
                        app.wifi.qr = None;
                    }
                    match (&p.reached, &p.note) {
                        (Some(r), _) => {
                            let r = r.clone();
                            remember(app, &r, false);
                            app.conn_log
                                .push(Some(r.serial.clone()), "paired and connected over Wi-Fi");
                            said(
                                app,
                                format!("Paired with {} and connected over Wi-Fi.", name(&r)),
                                false,
                            );
                        }
                        (None, Some(n)) => said(app, n.clone(), false),
                        (None, None) => said(app, "Paired.", false),
                    }
                }
                Err(e) => {
                    if from_qr {
                        // (a new code for the next try: a password serves once)
                        new_qr(app);
                    }
                    said(app, format!("Not paired: {e}"), true);
                }
            }
        }
        WifiEvent::Connected { seq, result } => connected(app, seq, result, false),
        WifiEvent::Tcpip { seq, result } => connected(app, seq, result, true),
        WifiEvent::Disconnected { serial, result } => {
            app.wifi.disconnecting.remove(&serial);
            match result {
                Ok(()) => {
                    app.conn_log
                        .push(Some(serial.clone()), "disconnected (Wi-Fi), as asked");
                    said(app, "Disconnected.", false);
                }
                Err(e) => said(app, format!("Not disconnected: {e}"), true),
            }
        }
        WifiEvent::Usb { serial, result } => {
            app.wifi.disconnecting.remove(&serial);
            match result {
                Ok(_) => {
                    // (it listens on USB only now: nothing to reconnect)
                    if let Some(id) = app
                        .devices
                        .iter()
                        .find(|e| e.serial == serial)
                        .and_then(|e| known_of(app, e))
                        .map(KnownPhone::id)
                        && let Some(w) = app.wifi.watch.get_mut(&id)
                    {
                        w.wanted = false;
                        w.released = true;
                    }
                    app.wifi.origin.remove(&serial);
                    app.conn_log
                        .push(Some(serial), "back to USB only (adb usb)");
                    said(
                        app,
                        "Back to USB: the phone no longer listens on the network.",
                        false,
                    );
                }
                Err(e) => said(app, format!("Not switched back: {e}"), true),
            }
        }
        WifiEvent::Reconnect { id, result } => {
            let Some(w) = app.wifi.watch.get_mut(&id) else {
                return;
            };
            w.inflight = false;
            match result {
                Ok(r) => {
                    w.next = None;
                    w.tries = 0;
                    w.backoff.up();
                    let (wanted, released) = (w.wanted, w.released);
                    let tcpip = app
                        .settings
                        .wifi_phones
                        .iter()
                        .any(|k| k.id() == id && k.tcpip);
                    remember(app, &r, tcpip);
                    follow(app, &r.serial);
                    if !wanted || released {
                        // (let go meanwhile: not the user's wish to keep it)
                        if let Some(w) = app.wifi.watch.get_mut(&id) {
                            w.wanted = false;
                            w.released = released;
                        }
                    }
                    app.conn_log
                        .push(Some(r.serial.clone()), "reconnected over Wi-Fi");
                }
                Err(e) => {
                    let d = w.backoff.down();
                    w.next = Some(Instant::now() + d);
                    app.ctx.request_repaint_after(d);
                    log::debug!("wifi: reconnect in {} ms ({e})", d.as_millis());
                }
            }
        }
        WifiEvent::Signal { key, rssi } => {
            app.wifi.signal_busy.remove(&key);
            app.wifi.signal.insert(key, (rssi, Instant::now()));
        }
    }
}

fn connected(app: &mut App, seq: u64, result: Result<Reached, String>, tcpip: bool) {
    if app.wifi.busy.as_ref().is_some_and(|b| b.0 == seq) {
        app.wifi.busy = None;
    }
    match result {
        Ok(r) => {
            remember(app, &r, tcpip);
            follow(app, &r.serial);
            app.conn_log.push(
                Some(r.serial.clone()),
                if tcpip {
                    "switched to Wi-Fi (adb tcpip) and connected"
                } else {
                    "connected over Wi-Fi"
                },
            );
            let more = if r.unauthorized {
                " Allow USB debugging on the phone (only for this computer)."
            } else {
                ""
            };
            said(
                app,
                format!("Connected to {} over Wi-Fi.{more}", name(&r)),
                false,
            );
        }
        Err(e) => said(app, format!("Not connected: {e}"), true),
    }
}

/// The selected phone's transport went and the same phone is back over
/// Wi-Fi under another serial (a new address): the selection follows it,
/// as for a replug (chaos BUG-10) - its identity is checked once opened
/// (App::follow_up). (The device list does the same when it comes after.)
pub(crate) fn follow(app: &mut App, serial: &str) {
    let Some(sel) = app.selected.clone() else {
        return;
    };
    if app.sessions.get(&sel).is_none_or(|s| s.present) || app.following.is_some() {
        return;
    }
    if let Some(e) = app
        .devices
        .iter()
        .find(|e| e.serial == serial && e.state.usable())
        .cloned()
        && DeviceKey::of(&e) != sel
        && same_wireless_phone(app, &sel.serial, serial)
    {
        app.following = Some(sel);
        app.selected = Some(DeviceKey::of(&e));
    }
}

/// The phone's serial behind the other link of the same phone, if both are
/// listed (Wi-Fi and USB): the device list says "same phone".
pub fn twin_of(app: &App, serial: &str) -> Option<String> {
    let hw = hw_serial(app, serial)?;
    let wireless = wifi::is_wireless(serial);
    app.devices
        .iter()
        .find(|o| {
            o.serial != serial
                && wifi::is_wireless(&o.serial) != wireless
                && hw_serial(app, &o.serial).as_deref() == Some(hw.as_str())
        })
        .map(|o| o.serial.clone())
}

/// "Connect" with the typed `ip:port`.
pub fn connect_typed(app: &mut App) {
    match wifi::typed_addr(&app.wifi.connect_addr) {
        Ok(a) => {
            let seq = app.wifi.next_seq();
            app.wifi.busy = Some((seq, "Connecting…".into(), Instant::now()));
            app.wifi.status = None;
            wifi::connect(
                &app.jobs,
                app.adb.clone(),
                seq,
                a,
                wifi::Expect::default(),
                app.wifi.jobs_cancel.clone(),
            );
        }
        Err(e) => said(app, e, true),
    }
}

/// A known phone connected where it is now (found by its ID), else at its
/// last address - and checked to be it.
pub fn connect_known(app: &mut App, k: &KnownPhone) {
    let seen = k.guid.as_ref().and_then(|g| {
        app.wifi
            .services
            .iter()
            .find(|s| s.kind == ServiceKind::Connect && &s.name == g)
    });
    let Some(addr) = seen.map(|s| s.addr.to_string()).or(k.last_addr.clone()) else {
        return said(
            app,
            "Not connected: the phone was not found on the network",
            true,
        );
    };
    let seq = app.wifi.next_seq();
    app.wifi.busy = Some((seq, "Connecting…".into(), Instant::now()));
    app.wifi.status = None;
    wifi::connect(
        &app.jobs,
        app.adb.clone(),
        seq,
        addr,
        wifi::Expect {
            serial: Some(k.serial.clone()),
            guid: k.guid.clone(),
            proof: k.proof.clone(),
        },
        app.wifi.jobs_cancel.clone(),
    );
}

/// "Switch to Wi-Fi" for the chosen USB phone (adb tcpip).
pub fn switch_tcpip(app: &mut App) {
    let Some(k) = app.wifi.tcpip_phone.clone() else {
        return said(app, "Choose the phone on USB first", true);
    };
    let seq = app.wifi.next_seq();
    app.wifi.busy = Some((
        seq,
        "Switching to Wi-Fi (adb tcpip)…".into(),
        Instant::now(),
    ));
    app.wifi.status = None;
    wifi::tcpip(
        &app.jobs,
        app.adb.clone(),
        seq,
        k,
        app.wifi.tcpip_port,
        app.wifi.jobs_cancel.clone(),
    );
}

fn name(r: &Reached) -> String {
    if r.model.is_empty() {
        "the phone".into()
    } else {
        r.model.clone()
    }
}

fn new_qr(app: &mut App) {
    match wifi::new_qr() {
        Ok(q) => {
            app.wifi.qr = Some(q);
            app.wifi.qr_error = None;
        }
        Err(e) => {
            app.wifi.qr = None;
            app.wifi.qr_error = Some(e);
        }
    }
}

/// Each frame: the follower while the window is open, the QR code's
/// pairing once the phone announces it, reconnects, signals.
pub fn logic(app: &mut App) {
    let now = Instant::now();
    // the server's mDNS, while the window is open
    if app.wifi.open && app.wifi.poll.is_none() {
        let c = Cancel::new();
        wifi::start_mdns(&app.jobs, app.adb.clone(), c.clone());
        app.wifi.poll = Some(c);
    }
    if app.wifi.open
        && app.wifi.tab == WifiTab::Qr
        && app.wifi.qr.is_none()
        && app.wifi.qr_error.is_none()
    {
        new_qr(app);
    }
    // a code nobody scanned for a while is replaced: its password is not
    // left on screen for good (review wifi F11)
    if app.wifi.open
        && app.wifi.qr_pairing.is_none()
        && app
            .wifi
            .qr
            .as_ref()
            .is_some_and(|q| now.saturating_duration_since(q.made) >= wifi::QR_LIFETIME)
    {
        new_qr(app);
        said(
            app,
            "The QR code expired (after three minutes): this is a new one.",
            false,
        );
    }
    // the phone scanned the code: its pairing service has our name (and an
    // address a phone on a local network can have)
    if let Some(q) = &app.wifi.qr
        && app.wifi.qr_pairing.is_none()
        && let Some(s) = app.wifi.services.iter().find(|s| {
            s.kind == ServiceKind::Pairing && s.name == q.name && wifi::plausible_peer(s.addr.ip())
        })
    {
        let (addr, code, name) = (s.addr.to_string(), q.password.clone(), q.name.clone());
        let seq = app.wifi.next_seq();
        app.wifi.qr_pairing = Some(name);
        app.wifi.busy = Some((
            seq,
            "Pairing with the phone that scanned the code…".into(),
            now,
        ));
        let c = Cancel::new();
        app.wifi.pair_cancel = Some(c.clone());
        wifi::pair(&app.jobs, app.adb.clone(), seq, code, addr, c);
    }
    expire_origins(app, now);
    // (a PIN is not sent over a connection that is not encrypted without
    // the user's word: the unlock dialog asks)
    for s in app.sessions.values_mut() {
        s.unlock.plaintext = app.wifi.origin.get(&s.key.serial).is_some_and(|o| o.tcpip);
    }
    watch_tick(app, now);
    signal_tick(app, now);
}

/// What was learnt of a connection goes with it: an origin whose serial
/// was out of the device list for [`ORIGIN_GRACE`], or is listed under
/// another transport id now, is dropped - so the next phone to have that
/// address is not taken for this one (its identity, its cache id).
fn expire_origins(app: &mut App, now: Instant) {
    let mut gone = Vec::new();
    for (serial, o) in app.wifi.origin.iter_mut() {
        match app.devices.iter().find(|e| &e.serial == serial) {
            Some(e) => {
                o.absent = None;
                match (o.transport_id, e.transport_id) {
                    (None, t) => o.transport_id = t,
                    (Some(a), Some(b)) if a != b => gone.push(serial.clone()),
                    _ => {}
                }
            }
            None => {
                let since = *o.absent.get_or_insert(now);
                if now.saturating_duration_since(since) >= ORIGIN_GRACE {
                    gone.push(serial.clone());
                }
            }
        }
    }
    for s in gone {
        app.wifi.origin.remove(&s);
    }
}

/// Known phones that were connected over Wi-Fi in this run: a drop is
/// reconnected, with the reconnect pauses of the live view (0.5 s growing
/// to 15 s), while the window is open.
fn watch_tick(app: &mut App, now: Instant) {
    // (while the program's window is open and the phone's "Reconnect when
    // it drops" is on - the user's choice per phone; a retry cap below, and
    // a remembered address only where this computer is on its network:
    // wifi::reconnect_now - review wifi F6)
    let mut present: HashSet<String> = HashSet::new();
    for e in &app.devices {
        if e.state != DeviceState::Offline
            && let Some(k) = known_of(app, e)
        {
            present.insert(k.id());
        }
    }
    let known: Vec<KnownPhone> = app.settings.wifi_phones.clone();
    let mut start = Vec::new();
    let mut gave_up: Vec<KnownPhone> = Vec::new();
    for k in &known {
        let id = k.id();
        let w = app.wifi.watch.entry(id.clone()).or_insert_with(Watch::new);
        if present.contains(&id) {
            if k.reconnect && !w.released {
                w.wanted = true;
            }
            if w.next.is_some() && !w.inflight {
                w.next = None;
                w.tries = 0;
                w.backoff.up();
            }
            continue;
        }
        if !(k.reconnect && w.wanted) || w.inflight {
            continue;
        }
        match w.next {
            None => {
                let d = w.backoff.down();
                w.next = Some(now + d);
                app.ctx.request_repaint_after(d);
                start.push((None, k.clone()));
            }
            Some(t) if now >= t && w.tries >= wifi::MAX_RECONNECT_TRIES => {
                // (enough: the user decides from here)
                w.wanted = false;
                w.next = None;
                gave_up.push(k.clone());
            }
            Some(t) if now >= t => {
                w.inflight = true;
                w.tries += 1;
                start.push((Some(()), k.clone()));
            }
            Some(t) => app.ctx.request_repaint_after(t - now),
        }
    }
    for k in gave_up {
        app.conn_log.push(
            None,
            format!(
                "{}: not reconnected after {} tries - not trying any more (Known phones → Connect)",
                if k.model.is_empty() {
                    "a phone"
                } else {
                    &k.model
                },
                wifi::MAX_RECONNECT_TRIES
            ),
        );
    }
    for (go, k) in start {
        match go {
            None => app.conn_log.push(
                None,
                format!(
                    "{}: the Wi-Fi connection was lost - reconnecting",
                    if k.model.is_empty() {
                        "a phone"
                    } else {
                        &k.model
                    }
                ),
            ),
            Some(()) => wifi::reconnect(
                &app.jobs,
                app.adb.clone(),
                k,
                app.wifi.reconnect_cancel.clone(),
            ),
        }
    }
}

/// The signal of opened Wi-Fi phones, every [`wifi::SIGNAL_EVERY`].
fn signal_tick(app: &mut App, now: Instant) {
    let mut start = Vec::new();
    for s in app.sessions.values() {
        if !wifi::is_wireless(&s.key.serial) || app.wifi.signal_busy.contains(&s.key) {
            continue;
        }
        let Some(d) = s.ready() else { continue };
        let due = app
            .wifi
            .signal
            .get(&s.key)
            .is_none_or(|(_, t)| now.duration_since(*t) >= wifi::SIGNAL_EVERY);
        if due {
            start.push((s.key.clone(), d.clone()));
        }
    }
    for (k, d) in start {
        app.wifi.signal_busy.insert(k.clone());
        wifi::signal(&app.jobs, k, d);
    }
    if app.sessions.keys().any(|k| wifi::is_wireless(&k.serial)) {
        app.ctx.request_repaint_after(Duration::from_secs(5));
    }
}

/// A row's extras in the device list: Wi-Fi or USB, the signal, the same
/// phone on both, and its buttons. The action clicked, if any.
pub enum RowAction {
    Disconnect(String),
    BackToUsb(DeviceKey),
}

pub fn row(app: &App, ui: &mut Ui, e: &DeviceEntry) -> Option<RowAction> {
    let pal = crate::theme::palette(ui.ctx());
    let wireless = wifi::is_wireless(&e.serial);
    let usb = !wireless && !e.serial.starts_with("emulator-");
    let mut act = None;
    if !wireless && !usb {
        return None;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_space(12.0);
        if wireless {
            let key = DeviceKey::of(e);
            let sig = app.wifi.signal.get(&key).and_then(|(r, _)| *r);
            let t = match sig {
                Some(r) => format!(
                    "Wi-Fi  {}, {r} dBm",
                    ["no signal", "weak", "fair", "good", "excellent"]
                        [buddy_device::wifi::bars(r) as usize]
                ),
                None => "Wi-Fi".into(),
            };
            ui.label(RichText::new(t).small().color(pal.cool))
                .on_hover_text("Connected over the network (wireless debugging)");
            let tcpip = app.wifi.origin.get(&e.serial).is_some_and(|o| o.tcpip);
            if tcpip {
                ui.label(RichText::new("adb tcpip").small().color(pal.warn)).on_hover_text(
                    "Not encrypted: the phone accepts ADB connections from the network on this port until it restarts.",
                );
            }
            let busy = app.wifi.disconnecting.contains(&e.serial);
            if ui
                .add_enabled(!busy, egui::Button::new(RichText::new("Disconnect").small()))
                .on_hover_text("Ends this Wi-Fi connection (host:disconnect); it is not reconnected")
                .clicked()
            {
                act = Some(RowAction::Disconnect(e.serial.clone()));
            }
            if tcpip
                && e.state.usable()
                && ui
                    .add_enabled(!busy, egui::Button::new(RichText::new("Back to USB").small()))
                    .on_hover_text("The phone stops listening on the network (adb usb)")
                    .clicked()
            {
                act = Some(RowAction::BackToUsb(key));
            }
        } else {
            ui.label(RichText::new("USB").small().weak());
        }
        // the same phone over another link too (USB and Wi-Fi, or two
        // network transports - review wifi F8)
        if let Some(hw) = hw_serial(app, &e.serial) {
            let twin = app.devices.iter().find(|o| {
                o.serial != e.serial
                    && (wifi::is_wireless(&o.serial) || wireless)
                    && hw_serial(app, &o.serial).as_deref() == Some(hw.as_str())
            });
            if let Some(o) = twin {
                let other_wireless = wifi::is_wireless(&o.serial);
                ui.label(
                    RichText::new(match (wireless, other_wireless) {
                        (true, false) => "same phone as on USB",
                        (false, _) => "same phone as on Wi-Fi",
                        (true, true) => "same phone, two network connections",
                    })
                    .small()
                    .weak(),
                )
                .on_hover_text(format!(
                    "One phone, two connections: this one and {}. Each works on its own; the list shows both.",
                    o.serial
                ));
            }
        }
    });
    act
}

/// Applies a row's action.
pub fn row_action(app: &mut App, a: RowAction) {
    // (a reconnect in flight must not bring back what the user lets go)
    app.wifi.reconnect_cancel.cancel();
    app.wifi.reconnect_cancel = Cancel::new();
    match a {
        RowAction::Disconnect(serial) => {
            let entry = app.devices.iter().find(|e| e.serial == serial).cloned();
            if let Some(id) = entry
                .as_ref()
                .and_then(|e| known_of(app, e))
                .map(KnownPhone::id)
                && let Some(w) = app.wifi.watch.get_mut(&id)
            {
                // (the user's own disconnect is not a drop)
                w.wanted = false;
                w.released = true;
                w.next = None;
            }
            app.wifi.disconnecting.insert(serial.clone());
            wifi::disconnect(&app.jobs, app.adb.clone(), serial);
        }
        RowAction::BackToUsb(key) => {
            // (it stops listening on the network: nothing to reconnect)
            if let Some(id) = app
                .devices
                .iter()
                .find(|e| e.serial == key.serial)
                .and_then(|e| known_of(app, e))
                .map(KnownPhone::id)
                && let Some(w) = app.wifi.watch.get_mut(&id)
            {
                w.wanted = false;
                w.released = true;
                w.next = None;
            }
            app.wifi.disconnecting.insert(key.serial.clone());
            wifi::back_to_usb(&app.jobs, app.adb.clone(), key);
        }
    }
}

/// The window.
pub fn window(app: &mut App, ctx: &egui::Context) {
    if !app.wifi.open {
        return;
    }
    let mut open = true;
    // (beside the device list, never over it: a phone's row - its
    // Disconnect - stays in reach)
    let area = ctx.content_rect();
    egui::Window::new("Connect over Wi-Fi")
        .open(&mut open)
        .pivot(egui::Align2::CENTER_TOP)
        .default_pos(area.center_top() + egui::vec2(140.0, 48.0))
        .default_size([520.0, 520.0])
        .collapsible(false)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                for t in WifiTab::ALL {
                    let r = ui.selectable_label(app.wifi.tab == t, t.label());
                    if r.clicked() {
                        app.wifi.tab = t;
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("wifi-tab")
                .max_height(420.0)
                .show(ui, |ui| match app.wifi.tab {
                    WifiTab::Qr => qr_tab(app, ui),
                    WifiTab::Code => code_tab(app, ui),
                    WifiTab::Known => known_tab(app, ui),
                    WifiTab::Tcpip => tcpip_tab(app, ui),
                    WifiTab::NoWifi => super::netlink::section(app, ui),
                });
            ui.separator();
            if let Some((_, what, since)) = &app.wifi.busy {
                let cancellable = app.wifi.pair_cancel.is_some();
                let mut cancel = false;
                ui.horizontal(|ui| {
                    super::delayed_spinner(ui, Some(*since));
                    ui.label(what.as_str());
                    if cancellable && ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
                if cancel && let Some(c) = &app.wifi.pair_cancel {
                    c.cancel();
                }
            }
            if let Some((t, err)) = &app.wifi.status {
                if *err {
                    super::error_label(ui, t);
                } else {
                    ui.label(t.as_str());
                }
            }
        });
    if !open {
        close(app, ctx);
    }
}

fn steps(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text));
    ui.add_space(4.0);
}

fn mdns_note(app: &App, ui: &mut Ui) -> bool {
    match &app.wifi.mdns {
        Some(Ok(MdnsStatus::Available(_))) => true,
        Some(Ok(MdnsStatus::Unavailable(why))) => {
            super::error_label(
                ui,
                &format!(
                    "The ADB server's network discovery (mDNS) is off ({why}): the phone can't be found by itself. Use \"Pairing code\" and type the address instead. (Update platform-tools - `adb mdns check` tells - and see that ADB_MDNS is not 0.)"
                ),
            );
            false
        }
        Some(Err(e)) => {
            super::error_label(ui, &format!("The ADB server's mDNS did not answer: {e}"));
            false
        }
        None => {
            ui.label(RichText::new("Asking the ADB server's mDNS…").weak());
            false
        }
    }
}

fn qr_tab(app: &mut App, ui: &mut Ui) {
    steps(
        ui,
        "Android 11 and newer. On the phone: Settings → System → Developer options → Wireless debugging (switch it on) → Pair device with QR code, then scan this code. The phone and this computer must be on the same network.",
    );
    let found = mdns_note(app, ui);
    if let Some(e) = &app.wifi.qr_error {
        super::error_label(ui, e);
    }
    if let Some(q) = &app.wifi.qr {
        draw_qr(ui, q);
        if found && app.wifi.qr_pairing.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Waiting for the phone to scan the code…");
            });
        }
    }
    let busy = app.wifi.qr_pairing.is_some();
    if ui
        .add_enabled(!busy, egui::Button::new("New QR code"))
        .on_hover_text("A new code and password (each serves for one pairing)")
        .clicked()
    {
        new_qr(app);
    }
    ui.label(
        RichText::new(
            "The code holds a one-time password made on this computer. Pairing makes the phone trust this computer's ADB key (Wireless debugging → Paired devices lists it; remove it there to undo).",
        )
        .small()
        .weak(),
    );
}

/// The code, dark on light whatever the theme (the qr_ink and qr_paper
/// tokens) (scanners need it), with
/// the four-module quiet zone around.
fn draw_qr(ui: &mut Ui, q: &QrPairing) {
    let quiet = 4;
    let n = q.size + 2 * quiet;
    let module = (240.0 / n as f32).floor().max(3.0);
    let side = module * n as f32;
    let (rect, r) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    r.on_hover_text("Scan with the phone: Wireless debugging → Pair device with QR code");
    let pal = crate::theme::palette(ui.ctx());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, pal.qr_paper);
    for y in 0..q.size {
        for x in 0..q.size {
            if q.modules[y * q.size + x] {
                let min =
                    rect.min + egui::vec2((x + quiet) as f32 * module, (y + quiet) as f32 * module);
                p.rect_filled(
                    egui::Rect::from_min_size(min, egui::vec2(module, module)),
                    0.0,
                    pal.qr_ink,
                );
            }
        }
    }
}

fn code_tab(app: &mut App, ui: &mut Ui) {
    steps(
        ui,
        "Android 11 and newer. On the phone: Settings → System → Developer options → Wireless debugging (switch it on) → Pair device with pairing code. Type the IP address & port and the six-digit code it shows.",
    );
    let pairing: Vec<MdnsService> = app
        .wifi
        .services
        .iter()
        .filter(|s| s.kind == ServiceKind::Pairing)
        .cloned()
        .collect();
    if !pairing.is_empty() {
        ui.label("Waiting to be paired on this network:");
        for s in pairing {
            if ui
                .button(format!("{}  ({})", s.addr, s.name))
                .on_hover_text("Use this address")
                .clicked()
            {
                app.wifi.pair_addr = s.addr.to_string();
            }
        }
    }
    let busy = app.wifi.busy.is_some();
    egui::Grid::new("wifi-code").num_columns(2).show(ui, |ui| {
        let l = ui.label("IP address & port");
        ui.add(
            egui::TextEdit::singleline(&mut app.wifi.pair_addr)
                .hint_text("192.168.1.20:41234")
                .desired_width(200.0),
        )
        .labelled_by(l.id);
        ui.end_row();
        let l = ui.label("Pairing code");
        ui.add(
            egui::TextEdit::singleline(&mut app.wifi.pair_code)
                .id(code_id())
                .char_limit(9)
                .hint_text("123456")
                .desired_width(120.0),
        )
        .labelled_by(l.id);
        ui.end_row();
    });
    if ui.add_enabled(!busy, egui::Button::new("Pair")).clicked() {
        start_code_pairing(app, ui.ctx());
    }
    ui.add_space(8.0);
    ui.separator();
    ui.label("Paired already? Connect with the IP address & port on the Wireless debugging screen itself (not the pairing dialog's):");
    ui.horizontal(|ui| {
        let l = ui.label("Connect to");
        ui.add(
            egui::TextEdit::singleline(&mut app.wifi.connect_addr)
                .hint_text("192.168.1.20:37123")
                .desired_width(200.0),
        )
        .labelled_by(l.id);
        if ui
            .add_enabled(!busy, egui::Button::new("Connect"))
            .clicked()
        {
            connect_typed(app);
        }
    });
}

/// The typed code taken (and wiped from the field and its state) and sent.
pub fn start_code_pairing(app: &mut App, ctx: &egui::Context) {
    let addr = match wifi::typed_addr(&app.wifi.pair_addr) {
        Ok(a) => a,
        Err(e) => return said(app, e, true),
    };
    let code = Secret::pairing_code(&app.wifi.pair_code);
    wipe(&mut app.wifi.pair_code);
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(code_id()));
    let code = match code {
        Ok(c) => c,
        Err(e) => return said(app, format!("Not paired: {e}"), true),
    };
    let seq = app.wifi.next_seq();
    app.wifi.busy = Some((
        seq,
        "Pairing… (confirm nothing on the phone: the code is the proof)".into(),
        Instant::now(),
    ));
    app.wifi.status = None;
    let c = Cancel::new();
    app.wifi.pair_cancel = Some(c.clone());
    wifi::pair(&app.jobs, app.adb.clone(), seq, code, addr, c);
}

fn known_tab(app: &mut App, ui: &mut Ui) {
    steps(
        ui,
        "Phones this computer was connected to over Wi-Fi. They are remembered by their own ID (never by a code or password); a phone that drops is reconnected while buddy is open (twenty tries, then it is left to you), wherever its address is now - an address remembered from another network is never tried by itself.",
    );
    mdns_note(app, ui);
    let known = app.settings.wifi_phones.clone();
    if known.is_empty() {
        ui.label(
            RichText::new("No phone yet: pair one with the QR code or the pairing code.").weak(),
        );
    }
    let busy = app.wifi.busy.is_some();
    let mut forget = None;
    let mut connect = None;
    let mut disconnect = None;
    let mut toggles = Vec::new();
    for (i, k) in known.iter().enumerate() {
        let entry = app
            .devices
            .iter()
            .find(|e| known_of(app, e).is_some_and(|x| x.id() == k.id()))
            .cloned();
        let seen = k.guid.as_ref().and_then(|g| {
            app.wifi
                .services
                .iter()
                .find(|s| s.kind == ServiceKind::Connect && &s.name == g)
        });
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(if k.model.is_empty() { "Phone" } else { &k.model });
                ui.label(RichText::new(super::devices::short_serial(&k.serial, 8)).weak())
                    .on_hover_text(format!(
                        "Serial: {}{}",
                        k.serial,
                        k.guid.as_deref().map(|g| format!("\nID: {g}")).unwrap_or_default()
                    ));
                if k.tcpip {
                    ui.label(RichText::new("adb tcpip").small());
                }
            });
            let status = match (&entry, seen) {
                (Some(e), _) if e.state.usable() => "connected over Wi-Fi".to_owned(),
                (Some(e), _) => format!("listed: {}", e.state.label()),
                (None, Some(s)) => format!("on the network at {}", s.addr),
                (None, None) if app.wifi.watch.get(&k.id()).is_some_and(|w| w.wanted) => {
                    "lost - reconnecting".to_owned()
                }
                (None, None) => "not seen on the network".to_owned(),
            };
            ui.label(RichText::new(status).small());
            ui.horizontal_wrapped(|ui| {
                match &entry {
                    Some(e) => {
                        if ui.button("Disconnect").clicked() {
                            disconnect = Some(e.serial.clone());
                        }
                    }
                    None => {
                        let target = seen.map(|s| s.addr.to_string()).or(k.last_addr.clone());
                        if ui
                            .add_enabled(!busy && target.is_some(), egui::Button::new("Connect"))
                            .on_hover_text("Connects where the phone is now (found by its ID), else at its last address")
                            .clicked()
                        {
                            connect = target.map(|t| (t, k.clone()));
                        }
                    }
                }
                let mut r = k.reconnect;
                if ui.checkbox(&mut r, "Reconnect when it drops").changed() {
                    toggles.push((i, r));
                }
                if ui
                    .button("Forget")
                    .on_hover_text("Removes it from this list and deletes its local cache and key, where buddy has opened one for it (the phone still trusts this computer until it is removed under Paired devices on the phone)")
                    .clicked()
                {
                    forget = Some(i);
                }
            });
        });
    }
    for (i, r) in toggles {
        if let Some(k) = app.settings.wifi_phones.get_mut(i) {
            k.reconnect = r;
        }
    }
    if let Some(s) = disconnect {
        row_action(app, RowAction::Disconnect(s));
    }
    if let Some((_, k)) = connect {
        connect_known(app, &k);
    }
    if let Some(i) = forget
        && i < app.settings.wifi_phones.len()
    {
        let k = app.settings.wifi_phones.remove(i);
        app.wifi.watch.remove(&k.id());
        // (a phone forgotten: its local cache and its key too, by its cache
        // id - never by a serial, which twins may share: docs/CACHE.md)
        if let Some(id) = k.cache_id.clone() {
            crate::cache::forget(&app.jobs, &app.cache, id);
            app.cache_panel.list = None;
        }
    }
    // paired phones on the network this list does not have (paired from
    // another program, or before this list)
    let others: Vec<MdnsService> = app
        .wifi
        .services
        .iter()
        .filter(|s| {
            s.kind == ServiceKind::Connect
                && !app
                    .settings
                    .wifi_phones
                    .iter()
                    .any(|k| k.guid.as_deref() == Some(s.name.as_str()))
                && !app.devices.iter().any(|e| e.serial == s.serial())
        })
        .cloned()
        .collect();
    if !others.is_empty() {
        ui.add_space(6.0);
        ui.label("Also on this network (Wireless debugging on):");
        for s in others {
            ui.horizontal(|ui| {
                ui.label(format!("{}  ·  {}", s.name, s.addr));
                if ui
                    .add_enabled(!busy, egui::Button::new("Connect"))
                    .on_hover_text("Works once the phone is paired with this computer")
                    .clicked()
                {
                    let seq = app.wifi.next_seq();
                    app.wifi.busy = Some((seq, "Connecting…".into(), Instant::now()));
                    app.wifi.status = None;
                    let hint = buddy_adb::wifi::serial_in_guid(&s.name).map(str::to_owned);
                    wifi::connect(
                        &app.jobs,
                        app.adb.clone(),
                        seq,
                        s.addr.to_string(),
                        wifi::Expect {
                            serial: hint,
                            guid: Some(s.name.clone()),
                            proof: None,
                        },
                        app.wifi.jobs_cancel.clone(),
                    );
                }
            });
        }
    }
}

fn tcpip_tab(app: &mut App, ui: &mut Ui) {
    steps(
        ui,
        "For Android 10 and older (or by choice): the phone is connected by USB now and on the same Wi-Fi as this computer. It is switched to listen on the network, then connected over Wi-Fi; the cable can go after.",
    );
    let pal = crate::theme::palette(ui.ctx());
    ui.label(
        RichText::new(
            "Careful: adb tcpip is not encrypted, and the phone does not prove itself to this computer. Everything sent over it - files, typed text, an unlock PIN - can be read by a device on the network, and such a device can pretend to be the phone or take the connection over. The phone also accepts ADB connections on this port from the whole network until it restarts (it asks \"Allow USB debugging?\" for a computer it does not know - allow only your own). Use it only on a network you trust - not on a hotspot or a Wi-Fi shared with strangers - and switch back to USB when done. Wireless debugging (QR code or pairing code) is encrypted: prefer it where the phone has it.",
        )
        .color(pal.bad),
    );
    ui.add_space(4.0);
    let usb: Vec<DeviceEntry> = app
        .devices
        .iter()
        .filter(|e| e.state.usable() && !wifi::is_wireless(&e.serial))
        .cloned()
        .collect();
    if usb.is_empty() {
        ui.label(RichText::new("No phone on USB: connect one with the cable first.").weak());
    } else {
        if app
            .wifi
            .tcpip_phone
            .as_ref()
            .is_none_or(|k| !usb.iter().any(|e| &DeviceKey::of(e) == k))
        {
            app.wifi.tcpip_phone = app
                .selected
                .clone()
                .filter(|k| usb.iter().any(|e| &DeviceKey::of(e) == k))
                .or_else(|| usb.first().map(DeviceKey::of));
        }
        let title = |e: &DeviceEntry| {
            if e.model.is_empty() {
                e.serial.clone()
            } else {
                format!("{}  ·  {}", e.model.replace('_', " "), e.serial)
            }
        };
        let current = usb
            .iter()
            .find(|e| Some(DeviceKey::of(e)) == app.wifi.tcpip_phone)
            .map(title)
            .unwrap_or_default();
        egui::ComboBox::from_label("Phone on USB")
            .selected_text(current)
            .show_ui(ui, |ui| {
                for e in &usb {
                    ui.selectable_value(
                        &mut app.wifi.tcpip_phone,
                        Some(DeviceKey::of(e)),
                        title(e),
                    );
                }
            });
        let busy = app.wifi.busy.is_some();
        let port = app.wifi.tcpip_port;
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(format!("Switch to Wi-Fi (port {port})")),
            )
            .clicked()
        {
            switch_tcpip(app);
        }
    }
    // phones in tcpip mode now: back to USB
    let tcp: Vec<DeviceEntry> = app
        .devices
        .iter()
        .filter(|e| app.wifi.origin.get(&e.serial).is_some_and(|o| o.tcpip) && e.state.usable())
        .cloned()
        .collect();
    if !tcp.is_empty() {
        ui.add_space(8.0);
        ui.label("Listening on the network now (until they restart):");
        let mut back = None;
        for e in &tcp {
            ui.horizontal(|ui| {
                ui.label(format!("{}  ·  {}", e.model.replace('_', " "), e.serial));
                if ui
                    .add_enabled(
                        !app.wifi.disconnecting.contains(&e.serial),
                        egui::Button::new("Back to USB"),
                    )
                    .clicked()
                {
                    back = Some(DeviceKey::of(e));
                }
            });
        }
        if let Some(k) = back {
            row_action(app, RowAction::BackToUsb(k));
        }
    }
}
