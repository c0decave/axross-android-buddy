//! Wireless debugging through the adb server (SPEC section 3: no transport
//! of our own on the network - the server pairs, discovers and connects):
//!
//! - `host:pair:<code>:<addr>` - pairing with a phone's "Wireless
//!   debugging" (Android 11+), by the six-digit code it shows or the
//!   password of a QR code this computer showed it. The server answers
//!   OKAY and a text: "Successfully paired to … [guid=adb-…]" or
//!   "Failed: …".
//! - `host:mdns:check` and `host:mdns:services` - the server's mDNS
//!   discovery: `<instance>\t<type>\t<ip>:<port>` a line.
//! - `host:connect:<addr>` / `host:disconnect:<serial>` - OKAY and a text
//!   ("connected to …", "already connected to …", "failed to …").
//! - the device services `tcpip:<port>` and `usb:` (adbd restarts on TCP
//!   or back on USB only).
//!
//! A pairing code or password is a [`Secret`]: never in a `Debug`, a
//! `Display` or an error text (the server's answer is cleaned of it), and
//! overwritten when dropped.

use std::fmt;
use std::net::{IpAddr, SocketAddr};

use crate::ctl::Ctl;
use crate::devices::Transport;
use crate::error::{AdbError, Result};
use crate::host::Adb;
use crate::text;

/// The mDNS service a paired phone's adbd offers for connections.
pub const CONNECT_TYPE: &str = "_adb-tls-connect._tcp";
/// The one its "Pair device" dialog offers while open.
pub const PAIRING_TYPE: &str = "_adb-tls-pairing._tcp";
/// The one an adbd in `tcpip` mode offers (Android 10 and older too).
pub const LEGACY_TYPE: &str = "_adb._tcp";

/// The port `adb tcpip` uses unless told otherwise.
pub const TCPIP_PORT: u16 = 5555;

/// At most this many services are read from one answer.
pub const MAX_SERVICES: usize = 256;
const MAX_LINE: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ServiceKind {
    /// `_adb-tls-connect._tcp`: a paired phone, ready for `connect`.
    Connect,
    /// `_adb-tls-pairing._tcp`: a phone waiting to be paired.
    Pairing,
    /// `_adb._tcp`: an adbd listening on TCP (`adb tcpip`).
    Legacy,
}

impl ServiceKind {
    pub fn type_name(self) -> &'static str {
        match self {
            ServiceKind::Connect => CONNECT_TYPE,
            ServiceKind::Pairing => PAIRING_TYPE,
            ServiceKind::Legacy => LEGACY_TYPE,
        }
    }

    fn parse(s: &str) -> Option<ServiceKind> {
        let s = s.trim_end_matches('.');
        [
            ServiceKind::Connect,
            ServiceKind::Pairing,
            ServiceKind::Legacy,
        ]
        .into_iter()
        .find(|k| k.type_name().eq_ignore_ascii_case(s))
    }
}

/// One service the server's mDNS found.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MdnsService {
    /// The instance name: for a connect service the phone's GUID
    /// (`adb-<serial>-<random>`), for a QR pairing the name this computer
    /// chose.
    pub name: String,
    pub kind: ServiceKind,
    pub addr: SocketAddr,
}

impl MdnsService {
    /// The serial the adb server gives a phone it connected through this
    /// service by name (its own mDNS auto-connect does so).
    pub fn serial(&self) -> String {
        format!("{}.{}", self.name, self.kind.type_name())
    }
}

/// An mDNS instance name as adb's are: `[A-Za-z0-9][A-Za-z0-9._-]{0,62}`
/// (one DNS label's length; never a space, a colon or a control).
pub fn valid_instance_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// `ip:port`, `[v6]:port` or a bare v6 with its port last; never port 0,
/// an unspecified or a multicast address.
pub fn parse_addr(s: &str) -> Option<SocketAddr> {
    let s = s.trim();
    if s.contains('%') {
        return parse_zoned(s);
    }
    let a = match s.parse::<SocketAddr>() {
        Ok(a) => a,
        Err(_) => {
            let (ip, port) = s.rsplit_once(':')?;
            // (a bare IPv6 with a port - `fe80::1:5555` - is ambiguous:
            // brackets or nothing; a port is digits only, no `+`)
            if ip.contains(':') && !(ip.starts_with('[') && ip.ends_with(']')) {
                return None;
            }
            if port.is_empty() || !port.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let ip: IpAddr = ip
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse()
                .ok()?;
            SocketAddr::new(ip, port.parse().ok()?)
        }
    };
    (a.port() != 0 && !a.ip().is_unspecified() && !a.ip().is_multicast()).then_some(a)
}

/// `[fe80::1%wlan0]:5555` or `[fe80::1%3]:5555`: an IPv6 link-local with
/// its zone (the interface it is on - without it the address cannot be
/// reached at all). A numeric zone is the interface index; a name is
/// resolved by the system's own numeric-literal lookup (no DNS: the host
/// part is validated as an IPv6 literal first). Only link-local addresses
/// take a zone; the zone's name is a short interface name.
fn parse_zoned(s: &str) -> Option<SocketAddr> {
    let rest = s.strip_prefix('[')?;
    let (inner, port) = rest.split_once("]:")?;
    let (ip, zone) = inner.split_once('%')?;
    let ip: std::net::Ipv6Addr = ip.parse().ok()?;
    if (ip.segments()[0] & 0xffc0) != 0xfe80
        || zone.is_empty()
        || zone.len() > 15
        || !zone
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        || port.is_empty()
        || !port.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    let scope = match zone.parse::<u32>() {
        Ok(n) if n != 0 => n,
        Ok(_) => return None,
        Err(_) => {
            use std::net::ToSocketAddrs;
            (format!("{ip}%{zone}").as_str(), port)
                .to_socket_addrs()
                .ok()?
                .find_map(|a| match a {
                    SocketAddr::V6(v) if v.scope_id() != 0 => Some(v.scope_id()),
                    _ => None,
                })?
        }
    };
    (port != 0).then(|| SocketAddr::V6(std::net::SocketAddrV6::new(ip, port, 0, scope)))
}

/// The text of `host:mdns:services`. Lines that do not parse are left out
/// (and counted); a service listed twice is kept once.
pub fn parse_mdns_services(text: &[u8]) -> (Vec<MdnsService>, usize) {
    let mut out: Vec<MdnsService> = Vec::new();
    let mut bad = 0;
    for line in text.split(|&c| c == b'\n').take(MAX_SERVICES * 4) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Some(s) = (line.len() <= MAX_LINE)
            .then(|| std::str::from_utf8(line).ok())
            .flatten()
            .and_then(parse_service_line)
        else {
            bad += 1;
            continue;
        };
        if out.len() >= MAX_SERVICES {
            bad += 1;
            continue;
        }
        if !out.iter().any(|o| o.name == s.name && o.kind == s.kind) {
            out.push(s);
        }
    }
    (out, bad)
}

fn parse_service_line(line: &str) -> Option<MdnsService> {
    // (tabs as adb prints them; runs of spaces from another build too)
    let fields: Vec<&str> = if line.contains('\t') {
        line.split('\t')
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .collect()
    } else {
        line.split_whitespace().collect()
    };
    let [name, kind, addr] = fields.as_slice() else {
        return None;
    };
    if !valid_instance_name(name) {
        return None;
    }
    Some(MdnsService {
        name: (*name).to_owned(),
        kind: ServiceKind::parse(kind)?,
        addr: parse_addr(addr)?,
    })
}

/// A connect service's serial (`adb-…._adb-tls-connect._tcp`): its
/// instance name - the phone's GUID.
pub fn guid_of_serial(serial: &str) -> Option<&str> {
    let s = serial.trim_end_matches('.');
    let name = s
        .strip_suffix(CONNECT_TYPE)
        .or_else(|| s.strip_suffix(LEGACY_TYPE))?
        .strip_suffix('.')?;
    valid_instance_name(name).then_some(name)
}

/// The phone's own serial (`ro.serialno`) in its GUID: adbd names itself
/// `adb-<serial>-<random>`.
pub fn serial_in_guid(guid: &str) -> Option<&str> {
    let rest = guid.strip_prefix("adb-")?;
    let (serial, tag) = rest.rsplit_once('-')?;
    (!serial.is_empty() && !tag.is_empty() && crate::devices::valid_serial(serial))
        .then_some(serial)
}

/// A serial that is a network transport: an mDNS service's, or anything of
/// a network's SHAPE (review net-8 R8-1): a `:port` (`ip:port`,
/// `phone.lan:5555`, `localhost:5555`, `[v6%zone]:port`), a bracket, a zone
/// mark. It is decided by shape and never by whether the text parses as an
/// address: an `adb connect phone.lan:5555` made in a terminal is a network
/// transport the server lists under that name, and a zone that no longer
/// parses is one too. Fail closed: only what is provably not a network
/// name is a cable. adb's USB serials (`R58M12345`, `0123456789ABCDEF`) and
/// an emulator's (`emulator-5554`) have no colon; adb lists the USB bus
/// path (`usb:1-2`) as a field of the line, never as a serial. (A phone whose
/// own serial holds a colon is a network transport to this program: it is
/// asked once, which is the safe side.)
pub fn is_wireless_serial(serial: &str) -> bool {
    guid_of_serial(serial).is_some()
        || serial.contains(':')
        || serial.starts_with('[')
        || serial.contains('%')
}

/// The address in an `ip:port` serial.
pub fn tcp_addr(serial: &str) -> Option<SocketAddr> {
    // (an emulator is "emulator-5554"; a USB serial has no colon)
    serial.contains(':').then(|| parse_addr(serial)).flatten()
}

/// A pairing code or QR password: never printed, overwritten when dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// The six digits "Pair device with pairing code" shows (spaces and
    /// dashes typed between them are let go).
    pub fn pairing_code(typed: &str) -> std::result::Result<Secret, &'static str> {
        let digits: String = typed
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        if digits.len() != 6 || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return Err("the pairing code is six digits");
        }
        Ok(Secret(digits))
    }

    /// A QR code's password: 6 to 64 letters and digits (what this program
    /// makes; the server splits its request at the first colon).
    pub fn password(p: &str) -> std::result::Result<Secret, &'static str> {
        if !(6..=64).contains(&p.len()) || !p.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err("not a pairing password");
        }
        Ok(Secret(p.to_owned()))
    }

    /// The secret itself: for the request and the QR code only.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// `text` with the secret replaced (an answer that echoed it).
    pub fn redact(&self, text: &str) -> String {
        if self.0.is_empty() {
            text.to_owned()
        } else {
            text.replace(&self.0, "<code>")
        }
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<hidden>)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // (best effort: the bytes are overwritten before the memory goes
        // back; black_box keeps the writes from being optimised away)
        let mut b = std::mem::take(&mut self.0).into_bytes();
        b.iter_mut().for_each(|c| *c = 0);
        std::hint::black_box(&b);
    }
}

/// Why a pairing did not succeed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairError {
    /// The phone refused the code, or its pairing port was not there (the
    /// dialog was closed or opened again: a new port and code each time).
    WrongCodeOrClosed,
    /// The server could not use the address.
    BadAddress(String),
    /// This adb server knows no pairing (platform-tools older than 30).
    Unsupported,
    /// No answer within the time.
    Timeout,
    Cancelled,
    /// Another failure the server named (its text, cleaned of the code).
    Failed(String),
    /// The server could not be asked.
    Adb(AdbError),
}

impl fmt::Display for PairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PairError::WrongCodeOrClosed => f.write_str(
                "the phone did not accept the pairing: a wrong code, or its pairing dialog was \
                 closed or opened again (each time it shows a new port and code)",
            ),
            PairError::BadAddress(m) => write!(f, "the address was not usable: {m}"),
            PairError::Unsupported => f.write_str(
                "this ADB server cannot pair (it needs Android platform-tools 30 or newer)",
            ),
            PairError::Timeout => f.write_str(
                "no answer in time: is the phone on the same network, and its pairing dialog still open?",
            ),
            PairError::Cancelled => f.write_str("cancelled"),
            PairError::Failed(m) => write!(f, "the pairing failed: {m}"),
            PairError::Adb(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PairError {}

impl From<AdbError> for PairError {
    fn from(e: AdbError) -> Self {
        match e {
            AdbError::Timeout => PairError::Timeout,
            AdbError::Cancelled => PairError::Cancelled,
            e => PairError::Adb(e),
        }
    }
}

/// A pairing that succeeded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paired {
    /// The phone's GUID (`adb-<serial>-<random>`), when the server said it.
    pub guid: Option<String>,
}

/// The server's answer to `host:pair`, read.
pub fn parse_pair_answer(answer: &str, code: &Secret) -> std::result::Result<Paired, PairError> {
    let a = code.redact(answer);
    let a = a.trim();
    if a.starts_with("Successfully paired") {
        let guid = a
            .split_once("[guid=")
            .and_then(|(_, r)| r.split_once(']'))
            .map(|(g, _)| g.trim())
            .filter(|g| valid_instance_name(g))
            .map(str::to_owned);
        return Ok(Paired { guid });
    }
    let lower = a.to_ascii_lowercase();
    if lower.contains("wrong password") || lower.contains("connection was dropped") {
        Err(PairError::WrongCodeOrClosed)
    } else if lower.contains("parse address") || lower.contains("invalid port") {
        Err(PairError::BadAddress(text::clean_line(a, 200)))
    } else {
        Err(PairError::Failed(text::clean_line(a, 200)))
    }
}

/// What `host:connect` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connected {
    Now,
    /// It was connected before.
    Already,
}

/// Why a connect did not succeed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectError {
    /// Nothing answered there (refused, unreachable, timed out).
    Unreachable(String),
    /// It answered but did not take this computer's key: not paired (or
    /// the pairing was removed on the phone).
    NotPaired(String),
    Failed(String),
    Adb(AdbError),
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::Unreachable(m) => write!(
                f,
                "the phone did not answer ({m}): is Wireless debugging on, and the phone on this network?"
            ),
            ConnectError::NotPaired(m) => write!(
                f,
                "the phone did not accept this computer ({m}): pair it first (QR code or pairing code)"
            ),
            ConnectError::Failed(m) => write!(f, "the connection failed: {m}"),
            ConnectError::Adb(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ConnectError {}

/// The server's answer to `host:connect`, read.
pub fn parse_connect_answer(answer: &str) -> std::result::Result<Connected, ConnectError> {
    let a = text::clean_line(answer.trim(), 200);
    let lower = a.to_ascii_lowercase();
    if lower.starts_with("already connected") {
        Ok(Connected::Already)
    } else if lower.starts_with("connected to") {
        Ok(Connected::Now)
    } else if lower.contains("authenticate") || lower.contains("unauthorized") {
        Err(ConnectError::NotPaired(a))
    } else if [
        "refused",
        "unreachable",
        "no route",
        "timed out",
        "timeout",
        "cannot resolve",
        "unable to connect",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        Err(ConnectError::Unreachable(a))
    } else {
        Err(ConnectError::Failed(a))
    }
}

/// Whether the server's mDNS discovery runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdnsStatus {
    /// It runs (the server's text: its version).
    Available(String),
    /// It does not (why, as the server said).
    Unavailable(String),
}

impl MdnsStatus {
    pub fn available(&self) -> bool {
        matches!(self, MdnsStatus::Available(_))
    }
}

/// An address to pair with or connect to: `ip:port` or an mDNS instance.
pub fn check_target(addr: &str) -> Result<()> {
    if addr.parse::<IpAddr>().is_ok() {
        return Err(AdbError::Refused("the port is missing (IP:port)".into()));
    }
    // (an address in its normal form only: what is sent is what was
    // checked - review wifi F7)
    if parse_addr(addr).is_some_and(|a| a.to_string() == addr) || valid_instance_name(addr) {
        Ok(())
    } else {
        Err(AdbError::Refused("not an address (IP:port)".into()))
    }
}

impl Adb {
    /// `host:mdns:check`.
    pub fn mdns_check(&self, ctl: &Ctl) -> Result<MdnsStatus> {
        let mut c = match self.host("host:mdns:check", ctl) {
            Ok(c) => c,
            Err(AdbError::Fail(m)) => return Ok(MdnsStatus::Unavailable(m)),
            Err(e) => return Err(e),
        };
        let b = c.read_hex_block(4096, "the mDNS check")?;
        let t = text::clean_line(String::from_utf8_lossy(&b).trim(), 200);
        Ok(
            if t.to_ascii_lowercase().starts_with("error") || t.contains("unavailable") {
                MdnsStatus::Unavailable(t)
            } else {
                MdnsStatus::Available(t)
            },
        )
    }

    /// `host:mdns:services`: what the server's mDNS sees now.
    pub fn mdns_services(&self, ctl: &Ctl) -> Result<Vec<MdnsService>> {
        let mut c = self.host("host:mdns:services", ctl)?;
        let b = c.read_hex_block(MAX_SERVICES * MAX_LINE, "the mDNS services")?;
        Ok(parse_mdns_services(&b).0)
    }

    /// `host:pair:<code>:<addr>`: `addr` is the phone's `ip:port` from its
    /// pairing dialog, or a pairing service's instance name.
    pub fn pair(
        &self,
        code: &Secret,
        addr: &str,
        ctl: &Ctl,
    ) -> std::result::Result<Paired, PairError> {
        check_target(addr).map_err(|_| PairError::BadAddress("not IP:port".into()))?;
        let mut req = format!("host:pair:{}:{addr}", code.expose());
        let sent = self.host(&req, ctl);
        // (the request's copy of the code is overwritten at once)
        let mut b = std::mem::take(&mut req).into_bytes();
        b.iter_mut().for_each(|c| *c = 0);
        std::hint::black_box(&b);
        let mut c = match sent {
            Ok(c) => c,
            Err(AdbError::Fail(m)) if m.contains("unknown host service") => {
                return Err(PairError::Unsupported);
            }
            Err(AdbError::Fail(m)) => return Err(PairError::Failed(code.redact(&m))),
            Err(e) => return Err(e.into()),
        };
        // (the server answers only once the phone did)
        let b = c.read_hex_block(4096, "the pairing answer")?;
        parse_pair_answer(&String::from_utf8_lossy(&b), code)
    }

    /// `host:connect:<addr>`: `ip:port`, or a connect service's instance.
    pub fn connect(&self, addr: &str, ctl: &Ctl) -> std::result::Result<Connected, ConnectError> {
        check_target(addr).map_err(ConnectError::Adb)?;
        let mut c = match self.host(&format!("host:connect:{addr}"), ctl) {
            Ok(c) => c,
            Err(AdbError::Fail(m)) => return Err(ConnectError::Failed(m)),
            Err(e) => return Err(ConnectError::Adb(e)),
        };
        let b = c
            .read_hex_block(4096, "the connect answer")
            .map_err(ConnectError::Adb)?;
        parse_connect_answer(&String::from_utf8_lossy(&b))
    }

    /// `host:disconnect:<serial>`: Ok when it was connected.
    pub fn disconnect(&self, serial: &str, ctl: &Ctl) -> Result<()> {
        crate::devices::check_serial(serial)?;
        let mut c = self.host(&format!("host:disconnect:{serial}"), ctl)?;
        let b = c.read_hex_block(4096, "the disconnect answer")?;
        let t = text::clean_line(String::from_utf8_lossy(&b).trim(), 200);
        if t.starts_with("disconnected") || t.is_empty() {
            Ok(())
        } else {
            Err(AdbError::NotFound(t))
        }
    }

    /// The device service `tcpip:<port>`: adbd restarts listening on TCP
    /// too (until the phone restarts). Its answer ("restarting in TCP mode
    /// port: 5555").
    pub fn tcpip(&self, t: &Transport, port: u16, ctl: &Ctl) -> Result<String> {
        if port == 0 {
            return Err(AdbError::Refused("port 0".into()));
        }
        self.restart_service(t, &format!("tcpip:{port}"), ctl)
    }

    /// The device service `usb:`: adbd stops listening on TCP.
    pub fn usb(&self, t: &Transport, ctl: &Ctl) -> Result<String> {
        self.restart_service(t, "usb:", ctl)
    }

    fn restart_service(&self, t: &Transport, service: &str, ctl: &Ctl) -> Result<String> {
        let mut c = self.open(t, service.as_bytes(), ctl)?;
        // (adbd answers, then restarts: the stream ends with it)
        let b = match c.read_to_end(4096, "the restart answer") {
            Ok(b) => b,
            Err(AdbError::Io(_)) | Err(AdbError::Lost(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        let text = text::clean_line(String::from_utf8_lossy(&b).trim(), 200);
        if text.is_empty() || text.starts_with("restarting") {
            Ok(text)
        } else {
            Err(AdbError::Fail(text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review net-5 R5-8: a link-local IPv6 address with its zone.
    #[test]
    fn a_link_local_with_a_zone_parses_and_keeps_its_scope() {
        let a = parse_addr("[fe80::1%3]:5555").unwrap();
        match a {
            SocketAddr::V6(v) => {
                assert_eq!(v.scope_id(), 3);
                assert_eq!(v.port(), 5555);
            }
            _ => panic!("{a}"),
        }
        // (and the text of it carries the scope: it is the same address again)
        assert_eq!(parse_addr(&a.to_string()), Some(a));
        // only link-local, only a short zone, only digits for the port
        assert!(parse_addr("[2001:db8::1%3]:5555").is_none());
        assert!(parse_addr("[fe80::1%]:5555").is_none());
        assert!(parse_addr("[fe80::1%0]:5555").is_none());
        assert!(parse_addr("[fe80::1%a b]:5555").is_none());
        assert!(parse_addr("[fe80::1%averyveryverylongname]:5555").is_none());
        assert!(parse_addr("[fe80::1%3]:0").is_none());
        assert!(parse_addr("fe80::1%3:5555").is_none());
        assert!(parse_addr("[fe80::1%3]:+5").is_none());
        // a name of an interface this machine has (the loopback has an index everywhere)
        #[cfg(target_os = "linux")]
        {
            let a = parse_addr("[fe80::1%lo]:5555").unwrap();
            assert!(matches!(a, SocketAddr::V6(v) if v.scope_id() != 0));
        }
        // an interface that does not exist is no address
        assert!(parse_addr("[fe80::1%nosuchif0]:5555").is_none());
    }

    #[test]
    fn services_parse() {
        let text = b"adb-R58M12345-AbCdEf\t_adb-tls-connect._tcp\t192.168.1.20:37123\n\
studio-Xy12abCD34\t_adb-tls-pairing._tcp.\t192.168.1.20:41001\n\
adb-R58M12345\t_adb._tcp\t192.168.1.20:5555\n\
adb-R58M12345-AbCdEf\t_adb-tls-connect._tcp\t192.168.1.20:37123\n\
v6-phone  _adb-tls-connect._tcp  [fe80::1]:40000\n\
bad name\t_adb-tls-connect._tcp\t1.2.3.4:5\n\
x\t_other._tcp\t1.2.3.4:5\n\
y\t_adb-tls-connect._tcp\t1.2.3.4:0\n\
z\t_adb-tls-connect._tcp\t0.0.0.0:5\n\
\n";
        let (list, bad) = parse_mdns_services(text);
        assert_eq!(list.len(), 4, "{list:?}");
        assert_eq!(bad, 4);
        assert_eq!(list[0].kind, ServiceKind::Connect);
        assert_eq!(list[0].name, "adb-R58M12345-AbCdEf");
        assert_eq!(list[0].addr, "192.168.1.20:37123".parse().unwrap());
        assert_eq!(
            list[0].serial(),
            "adb-R58M12345-AbCdEf._adb-tls-connect._tcp"
        );
        assert_eq!(list[1].kind, ServiceKind::Pairing);
        assert_eq!(list[2].kind, ServiceKind::Legacy);
        assert_eq!(list[3].addr.ip(), "fe80::1".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn hostile_service_lists() {
        // control characters, overlong lines, not UTF-8: left out
        let mut t =
            b"a\x1bb\t_adb-tls-connect._tcp\t1.2.3.4:5\n\xff\xfe\t_adb._tcp\t1.2.3.4:5\n".to_vec();
        t.extend(std::iter::repeat_n(b'a', 5000));
        t.push(b'\n');
        let (list, bad) = parse_mdns_services(&t);
        assert!(list.is_empty());
        assert_eq!(bad, 3);
        // a flood is capped
        let mut t = Vec::new();
        for i in 0..2000 {
            t.extend(format!("p{i}\t_adb-tls-connect._tcp\t10.0.0.1:{}\n", 1000 + i).bytes());
        }
        assert_eq!(parse_mdns_services(&t).0.len(), MAX_SERVICES);
    }

    #[test]
    fn serials_and_guids() {
        let s = "adb-R58M12345-AbCdEf._adb-tls-connect._tcp";
        assert_eq!(guid_of_serial(s), Some("adb-R58M12345-AbCdEf"));
        assert_eq!(serial_in_guid("adb-R58M12345-AbCdEf"), Some("R58M12345"));
        assert_eq!(serial_in_guid("studio-abc"), None);
        assert!(is_wireless_serial(s));
        assert!(is_wireless_serial("192.168.1.20:5555"));
        assert!(!is_wireless_serial("emulator-5554"));
        assert!(!is_wireless_serial("R58M12345"));
        assert_eq!(
            tcp_addr("192.168.1.20:5555"),
            Some("192.168.1.20:5555".parse().unwrap())
        );
        assert_eq!(guid_of_serial("R58M12345"), None);
    }

    /// Review net-8 R8-1: a network transport is known by its shape, not by
    /// parsing as an address.
    #[test]
    fn network_serials_are_decided_by_shape_and_fail_closed() {
        for s in [
            "phone.lan:5555",
            "pixel.local:5555",
            "localhost:5555",
            "myphone:5555",
            "[fe80::1%gone0]:5555",
            "[fe80::1]:5555",
            "fe80::1%wlan0",
            "fe80::1",
            "10.0.0.1:5555",
            "phone.lan:",
            "host:port",
            "garbage:%%",
        ] {
            assert!(is_wireless_serial(s), "{s} must be a network transport");
        }
        for s in [
            "R58M12345",
            "0123456789ABCDEF",
            "emulator-5554",
            "1234-ABCD_x.y",
            "HT7A91A02345",
        ] {
            assert!(!is_wireless_serial(s), "{s} must be a cable");
        }
    }

    #[test]
    fn codes_are_checked_and_hidden() {
        let c = Secret::pairing_code(" 123 456 ").unwrap();
        assert_eq!(c.expose(), "123456");
        assert!(Secret::pairing_code("12345").is_err());
        assert!(Secret::pairing_code("12345a").is_err());
        assert!(Secret::pairing_code("1234567").is_err());
        assert_eq!(format!("{c:?}"), "Secret(<hidden>)");
        assert!(Secret::password("abc:def12").is_err());
        assert!(Secret::password("abcDEF123456").is_ok());
        assert_eq!(c.redact("x 123456 y"), "x <code> y");
    }

    #[test]
    fn pair_answers() {
        let c = Secret::pairing_code("123456").unwrap();
        let ok = parse_pair_answer(
            "Successfully paired to 192.168.1.20:41001 [guid=adb-R58M12345-AbCdEf]",
            &c,
        )
        .unwrap();
        assert_eq!(ok.guid.as_deref(), Some("adb-R58M12345-AbCdEf"));
        assert_eq!(
            parse_pair_answer("Failed: Wrong password or connection was dropped.", &c),
            Err(PairError::WrongCodeOrClosed)
        );
        assert!(matches!(
            parse_pair_answer("Failed to parse address for pairing: bad", &c),
            Err(PairError::BadAddress(_))
        ));
        // an answer that echoes the code never carries it on
        let e = parse_pair_answer("Failed: something 123456", &c).unwrap_err();
        assert!(!e.to_string().contains("123456"), "{e}");
        // a guid that is not one is let go, the pairing still counts
        let ok = parse_pair_answer("Successfully paired to x [guid=a b]", &c).unwrap();
        assert_eq!(ok.guid, None);
    }

    #[test]
    fn connect_answers() {
        assert_eq!(
            parse_connect_answer("connected to 192.168.1.20:5555"),
            Ok(Connected::Now)
        );
        assert_eq!(
            parse_connect_answer("already connected to 192.168.1.20:5555"),
            Ok(Connected::Already)
        );
        assert!(matches!(
            parse_connect_answer("failed to connect to '192.168.1.20:5555': Connection refused"),
            Err(ConnectError::Unreachable(_))
        ));
        assert!(matches!(
            parse_connect_answer("failed to authenticate to 192.168.1.20:37123"),
            Err(ConnectError::NotPaired(_))
        ));
        assert!(matches!(
            parse_connect_answer("something else"),
            Err(ConnectError::Failed(_))
        ));
    }

    #[test]
    fn targets() {
        assert!(check_target("192.168.1.20:5555").is_ok());
        assert!(check_target("[fe80::1]:5555").is_ok());
        assert!(check_target("adb-R58M12345-AbCdEf").is_ok());
        assert!(check_target("1.2.3.4:5555:x").is_err());
        assert!(check_target("192.168.1.20").is_err());
        assert!(check_target("a b").is_err());
        assert!(check_target("").is_err());
        // review wifi F7: a port with a plus, a bare IPv6 with a port,
        // an address not in its normal form
        assert!(check_target("1.2.3.4:+5").is_err());
        assert!(check_target("fe80::1:5555").is_err());
        assert!(check_target(" 192.168.1.20:5555").is_err());
        assert!(parse_addr("1.2.3.4:+5").is_none());
        assert!(parse_addr("fe80::1:5555").is_none());
        assert!(parse_addr("1.2.3.4:").is_none());
        assert_eq!(
            parse_addr(" [fe80::1]:5555 ").unwrap().to_string(),
            "[fe80::1]:5555"
        );
        assert!(crate::devices::valid_serial("[fe80::1]:5555"));
        assert!(is_wireless_serial("[fe80::1]:5555"));
        assert!(!crate::devices::valid_serial("[fe80::1]:5555x"));
        assert!(!crate::devices::valid_serial("[a b]"));
        assert!(check_target("evil:host:transport-id:1").is_err());
    }
}
