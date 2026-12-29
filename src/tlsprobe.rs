//! Is the thing at `ip:port` speaking TLS adb or plain adb? Asked the way
//! the adb server itself learns it (AOSP, `adb.cpp`, `handle_new_connection`):
//! the first packet the other end answers a `CNXN` with. Wireless
//! debugging's listener answers `STLS` (the TLS upgrade), the legacy `adb
//! tcpip` port answers `AUTH` (an RSA token, no TLS), a phone that needs no
//! authentication answers `CNXN`.
//!
//! What this is and is not (docs/PHONE-NETWORK.md, "Which signal"): the adb
//! server tells nothing of a transport's type - `host:devices-l` lists
//! serial, state, product, model, device and transport id only - and the
//! server's own TLS client accepts any certificate the other end shows
//! (`SetCertVerifyCallback([](X509_STORE_CTX*) { return 1; })`), so no
//! signal from the server says *who* answered. This probe says what the
//! address speaks; a LAN attacker who answers `STLS` himself is a phone
//! that is not yours, which is what the companion's pinned key (and the
//! "is this your phone?" check) are for. What the probe does close: a
//! forged mDNS announcement can no longer turn a plaintext `adb tcpip` port
//! into a "TLS" one.
//!
//! Nothing is authenticated and nothing is changed: one connection, 24+7
//! bytes out, 24 bytes in.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use buddy_adb::Cancel;

const A_CNXN: u32 = 0x4e58_4e43;
const A_AUTH: u32 = 0x4854_5541;
const A_STLS: u32 = 0x534c_5453;
/// `A_VERSION_SKIP_CHECKSUM`: no data checksum is asked for.
const VERSION: u32 = 0x0100_0001;
const MAX_DATA: u32 = 256 * 1024;

/// What an address answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    /// `STLS`: Wireless debugging's TLS listener.
    Tls,
    /// `AUTH` (or `CNXN`): legacy adb, readable by anyone on the path.
    Plain,
    /// Something answered, but not adb.
    NotAdb,
    /// The port is open and said nothing in time.
    Silent,
    /// Nothing listens there (connection refused).
    Refused,
    /// Not reached: no route, filtered, timed out - the text says which.
    Unreachable(String),
}

impl Probe {
    /// Whether anything at the address speaks adb.
    pub fn adb(&self) -> bool {
        matches!(self, Probe::Tls | Probe::Plain)
    }
}

/// What tests use instead of the network (`set_override`): `addr` ->
/// answer ("*": any address not named). The fakes' phones live at addresses no real network has.
static OVERRIDE: Mutex<Vec<(String, Probe)>> = Mutex::new(Vec::new());

#[doc(hidden)]
pub fn set_override(addr: &str, p: Option<Probe>) {
    crate::hostnet::assert_turn("tlsprobe::set_override");
    let mut g = OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()); // gui-ok: tests only, never called by the window
    g.retain(|(a, _)| a != addr);
    if let Some(p) = p {
        g.push((addr.to_owned(), p));
    }
}

static SEQUENCE: Mutex<Vec<(String, Vec<Probe>)>> = Mutex::new(Vec::new());

/// The next probes of `addr` answer these, in order, before any override
/// (a peer that answers differently each time).
#[doc(hidden)]
pub fn set_override_sequence(addr: &str, answers: Vec<Probe>) {
    crate::hostnet::assert_turn("tlsprobe::set_override_sequence");
    let mut g = SEQUENCE.lock().unwrap_or_else(|e| e.into_inner()); // gui-ok: tests only, never called by the window
    g.retain(|(a, _)| a != addr);
    g.push((addr.to_owned(), answers));
}

fn header(command: u32, arg0: u32, arg1: u32, len: u32) -> [u8; 24] {
    let mut h = [0u8; 24];
    for (i, v) in [command, arg0, arg1, len, 0, command ^ 0xffff_ffff]
        .into_iter()
        .enumerate()
    {
        h[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    h
}

/// Windows sends a refused connect's SYN again (twice, by default) before
/// it says "refused": about 2 s. A shorter wait ends first, and a closed
/// port reads as "filtered, or no route" - the wrong next step.
const WINDOWS_REFUSAL: Duration = Duration::from_secs(3);

/// How long the connect may take when the caller waits `within`.
fn connect_bound(within: Duration, windows: bool) -> Duration {
    if windows {
        within.max(WINDOWS_REFUSAL)
    } else {
        within
    }
}

/// Asks `addr` what it speaks. Workers only. (On Windows the connect may
/// take longer than `within`: [`connect_bound`].)
// gui-worker: called from jobs only
pub fn probe(addr: SocketAddr, within: Duration, cancel: &Cancel) -> Probe {
    // (an address named, else the "*" the tests may set for every address
    // of their fakes: a probe of an address no network has costs its whole
    // time)
    if let Some(p) = {
        let mut g = SEQUENCE.lock().unwrap_or_else(|e| e.into_inner());
        let a = addr.to_string();
        g.iter_mut()
            .find(|(x, q)| *x == a && !q.is_empty())
            .map(|(_, q)| q.remove(0))
    } {
        return p;
    }
    if let Some(p) = {
        let g = OVERRIDE.lock().unwrap_or_else(|e| e.into_inner());
        let a = addr.to_string();
        g.iter()
            .find(|(x, _)| *x == a)
            .or_else(|| g.iter().find(|(x, _)| x == "*"))
            .map(|(_, p)| p.clone())
    } {
        return p;
    }
    let started = Instant::now();
    let mut s = match TcpStream::connect_timeout(&addr, connect_bound(within, cfg!(windows))) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => return Probe::Refused,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            return Probe::Unreachable("no answer in time (filtered, or no route)".into());
        }
        Err(e) => return Probe::Unreachable(e.to_string()),
    };
    let _ = s.set_nodelay(true);
    let banner = b"host::\0";
    let mut out = header(A_CNXN, VERSION, MAX_DATA, banner.len() as u32).to_vec();
    out.extend_from_slice(banner);
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    if s.write_all(&out).is_err() {
        return Probe::Silent;
    }
    let mut h = [0u8; 24];
    let mut got = 0;
    let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
    while got < 24 {
        if cancel.is_cancelled() {
            return Probe::Unreachable("cancelled".into());
        }
        match s.read(&mut h[got..]) {
            Ok(0) => {
                return if got == 0 {
                    Probe::Silent
                } else {
                    Probe::NotAdb
                };
            }
            Ok(n) => got += n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if started.elapsed() >= within {
                    return Probe::Silent;
                }
            }
            Err(_) => return Probe::Silent,
        }
    }
    let word = |i: usize| u32::from_le_bytes(h[i * 4..i * 4 + 4].try_into().unwrap());
    let (command, magic) = (word(0), word(5));
    if magic != command ^ 0xffff_ffff {
        return Probe::NotAdb;
    }
    match command {
        A_STLS => Probe::Tls,
        A_AUTH | A_CNXN => Probe::Plain,
        _ => Probe::NotAdb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A listener that answers the first packet with `command` (or not at all).
    fn serve(command: Option<u32>, garbage: bool) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut buf = [0u8; 64];
                let _ = s.read(&mut buf);
                if garbage {
                    let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
                } else if let Some(c) = command {
                    let _ = s.write_all(&header(c, 1, 0, 0));
                } else {
                    std::thread::sleep(Duration::from_secs(3));
                }
            }
        });
        addr
    }

    #[test]
    fn what_the_first_packet_says() {
        let c = Cancel::new();
        let t = Duration::from_secs(2);
        assert_eq!(probe(serve(Some(A_STLS), false), t, &c), Probe::Tls);
        assert_eq!(probe(serve(Some(A_AUTH), false), t, &c), Probe::Plain);
        assert_eq!(probe(serve(Some(A_CNXN), false), t, &c), Probe::Plain);
        assert_eq!(probe(serve(None, true), t, &c), Probe::NotAdb);
        assert_eq!(
            probe(serve(None, false), Duration::from_millis(600), &c),
            Probe::Silent
        );
    }

    #[test]
    fn windows_waits_long_enough_to_hear_a_refusal() {
        let ms = Duration::from_millis;
        assert_eq!(connect_bound(ms(900), true), ms(3000));
        assert_eq!(connect_bound(ms(2000), true), ms(3000));
        assert_eq!(connect_bound(ms(5000), true), ms(5000));
        assert_eq!(connect_bound(ms(900), false), ms(900));
    }

    #[test]
    fn nothing_listening_is_refused() {
        let c = Cancel::new();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        assert_eq!(probe(addr, Duration::from_secs(2), &c), Probe::Refused);
    }

    #[test]
    fn the_override_stands_in_for_the_network() {
        let _turn = crate::hostnet::Turn::exclusive();
        set_override("192.168.99.1:37000", Some(Probe::Tls));
        let c = Cancel::new();
        assert_eq!(
            probe(
                "192.168.99.1:37000".parse().unwrap(),
                Duration::from_secs(1),
                &c
            ),
            Probe::Tls
        );
        set_override("192.168.99.1:37000", None);
    }
}
