//! Wireless debugging (0.2.0): pairing by QR code or pairing code (Android
//! 11+), discovery through the adb server's mDNS, connecting, reconnecting
//! known phones after a drop or an address change, and the classic `adb
//! tcpip` for older phones. Everything here that talks to the server runs
//! on workers ([`crate::jobs::Jobs::spawn`]); the window (`ui::wifi`) only
//! starts it and reads the [`WifiEvent`]s.
//!
//! - Nothing of our own goes on the network (SPEC section 1): the adb
//!   server pairs, discovers (its mDNS) and connects.
//! - A pairing code or QR password is a [`Secret`]: never logged, never
//!   saved, overwritten when dropped; a QR password is made by the system's
//!   CSPRNG (ring's `SystemRandom`) and used for one pairing.
//! - Known phones are remembered by their GUID (`adb-<serial>-<random>`) or
//!   their own serial (`ro.serialno`), never by an address: the last
//!   address is a hint, and whatever answers there is checked to be the
//!   phone before it counts as one.
//! - Addresses are logged as serials are: hashed ([`crate::logfile::serial`]).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use buddy_adb::wifi::{ConnectError, MdnsService, MdnsStatus, Secret, ServiceKind};
use buddy_adb::{Adb, AdbError, Cancel, Ctl, DeviceState, Transport};
use buddy_device::Device;
use serde::{Deserialize, Serialize};

use crate::jobs::{DeviceKey, Event, Jobs};

/// A pairing waits this long (the user may still be scanning or typing on
/// the phone; the server waits for the phone's answer).
pub const PAIR_DEADLINE: Duration = Duration::from_secs(45);
/// A connect (an address that does not answer takes the server a while).
pub const CONNECT_DEADLINE: Duration = Duration::from_secs(20);
/// The new transport is looked for this long after a connect.
pub const LISTED_WITHIN: Duration = Duration::from_secs(8);
/// The server's mDNS is asked this often while the panel is open.
pub const MDNS_EVERY: Duration = Duration::from_secs(2);
/// A Wi-Fi phone's signal is read this often.
pub const SIGNAL_EVERY: Duration = Duration::from_secs(30);
/// After `tcpip:` adbd restarts: the connect is tried for this long.
pub const TCPIP_WITHIN: Duration = Duration::from_secs(15);

/// A phone this computer was connected to over Wi-Fi (settings.json).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KnownPhone {
    /// Its own serial (`ro.serialno`).
    pub serial: String,
    /// Its wireless-debugging GUID (`adb-<serial>-<random>`; Android 11+):
    /// the key where it has one.
    pub guid: Option<String>,
    /// Its model, to name it.
    pub model: String,
    /// Where it was reached last (`ip:port`): a hint, never its key.
    pub last_addr: Option<String>,
    /// Connected again when the connection drops (while the window is
    /// open).
    pub reconnect: bool,
    /// Reached through `adb tcpip` (no pairing; until the phone restarts).
    pub tcpip: bool,
    /// Its id in the local cache (a hash: buddy_cache::device_id), once its
    /// cache was opened - Forget forgets that cache, by this id only.
    pub cache_id: Option<String>,
}

impl KnownPhone {
    /// The key: the GUID, else the serial.
    pub fn id(&self) -> String {
        self.guid.clone().unwrap_or_else(|| self.serial.clone())
    }

    /// Whether it can be kept: a serial as the server's are, a GUID and an
    /// address that are ones, and - without a GUID - a serial that is the
    /// phone's alone (never a placeholder like 0123456789ABCDEF).
    pub fn valid(&self) -> bool {
        buddy_adb::devices::valid_serial(&self.serial)
            && self.model.len() <= 64
            && self
                .guid
                .as_deref()
                .is_none_or(buddy_adb::wifi::valid_instance_name)
            && self
                .last_addr
                .as_deref()
                .is_none_or(|a| buddy_adb::wifi::parse_addr(a).is_some())
            && (self.guid.is_some() || !buddy_adb::devices::placeholder_serial(&self.serial))
            && self.cache_id.as_deref().is_none_or(|c| {
                c.len() == 32 && c.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
    }
}

/// The QR code buddy shows: a service name and a password the phone
/// announces back over mDNS once it scanned them. One pairing each.
pub struct QrPairing {
    pub name: String,
    pub password: Secret,
    /// Dark modules, row by row, `size` × `size` (no quiet zone).
    pub modules: Vec<bool>,
    pub size: usize,
    pub made: Instant,
}

impl std::fmt::Debug for QrPairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "QrPairing({}, <password hidden>)", self.name)
    }
}

/// `WIFI:T:ADB;S:<name>;P:<password>;;` - what Android's "Pair device with
/// QR code" reads (the Wi-Fi QR format, type ADB). Name and password are
/// letters, digits and dashes only: nothing to escape.
pub fn qr_payload(name: &str, password: &Secret) -> String {
    format!("WIFI:T:ADB;S:{name};P:{};;", password.expose())
}

const ALNUM: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// `n` letters and digits from the system's CSPRNG (rejection sampling: no
/// bias).
pub fn random_alnum(n: usize) -> Result<String, String> {
    use ring::rand::SecureRandom;
    let rng = ring::rand::SystemRandom::new();
    let mut out = String::with_capacity(n);
    let mut buf = [0u8; 64];
    while out.len() < n {
        rng.fill(&mut buf)
            .map_err(|_| "the system's random generator failed".to_owned())?;
        for &b in &buf {
            // (248 = 4 × 62: the bytes above would favour the first chars)
            if b < 248 && out.len() < n {
                out.push(ALNUM[(b % 62) as usize] as char);
            }
        }
    }
    Ok(out)
}

/// A new QR pairing: `buddy-<10>` as the service name, 16 random letters
/// and digits (about 95 bits) as the password.
pub fn new_qr() -> Result<QrPairing, String> {
    let name = format!("buddy-{}", random_alnum(10)?);
    let password = Secret::password(&random_alnum(16)?).map_err(str::to_owned)?;
    let payload = qr_payload(&name, &password);
    let qr = qrcodegen::QrCode::encode_text(&payload, qrcodegen::QrCodeEcc::Medium)
        .map_err(|e| format!("the QR code could not be made: {e}"))?;
    // (the payload's copy goes: only the Secret keeps the password)
    let mut p = payload.into_bytes();
    p.iter_mut().for_each(|c| *c = 0);
    std::hint::black_box(&p);
    let size = qr.size() as usize;
    let mut modules = Vec::with_capacity(size * size);
    for y in 0..size as i32 {
        for x in 0..size as i32 {
            modules.push(qr.get_module(x, y));
        }
    }
    Ok(QrPairing {
        name,
        password,
        modules,
        size,
        made: Instant::now(),
    })
}

/// A phone reached over the network, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reached {
    /// The transport's serial (`ip:port` or `adb-…._adb-tls-connect._tcp`).
    pub serial: String,
    /// The phone's own serial, read from it (None while it waits for the
    /// USB debugging question on the phone: `adb tcpip`).
    pub hw_serial: Option<String>,
    pub model: String,
    pub guid: Option<String>,
    /// The `ip:port` it was reached at, where known.
    pub addr: Option<String>,
    /// It waits for "Allow USB debugging?" on the phone.
    pub unauthorized: bool,
}

/// A pairing that succeeded, and whether the phone is connected after.
#[derive(Clone, Debug)]
pub struct PairDone {
    pub guid: Option<String>,
    pub reached: Option<Reached>,
    /// Why it is not connected yet (said to the user).
    pub note: Option<String>,
}

#[derive(Debug)]
pub enum WifiEvent {
    /// What the server's mDNS sees (and, asked now and then, whether it
    /// runs).
    Mdns {
        status: Option<Result<MdnsStatus, String>>,
        services: Result<Vec<MdnsService>, String>,
    },
    Paired {
        seq: u64,
        result: Result<PairDone, String>,
    },
    Connected {
        seq: u64,
        result: Result<Reached, String>,
    },
    Disconnected {
        serial: String,
        result: Result<(), String>,
    },
    /// `adb tcpip` switched and connected (or why not).
    Tcpip {
        seq: u64,
        result: Result<Reached, String>,
    },
    /// `usb:` sent (adbd listens on USB only again).
    Usb {
        serial: String,
        result: Result<String, String>,
    },
    /// A known phone's reconnect try (its id).
    Reconnect {
        id: String,
        result: Result<Reached, String>,
    },
    Signal {
        key: DeviceKey,
        rssi: Option<i32>,
    },
}

fn send(jobs: &Jobs, ev: WifiEvent, cancel: Option<&Cancel>) -> bool {
    jobs.send(Event::Wifi(ev), cancel)
}

fn masked(addr: &str) -> String {
    crate::logfile::serial(addr)
}

/// Follows the server's mDNS while `cancel` is not set: its services every
/// [`MDNS_EVERY`] (sent when they change), whether it runs now and then.
pub fn start_mdns(jobs: &Jobs, adb: Adb, cancel: Cancel) {
    jobs.spawn("wifi-mdns", move |jobs| {
        let mut last: Option<Result<Vec<MdnsService>, String>> = None;
        let mut n = 0u32;
        while !cancel.is_cancelled() {
            let ctl = Ctl::timeout(Duration::from_secs(5)).with_cancel(&cancel);
            // (whether it runs: at first, then every tenth time)
            let status = n
                .is_multiple_of(10)
                .then(|| adb.mdns_check(&ctl).map_err(|e| e.to_string()));
            n = n.wrapping_add(1);
            if matches!(status, Some(Err(_))) && cancel.is_cancelled() {
                break;
            }
            let services = adb
                .mdns_services(&ctl)
                .map_err(|e| e.to_string())
                .map(|mut v| {
                    v.sort();
                    v
                });
            if cancel.is_cancelled() {
                break;
            }
            if status.is_some() || last.as_ref() != Some(&services) {
                if let Ok(v) = &services {
                    log::debug!("wifi: mDNS sees {} service(s)", v.len());
                }
                last = Some(services.clone());
                if !send(jobs, WifiEvent::Mdns { status, services }, Some(&cancel)) {
                    break;
                }
            }
            let t = Instant::now();
            while t.elapsed() < MDNS_EVERY && !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

/// Pairs (by the phone's `ip:port` or a pairing service's name), then
/// connects: the server's own mDNS connect is waited for, else the connect
/// service with the GUID is looked up and connected.
pub fn pair(jobs: &Jobs, adb: Adb, seq: u64, code: Secret, addr: String, cancel: Cancel) {
    jobs.spawn("wifi-pair", move |jobs| {
        log::info!("wifi: pairing with {}", masked(&addr));
        let ctl = Ctl::timeout(PAIR_DEADLINE).with_cancel(&cancel);
        let result = adb
            .pair(&code, &addr, &ctl)
            .map_err(|e| e.to_string())
            .map(|p| after_pairing(&adb, p.guid, &cancel));
        drop(code);
        match &result {
            Ok(p) => log::info!(
                "wifi: paired ({}), {}",
                p.guid.as_deref().map_or("no GUID".into(), masked),
                if p.reached.is_some() {
                    "connected"
                } else {
                    "not connected yet"
                }
            ),
            Err(e) => log::info!("wifi: pairing failed: {e}"),
        }
        send(jobs, WifiEvent::Paired { seq, result }, None);
    });
}

// gui-worker: called from the wifi-pair job only
fn after_pairing(adb: &Adb, guid: Option<String>, cancel: &Cancel) -> PairDone {
    let Some(g) = guid.clone() else {
        return PairDone {
            guid,
            reached: None,
            note: Some(
                "Paired. To connect, enter the phone's IP address & port from its Wireless debugging screen."
                    .into(),
            ),
        };
    };
    let t = Instant::now();
    let service_serial = format!("{g}.{}", buddy_adb::wifi::CONNECT_TYPE);
    // (without the server's mDNS the phone is not found: a short wait for
    // its own connect only)
    let mdns = matches!(
        adb.mdns_check(&Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel)),
        Ok(MdnsStatus::Available(_))
    );
    let within = if mdns {
        LISTED_WITHIN
    } else {
        Duration::from_secs(2)
    };
    while t.elapsed() < within && !cancel.is_cancelled() {
        let ctl = Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel);
        // (the server connects by itself through its mDNS)
        // (a platform-tools build may end the mDNS serial with the name's
        // dot: the same transport - review 0.2.0 correctness I4)
        if let Ok(list) = adb.devices(&ctl)
            && let Some(listed) = list
                .iter()
                .find(|e| e.serial.trim_end_matches('.') == service_serial)
            && let Ok(r) = reached(adb, &listed.serial, None, Some(&g), None, cancel)
        {
            return PairDone {
                guid,
                reached: Some(r),
                note: None,
            };
        }
        if let Ok(services) = adb.mdns_services(&ctl)
            && let Some(s) = services
                .iter()
                .find(|s| s.kind == ServiceKind::Connect && s.name == g)
        {
            let addr = s.addr.to_string();
            let serial_hint = buddy_adb::wifi::serial_in_guid(&g).map(str::to_owned);
            return match connect_checked(adb, &addr, serial_hint.as_deref(), Some(&g), cancel) {
                Ok(r) => PairDone {
                    guid,
                    reached: Some(r),
                    note: None,
                },
                Err(e) => PairDone {
                    guid,
                    reached: None,
                    note: Some(format!("Paired, but not connected: {e}")),
                },
            };
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    PairDone {
        guid,
        reached: None,
        note: Some(
            "Paired, but the phone was not found on the network (the ADB server's mDNS): enter its IP address & port from the Wireless debugging screen to connect."
                .into(),
        ),
    }
}

/// Connects to `addr` (`ip:port`); `expect`: the phone's own serial it
/// must have (a known phone), else it is let go again.
pub fn connect(
    jobs: &Jobs,
    adb: Adb,
    seq: u64,
    addr: String,
    expect: Option<String>,
    guid: Option<String>,
) {
    jobs.spawn("wifi-connect", move |jobs| {
        log::info!("wifi: connecting to {}", masked(&addr));
        let cancel = Cancel::new();
        let result = connect_checked(&adb, &addr, expect.as_deref(), guid.as_deref(), &cancel);
        if let Err(e) = &result {
            log::info!("wifi: not connected: {e}");
        }
        send(jobs, WifiEvent::Connected { seq, result }, None);
    });
}

/// `host:connect`, the transport waited for, then checked: its own serial
/// read (and compared with `expect`). A different phone at a known
/// phone's old address is disconnected again.
// gui-worker: called from wifi jobs only
pub fn connect_checked(
    adb: &Adb,
    addr: &str,
    expect: Option<&str>,
    guid: Option<&str>,
    cancel: &Cancel,
) -> Result<Reached, String> {
    // (the address in its normal form: what the server lists and what
    // `host:connect` takes - review wifi F7)
    let addr = buddy_adb::wifi::parse_addr(addr).map_or_else(|| addr.to_owned(), |a| a.to_string());
    let addr = addr.as_str();
    let ctl = Ctl::timeout(CONNECT_DEADLINE).with_cancel(cancel);
    // (a transport adb keeps for it but lost - offline - goes first: a
    // connect would only say "already connected")
    if let Ok(list) = adb.devices(&ctl)
        && list
            .iter()
            .any(|e| e.serial == addr && e.state == DeviceState::Offline)
    {
        let _ = adb.disconnect(addr, &ctl);
    }
    adb.connect(addr, &ctl).map_err(|e| match e {
        ConnectError::Adb(AdbError::Cancelled) => "cancelled".to_owned(),
        e => e.to_string(),
    })?;
    reached(adb, addr, expect, guid, Some(addr), cancel)
}

/// The transport `serial` waited for in the list, then read.
// gui-worker: called from wifi jobs only
fn reached(
    adb: &Adb,
    serial: &str,
    expect: Option<&str>,
    guid: Option<&str>,
    addr: Option<&str>,
    cancel: &Cancel,
) -> Result<Reached, String> {
    let t = Instant::now();
    let entry = loop {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let ctl = Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel);
        let list = adb.devices(&ctl).map_err(|e| e.to_string())?;
        if let Some(e) = list.iter().find(|e| e.serial == serial)
            && (e.state.usable() || e.state == DeviceState::Unauthorized)
        {
            break e.clone();
        }
        if t.elapsed() > LISTED_WITHIN {
            return Err("connected, but the phone did not come up in the ADB server's list".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    if entry.state == DeviceState::Unauthorized {
        return Ok(Reached {
            serial: serial.to_owned(),
            hw_serial: expect.map(str::to_owned),
            model: entry.model.replace('_', " "),
            guid: guid.map(str::to_owned),
            addr: addr.map(str::to_owned),
            unauthorized: true,
        });
    }
    let ctl = Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel);
    let dev = Device::open(adb, &entry.transport(), &ctl).map_err(|e| e.to_string())?;
    let p = buddy_device::info::props(&dev, &["ro.serialno", "ro.product.model"])
        .map_err(|e| e.to_string())?;
    let hw = p[0].1.trim().to_owned();
    if let Some(want) = expect
        && !hw.is_empty()
        && hw != want
    {
        // (another phone answers at the old address: not the known one)
        let _ = adb.disconnect(serial, &ctl);
        return Err(
            "another phone answers at this address (its serial is not the one remembered): it was disconnected again"
                .into(),
        );
    }
    Ok(Reached {
        serial: serial.to_owned(),
        hw_serial: (!hw.is_empty()).then_some(hw),
        model: buddy_adb::text::clean_line(p[1].1.trim(), 40),
        guid: guid.map(str::to_owned),
        addr: addr.map(str::to_owned),
        unauthorized: false,
    })
}

/// Lets a network phone go (`host:disconnect:<serial>`).
pub fn disconnect(jobs: &Jobs, adb: Adb, serial: String) {
    jobs.spawn("wifi-disconnect", move |jobs| {
        log::info!("wifi: disconnecting {}", masked(&serial));
        let result = adb
            .disconnect(&serial, &Ctl::timeout(Duration::from_secs(10)))
            .map_err(|e| e.to_string());
        send(jobs, WifiEvent::Disconnected { serial, result }, None);
    });
}

/// A known phone again: by its GUID's connect service where the server's
/// mDNS sees it (wherever its address is now), else at its last address -
/// and checked to be that phone either way.
pub fn reconnect(jobs: &Jobs, adb: Adb, known: KnownPhone) {
    let aborted_id = known.id();
    jobs.spawn_or(
        "wifi-reconnect",
        move |jobs| {
            let cancel = Cancel::new();
            let id = known.id();
            let result = reconnect_now(&adb, &known, &cancel);
            match &result {
                Ok(_) => log::info!("wifi: {} reconnected", masked(&id)),
                Err(e) => log::debug!("wifi: {} not reconnected: {e}", masked(&id)),
            }
            send(jobs, WifiEvent::Reconnect { id, result }, None);
        },
        move |jobs| {
            // (a try that panicked or never ran: the next one may start -
            // review 020-robustness I4)
            jobs.post(Event::Wifi(WifiEvent::Reconnect {
                id: aborted_id,
                result: Err("the reconnect ended by an internal error".into()),
            }));
        },
    );
}

// gui-worker: called from the wifi-reconnect job only
fn reconnect_now(adb: &Adb, k: &KnownPhone, cancel: &Cancel) -> Result<Reached, String> {
    let ctl = Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel);
    if let Some(g) = &k.guid {
        // (the server may have connected it by itself)
        let by_name = format!("{g}.{}", buddy_adb::wifi::CONNECT_TYPE);
        if let Ok(list) = adb.devices(&ctl)
            && list.iter().any(|e| e.serial == by_name && e.state.usable())
        {
            return reached(adb, &by_name, Some(&k.serial), Some(g), None, cancel);
        }
        match adb.mdns_services(&ctl) {
            Ok(services) => {
                if let Some(s) = services
                    .iter()
                    .find(|s| s.kind == ServiceKind::Connect && &s.name == g)
                {
                    return connect_checked(
                        adb,
                        &s.addr.to_string(),
                        Some(&k.serial),
                        Some(g),
                        cancel,
                    );
                }
                // (announced nowhere: the last address is still worth a try
                // only when mDNS did not run - it says where it is)
            }
            Err(e) => log::debug!("wifi: no mDNS answer ({e})"),
        }
    }
    let addr = k
        .last_addr
        .clone()
        .ok_or_else(|| "not found on the network".to_owned())?;
    if k.guid.is_some() && matches!(adb.mdns_check(&ctl), Ok(MdnsStatus::Available(_))) {
        return Err("not found on the network (Wireless debugging off, or the phone away)".into());
    }
    connect_checked(adb, &addr, Some(&k.serial), k.guid.as_deref(), cancel)
}

/// The classic `adb tcpip` for a phone on USB: its Wi-Fi address read,
/// `tcpip:<port>`, then connected (adbd restarts first).
pub fn tcpip(jobs: &Jobs, adb: Adb, seq: u64, key: DeviceKey, port: u16) {
    jobs.spawn("wifi-tcpip", move |jobs| {
        let result = tcpip_now(&adb, &key, port);
        if let Err(e) = &result {
            log::info!("wifi: adb tcpip not done: {e}");
        }
        send(jobs, WifiEvent::Tcpip { seq, result }, None);
    });
}

// gui-worker: called from the wifi-tcpip job only
fn tcpip_now(adb: &Adb, key: &DeviceKey, port: u16) -> Result<Reached, String> {
    let t = Transport {
        serial: key.serial.clone(),
        transport_id: key.transport_id,
    };
    let ctl = Ctl::timeout(Duration::from_secs(10));
    let dev = Device::open(adb, &t, &ctl).map_err(|e| e.to_string())?;
    let hw = buddy_device::info::props(&dev, &["ro.serialno"])
        .map_err(|e| e.to_string())?
        .remove(0)
        .1;
    let ip = buddy_device::wifi::ip(&dev, &ctl)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            "the phone has no Wi-Fi address: connect it to the same Wi-Fi as this computer first"
                .to_owned()
        })?;
    let addr = SocketAddr::new(ip, port).to_string();
    log::info!(
        "wifi: adb tcpip on {} (port {port}), then {}",
        crate::logfile::serial(&key.serial),
        masked(&addr)
    );
    adb.tcpip(&t, port, &ctl).map_err(|e| e.to_string())?;
    // (adbd restarts: the port answers after a moment)
    let started = Instant::now();
    let cancel = Cancel::new();
    loop {
        match connect_checked(adb, &addr, Some(hw.trim()), None, &cancel) {
            Ok(r) => return Ok(r),
            Err(e) if started.elapsed() > TCPIP_WITHIN => {
                return Err(format!("switched to TCP, but {addr} did not answer: {e}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// `usb:` on a phone in `adb tcpip` mode (sent over its network transport
/// or its USB one): adbd stops listening on the network.
pub fn back_to_usb(jobs: &Jobs, adb: Adb, key: DeviceKey) {
    jobs.spawn("wifi-usb", move |jobs| {
        let t = Transport {
            serial: key.serial.clone(),
            transport_id: key.transport_id,
        };
        let ctl = Ctl::timeout(Duration::from_secs(10));
        let result = adb.usb(&t, &ctl).map_err(|e| e.to_string());
        if result.is_ok() && buddy_adb::wifi::is_wireless_serial(&key.serial) {
            // (its network transport is gone with it)
            let _ = adb.disconnect(&key.serial, &ctl);
        }
        send(
            jobs,
            WifiEvent::Usb {
                serial: key.serial,
                result,
            },
            None,
        );
    });
}

/// A Wi-Fi phone's signal (opened phones only).
pub fn signal(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("wifi-signal", move |jobs| {
        let rssi = buddy_device::wifi::rssi(&dev).ok().flatten();
        send(jobs, WifiEvent::Signal { key, rssi }, None);
    });
}

/// Whether a transport is a network one.
pub fn is_wireless(serial: &str) -> bool {
    buddy_adb::wifi::is_wireless_serial(serial)
}

/// A typed `ip:port` (`192.168.1.20:41234`), or why not.
pub fn typed_addr(s: &str) -> Result<String, &'static str> {
    let s = s.trim();
    if s.is_empty() {
        return Err("enter the IP address and port, e.g. 192.168.1.20:41234");
    }
    match buddy_adb::wifi::parse_addr(s) {
        Some(a) => Ok(a.to_string()),
        None if !s.contains(':') => {
            Err("the port is missing: IP address:port, e.g. 192.168.1.20:41234")
        }
        None => Err("not an IP address and port, e.g. 192.168.1.20:41234"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_payload_is_androids() {
        let p = Secret::password("Abc123def456ghi7").unwrap();
        assert_eq!(
            qr_payload("buddy-AbCdEf1234", &p),
            "WIFI:T:ADB;S:buddy-AbCdEf1234;P:Abc123def456ghi7;;"
        );
    }

    #[test]
    fn a_new_qr_is_random_and_scannable_sized() {
        let a = new_qr().unwrap();
        let b = new_qr().unwrap();
        assert_ne!(a.name, b.name);
        assert_ne!(a.password.expose(), b.password.expose());
        assert!(a.name.starts_with("buddy-") && a.name.len() == 16);
        assert_eq!(a.password.expose().len(), 16);
        assert!(buddy_adb::wifi::valid_instance_name(&a.name));
        assert!(
            a.password
                .expose()
                .bytes()
                .all(|c| c.is_ascii_alphanumeric())
        );
        // version 4 at most (33 modules): large enough to read from a screen
        assert!(a.size >= 21 && a.size <= 33, "{}", a.size);
        assert_eq!(a.modules.len(), a.size * a.size);
        // the finder pattern's corner is dark, the one inside it light
        assert!(a.modules[0] && !a.modules[a.size + 1]);
        assert!(!format!("{a:?}").contains(a.password.expose()));
    }

    #[test]
    fn the_qr_holds_the_payload() {
        // the same text encoded by the reference encoder at the same level
        // gives the same modules: what is drawn is the payload
        let q = new_qr().unwrap();
        let again = qrcodegen::QrCode::encode_text(
            &qr_payload(&q.name, &q.password),
            qrcodegen::QrCodeEcc::Medium,
        )
        .unwrap();
        assert_eq!(again.size() as usize, q.size);
        for y in 0..q.size {
            for x in 0..q.size {
                assert_eq!(
                    again.get_module(x as i32, y as i32),
                    q.modules[y * q.size + x]
                );
            }
        }
    }

    #[test]
    fn random_is_spread() {
        let s = random_alnum(6200).unwrap();
        let mut n = [0u32; 62];
        for c in s.bytes() {
            n[ALNUM.iter().position(|&a| a == c).unwrap()] += 1;
        }
        // (100 expected each; a biased draw or a stuck generator falls out)
        assert!(n.iter().all(|&k| (40..=180).contains(&k)), "{n:?}");
    }

    #[test]
    fn known_phones_are_checked() {
        let mut k = KnownPhone {
            serial: "R58M12345".into(),
            guid: Some("adb-R58M12345-AbCdEf".into()),
            model: "Pixel 8".into(),
            last_addr: Some("192.168.1.20:37123".into()),
            reconnect: true,
            tcpip: false,
            cache_id: None,
        };
        assert!(k.valid());
        assert_eq!(k.id(), "adb-R58M12345-AbCdEf");
        k.last_addr = Some("not an address".into());
        assert!(!k.valid());
        k.last_addr = None;
        k.guid = None;
        assert_eq!(k.id(), "R58M12345");
        k.serial = "0123456789ABCDEF".into();
        assert!(!k.valid(), "a placeholder serial alone is no key");
        k.serial = "a b".into();
        assert!(!k.valid());
    }

    #[test]
    fn typed_addresses() {
        assert_eq!(
            typed_addr(" 192.168.1.20:41234 ").unwrap(),
            "192.168.1.20:41234"
        );
        assert!(typed_addr("192.168.1.20").unwrap_err().contains("port"));
        assert!(typed_addr("").is_err());
        assert!(typed_addr("host:transport-id:1").is_err());
    }
}
