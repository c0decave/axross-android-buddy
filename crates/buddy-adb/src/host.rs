//! The adb server: where it is (loopback only), the host services, and
//! opening a service on one device.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::conn::Conn;
use crate::ctl::Ctl;
use crate::devices::{self, DeviceEntry, Transport};
use crate::error::{AdbError, Result};

pub const DEFAULT_PORT: u16 = 5037;

/// The adb server's address. Only loopback: an `ADB_SERVER_SOCKET` or a
/// setting that names another host is refused, never followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub addr: SocketAddr,
}

impl Default for Server {
    fn default() -> Self {
        Server {
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT),
        }
    }
}

impl Server {
    pub fn new(addr: SocketAddr) -> Result<Server> {
        if !addr.ip().is_loopback() {
            return Err(AdbError::Refused(
                "the ADB server must be on this computer (loopback)".into(),
            ));
        }
        Ok(Server { addr })
    }

    /// As the adb tool finds it: `ADB_SERVER_SOCKET=tcp:[host:]port`, else
    /// `ANDROID_ADB_SERVER_PORT`, else 5037 - loopback only.
    pub fn from_env() -> Result<Server> {
        if let Ok(spec) = std::env::var("ADB_SERVER_SOCKET")
            && !spec.is_empty()
        {
            return Server::new(parse_socket_spec(&spec)?);
        }
        if let Ok(port) = std::env::var("ANDROID_ADB_SERVER_PORT")
            && !port.is_empty()
        {
            let port: u16 = port
                .parse()
                .map_err(|_| AdbError::Refused("ANDROID_ADB_SERVER_PORT is not a port".into()))?;
            return Server::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
        }
        Ok(Server::default())
    }
}

/// `tcp:5037`, `tcp:localhost:5037`, `tcp:127.0.0.1:5037`, `tcp:[::1]:5037`.
pub fn parse_socket_spec(spec: &str) -> Result<SocketAddr> {
    let bad = || AdbError::Refused("ADB_SERVER_SOCKET is not tcp:[host:]port".into());
    let rest = spec.strip_prefix("tcp:").ok_or_else(bad)?;
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, p),
        None => ("127.0.0.1", rest),
    };
    let port: u16 = port.parse().map_err(|_| bad())?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let ip: IpAddr = if host.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        host.parse().map_err(|_| bad())?
    };
    Ok(SocketAddr::new(ip, port))
}

/// What a device's adbd can do (`host-transport-id:<id>:features`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Features {
    pub list: Vec<String>,
    pub shell_v2: bool,
    pub stat_v2: bool,
    pub ls_v2: bool,
    pub cmd: bool,
    pub abb_exec: bool,
}

impl Features {
    pub fn parse(text: &[u8]) -> Features {
        let text = String::from_utf8_lossy(text);
        let list: Vec<String> = text
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .take(256)
            .map(str::to_owned)
            .collect();
        let has = |n: &str| list.iter().any(|f| f == n);
        Features {
            shell_v2: has("shell_v2"),
            stat_v2: has("stat_v2"),
            ls_v2: has("ls_v2"),
            cmd: has("cmd"),
            abb_exec: has("abb_exec"),
            list,
        }
    }
}

/// Where a reboot goes: a fixed set, never text from elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebootTarget {
    System,
    Bootloader,
    Recovery,
    Fastboot,
    Sideload,
}

impl RebootTarget {
    pub const ALL: [RebootTarget; 5] = [
        RebootTarget::System,
        RebootTarget::Bootloader,
        RebootTarget::Recovery,
        RebootTarget::Fastboot,
        RebootTarget::Sideload,
    ];

    pub fn service(self) -> &'static str {
        match self {
            RebootTarget::System => "reboot:",
            RebootTarget::Bootloader => "reboot:bootloader",
            RebootTarget::Recovery => "reboot:recovery",
            RebootTarget::Fastboot => "reboot:fastboot",
            RebootTarget::Sideload => "reboot:sideload",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RebootTarget::System => "Restart",
            RebootTarget::Bootloader => "Bootloader (fastboot)",
            RebootTarget::Recovery => "Recovery",
            RebootTarget::Fastboot => "fastbootd (userspace fastboot)",
            RebootTarget::Sideload => "Sideload",
        }
    }
}

/// The device list's watchdog (chaos BUG-02, design §7): a probe this
/// often ...
pub const PROBE_EVERY: Duration = Duration::from_secs(5);
/// ... answered within this ...
pub const PROBE_DEADLINE: Duration = Duration::from_secs(5);
/// ... or after this many misses in a row the server is down.
pub const PROBE_MISSES: u32 = 3;

/// Two lists that name the same devices in the same states.
fn same_list(a: &[DeviceEntry], b: &[DeviceEntry]) -> bool {
    let key = |l: &[DeviceEntry]| {
        let mut v: Vec<(String, String, Option<u64>)> = l
            .iter()
            .map(|e| (e.serial.clone(), format!("{:?}", e.state), e.transport_id))
            .collect();
        v.sort();
        v
    };
    key(a) == key(b)
}

/// A client of one adb server.
#[derive(Clone, Debug, Default)]
pub struct Adb {
    pub server: Server,
}

impl Adb {
    pub fn new(server: Server) -> Adb {
        Adb { server }
    }

    /// A host request answered with OKAY: the connection, ready for the rest.
    pub fn host(&self, req: &str, ctl: &Ctl) -> Result<Conn> {
        let mut c = Conn::connect(self.server.addr, ctl)?;
        c.send_request(req.as_bytes())?;
        c.read_status()?;
        Ok(c)
    }

    /// The server's protocol version (`host:version`).
    pub fn version(&self, ctl: &Ctl) -> Result<u32> {
        let mut c = self.host("host:version", ctl)?;
        let b = c.read_hex_block(16, "the version")?;
        let s = std::str::from_utf8(&b).map_err(|_| AdbError::Protocol("version".into()))?;
        u32::from_str_radix(s, 16).map_err(|_| AdbError::Protocol("version".into()))
    }

    /// `host:kill`: the server ends (it answers first). Its phones' network
    /// transports end with it; the server is started again by whoever
    /// starts it.
    pub fn kill_server(&self, ctl: &Ctl) -> Result<()> {
        let _ = self.host("host:kill", ctl)?;
        Ok(())
    }

    /// The devices the server knows now.
    pub fn devices(&self, ctl: &Ctl) -> Result<Vec<DeviceEntry>> {
        let mut c = self.host("host:devices-l", ctl)?;
        let b = c.read_hex_block(devices::MAX_LINES * devices::MAX_LINE, "the device list")?;
        let list = devices::parse_devices_l(&b).0;
        crate::link::note_list(self.server.addr, &list);
        Ok(list)
    }

    /// Is the device list of this adb server followed now (see
    /// [`crate::link::following`])?
    pub fn following(&self) -> bool {
        crate::link::following(self.server.addr)
    }

    /// The counters that say whether `t`'s link changed since they were
    /// last read (see [`crate::link`]).
    pub fn link_epoch(&self, t: &Transport) -> crate::link::LinkEpoch {
        crate::link::epoch(self.server.addr, &t.serial)
    }

    /// A command on `t` failed with `e`: that could mean the link changed
    /// (not a cancel), so remembered "same phone" answers for `t` are void.
    pub fn note_failure(&self, t: &Transport, e: &AdbError) {
        if !matches!(e, AdbError::Cancelled) {
            crate::link::note_serial(self.server.addr, &t.serial);
        }
    }

    /// Follows the device list: `on_list` is called with every new list and
    /// returns false to stop. Ends with Ok when the server closes the stream
    /// (it was stopped) or `on_list` said stop; with Cancelled on cancel.
    ///
    /// A watchdog (chaos BUG-02; the design's ServerSupervisor) asks
    /// `host:version` every [`PROBE_EVERY`] on a connection of its own
    /// with a [`PROBE_DEADLINE`]: [`PROBE_MISSES`] misses in a row - with
    /// nothing else heard from the server meanwhile ([`crate::live`]: a busy
    /// server is slow, not gone) - end the
    /// list with [`AdbError::NoServer`] ("does not answer") - a hung server
    /// is said instead of its old list shown as live. So does a list the
    /// server, asked directly, contradicts on two probes in a row (the
    /// stream stopped following it).
    pub fn track_devices(
        &self,
        ctl: &Ctl,
        mut on_list: impl FnMut(Vec<DeviceEntry>) -> bool,
    ) -> Result<()> {
        let addr = self.server.addr;
        // (a followed list that starts or ends is a server that may be
        // another one)
        crate::link::note_server(addr);
        // (counted from before the first connect: the counters are only
        // trusted while someone sees every change)
        let _following = crate::link::Following::new(addr);
        let mut c = self.host("host:track-devices-l", ctl)?;
        // (from here on only the cancel flag and the watchdog end it: the
        // list may not change for hours). The watchdog cancels a scope of
        // the caller's own: the connection shuts down with it (S1).
        let scope = ctl.cancel.child();
        c.set_ctl(Ctl::until_cancelled().with_cancel(&scope));
        let last: Arc<Mutex<Option<Vec<DeviceEntry>>>> = Arc::new(Mutex::new(None));
        let down: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        // (the probes see the caller's job scope too: built inside it on
        // the watchdog's thread - a Ctl built outside a scope never sees it,
        // review 4, N4-L14)
        let job = crate::ctl::current_scope();
        let dog = {
            let (me, last, down, cancel, scope) = (
                self.clone(),
                last.clone(),
                down.clone(),
                ctl.cancel.clone(),
                scope.clone(),
            );
            std::thread::Builder::new()
                .name("buddy-adb-watchdog".into())
                .spawn(move || {
                    let run = move || {
                        let mut misses = 0;
                        let mut contradicted = 0;
                        loop {
                            // (after a miss the next probe comes soon: a hung
                            // server is said within about 10 s)
                            let pause = if misses > 0 {
                                Duration::from_secs(1)
                            } else {
                                PROBE_EVERY
                            };
                            match stop_rx.recv_timeout(pause) {
                                Err(mpsc::RecvTimeoutError::Timeout) => {}
                                _ => return,
                            }
                            let probe = Ctl::timeout(PROBE_DEADLINE).with_cancel(&cancel);
                            let asked = std::time::Instant::now();
                            let why = match me.version(&probe) {
                                Err(AdbError::Cancelled) => return,
                                // (a busy server - a screencap loop, a USB
                                // transfer - is slow to answer a probe: any
                                // other answer of it meanwhile, the list's
                                // included, says it is alive)
                                Err(e) if crate::live::heard_since(me.server.addr, asked) => {
                                    log::debug!(
                                        "adb watchdog: probe missed ({e}), but the server answered other connections meanwhile: alive"
                                    );
                                    misses = 0;
                                    None
                                }
                                Err(e) => {
                                    misses += 1;
                                    log::debug!(
                                        "adb watchdog: probe missed ({e}), {misses} of {PROBE_MISSES} in a row"
                                    );
                                    (misses >= PROBE_MISSES)
                                        .then(|| "no answer to its probes".to_owned())
                                }
                                Ok(_) => {
                                    misses = 0;
                                    let now = me.devices(&probe).ok();
                                    let seen = last.lock().unwrap().clone();
                                    match (now, seen) {
                                        (Some(now), Some(seen)) if !same_list(&now, &seen) => {
                                            contradicted += 1;
                                        }
                                        _ => contradicted = 0,
                                    }
                                    if contradicted > 0 {
                                        log::debug!(
                                            "adb watchdog: the server's list differs from the followed one ({contradicted} in a row)"
                                        );
                                    }
                                    (contradicted >= 2)
                                        .then(|| "its device list stopped following it".to_owned())
                                }
                            };
                            if let Some(why) = why {
                                log::warn!("adb watchdog: the server is down: {why}");
                                crate::link::note_server(me.server.addr);
                                *down.lock().unwrap() = Some(why);
                                scope.cancel();
                                return;
                            }
                        }
                    };
                    match job {
                        Some(sc) => crate::ctl::with_scope(sc, run),
                        None => run(),
                    }
                })
                .map_err(|e| AdbError::Io(e.to_string()))?
        };
        let r = (|| {
            while let Some(b) =
                c.read_hex_block_or_end(devices::MAX_LINES * devices::MAX_LINE, "the device list")?
            {
                let list = devices::parse_devices_l(&b).0;
                crate::link::note_list(addr, &list);
                *last.lock().unwrap() = Some(list.clone());
                if !on_list(list) {
                    break;
                }
            }
            Ok(())
        })();
        drop(stop_tx);
        let _ = dog.join();
        crate::link::note_server(addr);
        if let Some(why) = down.lock().unwrap().take() {
            return Err(AdbError::NoServer(why));
        }
        r
    }

    /// A connection switched to `t`, the service opened on it.
    pub fn open(&self, t: &Transport, service: &[u8], ctl: &Ctl) -> Result<Conn> {
        devices::check_serial(&t.serial)?;
        // (the lowest layer of the plaintext gate: a network transport whose
        // question is open is asked for nothing but the card's own reads)
        crate::gate::check(&t.serial, service)?;
        // (a phone on a slow link: its calls get the link's longer times -
        // only its own, review net-1 N5)
        let ctl = &ctl.for_link(crate::ctl::link_factor(&t.serial));
        let r = (|| {
            let mut c = Conn::connect(self.server.addr, ctl)?;
            c.send_request(t.switch_request().as_bytes())?;
            c.read_status().map_err(|e| match e {
                AdbError::Fail(m) => AdbError::NotFound(format!("device: {m}")),
                e => e,
            })?;
            c.send_request(service)?;
            c.read_status()?;
            // (what breaks on it from here on is noted, review F4)
            c.note_for(&t.serial);
            Ok(c)
        })();
        // (a device that is not found, a server that does not answer: the
        // link may have changed)
        if let Err(e) = &r {
            self.note_failure(t, e);
        }
        r
    }

    pub fn features(&self, t: &Transport, ctl: &Ctl) -> Result<Features> {
        devices::check_serial(&t.serial)?;
        let mut c = self.host(&format!("{}:features", t.host_prefix()), ctl)?;
        let b = c.read_hex_block(64 * 1024, "the feature list")?;
        Ok(Features::parse(&b))
    }

    /// The serial the server gives `t`'s transport now. After a server
    /// restart transport ids start again at 1 and may name another device:
    /// work that spans several connections asks this before each one
    /// (buddy review 1, M6).
    pub fn serial_of(&self, t: &Transport, ctl: &Ctl) -> Result<String> {
        devices::check_serial(&t.serial)?;
        let mut c = self.host(&format!("{}:get-serialno", t.host_prefix()), ctl)?;
        let b = c.read_hex_block(1024, "the serial")?;
        Ok(String::from_utf8_lossy(&b).trim().to_owned())
    }

    /// Ok when `t`'s transport is still the device with `t`'s serial.
    pub fn still_same(&self, t: &Transport, ctl: &Ctl) -> Result<()> {
        if t.transport_id.is_none() {
            return Ok(());
        }
        match self.serial_of(t, ctl) {
            Ok(s) if s == t.serial => Ok(()),
            Ok(_) | Err(AdbError::Fail(_)) => Err(AdbError::Refused(
                "the phone's connection changed (the adb server restarted, or it was replugged): stopped"
                    .into(),
            )),
            Err(e) => Err(e),
        }
    }

    /// Reboots `t` into `target`. The device drops the connection as it goes
    /// down: that counts as done.
    pub fn reboot(&self, t: &Transport, target: RebootTarget, ctl: &Ctl) -> Result<()> {
        let mut c = self.open(t, target.service().as_bytes(), ctl)?;
        c.set_ctl(Ctl::timeout(Duration::from_secs(5)).with_cancel(&ctl.cancel));
        let _ = c.read_to_end(64 * 1024, "the reboot answer");
        Ok(())
    }

    /// A stream to an abstract Unix socket on the device (the companion's),
    /// through the server - no `adb forward`, no port on this computer.
    pub fn local_abstract(&self, t: &Transport, name: &str, ctl: &Ctl) -> Result<Conn> {
        if name.is_empty()
            || name.len() > 100
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(AdbError::Refused("not a socket name".into()));
        }
        self.open(t, format!("localabstract:{name}").as_bytes(), ctl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_specs() {
        assert_eq!(parse_socket_spec("tcp:5038").unwrap().port(), 5038);
        assert!(
            parse_socket_spec("tcp:localhost:5038")
                .unwrap()
                .ip()
                .is_loopback()
        );
        assert!(
            parse_socket_spec("tcp:[::1]:5038")
                .unwrap()
                .ip()
                .is_loopback()
        );
        let far = parse_socket_spec("tcp:10.0.0.1:5037").unwrap();
        assert!(Server::new(far).is_err());
        assert!(parse_socket_spec("local:/tmp/x").is_err());
    }

    #[test]
    fn features() {
        let f = Features::parse(b"shell_v2,cmd,stat_v2,ls_v2,fixed_push_mkdir,apex,abb_exec");
        assert!(f.shell_v2 && f.stat_v2 && f.ls_v2 && f.cmd && f.abb_exec);
        assert!(!Features::parse(b"").shell_v2);
    }
}
