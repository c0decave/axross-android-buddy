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
/// After `tcpip:` adbd restarts: the connect is tried for this long (each
/// try gets what is left of it, never more).
pub const TCPIP_WITHIN: Duration = Duration::from_secs(15);
/// A known phone is reconnected by itself this many times after a drop;
/// then it is left to the user (review wifi F6).
pub const MAX_RECONNECT_TRIES: u32 = 20;
/// A QR code is shown for this long (the password serves one pairing, and
/// is not left on screen for good).
pub const QR_LIFETIME: Duration = Duration::from_secs(180);

/// Whether an address could be a phone on a local network: private,
/// link-local, shared (carrier-grade NAT, as VPN overlays use) or loopback.
/// A pairing service announced from a public address is not one this
/// computer pairs with (review wifi F11).
pub fn plausible_peer(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(a) => {
            a.is_private()
                || a.is_link_local()
                || a.is_loopback()
                || (a.octets()[0] == 100 && (64..128).contains(&a.octets()[1]))
        }
        std::net::IpAddr::V6(a) => {
            let s = a.segments();
            a.is_loopback() || (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xfe00) == 0xfc00
        }
    }
}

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
    /// A hash of the phone's Android ID, taken when it was first reached
    /// ([`proof_of`]). A phone is only taken for this one when it answers
    /// with the same: its serial is public (it is in its mDNS name), the
    /// Android ID is readable only through a session this computer's key
    /// was accepted for - a consistency check against a look-alike, not an
    /// authentication (docs/PHONES.md).
    pub proof: Option<String>,
    /// The networks this phone was reached on (hashes of the gateway's
    /// link-layer address, the Wi-Fi name and the prefix - never the names
    /// themselves; [`crate::hostnet::NetFacts::hash`]), the latest first,
    /// at most [`MAX_NETS`]. An automatic reconnect to the remembered
    /// address happens only on one of them: the same numbers on another
    /// network - every Android hotspot is 192.168.43.0/24 - are not it
    /// (review net-1 N6). A click can override.
    pub nets: Vec<String>,
    /// The phone's Bluetooth address, where it was reached over a Bluetooth
    /// network and the system showed the peer's (the link layer's, which is
    /// authenticated by the pairing): a device that answers on a Bluetooth
    /// network with another one is not it (review net-1 N4).
    pub bt_addr: Option<String>,
    /// The phone's Android API level, as last read (30 is Android 11, the
    /// first with Wireless debugging): what decides whether plaintext may
    /// ever be offered for it ([`crate::tlsplan`]).
    pub sdk: Option<u32>,
    /// The user opted this phone in to `adb tcpip` (not encrypted), with the
    /// warning, because TLS was proven impossible for it. Without it a
    /// `tcpip` phone is never reconnected by itself: TLS is first.
    pub plain_ok: bool,
    /// This phone was reached over TLS (Wireless debugging) at least once:
    /// it has it. From then on a plain-adb answer at its address is never
    /// taken for the phone on a self-reported Android version
    /// ([`effective_sdk`], review net-5 R5-4).
    pub tls_seen: bool,
}

/// The most networks kept per phone.
pub const MAX_NETS: usize = 8;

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
            && self.proof.as_deref().is_none_or(|c| {
                c.len() == 64 && c.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
            && self.nets.len() <= MAX_NETS
            && self
                .nets
                .iter()
                .all(|n| n.len() == 64 && n.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            && self
                .bt_addr
                .as_deref()
                .is_none_or(|a| crate::hostnet::clean_mac(a).as_deref() == Some(a))
            && self.sdk.is_none_or(|s| (1..=200).contains(&s))
    }

    /// What a connect to this phone is held to. `by_click`: the user asked
    /// for it (a different network is the user's business); an automatic
    /// reconnect also needs the network to be one this phone was on.
    pub fn expect(&self, by_click: bool) -> Expect {
        Expect {
            serial: Some(self.serial.clone()),
            guid: self.guid.clone(),
            proof: self.proof.clone(),
            bt_addr: self.bt_addr.clone(),
            nets: if by_click {
                Vec::new()
            } else {
                self.nets.clone()
            },
            grant: None,
            sdk_claim: None,
            stored_sdk: self.sdk,
            tls_seen: self.tls_seen,
        }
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
    // (nothing to escape as long as both are letters, digits and dashes -
    // the Wi-Fi QR format's separators would otherwise need a backslash)
    debug_assert!(
        name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && password.expose().bytes().all(|c| c.is_ascii_alphanumeric())
    );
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

/// The proof kept of a phone: a hash of its Android ID (`settings get
/// secure android_id`), never the ID itself. None for an answer that is no
/// ID (empty, "null", too long).
pub fn proof_of(android_id: &str) -> Option<String> {
    let id = android_id.trim();
    if id.is_empty() || id == "null" || id.len() > 64 || !id.bytes().all(|c| c.is_ascii_graphic()) {
        return None;
    }
    let d = ring::digest::digest(
        &ring::digest::SHA256,
        format!("axross-android-buddy phone proof:{id}").as_bytes(),
    );
    Some(d.as_ref().iter().map(|b| format!("{b:02x}")).collect())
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
    /// The hash of its Android ID ([`proof_of`]), where it was read.
    pub proof: Option<String>,
    /// It was held against a remembered Android ID and gave that one (its
    /// serial matched too): this is the phone remembered, as far as a
    /// consistency check goes. False for a typed address, for a first
    /// contact and for a legacy entry without a proof (review net-1 N1,
    /// N2).
    pub checked: bool,
    /// The address is one the adb server's mDNS announces as a wireless
    /// debugging connect service (`_adb-tls-connect`): the connection is
    /// TLS. False for anything else - `adb tcpip`, an address nothing
    /// announced - which is taken as plaintext (review net-1 N3).
    pub tls: bool,
    /// The network it was reached on ([`crate::hostnet::NetFacts::hash`]),
    /// where this computer's network could be read.
    pub net: Option<String>,
    /// Its Bluetooth address, when the network is a Bluetooth one and the
    /// system's neighbour table shows the peer's.
    pub bt_addr: Option<String>,
    /// Its Android API level, where it was read.
    pub sdk: Option<u32>,
}

/// What every refusal of "this is not the phone remembered" starts with
/// ([`is_impostor`]).
pub const NOT_THE_PHONE: &str = "Not the phone remembered: ";

/// Whether a connect's error says what answered is not the phone expected
/// (not a link that failed): a reconnect to that address is not tried
/// again by itself (review net-1 N13).
pub fn is_impostor(error: &str) -> bool {
    error.starts_with(NOT_THE_PHONE)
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
    /// What the connection doctor found out ([`crate::doctor`]).
    Doctor {
        seq: u64,
        facts: Box<crate::doctor::Facts>,
    },
    /// A USB phone's Android API level (what decides whether plaintext may
    /// be offered for it: [`crate::tlsplan`]).
    Sdk {
        serial: String,
        sdk: Option<u32>,
    },
    /// The adb server stopped and started again (the doctor's button).
    ServerRestarted {
        result: Result<String, crate::nextstep::Msg>,
    },
}

/// Reads the Android API level of a USB phone.
pub fn read_sdk(jobs: &Jobs, adb: Adb, key: DeviceKey) {
    let aborted = key.serial.clone();
    jobs.spawn_or(
        "wifi-sdk",
        move |jobs| {
            let t = Transport {
                serial: key.serial.clone(),
                transport_id: key.transport_id,
            };
            // (read again before "unknown" stands - net-3 N4)
            let mut sdk = None;
            for n in 0..3 {
                let ctl = Ctl::timeout(Duration::from_secs(8));
                sdk = Device::open(&adb, &t, &ctl)
                    .ok()
                    .and_then(|d| buddy_device::info::props(&d, &["ro.build.version.sdk"]).ok())
                    .and_then(|mut v| v.pop())
                    .and_then(|(_, v)| v.trim().parse::<u32>().ok())
                    .filter(|s| (1..=200).contains(s));
                if sdk.is_some() {
                    break;
                }
                if n < 2 {
                    std::thread::sleep(Duration::from_millis(400));
                }
            }
            send(
                jobs,
                WifiEvent::Sdk {
                    serial: key.serial,
                    sdk,
                },
                None,
            );
        },
        move |jobs| {
            jobs.post(Event::Wifi(WifiEvent::Sdk {
                serial: aborted,
                sdk: None,
            }));
        },
    );
}

/// The connection doctor's reading ([`crate::doctor::collect`]).
pub fn doctor(jobs: &Jobs, adb: Adb, seq: u64, input: crate::doctor::Input, cancel: Cancel) {
    jobs.spawn_or(
        "wifi-doctor",
        move |jobs| {
            let facts = Box::new(crate::doctor::collect(&adb, &input, &cancel));
            send(jobs, WifiEvent::Doctor { seq, facts }, Some(&cancel));
        },
        move |jobs| {
            let mut f = crate::doctor::Facts::blank();
            f.server_error = Some("the reading ended by an internal error".into());
            jobs.post(Event::Wifi(WifiEvent::Doctor {
                seq,
                facts: Box::new(f),
            }));
        },
    );
}

/// The adb server stopped and started again, with the mDNS backend asked
/// for (or none: as it was). The Hub's own restart is held off meanwhile.
pub fn restart_server(
    jobs: &Jobs,
    adb: Adb,
    start: crate::adbstart::Shared,
    backend: Option<crate::doctor::MdnsBackend>,
) {
    jobs.spawn_or(
        "wifi-restart-server",
        move |jobs| {
            let cfg = start.get();
            let cancel = Cancel::new();
            let envs: Vec<(&str, &str)> = backend.map(|b| b.env()).into_iter().collect();
            // (the Hub starts a server by itself when none answers: not now)
            start.set(false, cfg.path.clone());
            let result = match crate::adbstart::locate_bounded(
                cfg.path.as_deref(),
                &cancel,
                Duration::from_secs(5),
            ) {
                crate::adbstart::Located::Found(p) => {
                    match crate::adbstart::restart_with_env(
                        &p,
                        &adb.server,
                        &cancel,
                        Duration::from_secs(15),
                        &envs,
                    ) {
                        crate::adbstart::Outcome::Started(v)
                        | crate::adbstart::Outcome::Running(v) => {
                            Ok(format!("the adb server runs again (protocol {v})"))
                        }
                        o => Err(crate::nextstep::server_outcome(&o)),
                    }
                }
                _ => Err(crate::nextstep::Msg::ServerStartNotFound),
            };
            start.set(cfg.enabled, cfg.path);
            send(jobs, WifiEvent::ServerRestarted { result }, None);
        },
        move |jobs| {
            jobs.post(Event::Wifi(WifiEvent::ServerRestarted {
                result: Err(crate::nextstep::Msg::ServerRestartFailed(
                    "the restart ended by an internal error".into(),
                )),
            }));
        },
    );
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
    jobs.spawn_or(
        "wifi-pair",
        move |jobs| {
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
        },
        move |jobs| {
            // (a job that panicked: the window is not left waiting for it -
            // review wifi F9)
            jobs.post(Event::Wifi(WifiEvent::Paired {
                seq,
                result: Err("the pairing ended by an internal error".into()),
            }));
        },
    );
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
            && let Ok(r) = reached(
                adb,
                &listed.serial,
                &Expect {
                    serial: buddy_adb::wifi::serial_in_guid(&g).map(str::to_owned),
                    guid: Some(g.clone()),
                    ..Default::default()
                },
                None,
                cancel,
                None,
            )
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
            let addr = match announced_addr(s) {
                Ok(a) => a,
                Err(e) => {
                    return PairDone {
                        guid,
                        reached: None,
                        note: Some(format!("Paired, but not connected: {e}")),
                    };
                }
            };
            let want = Expect {
                serial: buddy_adb::wifi::serial_in_guid(&g).map(str::to_owned),
                guid: Some(g.clone()),
                ..Default::default()
            };
            return match connect_checked(adb, &addr, &want, cancel) {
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

/// Who a connect expects to find: a known phone's serial, GUID, the hash
/// of its Android ID, its Bluetooth address and the networks it was on (all
/// empty: whoever it is, as a typed address).
#[derive(Clone, Debug, Default)]
pub struct Expect {
    pub serial: Option<String>,
    pub guid: Option<String>,
    pub proof: Option<String>,
    pub bt_addr: Option<String>,
    /// Non-empty: the connect is an automatic one, and this computer must
    /// be on one of these networks.
    pub nets: Vec<String>,
    /// What the caller established for plaintext (review net-3 N2): without
    /// it a transport that is not TLS is accepted only for a phone of
    /// Android 10 or older ([`crate::tlsplan::guard`]).
    pub grant: Option<crate::tlsplan::Grant>,
    /// The Android API level the user confirmed where it could not be read
    /// (review net-3 N4): the phone's own answer comes first.
    pub sdk_claim: Option<u32>,
    /// The Android API level remembered for a known phone, and whether it
    /// was ever reached over TLS: what a peer's own report is held against
    /// ([`effective_sdk`]).
    pub stored_sdk: Option<u32>,
    pub tls_seen: bool,
}

/// The Android version the plaintext decision is made on (review net-5
/// R5-4). The peer's report is its own word: it may not lower what is
/// known. For a phone that was seen with TLS, or with Android 11 or newer,
/// a lower report is refused (a phone does not get older, and a device
/// that says so is not it), the user's "it is Android 10" confirmation is
/// not taken, and the version is never below 11 - so plaintext needs the
/// per-phone opt-in, the finding and the warning like for any Android 11+.
/// A phone nothing is known of keeps its report (the card says it is the
/// phone's word).
pub fn effective_sdk(reported: Option<u32>, want: &Expect) -> Result<Option<u32>, String> {
    let modern = want.tls_seen
        || want
            .stored_sdk
            .is_some_and(|s| s >= crate::tlsplan::FIRST_TLS_SDK);
    if !modern {
        return Ok(reported.or(want.sdk_claim));
    }
    if let Some(r) = reported.filter(|r| *r < crate::tlsplan::FIRST_TLS_SDK) {
        return Err(format!(
            "{}this address speaks plain adb and says the phone is Android (API {r}), but this phone was reached with Wireless debugging (encrypted) before, or as a newer Android: a phone does not become older, so what answers is not trusted as it. It was disconnected again. Next: connect by cable to check the phone, or use Wireless debugging (pairing) again.",
            crate::tlsplan::PLAIN_REFUSED
        ));
    }
    Ok(Some(
        reported
            .or(want.stored_sdk)
            .unwrap_or(crate::tlsplan::FIRST_TLS_SDK)
            .max(crate::tlsplan::FIRST_TLS_SDK),
    ))
}

pub fn connect(jobs: &Jobs, adb: Adb, seq: u64, addr: String, who: Expect, cancel: Cancel) {
    jobs.spawn_or(
        "wifi-connect",
        move |jobs| {
            log::info!("wifi: connecting to {}", masked(&addr));
            let result = connect_checked(&adb, &addr, &who, &cancel);
            if let Err(e) = &result {
                log::info!("wifi: not connected: {e}");
            }
            send(jobs, WifiEvent::Connected { seq, result }, None);
        },
        move |jobs| {
            jobs.post(Event::Wifi(WifiEvent::Connected {
                seq,
                result: Err("the connect ended by an internal error".into()),
            }));
        },
    );
}

/// `host:connect`, the transport waited for, then checked: its own serial
/// read (and compared with `expect`) and its Android ID (compared with
/// `proof`). A different phone at a known phone's old address is
/// disconnected again.
// gui-worker: called from wifi jobs only
pub fn connect_checked(
    adb: &Adb,
    addr: &str,
    want: &Expect,
    cancel: &Cancel,
) -> Result<Reached, String> {
    connect_checked_within(adb, addr, want, cancel, CONNECT_DEADLINE)
}

/// [`connect_checked`] with the time the connect itself may take.
// gui-worker: called from wifi jobs only
pub fn connect_checked_within(
    adb: &Adb,
    addr: &str,
    want: &Expect,
    cancel: &Cancel,
    deadline: Duration,
) -> Result<Reached, String> {
    // (the address in its normal form: what the server lists and what
    // `host:connect` takes - review wifi F7)
    let addr = buddy_adb::wifi::parse_addr(addr).map_or_else(|| addr.to_owned(), |a| a.to_string());
    let addr = addr.as_str();
    // (a link-local IPv6 address without its interface cannot be connected:
    // said so, with the step - not tried as a broken network)
    if let Some(a) = buddy_adb::wifi::parse_addr(addr)
        && crate::doctor::scopeless(&a)
    {
        return Err(scopeless_refusal(a));
    }
    let ctl = Ctl::timeout(deadline).with_cancel(cancel);
    // (a transport adb keeps for it but lost - offline - goes first: a
    // connect would only say "already connected")
    if let Ok(list) = adb.devices(&ctl)
        && list
            .iter()
            .any(|e| e.serial == addr && e.state == DeviceState::Offline)
    {
        let _ = adb.disconnect(addr, &ctl);
    }
    // (TLS is asked of the address twice, around the server's own connect:
    // one probe is a separate connection from the server's, and a peer that
    // answers STLS to it and plain adb to the server must not read as TLS -
    // review net-5 R5-5. A transport the server names itself needs none.)
    let before = (buddy_adb::wifi::guid_of_serial(addr).is_none())
        .then(|| buddy_adb::wifi::parse_addr(addr))
        .flatten()
        .map(|a| probes_tls(a, cancel));
    adb.connect(addr, &ctl).map_err(|e| match e {
        ConnectError::Adb(AdbError::Cancelled) => "cancelled".to_owned(),
        e => e.to_string(),
    })?;
    let r = reached(adb, addr, want, Some(addr), cancel, before)?;
    // (the last word on plaintext, for every way in - typed, known, a
    // reconnect, a Bluetooth connect: review net-3 N2)
    if let Err(e) = plain_guard(&r, want) {
        let _ = adb.disconnect(addr, &ctl);
        return Err(e);
    }
    Ok(r)
}

/// Why a remembered address cannot be used (review net-7 R7-4): a stored
/// link-local address names its interface (`[fe80::1%usb0]:5555`); when that
/// interface is not on this computer now the name does not resolve - say
/// so, with the way on.
pub fn unparsable_remembered(addr: &str) -> String {
    let zone = addr
        .strip_prefix('[')
        .and_then(|r| r.split_once("]:"))
        .and_then(|(inner, _)| inner.split_once('%'))
        .map(|(_, z)| z)
        .filter(|z| !z.is_empty() && z.parse::<u32>().is_err());
    match zone {
        Some(z) => format!(
            "the remembered address {addr} is on the network interface \"{z}\", which is not on this computer now. Next: plug the phone's USB tethering or Bluetooth network (or the adapter) in again so \"{z}\" comes back, or Forget this phone in Known phones and connect it again (that finds its interface anew)."
        ),
        None => format!(
            "the remembered address ({addr}) is not an address. Next: Forget this phone in Known phones and connect it again."
        ),
    }
}

/// The text to connect to for an announced service: a link-local IPv6
/// address without its interface cannot be connected (the system says
/// "invalid argument"), so it is refused with the step to take (review
/// net-6 R6-5) instead of failing as a broken network.
pub fn announced_addr(s: &buddy_adb::wifi::MdnsService) -> Result<String, String> {
    if crate::doctor::scopeless(&s.addr) {
        return Err(scopeless_refusal(s.addr));
    }
    Ok(s.addr.to_string())
}

/// The words for [`announced_addr`].
pub fn scopeless_refusal(a: std::net::SocketAddr) -> String {
    format!(
        "{a} is a link-local IPv6 address without the network interface it is on, which cannot be connected. Next: type its address with this computer's interface name (for example [{}%wlan0]:{}), or use the IPv4 address and port the phone's Wireless debugging screen shows.",
        a.ip(),
        a.port()
    )
}

/// The name of the interface with index `scope` (None where it cannot be
/// told: no such interface, or a system without the call).
#[cfg(unix)]
fn zone_name(scope: u32) -> Option<String> {
    let mut buf = [0 as libc::c_char; libc::IF_NAMESIZE];
    // SAFETY: `buf` is IF_NAMESIZE bytes, as if_indextoname requires; it
    // writes a NUL-terminated name into it or returns null.
    let p = unsafe { libc::if_indextoname(scope, buf.as_mut_ptr()) };
    if p.is_null() {
        return None;
    }
    // SAFETY: the call succeeded: `buf` holds a NUL-terminated string.
    let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
        .to_str()
        .ok()?
        .to_owned();
    Some(name)
}

#[cfg(not(unix))]
fn zone_name(_scope: u32) -> Option<String> {
    None
}

/// An address as it is remembered: an IPv6 zone by the interface's NAME
/// (`[fe80::1%wlan0]:5555`), not by its index - the index changes with a
/// reboot or another adapter, the name is what the user typed and finds
/// the interface again (review net-6 R6-5). The same text where there is no
/// zone or its name cannot be told.
pub fn stable_addr(addr: &str) -> String {
    stable_addr_with(addr, zone_name)
}

fn stable_addr_with(addr: &str, name_of: impl Fn(u32) -> Option<String>) -> String {
    match buddy_adb::wifi::parse_addr(addr) {
        Some(std::net::SocketAddr::V6(v)) if v.scope_id() != 0 => {
            let text = name_of(v.scope_id())
                .map(|n| format!("[{}%{n}]:{}", v.ip(), v.port()))
                .filter(|t| buddy_adb::wifi::parse_addr(t).is_some());
            text.unwrap_or_else(|| addr.to_owned())
        }
        _ => addr.to_owned(),
    }
}

/// Whether a connected transport may stay: TLS always; plaintext only as
/// [`crate::tlsplan::guard`] says.
// gui-worker: called from wifi jobs only
pub fn plain_guard(r: &Reached, want: &Expect) -> Result<(), String> {
    if r.tls || buddy_adb::wifi::guid_of_serial(&r.serial).is_some() {
        return Ok(());
    }
    let parsed = r.addr.as_deref().and_then(buddy_adb::wifi::parse_addr);
    let snapshot = crate::hostnet::collect().ok();
    let link = parsed.and_then(|a| match a.ip() {
        std::net::IpAddr::V4(ip) => snapshot
            .as_ref()
            .and_then(|s| crate::netlink::detect::analyze(s).kind_of(ip)),
        // (an IPv6 link-local is told by the interface its zone names: a
        // Bluetooth network is provable that way; a hotspot is not - it is
        // told by its IPv4 numbers - and stays "Wi-Fi", the careful side)
        std::net::IpAddr::V6(_) => match (a, &snapshot) {
            (std::net::SocketAddr::V6(v), Some(s)) => link_of_zone(v.scope_id(), s),
            _ => None,
        },
    });
    let sdk = effective_sdk(r.sdk, want)?;
    crate::tlsplan::guard(sdk, link, want.grant.as_ref()).map_err(|e| {
        if matches!(parsed, Some(std::net::SocketAddr::V6(_))) && link.is_none() {
            format!(
                "{e} The address is IPv6, which does not say what kind of network it is on. Next: connect to the phone's IPv4 address on this link (Settings > Network on the phone shows it) - then a Bluetooth or hotspot link is recognised."
            )
        } else {
            e
        }
    })
}

/// The link kind of the interface a zone (index) names, where provable:
/// only a Bluetooth network.
pub fn link_of_zone(
    scope: u32,
    snap: &crate::hostnet::Snapshot,
) -> Option<crate::netlink::detect::LinkKind> {
    let name = zone_name(scope)?;
    snap.ifaces
        .iter()
        .find(|i| i.name == name && i.kind == crate::hostnet::IfaceKind::Bluetooth)
        .map(|_| crate::netlink::detect::LinkKind::BluetoothNet)
}

/// The transport `serial` waited for in the list, then read - and, where
/// the phone is to be a known one (`expect`: its serial, `proof`: the hash
/// of its Android ID), checked against that:
///
/// - an answer that is "unauthorized" is no known phone (a phone this
///   computer's key was accepted by does not say so); it is let go;
/// - an empty serial, or another one, is another phone;
/// - an Android ID that does not hash to `proof` is another phone.
///
/// None of it is an authentication: the serial is public, and a phone
/// that has the key accepted and copies an observed Android ID passes.
/// What it stops is a look-alike that was never in a session.
// gui-worker: called from wifi jobs only
fn reached(
    adb: &Adb,
    serial: &str,
    want: &Expect,
    addr: Option<&str>,
    cancel: &Cancel,
    before: Option<bool>,
) -> Result<Reached, String> {
    let (expect, guid, proof) = (
        want.serial.as_deref(),
        want.guid.as_deref(),
        want.proof.as_deref(),
    );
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
        // (a phone on a slow link: the longer time its link has, review net-1 N5)
        if t.elapsed() > buddy_adb::ctl::stretch(LISTED_WITHIN, buddy_adb::ctl::link_factor(serial))
        {
            return Err("connected, but the phone did not come up in the ADB server's list".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    if entry.state == DeviceState::Unauthorized {
        if expect.is_some() || proof.is_some() {
            // (a phone this computer knows has its key accepted: an
            // address that does not take it is another device, or the
            // phone's authorizations were removed - not "the phone")
            let _ = adb.disconnect(
                serial,
                &Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel),
            );
            return Err(format!(
                "{NOT_THE_PHONE}the device at this address does not accept this computer's key (another device, or the authorization was removed on the phone): it was disconnected again - connect it by hand to check"
            ));
        }
        return Ok(Reached {
            checked: false,
            tls: tls_of(adb, serial, addr, cancel, before),
            net: None,
            bt_addr: None,
            sdk: None,
            serial: serial.to_owned(),
            hw_serial: None,
            proof: None,
            model: entry.model.replace('_', " "),
            guid: guid.map(str::to_owned),
            addr: addr.map(str::to_owned),
            unauthorized: true,
        });
    }
    let ctl = Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel);
    let dev = Device::open(adb, &entry.transport(), &ctl).map_err(|e| e.to_string())?;
    let p = buddy_device::info::props(
        &dev,
        &["ro.serialno", "ro.product.model", "ro.build.version.sdk"],
    )
    .map_err(|e| e.to_string())?;
    let hw = p[0].1.trim().to_owned();
    let mut sdk = p[2]
        .1
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|s| (1..=200).contains(s));
    if sdk.is_none() {
        // (a read that failed once is read again before "unknown" stands:
        // an old phone must not be stuck on one bad moment - net-3 N4)
        for _ in 0..2 {
            if cancel.is_cancelled() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
            sdk = buddy_device::info::props(&dev, &["ro.build.version.sdk"])
                .ok()
                .and_then(|mut v| v.pop())
                .and_then(|(_, v)| v.trim().parse::<u32>().ok())
                .filter(|s| (1..=200).contains(s));
            if sdk.is_some() {
                break;
            }
        }
    }
    // (an empty answer is no answer: a look-alike that says nothing does
    // not pass - review wifi F1)
    if let Some(want) = expect
        && (hw.is_empty() || hw != want)
    {
        // (another phone answers at the old address: not the known one)
        let _ = adb.disconnect(serial, &ctl);
        return Err(format!(
            "{NOT_THE_PHONE}another phone answers at this address (its serial is not the one remembered): it was disconnected again"
        ));
    }
    // the second factor: its Android ID, which its mDNS name does not give
    let now = dev
        .android_id
        .clone()
        .or_else(|| {
            dev.text(
                &buddy_device::Cmd::new("settings")
                    .lit("get")
                    .lit("secure")
                    .lit("android_id"),
            )
            .ok()
        })
        .as_deref()
        .and_then(proof_of);
    if let Some(want) = proof
        && now.as_deref() != Some(want)
    {
        let _ = adb.disconnect(serial, &ctl);
        return Err(format!(
            "{NOT_THE_PHONE}the phone at this address does not give the Android ID remembered for it (another phone, or it was reset): it was disconnected again"
        ));
    }
    // the network it is on, and - on a Bluetooth network - its address
    let facts = addr.and_then(net_facts_of);
    if let Some(want_bt) = want.bt_addr.as_deref()
        && facts
            .as_ref()
            .is_none_or(|f| f.kind == crate::hostnet::IfaceKind::Bluetooth)
        && facts
            .as_ref()
            .and_then(|f| f.peer_mac.as_deref())
            .is_none_or(|m| m != want_bt)
    {
        // (the Bluetooth link is authenticated by its own pairing: a device
        // that answers over it with another address is another device - and
        // one whose address could not be read is not shown to be this one,
        // review net-2 R5.3: it is not trusted)
        let _ = adb.disconnect(serial, &ctl);
        return Err(format!(
            "{NOT_THE_PHONE}this Bluetooth device is not shown to be the one remembered for the phone (its address {}): it was disconnected again - connect by hand to accept it",
            if facts.as_ref().and_then(|f| f.peer_mac.as_ref()).is_some() {
                "is another"
            } else {
                "could not be read"
            }
        ));
    }
    Ok(Reached {
        net: facts
            .as_ref()
            .filter(|f| f.strong())
            .map(crate::hostnet::NetFacts::hash),
        bt_addr: facts
            .as_ref()
            .filter(|f| f.kind == crate::hostnet::IfaceKind::Bluetooth)
            .and_then(|f| f.peer_mac.clone()),
        checked: proof.is_some() && now.is_some() && !hw.is_empty(),
        tls: tls_of(adb, serial, addr, cancel, before),
        proof: now,
        sdk,
        serial: serial.to_owned(),
        hw_serial: (!hw.is_empty()).then_some(hw),
        model: buddy_adb::text::clean_line(p[1].1.trim(), 40),
        guid: guid.map(str::to_owned),
        addr: addr.map(str::to_owned),
        unauthorized: false,
    })
}

/// What this computer's network says of the one `addr` is on (None: not
/// readable, or not an IPv4 address on a direct network).
// gui-worker: called from wifi jobs only
fn net_facts_of(addr: &str) -> Option<crate::hostnet::NetFacts> {
    let std::net::IpAddr::V4(ip) = buddy_adb::wifi::parse_addr(addr)?.ip() else {
        return None;
    };
    crate::hostnet::collect().ok()?.facts_for(ip)
}

/// Whether the transport is wireless debugging's TLS (review net-2 R2,
/// net-3 N1). The probe is the signal: this program's own STLS probe of the
/// address (as the adb server itself reads it - a plaintext port answers
/// `AUTH`), or the server's own mDNS form of the name (it makes it only by
/// connecting to an instance it knows from pairing). The server's mDNS
/// *announcement* is neither needed nor enough: it is forgeable, and over a
/// Bluetooth link, behind a firewall or with mDNS off it is absent while
/// the port is TLS all the same. A read that was not an answer is made a
/// second time. Anything that can't be told is "no": plaintext is the safe
/// assumption (and for Android 11+ it is then refused, `plain_guard`).
///
/// Neither says *who* answered (the server accepts any certificate): that
/// is the companion's key and the "is this your phone" check.
// gui-worker: called from wifi jobs only
fn tls_of(
    _adb: &Adb,
    serial: &str,
    addr: Option<&str>,
    cancel: &Cancel,
    before: Option<bool>,
) -> bool {
    if buddy_adb::wifi::guid_of_serial(serial).is_some() {
        return true;
    }
    let Some(addr) = addr.and_then(buddy_adb::wifi::parse_addr) else {
        return false;
    };
    // (the same peer must have said STLS both times)
    if before == Some(false) {
        return false;
    }
    probes_tls(addr, cancel)
}

/// Whether the address answers STLS (read again once where it was no
/// answer; anything that cannot be told is "no": plaintext is the safe
/// assumption).
// gui-worker: called from wifi jobs only
fn probes_tls(addr: std::net::SocketAddr, cancel: &Cancel) -> bool {
    for n in 0..2 {
        match crate::tlsprobe::probe(addr, Duration::from_secs(3), cancel) {
            crate::tlsprobe::Probe::Tls => return true,
            crate::tlsprobe::Probe::Plain
            | crate::tlsprobe::Probe::NotAdb
            // (not reached at all: the same route again gives the same)
            | crate::tlsprobe::Probe::Unreachable(_) => return false,
            _ if n == 0 && !cancel.is_cancelled() => {
                std::thread::sleep(Duration::from_millis(300));
            }
            _ => {}
        }
    }
    false
}

/// Lets a network phone go (`host:disconnect:<serial>`).
pub fn disconnect(jobs: &Jobs, adb: Adb, serial: String) {
    let aborted = serial.clone();
    jobs.spawn_or(
        "wifi-disconnect",
        move |jobs| {
            log::info!("wifi: disconnecting {}", masked(&serial));
            let result = adb
                .disconnect(&serial, &Ctl::timeout(Duration::from_secs(10)))
                .map_err(|e| e.to_string());
            send(jobs, WifiEvent::Disconnected { serial, result }, None);
        },
        move |jobs| {
            jobs.post(Event::Wifi(WifiEvent::Disconnected {
                serial: aborted,
                result: Err("ended by an internal error".into()),
            }));
        },
    );
}

/// A known phone again: by its GUID's connect service where the server's
/// mDNS sees it (wherever its address is now), else at its last address -
/// and checked to be that phone either way.
pub fn reconnect(
    jobs: &Jobs,
    adb: Adb,
    known: KnownPhone,
    grant: crate::tlsplan::Grant,
    cancel: Cancel,
) {
    let aborted_id = known.id();
    jobs.spawn_or(
        "wifi-reconnect",
        move |jobs| {
            let id = known.id();
            let result = reconnect_now(&adb, &known, &grant, &cancel);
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
fn reconnect_now(
    adb: &Adb,
    k: &KnownPhone,
    grant: &crate::tlsplan::Grant,
    cancel: &Cancel,
) -> Result<Reached, String> {
    let ctl = Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel);
    if let Some(g) = &k.guid {
        // (the server may have connected it by itself)
        let by_name = format!("{g}.{}", buddy_adb::wifi::CONNECT_TYPE);
        if let Ok(list) = adb.devices(&ctl)
            && list
                .iter()
                .any(|e| e.serial.trim_end_matches('.') == by_name && e.state.usable())
        {
            return reached(adb, &by_name, &k.expect(false), None, cancel, None);
        }
        match adb.mdns_services(&ctl) {
            Ok(services) => {
                if let Some(s) = services
                    .iter()
                    .find(|s| s.kind == ServiceKind::Connect && &s.name == g)
                {
                    // (found by its own ID where it is now: no remembered
                    // address is trusted here, so no network is asked for)
                    let addr = announced_addr(s)?;
                    return connect_checked(adb, &addr, &k.expect(true), cancel);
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
    // (an address alone is no key, and a computer that moved is not
    // where it was: the remembered address is tried by itself only while
    // this computer is on that network - anywhere else a click is asked
    // for. Review wifi F1/F6)
    let ip = buddy_adb::wifi::parse_addr(&addr)
        .ok_or_else(|| unparsable_remembered(&addr))?
        .ip();
    let net = crate::hostnet::collect()
        .map_err(|e| format!("this computer's network could not be read ({e})"))?;
    // (the same numbers elsewhere are another network: the router's address,
    // the Wi-Fi's name - or a Bluetooth peer - have to be one this phone
    // was reached on, review net-1 N6. Facts that cannot tell this network
    // from another with the same prefix - no router address, no name - are
    // an unknown network, never a match: a click is asked for, review
    // net-2 R5.2)
    let here = match ip {
        std::net::IpAddr::V4(v4) => net.facts_for(v4),
        std::net::IpAddr::V6(_) => None,
    };
    match here.as_ref().filter(|f| f.strong()).map(|f| f.hash()) {
        Some(h) if k.nets.contains(&h) => {}
        Some(_) => {
            return Err(
                "not on a network this phone was seen on (its router or Wi-Fi name is another): connect it by hand (Known phones → Connect)"
                    .into(),
            );
        }
        None => {
            return Err(
                "this network cannot be told from another with the same numbers (no router address or Wi-Fi name could be read): connect it by hand (Known phones → Connect)"
                    .into(),
            );
        }
    }
    // TLS first, also on a reconnect (review net-2 Part B): a phone that
    // was reached with adb tcpip (not encrypted) is not connected again by
    // itself unless it was opted in AND TLS cannot run on the link it is on
    // now. Otherwise the user is told what to do - a click on Connect still
    // works, with the plaintext marks.
    if k.tcpip && buddy_adb::wifi::guid_of_serial(&addr).is_none() {
        let link = crate::netlink::detect::analyze(&net)
            .kind_of(match ip {
                std::net::IpAddr::V4(v4) => v4,
                std::net::IpAddr::V6(_) => std::net::Ipv4Addr::UNSPECIFIED,
            })
            .unwrap_or(crate::netlink::detect::LinkKind::Wifi);
        let plan = crate::tlsplan::plan(k.sdk, link, grant.absent_links.contains(&link));
        if !(k.plain_ok && plan.plain_allowed()) {
            return Err(format!(
                "this phone was reached with adb tcpip (not encrypted) and is not connected again by itself: {} - or click Connect to use the old way once",
                match plan {
                    crate::tlsplan::Plan::TlsRequired { .. } =>
                        "Wireless debugging can run here, and it is the way (Known phones → the phone's row says how)",
                    _ => "the old way needs your opt-in for this phone first (Known phones)",
                }
            ));
        }
    }
    // (the transport is checked once more after the connect, whatever the
    // entry says: a plaintext one passes only with the grant)
    let mut want = k.expect(false);
    want.grant = Some(crate::tlsplan::Grant {
        opted_in: k.plain_ok,
        absent_links: grant.absent_links.clone(),
    });
    connect_checked(adb, &addr, &want, cancel)
}

/// The classic `adb tcpip` for a phone on USB: its Wi-Fi address read,
/// `tcpip:<port>`, then connected (adbd restarts first).
#[allow(clippy::too_many_arguments)]
pub fn tcpip(
    jobs: &Jobs,
    adb: Adb,
    seq: u64,
    key: DeviceKey,
    port: u16,
    opted_in: bool,
    sdk_claim: Option<u32>,
    cancel: Cancel,
) {
    jobs.spawn_or(
        "wifi-tcpip",
        move |jobs| {
            let result = tcpip_now(&adb, &key, port, opted_in, sdk_claim, &cancel);
            if let Err(e) = &result {
                log::info!("wifi: adb tcpip not done: {e}");
            }
            send(jobs, WifiEvent::Tcpip { seq, result }, None);
        },
        move |jobs| {
            jobs.post(Event::Wifi(WifiEvent::Tcpip {
                seq,
                result: Err("the switch ended by an internal error".into()),
            }));
        },
    );
}

// gui-worker: called from the wifi-tcpip job only
fn tcpip_now(
    adb: &Adb,
    key: &DeviceKey,
    port: u16,
    opted_in: bool,
    sdk_claim: Option<u32>,
    cancel: &Cancel,
) -> Result<Reached, String> {
    let t = Transport {
        serial: key.serial.clone(),
        transport_id: key.transport_id,
    };
    let ctl = Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel);
    let dev = Device::open(adb, &t, &ctl).map_err(|e| e.to_string())?;
    let mut p = buddy_device::info::props(&dev, &["ro.serialno", "ro.build.version.sdk"])
        .map_err(|e| e.to_string())?;
    let mut sdk = p.remove(1).1.trim().parse::<u32>().ok();
    if sdk.is_none() {
        // (read again before "unknown" stands - net-3 N4)
        std::thread::sleep(Duration::from_millis(400));
        sdk = buddy_device::info::props(&dev, &["ro.build.version.sdk"])
            .ok()
            .and_then(|mut v| v.pop())
            .and_then(|(_, v)| v.trim().parse::<u32>().ok());
    }
    let sdk = sdk.or(sdk_claim);
    if sdk.is_none() {
        return Err(format!(
            "{}the phone did not say which Android it has. Next: unplug and plug the cable again and allow USB debugging on the phone, then try again - or, if you know it is Android 10 or older, say so in the card above the button.",
            crate::tlsplan::SDK_UNKNOWN
        ));
    }
    let hw = p.remove(0).1;
    // (TLS first, in the worker too: the window asked the same before the
    // click - review net-2 Part B)
    if let Some(why) = crate::tlsplan::refusal(
        &crate::tlsplan::plan(sdk, crate::netlink::detect::LinkKind::Wifi, false),
        opted_in,
    ) {
        return Err(why);
    }
    // (read over the cable, which is the user's own: what the network
    // phone has to give back)
    let proof = dev.android_id.as_deref().and_then(proof_of);
    let hw = hw.trim().to_owned();
    // (a phone that gives neither cannot be told apart from another device
    // on the network afterwards: the switch is not made - review wifi F10)
    if hw.is_empty() && proof.is_none() {
        return Err(
            "this phone reports neither a serial number nor an Android ID, so it could not be told apart from another device on the network afterwards: use Wireless debugging (pairing) instead"
                .into(),
        );
    }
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
    // (adbd restarts: the port answers after a moment; each try gets what
    // is left of the time, and a cancel ends the loop)
    let started = Instant::now();
    loop {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let left = TCPIP_WITHIN.saturating_sub(started.elapsed());
        match within_scope(cancel, started + TCPIP_WITHIN, || {
            connect_checked_within(
                adb,
                &addr,
                &Expect {
                    serial: (!hw.is_empty()).then(|| hw.clone()),
                    proof: proof.clone(),
                    // (the plan above allowed it, with the opt-in: Android
                    // 10 or older, the user's word included)
                    sdk_claim: sdk,
                    grant: Some(crate::tlsplan::Grant {
                        opted_in,
                        absent_links: Vec::new(),
                    }),
                    ..Default::default()
                },
                cancel,
                left.clamp(Duration::from_secs(2), CONNECT_DEADLINE),
            )
        }) {
            Ok(r) => return Ok(r),
            Err(e) if started.elapsed() >= TCPIP_WITHIN => {
                return Err(format!("switched to TCP, but {addr} did not answer: {e}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// `f` with `end` as the hard end of every call it makes - whatever time a
/// call is allowed (a slow link's stretch included), it is over by then:
/// "each try gets what is left of the time, never more" (review net-1 N5).
pub fn within_scope<R>(cancel: &Cancel, end: Instant, f: impl FnOnce() -> R) -> R {
    buddy_adb::ctl::with_scope(
        buddy_adb::ctl::Scope {
            cancel: cancel.child(),
            deadline: Some(end),
        },
        f,
    )
}

/// `usb:` on a phone in `adb tcpip` mode (sent over its network transport
/// or its USB one): adbd stops listening on the network.
pub fn back_to_usb(jobs: &Jobs, adb: Adb, key: DeviceKey) {
    let aborted = key.serial.clone();
    jobs.spawn_or(
        "wifi-usb",
        move |jobs| {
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
        },
        move |jobs| {
            jobs.post(Event::Wifi(WifiEvent::Usb {
                serial: aborted,
                result: Err("ended by an internal error".into()),
            }));
        },
    );
}

/// A Wi-Fi phone's signal (opened phones only).
pub fn signal(jobs: &Jobs, key: DeviceKey, dev: Device) {
    let aborted = key.clone();
    jobs.spawn_or(
        "wifi-signal",
        move |jobs| {
            let rssi = buddy_device::wifi::rssi(&dev).ok().flatten();
            send(jobs, WifiEvent::Signal { key, rssi }, None);
        },
        // (a read that panicked or never ran: the next may start)
        move |jobs| {
            jobs.post(Event::Wifi(WifiEvent::Signal {
                key: aborted,
                rssi: None,
            }));
        },
    );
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
            proof: None,
            ..Default::default()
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
    fn proofs_are_hashes_of_ids() {
        let p = proof_of("a1b2c3d4e5f60718").unwrap();
        assert_eq!(p.len(), 64);
        assert!(!p.contains("a1b2c3d4"));
        assert_eq!(p, proof_of(" a1b2c3d4e5f60718\n").unwrap());
        assert_ne!(p, proof_of("a1b2c3d4e5f60719").unwrap());
        for none in ["", "null", " ", "a b", &"x".repeat(65)] {
            assert!(proof_of(none).is_none(), "{none:?}");
        }
        let mut k = KnownPhone {
            serial: "R58M12345".into(),
            proof: Some(p),
            ..Default::default()
        };
        assert!(k.valid());
        k.proof = Some("not a hash".into());
        assert!(!k.valid());
    }

    #[test]
    fn peers_are_local_ones() {
        for ok in [
            "192.168.1.20",
            "10.1.2.3",
            "172.20.10.2",
            "169.254.3.4",
            "127.0.0.1",
            "100.64.0.9",
            "fe80::1",
            "fd12::1",
            "::1",
        ] {
            assert!(plausible_peer(ok.parse().unwrap()), "{ok}");
        }
        for no in ["8.8.8.8", "93.184.216.34", "100.128.0.1", "2001:db8::1"] {
            assert!(!plausible_peer(no.parse().unwrap()), "{no}");
        }
    }

    /// N5: a try gets what is left of the time and no more, whatever the
    /// link's factor stretches its calls to.
    #[test]
    fn a_try_is_over_when_the_time_is_even_on_a_slow_link() {
        buddy_adb::ctl::set_link_factor("192.168.44.1:5555", 6);
        let factor = buddy_adb::ctl::link_factor("192.168.44.1:5555");
        let end = Instant::now() + Duration::from_secs(2);
        let left = within_scope(&Cancel::new(), end, || {
            Ctl::timeout(Duration::from_secs(20))
                .for_link(factor)
                .remaining()
                .unwrap()
        });
        assert!(left <= Duration::from_secs(2), "{left:?}");
        // outside the scope the same call is the stretched one
        let free = Ctl::timeout(Duration::from_secs(20))
            .for_link(factor)
            .remaining()
            .unwrap();
        assert!(free > Duration::from_secs(100), "{free:?}");
        buddy_adb::ctl::set_link_factor("192.168.44.1:5555", 1);
    }

    #[test]
    fn known_phones_keep_networks_as_hashes_and_a_bluetooth_address() {
        let mut k = KnownPhone {
            serial: "R58M12345".into(),
            nets: vec!["a".repeat(64)],
            bt_addr: Some("a4:c3:f0:11:22:33".into()),
            ..Default::default()
        };
        assert!(k.valid());
        k.nets = vec!["not a hash".into()];
        assert!(!k.valid());
        k.nets = vec!["b".repeat(64); MAX_NETS + 1];
        assert!(!k.valid());
        k.nets = Vec::new();
        k.bt_addr = Some("A4-C3-F0-11-22-33".into());
        assert!(!k.valid(), "only the clean form is kept");
        // what a click is held to, and what an automatic try is held to
        let k = KnownPhone {
            serial: "R58M12345".into(),
            nets: vec!["c".repeat(64)],
            ..Default::default()
        };
        assert!(k.expect(true).nets.is_empty());
        assert_eq!(k.expect(false).nets.len(), 1);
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
