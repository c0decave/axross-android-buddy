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
use crate::nextstep::{self, Act, Msg};
use crate::wifi::{self, KnownPhone, QrPairing, Reached, WifiEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiTab {
    Qr,
    Code,
    Known,
    Tcpip,
    /// Why TLS works or does not, and the next step ([`super::doctor`]).
    Doctor,
    /// Through the phone's own network: Bluetooth tethering or its hotspot
    /// (ui::netlink).
    NoWifi,
}

impl WifiTab {
    pub const ALL: [WifiTab; 6] = [
        WifiTab::Qr,
        WifiTab::Code,
        WifiTab::Known,
        WifiTab::Doctor,
        WifiTab::Tcpip,
        WifiTab::NoWifi,
    ];

    pub fn label(self) -> &'static str {
        match self {
            WifiTab::Qr => "QR code",
            WifiTab::Code => "Pairing code",
            WifiTab::Known => "Known phones",
            WifiTab::Doctor => "Connection doctor",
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
    /// Something else answered at the remembered address: no more tries
    /// by themselves until the user connects (review net-1 N13).
    impostor: bool,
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
            impostor: false,
        }
    }
}

/// Why a connected phone may be taken for who it says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// Its adb was switched to TCP over the user's own cable.
    Cable,
    /// Paired with a code the user entered or scanned.
    Pairing,
    /// A known phone was asked for, with what is remembered of it: the
    /// answer is the phone only if [`Reached::checked`].
    Known,
    /// Whatever answered at a typed or announced address.
    Typed,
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
    /// This transport is the phone it claims to be, as far as a check
    /// goes: it passed the serial and the Android ID remembered for a known
    /// phone, or the user brought it here by a cable or a pairing code. A
    /// typed address, a first contact and a legacy entry without a proof
    /// are not (review net-1 N1, N2, N12): such a transport is never taken
    /// for a known phone, and never changes one.
    pub verified: bool,
    /// No remembered phone has this one's serial or ID: a first contact,
    /// remembered as a new phone - there is nothing it could be mistaken
    /// for. Still not "verified" (nothing proves who it is), and shown so.
    pub new_phone: bool,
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
    /// The failure or wait behind `status`, with its next steps.
    pub msg: Option<Msg>,
    /// The known phone the last connect was for (None: a typed address):
    /// what "Try again" and the doctor's button are about.
    pub last_known: Option<KnownPhone>,
    /// A step pressed on a banner of the phone's page (run at the next
    /// frame's logic): the step and the transport it is about.
    pub pending_act: Option<(Act, String)>,
    /// Phones restarted over the network by this program, with when: the
    /// loss of the transport is then the restart, and is said so.
    pub rebooting: HashMap<String, Instant>,
    /// Addresses the user said belong to a phone of Android 10 or older
    /// (its version could not be read): their word, used for the connect
    /// only (review net-3 N4).
    pub claimed_old: HashSet<String>,
    pub tcpip_port: u16,
    /// The USB phone `adb tcpip` is for.
    pub tcpip_phone: Option<DeviceKey>,
    /// Network transports this run reached, by serial.
    pub origin: HashMap<String, Origin>,
    /// How each connect in flight was started (by its number): what it
    /// may be taken for when it comes back.
    bases: HashMap<u64, Basis>,
    /// Transports whose user said, this session, that their plaintext
    /// connection is fine for what a tab shows (review net-1 N3).
    pub plain_ack: HashSet<String>,
    /// Phones whose connection question a button outside the card answered
    /// (a strip on a page that is open for its companion part, the
    /// Companion tab's install): taken by [`logic`] at the next frame.
    pub ack_requests: Vec<String>,
    /// USB serials of the phones whose user opted in to adb tcpip (not
    /// encrypted), this session ([`crate::tlsplan`]).
    pub plain_optin: HashSet<String>,
    /// Findings "no Wireless debugging listener": per phone (its own
    /// serial) and per link, with the time of the check - a finding stands
    /// [`crate::tlsplan::ABSENCE_TTL`] and is read again after that (review
    /// net-3 N3). What the reading showed goes with it.
    pub tls_absent: HashMap<(String, crate::netlink::detect::LinkKind), (Instant, String)>,
    /// The Android API level of each USB phone (by serial): being read,
    /// read, failed (review net-3 N4), or the user's word.
    pub sdk_of: HashMap<String, SdkRead>,
    /// The connection doctor ([`super::doctor`]).
    pub doctor: super::doctor::State,
    /// The transport id each acknowledgement was given for.
    ack_id: HashMap<String, Option<u64>>,
    /// A phone claims a known phone's identity and the known entry has no
    /// proof yet: the user is asked (review net-1 N2).
    /// The last claimant of a known phone that did not match (said once).
    pub mismatch: Option<String>,
    /// Server-made (named) transports whose identity check was started, by
    /// serial, with the transport id it was started for (net-3 N5).
    named_checked: HashMap<String, Option<u64>>,
    /// The transports a companion policy is set for (net-1 N4).
    policed: HashSet<String>,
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
            msg: None,
            last_known: None,
            pending_act: None,
            rebooting: HashMap::new(),
            claimed_old: HashSet::new(),
            tcpip_port: buddy_adb::wifi::TCPIP_PORT,
            tcpip_phone: None,
            origin: HashMap::new(),
            bases: HashMap::new(),
            plain_ack: HashSet::new(),
            ack_requests: Vec::new(),
            plain_optin: HashSet::new(),
            tls_absent: HashMap::new(),
            sdk_of: HashMap::new(),
            doctor: Default::default(),
            ack_id: HashMap::new(),
            mismatch: None,
            named_checked: HashMap::new(),
            policed: HashSet::new(),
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

/// What is known of a USB phone's Android version (review net-3 N4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SdkRead {
    /// The read is running.
    Reading,
    Known(u32),
    /// The read failed twice: not "as new as it can be", not "old" - unknown.
    Failed,
    /// The user said it (Android 10 or older): used for the opt-in, marked.
    Claimed(u32),
}

impl SdkRead {
    pub fn sdk(self) -> Option<u32> {
        match self {
            SdkRead::Known(s) | SdkRead::Claimed(s) => Some(s),
            _ => None,
        }
    }
}

impl WifiPanel {
    /// Whether a fresh finding says TLS is absent for this phone on this
    /// link.
    pub fn tls_absent_for(&self, phone: &str, link: crate::netlink::detect::LinkKind) -> bool {
        self.tls_absent
            .get(&(phone.to_owned(), link))
            .is_some_and(|(at, _)| at.elapsed() < crate::tlsplan::ABSENCE_TTL)
    }

    /// The links on which TLS is shown absent for this phone, fresh.
    pub fn absent_links(&self, phone: &str) -> Vec<crate::netlink::detect::LinkKind> {
        self.tls_absent
            .iter()
            .filter(|((p, _), (at, _))| p == phone && at.elapsed() < crate::tlsplan::ABSENCE_TTL)
            .map(|((_, l), _)| *l)
            .collect()
    }

    /// What a connect to this phone may do in plaintext (the caller's half
    /// of [`crate::tlsplan::guard`]).
    pub fn grant_for(&self, phone: &str, opted_in: bool) -> crate::tlsplan::Grant {
        crate::tlsplan::Grant {
            opted_in,
            absent_links: self.absent_links(phone),
        }
    }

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

    /// The tests: the phone is wanted back when it drops (as after a
    /// connect in this run).
    pub fn watch_want(&mut self, id: &str) {
        let w = self.watch.entry(id.to_owned()).or_insert_with(Watch::new);
        w.wanted = true;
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

fn phone_label(model: &str, serial: &str) -> String {
    if model.is_empty() {
        serial.to_owned()
    } else {
        model.replace('_', " ")
    }
}

/// The phone's own serial behind a transport: from its GUID, what this run
/// read from it, or its opened session.
pub fn hw_serial(app: &App, serial: &str) -> Option<String> {
    if let Some(p) = super::relay::phone_of_relay(app, serial) {
        return Some(p);
    }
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

/// Whether a transport is the phone it claims to be (review net-1 N1,
/// N9, N12; net-3 N5): a cable or an emulator always; a network transport
/// only when this run checked it ([`Origin::verified`]: the serial and the
/// Android ID of a known phone, or the user's own cable/pairing) - or its
/// companion proved the pinned key ([`gate`]). The server-made name
/// `adb-<serial>-<x>._adb-tls-connect` is public in mDNS and is only a
/// hint: it starts the check ([`verify_named`]), it is not the check.
pub fn trusted(app: &App, serial: &str) -> bool {
    if !wifi::is_wireless(serial) {
        return true;
    }
    // (the relay's serial: the pinned key proved the phone while it is up)
    if super::relay::is_relay_serial(app, serial) {
        return buddy_adb::gate::relay(serial) == Some(buddy_adb::gate::Relay::Sealed);
    }
    app.wifi
        .origin
        .get(serial)
        .is_some_and(|o| o.verified || o.new_phone)
}

/// A phone this program restarted over the network that has left the list:
/// the restart is why - say so, with the way back (review net-3 N8). The
/// Wi-Fi window opens on Known phones, where Connect is.
fn rebooting_tick(app: &mut App, now: Instant) {
    if app.wifi.rebooting.is_empty() {
        return;
    }
    let listed: HashSet<&String> = app
        .devices
        .iter()
        .filter(|e| e.state != DeviceState::Offline)
        .map(|e| &e.serial)
        .collect();
    let mut gone = Vec::new();
    let mut stale = Vec::new();
    for (serial, since) in &app.wifi.rebooting {
        if now.saturating_duration_since(*since) > Duration::from_secs(90) {
            // (nothing went: the restart did not happen, or the phone came
            // straight back - a later loss is not this one)
            stale.push(serial.clone());
        } else if !listed.contains(serial) {
            gone.push(serial.clone());
        }
    }
    for s in stale.into_iter().chain(gone.iter().cloned()) {
        app.wifi.rebooting.remove(&s);
    }
    if !gone.is_empty() {
        for s in &gone {
            app.conn_log.push(
                Some(s.clone()),
                "the phone was restarted over the network: its connection ended (reconnect: Known phones, after switching Wireless debugging on again)",
            );
        }
        failed(app, Msg::RestartedOverNetwork);
        app.wifi.tab = WifiTab::Known;
        if !app.wifi.open {
            open(app);
        }
    }
}

/// The server's own transports named for a remembered phone's GUID, which
/// this run has not checked: each is checked once (per transport id) by the
/// reconnect's identity checks, which give it an origin - until then it is
/// unverified and not confirmed encrypted (the "Is this your phone?" card).
fn verify_named(app: &mut App) {
    let todo: Vec<(String, Option<u64>, KnownPhone)> = app
        .devices
        .iter()
        .filter(|e| {
            e.state.usable()
                && wifi::is_wireless(&e.serial)
                && !app.wifi.origin.contains_key(&e.serial)
        })
        .filter_map(|e| {
            let g = buddy_adb::wifi::guid_of_serial(&e.serial)?;
            let k = app
                .settings
                .wifi_phones
                .iter()
                .find(|k| k.guid.as_deref() == Some(g))?;
            Some((e.serial.clone(), e.transport_id, k.clone()))
        })
        .collect();
    let listed: HashSet<&String> = app.devices.iter().map(|e| &e.serial).collect();
    app.wifi.named_checked.retain(|s, _| listed.contains(s));
    for (serial, tid, k) in todo {
        if app.wifi.named_checked.get(&serial) == Some(&tid) {
            continue;
        }
        let w = app.wifi.watch.entry(k.id()).or_insert_with(Watch::new);
        if w.inflight {
            continue;
        }
        app.wifi.named_checked.insert(serial, tid);
        w.inflight = true;
        let grant = app.wifi.grant_for(&k.serial, k.plain_ok);
        wifi::reconnect(
            &app.jobs,
            app.adb.clone(),
            k,
            grant,
            app.wifi.reconnect_cancel.clone(),
        );
    }
}

/// Whether the transport passed a check (or is a cable): what the "not
/// verified" mark says. A first contact is trusted for what it is - a new
/// phone - but not verified.
pub fn verified(app: &App, serial: &str) -> bool {
    trusted(app, serial)
        && app
            .wifi
            .origin
            .get(serial)
            .is_none_or(|o| o.verified || !o.new_phone)
}

/// [`hw_serial`] of a transport that is verified, else None: what "the
/// same phone" is decided on (a claimed serial alone is no identity).
pub fn verified_hw_serial(app: &App, serial: &str) -> Option<String> {
    trusted(app, serial)
        .then(|| hw_serial(app, serial))
        .flatten()
}

/// How the transport's bytes travel (review net-1 N3): over a cable, an adb
/// connection announced as Wireless debugging (encryption not confirmed:
/// no adb signal proves TLS) or in the clear. A network transport nothing
/// even announces as Wireless debugging - `adb tcpip`, a server-made
/// `ip:port` - is plaintext.
pub fn security(app: &App, serial: &str) -> crate::linksec::Security {
    let o = app.wifi.origin.get(serial);
    let proven = o.is_some_and(|o| o.reached.tls);
    crate::linksec::classify_with_relay(
        serial,
        usb_listed(app, serial),
        o.is_some_and(|o| o.tcpip),
        proven,
    )
}

/// What the adb server's list says about a transport (review net-9, R8-1):
/// `Some(true)` when it is listed with a `usb:` field - the positive proof
/// of a cable; `Some(false)` when it is listed without one; `None` when it
/// is not listed (or is listed twice, one without the field: the question
/// stays open).
pub fn usb_listed(app: &App, serial: &str) -> Option<bool> {
    let mut seen = false;
    for e in app.devices.iter().filter(|e| e.serial == serial) {
        if e.usb.is_empty() {
            return Some(false);
        }
        seen = true;
    }
    seen.then_some(true)
}

/// Why a private tab is held back on a transport (review net-2 R4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Nothing is asked: a cable, or a transport that was accepted.
    Open,
    /// Not encrypted: what the tab shows would cross the network in the
    /// clear.
    Plain,
    /// An adb connection nothing has shown to be the phone, and nothing
    /// confirms as encrypted: the adb server reports no TLS state and
    /// never insists on it (review net-7 R7-1). Shown for a typed address
    /// that passed the probe and for a server-named transport alike.
    Unverified,
    /// The network connection under the sealed relay: it carries only that.
    /// No answer opens it.
    Carrier,
    /// The relay's own transport while it is not up. No answer opens it.
    RelayDown,
}

/// Whether a private tab may open on `serial` now, and if not why.
/// Open when: a cable; or the user accepted this transport for this
/// session; or - for a Wireless-debugging transport - this program verified
/// the phone (the checks of a connect to a known phone). A proved companion
/// key does not open it (review net-10 R10-5): only the user answers the adb
/// question; the key opens the companion's own pages ([`open_on_the_key`]).
pub fn gate(app: &App, serial: &str) -> Gate {
    use crate::linksec::Security;
    let acked = app.wifi.plain_ack.contains(serial);
    // (the relay's word outranks every answer)
    match buddy_adb::gate::relay(serial) {
        Some(buddy_adb::gate::Relay::Carrier) => return Gate::Carrier,
        Some(buddy_adb::gate::Relay::Closed | buddy_adb::gate::Relay::Verifying) => {
            return Gate::RelayDown;
        }
        _ => {}
    }
    // (the phone's encrypted connection is up and this one is not part of
    // it: only an answer given since counts)
    if app.relay.is_beside(serial) && !acked {
        return Gate::Plain;
    }
    match security(app, serial) {
        Security::Sealed | Security::Usb => Gate::Open,
        Security::Plaintext if acked => Gate::Open,
        Security::Plaintext => Gate::Plain,
        // (a proved companion key does not answer the adb question: it
        // secures the companion's channel, not adb - review net-10 R10-5;
        // what it opens is `open_on_the_key`)
        Security::Wireless if acked || verified(app, serial) => Gate::Open,
        Security::Wireless => Gate::Unverified,
    }
}

/// Whether the transport still has a question to answer before its private
/// tabs open ([`gate`]).
pub fn needs_plain_ack(app: &App, serial: &str) -> bool {
    gate(app, serial) != Gate::Open
}

/// Whether an acknowledgement still stands: `was` is the transport id it
/// was given for (None: no entry; Some(None): none was known then), `now`
/// the id the listed transport has. A given-for id must be the same; one
/// given when no id was known does not outlive the id's appearing (the
/// transport that was acknowledged cannot be told from another that took
/// the address - review net-6 R6-8; the user is asked once more).
pub fn ack_holds(was: Option<Option<u64>>, now: Option<Option<u64>>) -> bool {
    match (was, now) {
        (Some(Some(was)), Some(Some(now))) => was == now,
        (Some(None), Some(Some(_))) => false,
        _ => true,
    }
}

/// An answer once given for a transport is taken back (the relay came up
/// over it, or ended): it asks again, and its gate is shut until then.
pub(super) fn withdraw_ack(app: &mut App, serial: &str) {
    app.wifi.plain_ack.remove(serial);
    app.wifi.ack_id.remove(serial);
    crate::linkgate::set(app.gate_owner, serial, false);
}

/// The user's "continue" for a transport: remembered with the transport's
/// id, so a different phone that takes the address later is asked again
/// (review net-2 R4.6).
pub fn acknowledge(app: &mut App, serial: &str) {
    let id = app
        .devices
        .iter()
        .find(|e| e.serial == serial)
        .and_then(|e| e.transport_id);
    app.wifi.plain_ack.insert(serial.to_owned());
    app.wifi.ack_id.insert(serial.to_owned(), id);
}

/// Whether two network transports are one phone (its address changed):
/// the selection follows it, and its identity is checked once it is
/// opened (ui::App::follow_up). Both must be verified transports: a
/// claimed serial alone moves nothing.
pub fn same_wireless_phone(app: &App, old: &str, new: &str) -> bool {
    // (never to or from the relay's transport by itself: the window goes
    // to the sealed one itself, and never back)
    !super::relay::is_relay_serial(app, old)
        && !super::relay::is_relay_serial(app, new)
        && wifi::is_wireless(old)
        && wifi::is_wireless(new)
        && verified_hw_serial(app, old).is_some_and(|a| Some(a) == verified_hw_serial(app, new))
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

/// Which known phone a transport is: only a verified one (review net-1
/// N1) - a look-alike with a known serial is nobody's.
fn known_of<'a>(app: &'a App, e: &DeviceEntry) -> Option<&'a KnownPhone> {
    if !wifi::is_wireless(&e.serial) || !trusted(app, &e.serial) {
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

/// A phone reached: remembered (by GUID or serial), watched for drops -
/// when it is the phone (review net-1 N1, N2).
///
/// - A phone that is not verified ([`Basis`], [`Reached::checked`]) never
///   changes a remembered phone: not its address, not its model, not its
///   `tcpip` mark. It is an unverified transport, shown as such, and not
///   remembered. A legacy entry without a proof asks the user instead of
///   taking the claimant's.
/// - `tcpip` once set stays (only Back to USB and Forget clear it).
pub(crate) fn remember(app: &mut App, r: &Reached, tcpip: bool, basis: Basis) {
    // (a transport that is plaintext by what was found - not only one the
    // tcpip button made - is remembered as such, so that no reconnect takes
    // it without the check: review net-3 N2)
    let tcpip = tcpip
        || (wifi::is_wireless(&r.serial)
            && !r.tls
            && buddy_adb::wifi::guid_of_serial(&r.serial).is_none());
    let plain = tcpip;
    let k = r.hw_serial.clone().map(|hw| KnownPhone {
        serial: hw.clone(),
        guid: r.guid.clone(),
        model: r.model.clone(),
        last_addr: r.addr.as_deref().map(crate::wifi::stable_addr),
        reconnect: true,
        tcpip,
        cache_id: None,
        proof: r.proof.clone(),
        nets: r.net.iter().cloned().collect(),
        bt_addr: r.bt_addr.clone(),
        sdk: r.sdk,
        // (the opt-in is for the old way only: given with its warning, in
        // the window, before the switch)
        plain_ok: plain && app.wifi.plain_optin.contains(&hw),
        // (TLS seen, and consistent with the phone's own word: an Android 10
        // has no TLS - a report of both is a contradiction nothing is
        // pinned on)
        tls_seen: (r.tls || buddy_adb::wifi::guid_of_serial(&r.serial).is_some())
            && r.sdk.is_none_or(|s| s >= crate::tlsplan::FIRST_TLS_SDK),
    });
    let at = k.as_ref().filter(|k| k.valid()).and_then(|k| {
        app.settings
            .wifi_phones
            .iter()
            .position(|x| match (&x.guid, &k.guid) {
                (Some(a), Some(b)) => a == b,
                (None, None) => x.serial == k.serial,
                _ => false,
            })
    });
    let verified = match basis {
        Basis::Cable | Basis::Pairing => true,
        Basis::Known => r.checked,
        // (a typed address that gives a remembered phone's serial and its
        // remembered Android ID is that phone)
        Basis::Typed => at.is_some_and(|i| {
            let x = &app.settings.wifi_phones[i];
            x.proof.is_some() && x.proof == r.proof && r.hw_serial.as_deref() == Some(&x.serial)
        }),
    };
    let tcpip = tcpip
        || (verified
            && at.is_some_and(|i| app.settings.wifi_phones[i].tcpip)
            && buddy_adb::wifi::guid_of_serial(&r.serial).is_none());
    app.wifi.origin.insert(
        r.serial.clone(),
        Origin {
            reached: r.clone(),
            tcpip,
            verified,
            new_phone: !verified && at.is_none() && k.as_ref().is_some_and(KnownPhone::valid),
            transport_id: None,
            absent: None,
        },
    );
    let Some(k) = k.filter(|k| k.valid()) else {
        return;
    };
    if !verified && let Some(i) = at {
        // (the claimant of a known phone: nothing about the known phone
        // changes)
        // (no "is this your phone?" question: a yes would store the
        // claimant's own Android ID as the phone's proof, a trust on first
        // use with nothing behind it - review net-6 R6-6. The claimant stays
        // unverified: its private tabs ask first, and the way to a proof is
        // the companion's key)
        let known = &app.settings.wifi_phones[i];
        let name = if known.model.is_empty() {
            "known phone"
        } else {
            &known.model
        };
        app.wifi.mismatch = Some(if known.proof.is_none() {
            format!(
                "A device at {} gives the serial of your {name}, but this entry was made before buddy kept an Android ID for its phones, so nothing can check it, and a serial is public: it is not taken for that phone and nothing remembered was changed. Next: pair the companion's key in the Companion tab (a number compared on both screens proves the phone), or connect that phone by cable and press \"Switch to Wi-Fi\" (that refreshes the entry), or pair it again with Wireless debugging - or Forget it and connect again.",
                r.addr.as_deref().unwrap_or(&r.serial),
            )
        } else {
            format!(
                "A device at {} gives the serial of your {name} but not its Android ID: it is not taken for it, and nothing remembered was changed. Next: if the phone was reset, Forget it and connect again; otherwise do not use this address.",
                r.addr.as_deref().unwrap_or(&r.serial),
            )
        });
        return;
    }
    let list = &mut app.settings.wifi_phones;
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
            // (a cable or a pairing code is the user's own word: a phone
            // that was reset has a new Android ID; a check only confirms)
            if x.proof.is_none() || matches!(basis, Basis::Cable | Basis::Pairing) {
                x.proof = k.proof.or(x.proof.take());
            }
            x.tcpip = x.tcpip || tcpip;
            // the network it is on now is one it was on: the latest first
            if let Some(n) = k.nets.first() {
                x.nets.retain(|o| o != n);
                x.nets.insert(0, n.clone());
                x.nets.truncate(wifi::MAX_NETS);
            }
            if k.bt_addr.is_some() {
                x.bt_addr = k.bt_addr.clone();
            }
            // (never lowered: a phone does not become older - R5-4)
            if k.sdk.is_some() {
                x.sdk = x.sdk.max(k.sdk);
            }
            x.tls_seen = x.tls_seen || k.tls_seen;
            x.plain_ok = x.plain_ok || k.plain_ok;
            // (a connect over TLS ends the old way for this phone: the
            // opt-in was for plaintext, and the phone does not need it now)
            if !tcpip && buddy_adb::wifi::guid_of_serial(&r.serial).is_some() {
                x.plain_ok = false;
            }
        }
        None if list.len() < 64 => list.push(k),
        None => {}
    }
    let w = app.wifi.watch.entry(id).or_insert_with(Watch::new);
    w.wanted = true;
    w.released = false;
    w.impostor = false;
    w.next = None;
    w.tries = 0;
    w.backoff.up();
}

/// Notes how the connect with this number is started.
pub(crate) fn set_basis(app: &mut App, seq: u64, basis: Basis) {
    app.wifi.bases.insert(seq, basis);
}

/// How the connect with this number was started (taken once).
pub(crate) fn take_basis(app: &mut App, seq: u64) -> Basis {
    app.wifi.bases.remove(&seq).unwrap_or(Basis::Typed)
}

/// Remembers a connected phone that was not (a typed address, a phone
/// first met by address) - the user's word that it is theirs.
pub fn remember_connected(app: &mut App, serial: &str) {
    if let Some(r) = app
        .wifi
        .origin
        .get(serial)
        .map(|o| (o.reached.clone(), o.tcpip))
    {
        remember(app, &r.0, r.1, Basis::Pairing);
        said(app, "Remembered.");
    }
}

/// A word that is not a failure (a failure is [`failed`]: it carries its
/// next steps - review net-3 N9).
pub(crate) fn said(app: &mut App, text: impl Into<String>) {
    app.wifi.status = Some((text.into(), false));
    app.wifi.msg = None;
}

/// A failure or a wait, with its next steps ([`crate::nextstep`]).
pub(crate) fn failed(app: &mut App, m: Msg) {
    app.wifi.status = Some((m.text(), m.is_error()));
    app.wifi.msg = Some(m);
}

/// A connect's error string, as the message it is.
pub(crate) fn failed_connect(app: &mut App, e: &str) {
    let t = if e.starts_with("Not connected") {
        e.to_owned()
    } else {
        format!("Not connected: {e}")
    };
    failed(app, crate::nextstep::classify_connect(&t));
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
                    // (an announcement is no proof of TLS: it is forgeable -
                    // review net-2 R2; the type of an address is read by
                    // tlsprobe when it is connected to)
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
                            remember(app, &r, false, Basis::Pairing);
                            app.conn_log
                                .push(Some(r.serial.clone()), "paired and connected over Wi-Fi");
                            said(
                                app,
                                format!("Paired with {} and connected over Wi-Fi.", name(&r)),
                            );
                        }
                        (None, Some(n)) => said(app, n.clone()),
                        (None, None) => said(app, "Paired."),
                    }
                }
                Err(e) => {
                    if from_qr {
                        // (a new code for the next try: a password serves once)
                        new_qr(app);
                    }
                    failed(app, Msg::PairFailed(format!("Not paired: {e}")));
                }
            }
        }
        WifiEvent::Connected { seq, result } => {
            let basis = app.wifi.bases.remove(&seq).unwrap_or(Basis::Typed);
            connected(app, seq, result, false, basis)
        }
        WifiEvent::Tcpip { seq, result } => {
            app.wifi.bases.remove(&seq);
            connected(app, seq, result, true, Basis::Cable)
        }
        WifiEvent::Disconnected { serial, result } => {
            app.wifi.disconnecting.remove(&serial);
            match result {
                Ok(()) => {
                    app.conn_log
                        .push(Some(serial.clone()), "disconnected (Wi-Fi), as asked");
                    said(app, "Disconnected.");
                }
                Err(e) => failed(app, Msg::DisconnectFailed(format!("Not disconnected: {e}"))),
            }
        }
        WifiEvent::Usb { serial, result } => {
            app.wifi.disconnecting.remove(&serial);
            match result {
                Ok(_) => {
                    // (it listens on USB only now: nothing to reconnect, and
                    // no plaintext port to remember)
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
                    if let Some(id) = app
                        .wifi
                        .origin
                        .get(&serial)
                        .and_then(|o| o.reached.hw_serial.clone())
                    {
                        for k in app.settings.wifi_phones.iter_mut() {
                            if k.serial == id && k.guid.is_none() {
                                k.tcpip = false;
                            }
                        }
                    }
                    app.wifi.origin.remove(&serial);
                    app.conn_log
                        .push(Some(serial), "back to USB only (adb usb)");
                    said(
                        app,
                        "Back to USB: the phone no longer listens on the network.",
                    );
                }
                Err(e) => failed(app, Msg::BackToUsbFailed(format!("Not switched back: {e}"))),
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
                    remember(app, &r, tcpip, Basis::Known);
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
                Err(e) if wifi::is_impostor(&e) => {
                    // (something else answers where the phone was: no
                    // second try by itself - each one would knock on
                    // another phone, review net-1 N13)
                    w.wanted = false;
                    w.impostor = true;
                    w.next = None;
                    let what = app
                        .settings
                        .wifi_phones
                        .iter()
                        .find(|k| k.id() == id)
                        .map_or_else(|| "a phone".to_owned(), |k| k.model.clone());
                    app.conn_log.push(
                        None,
                        format!(
                            "{what}: another device answers at its address - not trying again by itself (Known phones → Connect)"
                        ),
                    );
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
        WifiEvent::Doctor { seq, facts } => super::doctor::event(app, seq, *facts),
        WifiEvent::Sdk { serial, sdk } => {
            app.wifi
                .sdk_of
                .insert(serial, sdk.map_or(SdkRead::Failed, SdkRead::Known));
        }
        WifiEvent::ServerRestarted { result } => super::doctor::restarted(app, result),
    }
}

fn connected(app: &mut App, seq: u64, result: Result<Reached, String>, tcpip: bool, basis: Basis) {
    if app.wifi.busy.as_ref().is_some_and(|b| b.0 == seq) {
        app.wifi.busy = None;
    }
    match result {
        Ok(r) => {
            remember(app, &r, tcpip, basis);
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
            let unverified = match app.wifi.origin.get(&r.serial) {
                Some(o) if o.new_phone => {
                    " First contact, not verified: nothing here proves it is the phone it says it is."
                }
                Some(o) if !o.verified => {
                    " Not verified: it is not taken for a phone remembered, and nothing remembered was changed."
                }
                _ => "",
            };
            let unverified = match (&app.wifi.mismatch.take(), unverified) {
                (Some(m), _) => format!(" {m}"),
                (None, u) => u.to_owned(),
            };
            said(
                app,
                format!("Connected to {} over Wi-Fi.{more}{unverified}", name(&r)),
            );
        }
        Err(e) if tcpip && !e.starts_with("Not connected") => {
            failed(app, Msg::TcpipFailed(format!("Not switched: {e}")))
        }
        Err(e) => failed_connect(app, &e),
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
    let hw = verified_hw_serial(app, serial)?;
    app.devices
        .iter()
        .find(|o| {
            o.serial != serial && verified_hw_serial(app, &o.serial).as_deref() == Some(hw.as_str())
        })
        .map(|o| o.serial.clone())
}

/// "Connect" with the typed `ip:port`.
pub fn connect_typed(app: &mut App) {
    match wifi::typed_addr(&app.wifi.connect_addr) {
        Ok(a) => {
            app.wifi.last_known = None;
            let seq = app.wifi.next_seq();
            app.wifi.bases.insert(seq, Basis::Typed);
            app.wifi.busy = Some((seq, "Connecting…".into(), Instant::now()));
            app.wifi.status = None;
            let want = wifi::Expect {
                sdk_claim: app.wifi.claimed_old.contains(&a).then_some(29),
                ..Default::default()
            };
            wifi::connect(
                &app.jobs,
                app.adb.clone(),
                seq,
                a,
                want,
                app.wifi.jobs_cancel.clone(),
            );
        }
        Err(e) => failed(app, Msg::InputNeeded(e.to_owned())),
    }
}

/// A known phone connected where it is now (found by its ID), else at its
/// last address - and checked to be it.
pub fn connect_known(app: &mut App, k: &KnownPhone) {
    connect_known_at(app, k, None);
}

/// [`connect_known`] at an address the caller found (the doctor's reading
/// of the server's mDNS), still held to the known phone's checks.
pub fn connect_known_at(app: &mut App, k: &KnownPhone, at: Option<String>) {
    let seen = k.guid.as_ref().and_then(|g| {
        app.wifi
            .services
            .iter()
            .find(|s| s.kind == ServiceKind::Connect && &s.name == g)
    });
    let Some(addr) = at
        .or_else(|| seen.map(|s| s.addr.to_string()))
        .or(k.last_addr.clone())
    else {
        return failed(
            app,
            Msg::ConnectFailed("Not connected: the phone was not found on the network".into()),
        );
    };
    let seq = app.wifi.next_seq();
    app.wifi.last_known = Some(k.clone());
    app.wifi.bases.insert(seq, Basis::Known);
    // (the user's own click: a phone put aside after an impostor, or after
    // twenty tries, is tried again)
    if let Some(w) = app.wifi.watch.get_mut(&k.id()) {
        w.impostor = false;
    }
    app.wifi.busy = Some((seq, "Connecting…".into(), Instant::now()));
    app.wifi.status = None;
    // (the user's click: its network is the user's business; plaintext
    // only as the last resort the phone was opted in to, with a fresh
    // finding that TLS cannot run on this link for it)
    let mut want = k.expect(true);
    want.grant = Some(app.wifi.grant_for(&k.serial, k.plain_ok));
    want.sdk_claim = app.wifi.claimed_old.contains(&addr).then_some(29);
    wifi::connect(
        &app.jobs,
        app.adb.clone(),
        seq,
        addr,
        want,
        app.wifi.jobs_cancel.clone(),
    );
}

/// "Switch to Wi-Fi" for the chosen USB phone (adb tcpip).
pub fn switch_tcpip(app: &mut App) {
    let Some(k) = app.wifi.tcpip_phone.clone() else {
        return failed(
            app,
            Msg::InputNeeded("Choose the phone on USB first".into()),
        );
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
        k.clone(),
        app.wifi.tcpip_port,
        app.wifi.plain_optin.contains(&k.serial),
        app.wifi
            .sdk_of
            .get(&k.serial)
            .and_then(|r| matches!(r, SdkRead::Claimed(_)).then(|| r.sdk()).flatten()),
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
    for serial in std::mem::take(&mut app.wifi.ack_requests) {
        acknowledge(app, &serial);
    }
    if let Some((a, serial)) = app.wifi.pending_act.take() {
        // (the banner's step is about that phone: its entry, or its address)
        if crate::wifi::is_wireless(&serial) {
            match app
                .settings
                .wifi_phones
                .iter()
                .find(|k| k.last_addr.as_deref() == Some(serial.as_str()))
                .cloned()
            {
                Some(k) => app.wifi.last_known = Some(k),
                None => {
                    app.wifi.last_known = None;
                    app.wifi.connect_addr = serial;
                }
            }
        }
        run_act(app, a);
    }
    super::doctor::logic(app);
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
    // the user's word: the unlock dialog asks - and every tab that carries
    // private data asks once per phone and session, plain_card)
    let plain: Vec<(DeviceKey, bool)> = app
        .sessions
        .keys()
        .map(|k| (k.clone(), security(app, &k.serial).plain()))
        .collect();
    for (k, p) in plain {
        if let Some(s) = app.sessions.get_mut(&k) {
            s.unlock.plaintext = p;
        }
    }
    sync_companion_policy(app);
    rebooting_tick(app, now);
    verify_named(app);
    watch_tick(app, now);
    signal_tick(app, now);
}

/// What each network transport's companion sessions are held to (review
/// net-1 N4): with keys pinned, every wireless transport gets this
/// program's key and the pins; the phone it is believed to be - by the
/// serial it claims - must prove its key. A transport whose companion
/// proved the key of the phone it claims to be becomes verified: a real
/// authentication, which a serial and a hash of an Android ID are not.
fn sync_companion_policy(app: &mut App) {
    use buddy_companion::secure::{self, Pin, Policy, PublicKey};
    let pins: Vec<Pin> = app
        .settings
        .companion_pins
        .iter()
        .filter_map(|(phone, p)| {
            Some(Pin {
                phone: phone.clone(),
                key: PublicKey::from_pin_string(p)?,
            })
        })
        .collect();
    let mut set = HashSet::new();
    // (pins exist: a wireless transport with no policy yet is not talked to,
    // and one whose phone has a pin is refused - not served in the clear -
    // while this program's own key is not there, review net-2 R3.1/R3.4)
    secure::set_enforcing(!pins.is_empty());
    if !pins.is_empty() {
        crate::companion_key::ensure(&app.jobs);
        let key = crate::companion_key::get();
        for e in app.devices.iter().filter(|e| wifi::is_wireless(&e.serial)) {
            let expect = super::relay::phone_of_relay(app, &e.serial)
                .or_else(|| expected_phone(app, &e.serial, &pins));
            secure::set_policy(
                &e.serial,
                Some(Policy {
                    key: key.clone(),
                    pins: pins.clone(),
                    expect,
                }),
            );
            set.insert(e.serial.clone());
        }
    }
    for gone in app.wifi.policed.difference(&set) {
        secure::set_policy(gone, None);
    }
    app.wifi.policed = set;
    for (serial, o) in app.wifi.origin.iter_mut() {
        // (only where this window asked the companion to prove a key)
        if !o.verified
            && app.wifi.policed.contains(serial)
            && let Some(a) = secure::authenticated(serial)
            && o.reached.hw_serial.as_deref() == Some(a.phone.as_str())
        {
            o.verified = true;
        }
    }
}

/// The phone a transport is believed to be, for the policy (review net-2
/// R3.2): what its GUID or its remembered address says - which a relay on
/// the adb connection cannot edit - and, failing that, the serial it
/// claims (which it can). The first one that has a pin decides.
fn expected_phone(
    app: &App,
    serial: &str,
    pins: &[buddy_companion::secure::Pin],
) -> Option<String> {
    let has_pin = |h: &String| pins.iter().any(|p| &p.phone == h);
    let by_guid = buddy_adb::wifi::guid_of_serial(serial).and_then(|g| {
        app.settings
            .wifi_phones
            .iter()
            .find(|k| k.guid.as_deref() == Some(g))
            .map(|k| k.serial.clone())
    });
    let by_addr = app
        .settings
        .wifi_phones
        .iter()
        .find(|k| k.last_addr.as_deref() == Some(serial))
        .map(|k| k.serial.clone());
    [by_guid, by_addr, hw_serial(app, serial)]
        .into_iter()
        .flatten()
        .find(has_pin)
}

/// The fingerprint of the companion key pinned for the phone this
/// transport is believed to be, if any (what the gate card shows).
pub fn pinned_fingerprint(app: &App, serial: &str) -> Option<String> {
    let phone = pinned_phone(app, serial)?;
    buddy_companion::secure::PublicKey::from_pin_string(app.settings.companion_pins.get(&phone)?)
        .map(|k| k.fingerprint())
}

/// The paired phone a transport is believed to be, if it is one.
pub(super) fn pinned_phone(app: &App, serial: &str) -> Option<String> {
    use buddy_companion::secure::PublicKey;
    if let Some(p) = super::relay::phone_of_relay(app, serial) {
        return app.settings.companion_pins.contains_key(&p).then_some(p);
    }
    let pins: Vec<buddy_companion::secure::Pin> = app
        .settings
        .companion_pins
        .iter()
        .filter_map(|(phone, p)| {
            Some(buddy_companion::secure::Pin {
                phone: phone.clone(),
                key: PublicKey::from_pin_string(p)?,
            })
        })
        .collect();
    expected_phone(app, serial, &pins)
}

/// Whether the companion on this transport proved its pinned key in its
/// last session: its channel is encrypted and authenticated.
pub fn companion_authenticated(serial: &str) -> bool {
    buddy_companion::secure::authenticated(serial).is_some()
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
    // (a transport that is not listed any more is not remembered as TLS or
    // as acknowledged: the next one at that address is read anew)
    let listed: HashSet<&String> = app.devices.iter().map(|e| &e.serial).collect();
    // (and an acknowledgement belongs to the transport it was given for: a
    // different phone that took the address - a new transport id - is asked)
    let now_ids: HashMap<&String, Option<u64>> = app
        .devices
        .iter()
        .map(|e| (&e.serial, e.transport_id))
        .collect();
    let ack_id = app.wifi.ack_id.clone();
    app.wifi.plain_ack.retain(|a| {
        listed.contains(a) && ack_holds(ack_id.get(a).copied(), now_ids.get(a).copied())
    });
    let kept = app.wifi.plain_ack.clone();
    app.wifi.ack_id.retain(|a, _| kept.contains(a));
    // (the workers' half of the same gate: what each network transport may
    // carry over ADB itself, linkgate)
    for e in app.devices.iter() {
        crate::linkgate::set(app.gate_owner, &e.serial, !needs_plain_ack(app, &e.serial));
    }
    crate::linkgate::retain(app.gate_owner, &listed);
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
                "{}: not reconnected after {} tries - not trying any more (Known phones → Connect){}",
                if k.model.is_empty() {
                    "a phone"
                } else {
                    &k.model
                },
                wifi::MAX_RECONNECT_TRIES,
                if k.tcpip {
                    ". If the phone restarted, adb tcpip is off: connect it by cable and switch to Wi-Fi again"
                } else {
                    ""
                }
            ),
        );
    }
    for (go, k) in start {
        match go {
            None => app.conn_log.push(
                None,
                format!(
                    "{}: the Wi-Fi connection was {}",
                    if k.model.is_empty() {
                        "a phone"
                    } else {
                        &k.model
                    },
                    nextstep::RowState::Lost.words()
                ),
            ),
            Some(()) => {
                let grant = app.wifi.grant_for(&k.serial, k.plain_ok);
                wifi::reconnect(
                    &app.jobs,
                    app.adb.clone(),
                    k,
                    grant,
                    app.wifi.reconnect_cancel.clone(),
                );
            }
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
        // (the gate's device: `cmd wifi status` carries the network's name
        // and is not on the pre-answer list - review net-10 R10-1)
        let Some(d) = s.acting() else { continue };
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
    /// Look at this phone's link again (review net-1 N7).
    Measure(DeviceKey),
    /// Take this phone's link for fast (or not).
    TreatFast(String, bool),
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
        if super::relay::is_relay_serial(app, &e.serial) {
            let w = super::relay::words_for(app, &e.serial);
            ui.label(RichText::new("encrypted channel").small().color(pal.cool))
                .on_hover_text(format!(
                    "The adb connection through the companion's channel, on this computer at {}",
                    e.serial
                ));
            ui.add(egui::Label::new(RichText::new(w.line()).small()).wrap());
            return;
        }
        if buddy_adb::gate::relay(&e.serial) == Some(buddy_adb::gate::Relay::Carrier) {
            ui.label(
                RichText::new("Carrier of the encrypted connection")
                    .small()
                    .weak(),
            )
            .on_hover_text(crate::linksec::CARRIER_TEXT);
        }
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
            } else if security(app, &e.serial).plain() {
                ui.label(RichText::new("not encrypted").small().color(pal.warn)).on_hover_text(
                    crate::linksec::PLAIN_HOVER,
                );
            } else {
                // (honest: no adb signal proves TLS, so no "encrypted" -
                // review net-7 R7-1)
                let (mark, basis) = crate::linksec::tls_mark(&e.serial);
                ui.label(RichText::new(mark).small().color(pal.cool))
                    .on_hover_text(format!("{basis} {}", crate::linksec::TLS_MEANS));
            }
            let ok = verified(app, &e.serial) || companion_authenticated(&e.serial);
            if !ok {
                ui.label(RichText::new(crate::linksec::verified_word(false)).small().color(pal.warn)).on_hover_text(
                    "Nothing proves this is the phone it says it is: it is not taken for a remembered phone, and it changed nothing remembered. Encryption would not change that - see the mark next to it for what is known about the connection.",
                );
            } else if security(app, &e.serial) == crate::linksec::Security::Wireless {
                ui.label(RichText::new(crate::linksec::verified_word(true)).small().color(pal.ok)).on_hover_text(
                    "This program checked the phone: its serial and Android ID match what was kept, or its companion proved the pinned key. The serial and the Android ID are a consistency check, not a proof - a computer that once had a session with the phone knows them; only the companion's pinned key is a proof. Buddy cannot confirm that the adb connection is encrypted.",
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
            if e.state.usable() {
                if ui
                    .button(RichText::new("Measure again").small())
                    .on_hover_text("Looks at this phone's link (round trip and speed) anew: a link that was judged slow by one unlucky look is judged again")
                    .clicked()
                {
                    act = Some(RowAction::Measure(key.clone()));
                }
                let mut fast = super::netlink::is_fast_anyway(app, &e.serial);
                if ui
                    .checkbox(&mut fast, RichText::new("treat as fast").small())
                    .on_hover_text("Your word over the measuring: the live view and transfers are not slowed. Not for a Bluetooth network, which is slow by its nature.")
                    .changed()
                {
                    act = Some(RowAction::TreatFast(e.serial.clone(), fast));
                }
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
        if let Some(hw) = verified_hw_serial(app, &e.serial) {
            let twin = app.devices.iter().find(|o| {
                o.serial != e.serial
                    && (wifi::is_wireless(&o.serial) || wireless)
                    && verified_hw_serial(app, &o.serial).as_deref() == Some(hw.as_str())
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
    if matches!(a, RowAction::Disconnect(_) | RowAction::BackToUsb(_)) {
        app.wifi.reconnect_cancel.cancel();
        app.wifi.reconnect_cancel = Cancel::new();
    }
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
        RowAction::Measure(key) => super::netlink::remeasure(app, &key),
        RowAction::TreatFast(serial, on) => super::netlink::treat_as_fast(app, &serial, on),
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

/// Whether a tab carries private data (the screen and what is typed on
/// it, messages, files, backups, installs, a shell): over a plaintext
/// connection each asks first (review net-1 N3).
pub fn tab_is_private(tab: super::Tab) -> bool {
    use super::Tab;
    matches!(
        tab,
        Tab::Screen
            | Tab::Messages
            | Tab::Companion
            | Tab::Files
            | Tab::Modem
            | Tab::Certs
            | Tab::Apps
            | Tab::Logcat
            | Tab::Shell
            | Tab::Backup
            | Tab::Tools
            | Tab::Network
            | Tab::Info
            | Tab::Health
            | Tab::Clipboard
    )
}

/// What carries a tab's data on a network connection (review net-8 R8-5,
/// net-9 R9-3): no page is the companion's alone - each still has a part
/// that runs over adb.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Only adb: encryption not confirmed whatever the companion proved.
    Adb,
    /// Some of it through the companion's channel, some over adb: the live
    /// view (the adb fast mode, the helpers, the unlock PIN), Messages (the
    /// Google Messages database, opening a chat on the phone), the
    /// Companion tab (install, update, uninstall, permission grants).
    Mixed,
}

/// Which channel carries `tab`'s data.
pub fn tab_channel(tab: super::Tab) -> Channel {
    use super::Tab;
    match tab {
        Tab::Companion | Tab::Messages | Tab::Screen | Tab::Clipboard => Channel::Mixed,
        _ => Channel::Adb,
    }
}

/// What a page's adb part is, for the mark's hover.
pub fn adb_part(tab: super::Tab) -> &'static str {
    use super::Tab;
    match tab {
        Tab::Screen => {
            "On this page the live view goes through the companion when it is on; the adb fast mode, the helpers and the unlock PIN go over adb."
        }
        Tab::Clipboard => {
            "On this page the clipboard is read over adb by the helper; a picture to the phone, and everything where the helper can't run, goes through the companion's channel."
        }
        Tab::Messages => {
            "On this page the conversations go through the companion's channel; Google Messages' database (RCS) and opening a chat on the phone go over adb."
        }
        Tab::Companion => {
            "On this page pairing and the companion's switches go through the companion's channel; installing, updating, uninstalling and the permission grants go over adb."
        }
        _ => "",
    }
}

/// Whether the page of `tab` on `serial` carries the "over adb" mark: a
/// network connection (not a cable) and a page that still runs over adb
/// (all of them but Boot, which needs a cable).
pub fn over_adb_mark(app: &App, serial: &str, tab: super::Tab) -> bool {
    security(app, serial) != crate::linksec::Security::Usb
        && tab != super::Tab::Boot
        && tab_is_private(tab)
}

/// Whether the companion's key is settled for this transport: proved by a
/// session on it now, or paired (pinned) for the phone it is believed to be -
/// which makes every companion session on it refuse a peer that cannot prove
/// that key ([`buddy_companion::secure::Policy`]). Either way what goes
/// through the companion's own channel is protected; adb is not.
pub fn companion_paired(app: &App, serial: &str) -> bool {
    companion_authenticated(serial) || pinned_fingerprint(app, serial).is_some()
}

/// What a page that is open on the companion's key alone is (review net-9
/// R9-2). The state model, in one place:
///
/// * The adb question ([`gate`]) is answered per phone and session, by the
///   user alone - a paired or proved companion key does not answer it: the
///   key secures the companion's channel, not adb.
/// * What the key opens WITHOUT that answer is the page whose own work goes
///   through the companion's channel: Messages (its adb part - Google
///   Messages' database, `am start` - stays shut for the worker until the
///   answer: [`crate::linkgate`]) and the Companion tab (its install,
///   update and grants are shut the same way). The key must be settled
///   ([`companion_paired`]), and it need not be proved at this moment: the
///   proof lives only while a session of the companion is open, and the
///   Messages session is opened from its own page - the session itself
///   refuses a peer that cannot prove the key.
/// * Everything else (the live view too: its fast mode, helpers, keys and
///   screenshots ride on adb) shows the card until the answer, with the
///   key said and no second pairing offered.
pub fn open_on_the_key(tab: super::Tab, companion_paired: bool) -> bool {
    companion_paired && matches!(tab, super::Tab::Messages | super::Tab::Companion)
}

/// The strip on such a page: the mark, its hover and the next step. Same
/// words on every adb-only page, with or without the companion's proof.
/// `adb_closed`: the adb question is still open (the page shows only
/// because its own work goes through the companion): a button answers it.
pub fn over_adb_strip(
    ui: &mut Ui,
    tab: super::Tab,
    companion_proved: bool,
    adb_closed: bool,
    sealed: bool,
) -> Option<CardAnswer> {
    let mut out = None;
    let pal = crate::theme::palette(ui.ctx());
    if sealed {
        ui.label(
            RichText::new(crate::linksec::SEALED_STRIP)
                .small()
                .color(pal.ok),
        )
        .on_hover_text(crate::linksec::SEALED_HOVER);
        return None;
    }
    let msg = Msg::OverAdb { companion_proved };
    let hover = format!(
        "{} {} {}",
        crate::linksec::OVER_ADB_HOVER,
        msg.steps()
            .iter()
            .find_map(|s| match s {
                nextstep::Step::Say(t) => Some(t.as_str()),
                _ => None,
            })
            .unwrap_or_default(),
        adb_part(tab)
    );
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(crate::linksec::OVER_ADB_MARK)
                .small()
                .color(pal.warn),
        )
        .on_hover_text(hover.clone());
        if !companion_proved
            && ui
                .small_button("Pair the companion's key")
                .on_hover_text(hover.clone())
                .clicked()
        {
            out = Some(CardAnswer::PairKey);
        }
        if adb_closed {
            ui.label(RichText::new(crate::linksec::ADB_PART_SHUT).small().weak());
            if ui
                .small_button("Allow adb here (this phone, this session; in the clear)")
                .on_hover_text(
                    "What this page does over adb - and every adb page of this phone - then goes over a connection that is not confirmed encrypted. Asked once for this connection",
                )
                .clicked()
            {
                out = Some(CardAnswer::Continue);
            }
        }
    });
    out
}

/// What the user chose on the gate card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardAnswer {
    /// Go on for this phone, this session (said for what it is: not
    /// verified, or not encrypted).
    Continue,
    /// Go to the Companion tab to pair the companion's key (the proof).
    PairKey,
    /// The encrypted connection's setup.
    Setup,
    /// Go to the sealed transport of this phone.
    Sealed,
}

/// What else the card is told about the phone.
#[derive(Clone, Copy, Debug)]
pub struct CardFacts {
    /// The transport's name is the server's own mDNS form.
    pub server_named: bool,
    /// The companion's key is paired for this phone.
    pub companion_proved: bool,
    /// "Backup on connect" waits for the answer (review net-10 R10-2).
    pub backup_waits: bool,
    /// The phone's encrypted connection is up through another of its network
    /// connections.
    pub beside: bool,
}

/// The card shown in place of a private tab over a plaintext connection,
/// or an encrypted one nothing verified.
/// `claim`: model and serial the connection reports - the peer's own
/// words, shown as such; `pinned`: the fingerprint of the companion key
/// pinned for this phone, if one is (review net-5 R5-3).
pub fn plain_card(
    ui: &mut Ui,
    tab: super::Tab,
    gate: Gate,
    claim: Option<(&str, &str)>,
    pinned: Option<&str>,
    facts: CardFacts,
) -> Option<CardAnswer> {
    let CardFacts {
        server_named,
        companion_proved,
        backup_waits,
        beside,
    } = facts;
    let what = match tab {
        super::Tab::Screen => "The live view, what you type and the unlock PIN",
        super::Tab::Messages => "Messages, calls and contacts",
        super::Tab::Clipboard => "The clipboard, passwords copied to it included",
        super::Tab::Files => "Files",
        super::Tab::Backup => "A backup or restore",
        super::Tab::Apps | super::Tab::Companion => "An install or an app's data",
        super::Tab::Shell => "The shell",
        super::Tab::Tools => "The bug report and the quick switches",
        super::Tab::Network => "The phone's network details",
        super::Tab::Info => "The phone's device information",
        super::Tab::Health => "The health history",
        _ => "This tab",
    };
    let mut out: Option<CardAnswer> = None;
    let pal = crate::theme::palette(ui.ctx());
    ui.add_space(8.0);
    if matches!(gate, Gate::Carrier | Gate::RelayDown) {
        ui.group(|ui| {
            ui.label(crate::linksec::CARRIER_TEXT);
            if ui.button("Go to the encrypted connection").clicked() {
                out = Some(CardAnswer::Sealed);
            }
            if ui.button("Set up the encrypted connection").clicked() {
                out = Some(CardAnswer::Setup);
            }
        });
        return out;
    }
    ui.group(|ui| {
        let (title, text) = if beside {
            (
                crate::linksec::BESIDE_TITLE,
                crate::linksec::BESIDE_TEXT.to_owned(),
            )
        } else if gate == Gate::Unverified {
            (
                crate::linksec::UNVERIFIED_TITLE,
                crate::linksec::unverified_card_text(what, server_named),
            )
        } else {
            (
                crate::linksec::PLAIN_TITLE,
                crate::linksec::plain_card_text(what),
            )
        };
        ui.label(RichText::new(title).strong().color(pal.bad));
        ui.label(text);
        ui.add_space(4.0);
        if beside && ui.button("Go to the encrypted connection").clicked() {
            out = Some(CardAnswer::Sealed);
        }
        // (the first offer: the encrypted connection, over which nothing of
        // this is asked)
        if ui
            .button("Bring up the encrypted connection")
            .on_hover_text(
                "Step by step: the companion app, pairing, the switch on the phone. Every page then goes through the companion's channel",
            )
            .clicked()
        {
            out = Some(CardAnswer::Setup);
        }
        ui.add_space(4.0);
        // (the Screen tab: why the key does not open it, what the encrypted
        // way is, the next step - review net-10 R10-4)
        if tab == super::Tab::Screen {
            ui.add(egui::Label::new(crate::linksec::screen_text(companion_proved)).wrap());
            ui.add_space(4.0);
        }
        if backup_waits {
            ui.add(egui::Label::new(RichText::new(crate::linksec::BACKUP_WAITS).weak()).wrap());
            ui.add_space(4.0);
        }
        if gate == Gate::Plain && companion_proved {
            // (the key is proved: no second pairing is offered - what the
            // proof opened is said, and why this page is not one of them)
            ui.label(crate::linksec::plain_proved_text(what));
            ui.add_space(4.0);
        } else if gate == Gate::Plain {
            ui.label(crate::linksec::plain_pair_text());
            if ui
                .button("Pair the companion's key (encrypted and verified)")
                .on_hover_text(
                    "Opens the Companion tab: this program and the phone each show the same short number - compare them, then confirm on both. Pairing is protected by that number (the companion being one you installed from a source you trust); afterwards the companion's channel is encrypted and verified",
                )
                .clicked()
            {
                out = Some(CardAnswer::PairKey);
            }
            ui.add_space(4.0);
        }
        if gate == Gate::Unverified {
            // (what it says is the answer of the thing in doubt: shown, not
            // trusted - and no hint of a check the answer could pass)
            if let Some((model, serial)) = claim {
                ui.label(crate::linksec::claim_text(
                    if model.is_empty() { "phone" } else { model },
                    serial,
                ));
            }
            ui.label(crate::linksec::proof_text(pinned));
            ui.add_space(4.0);
            if ui
                .button("Pair the companion's key (the proof)")
                .on_hover_text(
                    "Opens the Companion tab: this program and the phone each show the same short number - compare them, then confirm on both",
                )
                .clicked()
            {
                out = Some(CardAnswer::PairKey);
            }
            ui.add_space(4.0);
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(egui::Button::new(if gate == Gate::Unverified {
                    "Continue without verification (this session)"
                } else {
                    "Continue anyway (this phone, this session)"
                }))
                .on_hover_text(
                    "Asked once for this connection; again after it is lost or buddy restarts",
                )
                .clicked()
            {
                out = Some(CardAnswer::Continue);
            }
        });
        // (the way out, in words - from the catalog: no card without one)
        let m = if gate == Gate::Unverified {
            Msg::GateUnverified
        } else {
            Msg::GatePlain
        };
        for s in m.steps() {
            if let nextstep::Step::Say(t) = s {
                ui.add(egui::Label::new(RichText::new(t).weak()).wrap());
            }
        }
    });
    out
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
                    WifiTab::Doctor => super::doctor::section(app, ui),
                    WifiTab::Tcpip => tcpip_tab(app, ui),
                    WifiTab::NoWifi => super::netlink::section(app, ui),
                });
            ui.separator();
            if let Some((_, what, since)) = &app.wifi.busy {
                let mut cancel = false;
                ui.horizontal(|ui| {
                    super::delayed_spinner(ui, Some(*since));
                    ui.label(what.as_str());
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
                if cancel {
                    // (a pairing, a connect, a switch: whatever runs from
                    // this window ends - review net-1 N14)
                    if let Some(c) = &app.wifi.pair_cancel {
                        c.cancel();
                    }
                    app.wifi.jobs_cancel.cancel();
                    app.wifi.jobs_cancel = Cancel::new();
                    app.wifi.busy = None;
                    said(app, "Cancelled.");
                }
            }
            let mut act = None;
            if let Some((t, err)) = &app.wifi.status {
                if *err {
                    super::error_label(ui, t);
                } else {
                    ui.label(t.as_str());
                }
                if let Some(m) = &app.wifi.msg {
                    act = draw_steps(ui, m, WINDOW_ACTS);
                }
            }
            if let Some(a) = act {
                run_act(app, a);
            }
        });
    if !open {
        close(app, ctx);
    }
}

/// The buttons the Wi-Fi window runs itself ([`run_act`]).
pub const WINDOW_ACTS: &[Act] = &[
    Act::Doctor,
    Act::Retry,
    Act::ConfirmOld,
    Act::KnownPhones,
    Act::PairCode,
    Act::OlderWay,
    Act::Recheck,
];

/// A message's next steps drawn: each instruction as words, each button the
/// context supports as a button; the button pressed, if one was.
pub fn draw_steps(ui: &mut Ui, m: &Msg, supports: &[Act]) -> Option<Act> {
    let mut out = None;
    ui.horizontal_wrapped(|ui| {
        for s in m.steps() {
            if let nextstep::Step::Do(a) = s
                && supports.contains(&a)
                && ui.button(a.label()).clicked()
            {
                out = Some(a);
            }
        }
    });
    for s in m.steps() {
        if let nextstep::Step::Say(t) = s {
            ui.add(egui::Label::new(RichText::new(t).weak()).wrap());
        }
    }
    out
}

/// A step's button pressed in the Wi-Fi window.
pub fn run_act(app: &mut App, a: Act) {
    match a {
        Act::Doctor => {
            let phone = app.wifi.last_known.as_ref().map(KnownPhone::id);
            if phone.is_none() {
                app.wifi.doctor.addr = app.wifi.connect_addr.trim().to_owned();
            }
            super::doctor::open_for(app, phone);
        }
        Act::Retry => match app.wifi.last_known.clone() {
            Some(k) => connect_known(app, &k),
            None => connect_typed(app),
        },
        Act::ConfirmOld => {
            let addr = match &app.wifi.last_known {
                Some(k) => k.last_addr.clone(),
                None => wifi::typed_addr(&app.wifi.connect_addr).ok(),
            };
            if let Some(a) = addr {
                app.wifi.claimed_old.insert(a);
            }
            run_act(app, Act::Retry);
        }
        Act::KnownPhones => {
            app.wifi.tab = WifiTab::Known;
            open(app);
        }
        Act::PairCode => app.wifi.tab = WifiTab::Code,
        Act::OlderWay => app.wifi.tab = WifiTab::Tcpip,
        Act::Recheck => app.wifi.doctor.want_read = true,
        // (drawn where they are handled: the companion tab, Fetch APK)
        Act::PairKey
        | Act::CompanionTab
        | Act::CancelPairing
        | Act::FetchAgain
        | Act::InstallTool
        | Act::SignIn
        | Act::ReadTerms
        | Act::ExportFromPhone
        | Act::AcceptSigner
        | Act::OpenPhonePage => {}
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
                    "The ADB server's network discovery (mDNS) is off ({why}): the phone can't be found by itself. Next: use \"Pairing code\" and type the address instead. (Update platform-tools - `adb mdns check` tells - and see that ADB_MDNS is not 0.)"
                ),
            );
            false
        }
        Some(Err(e)) => {
            super::error_label(
                ui,
                &format!(
                    "The ADB server's mDNS did not answer: {e}. Next: open the Connection doctor tab (it can restart the adb server), or type the phone's address in \"Pairing code\"."
                ),
            );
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
        super::error_label(
            ui,
            &format!(
                "{e} Next: pair with \"Pairing code\" instead (no QR code needed), or close this window and open it again."
            ),
        );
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
        Err(e) => return failed(app, Msg::InputNeeded(e.to_owned())),
    };
    let code = Secret::pairing_code(&app.wifi.pair_code);
    wipe(&mut app.wifi.pair_code);
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(code_id()));
    let code = match code {
        Ok(c) => c,
        Err(e) => return failed(app, Msg::InputNeeded(format!("Not paired: {e}"))),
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
    let pal = crate::theme::palette(ui.ctx());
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
    let mut doctor_for: Option<String> = None;
    let mut allow_plain: Option<usize> = None;
    let mut pair_tab = false;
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
                (Some(e), _) if e.state.usable() => nextstep::RowState::Connected,
                (Some(e), _) => nextstep::RowState::Listed(e.state.label().to_owned()),
                (None, Some(s)) => nextstep::RowState::OnNetwork(s.addr.to_string()),
                (None, None) if app.wifi.watch.get(&k.id()).is_some_and(|w| w.wanted) => {
                    nextstep::RowState::Lost
                }
                (None, None) => nextstep::RowState::NotSeen,
            };
            ui.label(RichText::new(status.words()).small());
            // TLS first: what a phone reached with adb tcpip is held to, and
            // the proposal to switch when TLS can run (review net-2 Part B)
            if k.tcpip {
                let plain_now = entry
                    .as_ref()
                    .is_some_and(|e| e.state.usable() && security(app, &e.serial).plain());
                let plan = crate::tlsplan::plan(
                    k.sdk,
                    crate::netlink::detect::LinkKind::Wifi,
                    false,
                );
                if let Some(p) = crate::tlsplan::proposal(
                    k.sdk,
                    crate::netlink::detect::LinkKind::Wifi,
                    plain_now || k.plain_ok,
                ) {
                    ui.add(egui::Label::new(RichText::new(p).color(pal.ok)).wrap());
                    if ui.button("Switch to Wireless debugging (pair it)").clicked() {
                        pair_tab = true;
                    }
                }
                if k.plain_ok {
                    ui.label(RichText::new("adb tcpip allowed for this phone (not encrypted).").small());
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new("Reached with adb tcpip (not encrypted): it is not connected again by itself - Wireless debugging comes first.")
                                .small(),
                        )
                        .wrap(),
                    );
                    if let crate::tlsplan::Plan::PlainAllowed { why } = &plan {
                        ui.add(
                            egui::Label::new(
                                RichText::new(crate::tlsplan::warning(why)).small().color(pal.bad),
                            )
                            .wrap(),
                        );
                        if ui.button("Allow adb tcpip for this phone (not encrypted)").clicked() {
                            allow_plain = Some(i);
                        }
                    }
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("Connection doctor")
                    .on_hover_text("Which link it is on, whether Wireless debugging works, why not, and the next step")
                    .clicked()
                {
                    doctor_for = Some(k.id());
                }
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
    if let Some(id) = doctor_for {
        super::doctor::open_for(app, Some(id));
    }
    if let Some(i) = allow_plain
        && let Some(k) = app.settings.wifi_phones.get_mut(i)
    {
        k.plain_ok = true;
    }
    if pair_tab {
        app.wifi.tab = WifiTab::Code;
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
    // connected phones nothing remembered vouches for: the user's word is
    // what makes them known (review net-1 N1)
    let loose: Vec<(String, String)> =
        app.devices
            .iter()
            .filter(|e| {
                e.state.usable()
                    && app.wifi.origin.get(&e.serial).is_some_and(|o| {
                        !o.verified && o.new_phone && o.reached.hw_serial.is_some()
                    })
            })
            .map(|e| (e.serial.clone(), phone_label(&e.model, &e.serial)))
            .collect();
    let mut remember_now = None;
    if !loose.is_empty() {
        ui.add_space(6.0);
        ui.label(
            "Connected, not verified (nothing proves these are the phones they say they are):",
        );
        for (serial, name) in &loose {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{name}  ·  {serial}"));
                if ui
                    .button("This is my phone: remember it")
                    .on_hover_text("Keeps its serial and the hash of its Android ID, so a look-alike is caught from now on. Only press it for a phone you know is yours.")
                    .clicked()
                {
                    remember_now = Some(serial.clone());
                }
            });
        }
    }
    if let Some(s) = remember_now {
        remember_connected(app, &s);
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
                            ..Default::default()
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
        "For Android 10 and older, where Wireless debugging does not exist: the phone is connected by USB now and on the same Wi-Fi as this computer. It is switched to listen on the network, then connected over Wi-Fi; the cable can go after. On Android 11 and newer this is not offered: Wireless debugging (QR code or pairing code) is designed to be encrypted (buddy cannot confirm it) and is the way.",
    );
    let pal = crate::theme::palette(ui.ctx());
    ui.label(
        RichText::new(
            "Careful: adb tcpip is not encrypted, and the phone does not prove itself to this computer. Everything sent over it - files, typed text, an unlock PIN - can be read by a device on the network, and such a device can pretend to be the phone or take the connection over. The phone also accepts ADB connections on this port from the whole network until it restarts (it asks \"Allow USB debugging?\" for a computer it does not know - allow only your own). Use it only on a network you trust - not on a hotspot or a Wi-Fi shared with strangers - and switch back to USB when done. Wireless debugging (QR code or pairing code) is designed to be encrypted (buddy cannot confirm it): prefer it where the phone has it.",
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
        let allowed = super::plainway::card(app, ui, crate::netlink::detect::LinkKind::Wifi);
        if ui
            .add_enabled(
                !busy && allowed,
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
