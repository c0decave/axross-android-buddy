//! Phones on the network, as the adb server sees them: wireless debugging
//! (Android 11+: pairing by code or QR, `_adb-tls-*` mDNS services, TLS
//! connections by `ip:port` or service name) and the classic `adb tcpip`.
//! The host services `host:mdns:check`, `host:mdns:services`,
//! `host:pair:<code>:<addr>`, `host:connect:<addr>`, `host:disconnect:<x>`
//! and the device services `tcpip:<port>` and `usb:` answer as adb's do,
//! word for word where the program reads the words.

use std::io::{self, Read};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::{FakeServer, Peer, Phone, Shared, Slot};

/// The server's mDNS discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdnsMode {
    On,
    /// `ADB_MDNS=0`, or no daemon: "ERROR: mdns discovery disabled".
    Off,
    /// An adb from before wireless debugging (platform-tools < 30): mDNS
    /// and pairing are an "unknown host service".
    Unknown,
}

/// A pairing dialog open on the phone (a code's, or a scanned QR's).
#[derive(Clone, Debug)]
pub(crate) struct Pairing {
    name: String,
    port: u16,
    code: String,
}

#[derive(Clone)]
pub(crate) struct NetPhone {
    /// The phone's GUID (`adb-<serial>-<random>`); None for a phone only
    /// in `adb tcpip` mode.
    guid: Option<String>,
    ip: String,
    /// Wireless debugging's connect port (on, Android 11+).
    tls_port: Option<u16>,
    /// `adb tcpip <port>` (until the phone restarts or `usb:`).
    tcpip_port: Option<u16>,
    /// This computer's key is trusted (paired).
    paired: bool,
    /// adbd listens but does not accept this computer's key: the transport
    /// is listed "unauthorized".
    unauthorized: bool,
    /// Its services are announced over mDNS.
    advertise: bool,
    pairing: Option<Pairing>,
    phone: Arc<Mutex<Phone>>,
    /// The transports made for it (connections from this computer).
    slots: Vec<u64>,
}

impl NetPhone {
    fn serialno(&self) -> String {
        self.phone
            .lock()
            .unwrap()
            .props
            .get("ro.serialno")
            .cloned()
            .unwrap_or_default()
    }
}

fn send_text(mut peer: Peer, text: &str) -> io::Result<()> {
    peer.okay()?;
    peer.hex_block(text.as_bytes())
}

pub(crate) fn mdns_check(peer: Peer, shared: &Arc<Shared>) -> io::Result<()> {
    let mode = shared.state.lock().unwrap().mdns;
    match mode {
        MdnsMode::On => send_text(peer, "mdns daemon version [Openscreen discovery 0.0.0]"),
        MdnsMode::Off => send_text(peer, "ERROR: mdns discovery disabled"),
        MdnsMode::Unknown => {
            let mut peer = peer;
            peer.fail("unknown host service")
        }
    }
}

pub(crate) fn mdns_services(peer: Peer, shared: &Arc<Shared>) -> io::Result<()> {
    let (mode, net) = {
        let st = shared.state.lock().unwrap();
        (st.mdns, st.net.clone())
    };
    let mut text = String::new();
    if mode == MdnsMode::On {
        for n in net.iter().filter(|n| n.advertise) {
            if let (Some(g), Some(p)) = (&n.guid, n.tls_port) {
                text.push_str(&format!("{g}\t_adb-tls-connect._tcp\t{}:{p}\n", n.ip));
            }
            if let Some(pr) = &n.pairing {
                text.push_str(&format!(
                    "{}\t_adb-tls-pairing._tcp\t{}:{}\n",
                    pr.name, n.ip, pr.port
                ));
            }
            if let Some(p) = n.tcpip_port {
                text.push_str(&format!("adb-{}\t_adb._tcp\t{}:{p}\n", n.serialno(), n.ip));
            }
        }
    }
    if mode == MdnsMode::Unknown {
        let mut peer = peer;
        return peer.fail("unknown host service");
    }
    send_text(peer, &text)
}

/// `host:pair:<code>:<addr>` (split at the first colon, as adb does).
pub(crate) fn pair(mut peer: Peer, shared: &Arc<Shared>, r: &str) -> io::Result<()> {
    let rest = &r["host:pair:".len()..];
    let Some((code, addr)) = rest.split_once(':') else {
        return peer.fail("bad pairing request");
    };
    // (an adb from before wireless debugging knows neither)
    if shared.state.lock().unwrap().mdns == MdnsMode::Unknown {
        return peer.fail("unknown host service");
    }
    if shared.state.lock().unwrap().pair_hang {
        // (took it, and never answers)
        let mut b = [0u8; 64];
        while !shared.stop.load(Ordering::SeqCst) {
            peer.stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .ok();
            match peer.stream.read(&mut b) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => return Ok(()),
            }
        }
        return Ok(());
    }
    // (a name that no pairing service has, and no port: not an address)
    let named = shared
        .state
        .lock()
        .unwrap()
        .net
        .iter()
        .any(|n| n.pairing.as_ref().is_some_and(|p| p.name == addr));
    if !named && !addr.contains(':') {
        return send_text(
            peer,
            &format!("Failed to parse address for pairing: no port in '{addr}'"),
        );
    }
    let found = {
        let mut st = shared.state.lock().unwrap();
        let hit = st.net.iter_mut().find(|n| {
            n.pairing
                .as_ref()
                .is_some_and(|p| addr == p.name || addr == format!("{}:{}", n.ip, p.port))
        });
        match hit {
            Some(n) if n.pairing.as_ref().is_some_and(|p| p.code == code) => {
                n.paired = true;
                n.pairing = None;
                Some((n.guid.clone(), st.auto_connect && st.mdns == MdnsMode::On))
            }
            _ => None,
        }
    };
    let Some((guid, auto)) = found else {
        // (a wrong code, or no pairing service there: adb says the same)
        thread::sleep(Duration::from_millis(50));
        return send_text(peer, "Failed: Wrong password or connection was dropped.");
    };
    let guid = guid.unwrap_or_default();
    // (as adb: it connects by the service name once paired)
    if auto {
        connect_service(shared, &guid);
    }
    send_text(
        peer,
        &format!("Successfully paired to {addr} [guid={guid}]"),
    )
}

/// Connects to a phone by its GUID (the server's mDNS auto-connect):
/// the serial is the service's name.
fn connect_service(shared: &Arc<Shared>, guid: &str) -> Option<String> {
    let serial = format!("{guid}._adb-tls-connect._tcp");
    let phone = {
        let st = shared.state.lock().unwrap();
        if st.slots.iter().any(|s| s.serial == serial) {
            return Some(serial);
        }
        let n = st
            .net
            .iter()
            .find(|n| n.guid.as_deref() == Some(guid) && n.advertise && n.paired)?;
        n.tls_port?;
        n.phone.clone()
    };
    let id = shared.add(&serial, "device", phone.clone());
    if let Some(n) = shared
        .state
        .lock()
        .unwrap()
        .net
        .iter_mut()
        .find(|n| n.guid.as_deref() == Some(guid))
    {
        n.slots.push(id);
    }
    Some(serial)
}

/// `host:connect:<ip:port | service name>`.
pub(crate) fn connect(peer: Peer, shared: &Arc<Shared>, r: &str) -> io::Result<()> {
    let addr = &r["host:connect:".len()..];
    if shared
        .state
        .lock()
        .unwrap()
        .slots
        .iter()
        .any(|s| s.serial == addr)
    {
        return send_text(peer, &format!("already connected to {addr}"));
    }
    // a relay's listener: a real connection, as the adb server makes it
    let expected = {
        let g = shared.expected.lock().unwrap();
        g.get(addr)
            .or_else(|| {
                addr.starts_with("127.0.0.1:")
                    .then(|| g.get("127.0.0.1:*"))
                    .flatten()
            })
            .cloned()
    };
    if let Some(phone) = expected {
        let made = addr
            .parse()
            .ok()
            .and_then(|a| crate::adbhost::AdbHost::connect(a).ok());
        let Some(host) = made else {
            return send_text(peer, &format!("failed to connect to '{addr}': closed"));
        };
        shared
            .routes
            .lock()
            .unwrap()
            .insert(crate::phone_key(&phone), Arc::new(crate::Route::Adb(host)));
        shared.add(addr, "device", phone);
        return send_text(peer, &format!("connected to {addr}"));
    }
    // by the service's name
    let guid = addr
        .strip_suffix("._adb-tls-connect._tcp")
        .unwrap_or(addr)
        .to_owned();
    if guid.starts_with("adb-") && !guid.contains(':') {
        let known = shared
            .state
            .lock()
            .unwrap()
            .net
            .iter()
            .find(|n| n.guid.as_deref() == Some(guid.as_str()))
            .map(|n| n.paired);
        return match known {
            Some(true) => match connect_service(shared, &guid) {
                Some(s) => send_text(peer, &format!("connected to {s}")),
                None => send_text(
                    peer,
                    &format!("failed to connect to '{addr}': no such service"),
                ),
            },
            Some(false) => send_text(peer, &format!("failed to authenticate to {addr}")),
            None => send_text(peer, &format!("failed to resolve host: '{addr}'")),
        };
    }
    let Some((ip, port)) = addr.rsplit_once(':') else {
        return send_text(peer, &format!("failed to connect to '{addr}': no port"));
    };
    let port: u16 = port.parse().unwrap_or(0);
    let hit = {
        let st = shared.state.lock().unwrap();
        st.net
            .iter()
            .find(|n| n.ip == ip && (n.tls_port == Some(port) || n.tcpip_port == Some(port)))
            .map(|n| {
                (
                    n.tls_port == Some(port),
                    n.paired,
                    n.phone.clone(),
                    n.unauthorized,
                )
            })
    };
    match hit {
        None => send_text(
            peer,
            &format!("failed to connect to '{addr}': Connection refused"),
        ),
        Some((true, false, _, _)) => send_text(peer, &format!("failed to authenticate to {addr}")),
        Some((_, _, phone, unauthorized)) => {
            let id = shared.add(
                addr,
                if unauthorized {
                    "unauthorized"
                } else {
                    "device"
                },
                phone.clone(),
            );
            if let Some(n) = shared
                .state
                .lock()
                .unwrap()
                .net
                .iter_mut()
                .find(|n| Arc::ptr_eq(&n.phone, &phone))
            {
                n.slots.push(id);
            }
            send_text(peer, &format!("connected to {addr}"))
        }
    }
}

/// `host:disconnect:<serial>` (empty: every network phone).
pub(crate) fn disconnect(peer: Peer, shared: &Arc<Shared>, r: &str) -> io::Result<()> {
    let what = &r["host:disconnect:".len()..];
    // (a transport made over a relay's listener: gone, its connection shut)
    let relayed: Option<(u64, usize)> = shared
        .state
        .lock()
        .unwrap()
        .slots
        .iter()
        .find(|s| s.serial == what && what.starts_with("127.0.0.1:"))
        .map(|s| (s.transport_id, crate::phone_key(&s.phone)));
    if let Some((id, key)) = relayed
        && matches!(
            shared.routes.lock().unwrap().get(&key).map(|r| &**r),
            Some(crate::Route::Adb(_))
        )
    {
        shared.routes.lock().unwrap().remove(&key);
        shared.unplug(id);
        return send_text(peer, &format!("disconnected {what}"));
    }
    let ids: Vec<u64> = {
        let st = shared.state.lock().unwrap();
        let net: Vec<u64> = st.net.iter().flat_map(|n| n.slots.clone()).collect();
        st.slots
            .iter()
            .filter(|s| net.contains(&s.transport_id) && (what.is_empty() || s.serial == what))
            .map(|s| s.transport_id)
            .collect()
    };
    if ids.is_empty() && !what.is_empty() {
        return send_text(peer, &format!("error: no such device '{what}'"));
    }
    for id in ids {
        shared.unplug(id);
    }
    if what.is_empty() {
        send_text(peer, "disconnected everything")
    } else {
        send_text(peer, &format!("disconnected {what}"))
    }
}

/// The device service `tcpip:<port>`: adbd answers, then restarts - the
/// USB transport comes back under a new id - listening on TCP too.
pub(crate) fn tcpip(
    mut peer: Peer,
    slot: &Slot,
    port: &str,
    shared: &Arc<Shared>,
) -> io::Result<()> {
    let Ok(port) = port.parse::<u16>() else {
        return peer.fail("bad port");
    };
    let ip = slot.phone.lock().unwrap().wifi_ip.clone();
    {
        let mut st = shared.state.lock().unwrap();
        match st
            .net
            .iter_mut()
            .find(|n| Arc::ptr_eq(&n.phone, &slot.phone))
        {
            Some(n) => {
                n.tcpip_port = Some(port);
                if let Some(ip) = &ip {
                    n.ip = ip.clone();
                }
            }
            None => st.net.push(NetPhone {
                guid: None,
                ip: ip.clone().unwrap_or_else(|| "0.0.0.0".into()),
                tls_port: None,
                tcpip_port: Some(port),
                paired: false,
                unauthorized: false,
                advertise: true,
                pairing: None,
                phone: slot.phone.clone(),
                slots: Vec::new(),
            }),
        }
    }
    peer.okay()?;
    peer.send(format!("restarting in TCP mode port: {port}\n").as_bytes())?;
    drop(peer);
    restart_adbd(shared, slot);
    Ok(())
}

/// `usb:`: adbd stops listening on TCP; its TCP connections end.
pub(crate) fn usb(mut peer: Peer, slot: &Slot, shared: &Arc<Shared>) -> io::Result<()> {
    let gone: Vec<u64> = {
        let mut st = shared.state.lock().unwrap();
        match st
            .net
            .iter_mut()
            .find(|n| Arc::ptr_eq(&n.phone, &slot.phone))
        {
            Some(n) => {
                let port = n.tcpip_port.take();
                let ip = n.ip.clone();
                let serial = port.map(|p| format!("{ip}:{p}"));
                let ids: Vec<u64> = st
                    .slots
                    .iter()
                    .filter(|s| Some(&s.serial) == serial.as_ref())
                    .map(|s| s.transport_id)
                    .collect();
                ids
            }
            None => Vec::new(),
        }
    };
    peer.okay()?;
    peer.send(b"restarting in USB mode\n")?;
    drop(peer);
    let shared = shared.clone();
    thread::spawn(move || {
        shared.restart_answers_out();
        thread::sleep(Duration::from_millis(50));
        for id in gone {
            shared.unplug(id);
        }
    });
    Ok(())
}

/// adbd restarted: the phone's USB transport (not a network one) comes
/// back under a new id.
fn restart_adbd(shared: &Arc<Shared>, slot: &Slot) {
    let shared = shared.clone();
    let slot = slot.clone();
    thread::spawn(move || {
        shared.restart_answers_out();
        thread::sleep(Duration::from_millis(50));
        let net: Vec<u64> = shared
            .state
            .lock()
            .unwrap()
            .net
            .iter()
            .flat_map(|n| n.slots.clone())
            .collect();
        if net.contains(&slot.transport_id) {
            return;
        }
        shared.unplug(slot.transport_id);
        thread::sleep(Duration::from_millis(100));
        shared.add(&slot.serial, &slot.state, slot.phone.clone());
    });
}

impl FakeServer {
    fn net<R>(&self, guid: &str, f: impl FnOnce(&mut NetPhone) -> R) -> R {
        let mut st = self.shared.state.lock().unwrap();
        let n = st
            .net
            .iter_mut()
            .find(|n| n.guid.as_deref() == Some(guid))
            .expect("no such network phone");
        let r = f(n);
        st.generation += 1;
        self.shared.changed.notify_all();
        r
    }

    /// A phone with Wireless debugging on (Android 11+) at `ip`, its
    /// connect service on `port`, announced by mDNS, not paired yet.
    pub fn wifi_phone(&self, guid: &str, ip: &str, port: u16, phone: Arc<Mutex<Phone>>) {
        phone.lock().unwrap().wifi_ip = Some(ip.to_owned());
        self.shared.state.lock().unwrap().net.push(NetPhone {
            guid: Some(guid.to_owned()),
            ip: ip.to_owned(),
            tls_port: Some(port),
            tcpip_port: None,
            paired: false,
            unauthorized: false,
            advertise: true,
            pairing: None,
            phone,
            slots: Vec::new(),
        });
    }

    /// "Pair device with pairing code" opened: a pairing service on `port`
    /// with this code (named as the phone names it: its GUID).
    pub fn open_pairing_code(&self, guid: &str, port: u16, code: &str) {
        let name = guid.to_owned();
        self.net(guid, |n| {
            n.pairing = Some(Pairing {
                name,
                port,
                code: code.to_owned(),
            })
        });
    }

    /// "Pair device with QR code" scanned this computer's code: a pairing
    /// service named as the code said, its password the code's.
    pub fn qr_scanned(&self, guid: &str, port: u16, name: &str, password: &str) {
        self.net(guid, |n| {
            n.pairing = Some(Pairing {
                name: name.to_owned(),
                port,
                code: password.to_owned(),
            })
        });
    }

    /// The pairing dialog was closed.
    pub fn close_pairing(&self, guid: &str) {
        self.net(guid, |n| n.pairing = None);
    }

    pub fn set_paired(&self, guid: &str, paired: bool) {
        self.net(guid, |n| n.paired = paired);
    }

    pub fn is_paired(&self, guid: &str) -> bool {
        self.net(guid, |n| n.paired)
    }

    /// Whether its services are announced (the phone left, Wireless
    /// debugging was switched off).
    pub fn set_advertise(&self, guid: &str, on: bool) {
        self.net(guid, |n| n.advertise = on);
    }

    /// The Wi-Fi dropped: its connections end (it is still announced -
    /// back once connected again).
    pub fn wifi_drop(&self, guid: &str) {
        let ids = self.net(guid, |n| std::mem::take(&mut n.slots));
        for id in ids {
            self.shared.unplug(id);
        }
    }

    /// A new address (DHCP): its connections end, and it is announced at
    /// the new one, its connect port new too.
    pub fn set_ip(&self, guid: &str, ip: &str, port: u16) {
        let (ids, phone) = self.net(guid, |n| {
            n.ip = ip.to_owned();
            n.tls_port = Some(port);
            (std::mem::take(&mut n.slots), n.phone.clone())
        });
        phone.lock().unwrap().wifi_ip = Some(ip.to_owned());
        for id in ids {
            self.shared.unplug(id);
        }
    }

    pub fn set_mdns(&self, mode: MdnsMode) {
        self.shared.state.lock().unwrap().mdns = mode;
    }

    pub fn set_pair_hang(&self, on: bool) {
        self.shared.state.lock().unwrap().pair_hang = on;
    }

    /// Whether a pairing makes the server connect by itself.
    pub fn set_auto_connect(&self, on: bool) {
        self.shared.state.lock().unwrap().auto_connect = on;
    }

    /// The `adb tcpip` port a phone listens on now (by its USB transport's
    /// phone).
    pub fn tcpip_port(&self, phone: &Arc<Mutex<Phone>>) -> Option<u16> {
        self.shared
            .state
            .lock()
            .unwrap()
            .net
            .iter()
            .find(|n| Arc::ptr_eq(&n.phone, phone))
            .and_then(|n| n.tcpip_port)
    }

    /// The phone's adbd (as `adb tcpip` left it) lists this computer's
    /// connections "unauthorized" from now on, or not.
    pub fn set_unauthorized(&self, phone: &Arc<Mutex<Phone>>, on: bool) {
        for n in self.shared.state.lock().unwrap().net.iter_mut() {
            if Arc::ptr_eq(&n.phone, phone) {
                n.unauthorized = on;
            }
        }
    }

    /// The serials listed now.
    pub fn serials(&self) -> Vec<String> {
        self.shared
            .state
            .lock()
            .unwrap()
            .slots
            .iter()
            .map(|s| s.serial.clone())
            .collect()
    }

    /// After `tcpip:` (adbd restarts): waits until `serial` is listed again
    /// under another id than `old`, and returns it. The fake's adbd leaves
    /// the list 50 ms after the service answers and is back 100 ms later; a
    /// caller that looks at once finds the old id (gone a moment after) and
    /// one that looks late - a loaded machine - finds nothing: both ended in
    /// "device not found" (review net-10 R10-9). None: not back within
    /// `within`.
    pub fn wait_listed_anew(&self, serial: &str, old: u64, within: Duration) -> Option<u64> {
        let t = std::time::Instant::now();
        loop {
            match self.transport_of(serial) {
                Some(id) if id != old => return Some(id),
                _ if t.elapsed() >= within => return None,
                _ => thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// The transport id of a serial listed now.
    pub fn transport_of(&self, serial: &str) -> Option<u64> {
        self.shared
            .state
            .lock()
            .unwrap()
            .slots
            .iter()
            .find(|s| s.serial == serial)
            .map(|s| s.transport_id)
    }
}
