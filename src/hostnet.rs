//! What this computer's own network looks like, read-only: its interfaces
//! and IPv4 routes, from the operating system's own tables and tools (no
//! dependency, nothing sent on the network, nothing changed).
//!
//! - Linux: `/proc/net/route`, `/proc/net/arp` and `/sys/class/net/*`
//!   (no program, except `iw` for a Wi-Fi network's name, where it is);
//! - Windows: PowerShell's own network cmdlets (`Get-NetAdapter`,
//!   `Get-NetIPAddress`, `Get-NetRoute`, `Get-NetNeighbor`,
//!   `Get-NetConnectionProfile`) as JSON - names of properties, numbers for
//!   the kinds, nothing of the system's language (review net-1 N8); the old
//!   `ipconfig /all` and `route print -4` only when PowerShell does not
//!   answer, and then an adapter's kind comes from its header alone;
//! - macOS: `netstat -rn -f inet` (its host routes carry the neighbours'
//!   addresses), `networksetup -listallhardwareports`.
//!
//! Every program is run by its absolute path under the system's own folder
//! (`%SystemRoot%\System32`, `/usr/sbin`...), never found on the PATH: a
//! planted `route.exe` beside a portable program or in a user-writable PATH
//! entry runs nothing here (review net-1 N10).
//!
//! The parsers are plain functions over text (tested on fixtures of all
//! three); [`collect`] runs the OS's reads and is for workers only (it
//! reads files and starts processes).
//!
//! Two users: the wireless-debugging code asks whether a remembered address
//! is on a network this computer is on ([`Snapshot::shares_subnet`]), and
//! the phone-network detection (`crate::netlink`) reads the interfaces for
//! Bluetooth tethering and the phone's hotspot.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What kind of interface, as far as its name and its description say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfaceKind {
    /// A Bluetooth personal-area network (`bnep0`, "Bluetooth PAN").
    Bluetooth,
    Wifi,
    /// USB tethering and the like (`usb0`, RNDIS, "iPhone USB").
    Usb,
    Ethernet,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    /// The system's name for it (`bnep0`, `en6`, "Bluetooth Network
    /// Connection").
    pub name: String,
    /// A longer description where the system has one (Windows: the
    /// adapter's; macOS: the hardware port's).
    pub label: String,
    pub kind: IfaceKind,
    /// This computer's own IPv4 addresses on it, where the reading has
    /// them (Windows).
    pub addrs: Vec<Ipv4Addr>,
    /// The default gateway also appeared as another server (DHCP, DNS) of
    /// the adapter: Windows only (the labels are not read, the repeats are).
    pub gateway_serves: bool,
    /// The Wi-Fi network's name this interface is joined to, where the
    /// system says (never read from anything but the system's own answer).
    pub ssid: Option<String>,
}

/// A neighbour the system's table has a link-layer address for: on a
/// Bluetooth network the phone's own (the BNEP address is its Bluetooth
/// address), on a LAN the router's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Neighbor {
    pub ip: Ipv4Addr,
    /// Lowercase, colons: `a4:c3:f0:11:22:33`.
    pub mac: String,
    pub iface: String,
}

/// A link-layer address in the one form this module keeps (lowercase hex
/// pairs, colons), or None for anything else - never a broadcast, a
/// multicast or an all-zero one.
pub fn clean_mac(s: &str) -> Option<String> {
    let t: Vec<&str> = s.trim().split([':', '-']).collect();
    if t.len() != 6
        || !t
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let m = t.join(":").to_ascii_lowercase();
    let first = u8::from_str_radix(&m[..2], 16).ok()?;
    (m != "00:00:00:00:00:00" && m != "ff:ff:ff:ff:ff:ff" && first & 1 == 0).then_some(m)
}

/// One IPv4 route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// The interface's name ([`Iface::name`]).
    pub iface: String,
    pub dest: Ipv4Addr,
    pub prefix: u8,
    /// None for a network the interface is directly on.
    pub gateway: Option<Ipv4Addr>,
}

impl Route {
    pub fn is_default(&self) -> bool {
        self.prefix == 0 && self.dest.is_unspecified()
    }

    /// Whether `ip` is inside this route's network.
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let mask = prefix_mask(self.prefix);
        u32::from(ip) & mask == u32::from(self.dest) & mask
    }

    /// A route to a real network this computer is directly on: not the
    /// default, not a single host, not loopback, link-local (169.254),
    /// multicast or broadcast.
    pub fn is_direct_network(&self) -> bool {
        self.gateway.is_none()
            && (8..=30).contains(&self.prefix)
            && !self.dest.is_loopback()
            && !self.dest.is_link_local()
            && !self.dest.is_multicast()
            && !self.dest.is_broadcast()
            && !self.dest.is_unspecified()
    }
}

pub fn prefix_mask(prefix: u8) -> u32 {
    match prefix {
        0 => 0,
        p if p >= 32 => u32::MAX,
        p => u32::MAX << (32 - p),
    }
}

/// The computer's interfaces and routes at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub ifaces: Vec<Iface>,
    pub routes: Vec<Route>,
    /// The neighbour table (link-layer addresses of the routers and phones
    /// this computer talked to lately); empty where it was not read.
    pub neighbors: Vec<Neighbor>,
}

/// Which network an address is on, in terms that tell it from another
/// network with the same numbers (review net-1 N6): the kind of the
/// interface, the network's prefix, the default gateway's link-layer
/// address and the Wi-Fi name. A hotspot `192.168.43.0/24` is every
/// Android phone's; this is the one of this phone's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetFacts {
    pub kind: IfaceKind,
    pub prefix: String,
    pub gateway_mac: Option<String>,
    pub ssid: Option<String>,
    /// The link-layer address of the address itself (a phone on a
    /// Bluetooth network: its Bluetooth address).
    pub peer_mac: Option<String>,
}

impl NetFacts {
    /// Whether these facts tell this network from another with the same
    /// numbers (review net-2 R5.2): the router's link-layer address or the
    /// Wi-Fi name, or - on a Bluetooth network - the peer's Bluetooth
    /// address. The kind and the prefix alone are every hotspot's and every
    /// Bluetooth tether's: an "unknown network", never a match. (Even a
    /// strong one tells "the same network", never "the same phone": its
    /// router address and name are public to everyone on it.)
    pub fn strong(&self) -> bool {
        self.gateway_mac.is_some()
            || self.ssid.is_some()
            || (self.kind == IfaceKind::Bluetooth && self.peer_mac.is_some())
    }

    /// What is kept of it: a hash, with this installation's secret (the
    /// settings hold no SSID and no MAC). Only of strong facts is it kept
    /// or compared ([`NetFacts::strong`]).
    pub fn hash(&self) -> String {
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        ctx.update(b"axross-android-buddy network:");
        ctx.update(&crate::logfile::install_salt());
        for part in [
            format!("{:?}", self.kind),
            self.prefix.clone(),
            self.gateway_mac.clone().unwrap_or_default(),
            self.ssid.clone().unwrap_or_default(),
            // (a Bluetooth network is told by the peer: its address)
            if self.kind == IfaceKind::Bluetooth {
                self.peer_mac.clone().unwrap_or_default()
            } else {
                String::new()
            },
        ] {
            ctx.update(&(part.len() as u32).to_be_bytes());
            ctx.update(part.as_bytes());
        }
        ctx.finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

impl Snapshot {
    pub fn iface(&self, name: &str) -> Option<&Iface> {
        self.ifaces.iter().find(|i| i.name == name)
    }

    /// The most specific route to `ip` (its gateway or the network it is
    /// directly on).
    pub fn route_for(&self, ip: Ipv4Addr) -> Option<&Route> {
        self.routes
            .iter()
            .filter(|r| r.contains(ip))
            .max_by_key(|r| r.prefix)
    }

    /// The link-layer address the neighbour table has for `ip`.
    pub fn neighbor_mac(&self, ip: Ipv4Addr) -> Option<&str> {
        self.neighbors
            .iter()
            .find(|n| n.ip == ip)
            .map(|n| n.mac.as_str())
    }

    /// The facts that name the network `ip` is on: through the most
    /// specific route to it, the interface's kind and Wi-Fi name, the
    /// network's prefix and the default gateway of that interface with its
    /// link-layer address. None when no direct network holds `ip`.
    pub fn facts_for(&self, ip: Ipv4Addr) -> Option<NetFacts> {
        let r = self.route_for(ip).filter(|r| r.is_direct_network())?;
        let iface = self.iface(&r.iface);
        let gateway = self
            .routes
            .iter()
            .find(|d| d.is_default() && d.iface == r.iface)
            .and_then(|d| d.gateway);
        Some(NetFacts {
            kind: iface.map_or(IfaceKind::Other, |i| i.kind),
            prefix: format!("{}/{}", r.dest, r.prefix),
            gateway_mac: gateway
                .and_then(|g| self.neighbor_mac(g))
                .map(str::to_owned),
            ssid: iface.and_then(|i| i.ssid.clone()),
            peer_mac: self.neighbor_mac(ip).map(str::to_owned),
        })
    }

    /// Whether `ip` is inside a network this computer is directly on (a
    /// subnet of one of its interfaces). An address it cannot judge (IPv6)
    /// is not.
    pub fn shares_subnet(&self, ip: IpAddr) -> bool {
        let IpAddr::V4(ip) = ip else { return false };
        self.routes
            .iter()
            .any(|r| r.is_direct_network() && r.contains(ip))
    }
}

/// The test binary's serialising lock for everything process-wide a test
/// may override (the computer's network, a probe's answer). One per
/// binary, because a test binary is one process.
static TURN_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[allow(dead_code)] // (held for their Drop)
enum Held {
    Shared(std::sync::RwLockReadGuard<'static, ()>),
    Exclusive(std::sync::RwLockWriteGuard<'static, ()>),
}

thread_local! {
    /// This thread's hold on [`TURN_LOCK`] and how many [`Turn`]s share it
    /// (nested ones - a helper inside a test - do not lock twice).
    static HELD: std::cell::RefCell<(u32, Option<Held>)> = const { std::cell::RefCell::new((0, None)) };
}

/// The real serialising lock of a test binary (review net-7 R7-5, net-8
/// R8-8): a `Turn` is the guard of [`TURN_LOCK`] itself - taken by
/// [`Turn::shared`] or [`Turn::exclusive`], the only ways to make one - and
/// the lock is released with the last `Turn` of the thread. Every
/// process-wide test override ([`set_override`], the probe overrides)
/// asserts the thread holds one, so an override set without the lock - which
/// replaces the network of a test that runs under it - panics at once
/// instead of being a flake, and a test cannot fake the proof. Tests that
/// hold it shared must set the same override as the others; one that moves
/// the computer elsewhere takes it exclusive. Not `Send`: it belongs to one
/// thread.
#[doc(hidden)]
pub struct Turn(std::marker::PhantomData<*const ()>);

impl Turn {
    /// Take the lock together with other shared holders (they leave the
    /// network as it is).
    pub fn shared() -> Turn {
        Turn::take(false)
    }

    /// Take the lock alone (this test may change the computer's network).
    pub fn exclusive() -> Turn {
        Turn::take(true)
    }

    fn take(exclusive: bool) -> Turn {
        HELD.with(|h| {
            let mut h = h.borrow_mut();
            if h.0 == 0 {
                h.1 = Some(if exclusive {
                    Held::Exclusive(TURN_LOCK.write().unwrap_or_else(|e| e.into_inner()))
                } else {
                    Held::Shared(TURN_LOCK.read().unwrap_or_else(|e| e.into_inner()))
                });
            } else {
                assert!(
                    !(exclusive && matches!(h.1, Some(Held::Shared(_)))),
                    "an exclusive Turn was asked for by a thread that holds the lock shared: take the exclusive one first"
                );
            }
            h.0 += 1;
        });
        Turn(std::marker::PhantomData)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        HELD.with(|h| {
            let mut h = h.borrow_mut();
            h.0 = h.0.saturating_sub(1);
            if h.0 == 0 {
                h.1 = None;
            }
        });
    }
}

/// Panics unless this thread holds the EXCLUSIVE [`Turn`] (review net-9
/// R8-8): `what` is the override that was written without it. A shared
/// holder does not pass - it would race the other shared holders, which
/// run at the same time on the process-wide value - so a test that writes
/// an override takes [`Turn::exclusive`]; a shared one only reads.
#[doc(hidden)]
pub fn assert_turn(what: &str) {
    let (n, exclusive) = HELD.with(|h| {
        let h = h.borrow();
        (h.0, matches!(h.1, Some(Held::Exclusive(_))))
    });
    assert!(
        n > 0,
        "{what} was called without the test binary's serialising lock held by this thread: take a hostnet::Turn first, or the override replaces the network of a test that runs under it"
    );
    assert!(
        exclusive,
        "{what} was called by a thread that holds the test binary's lock only shared: a shared holder runs beside the others and must not write a process-wide override - take hostnet::Turn::exclusive()"
    );
}

/// The snapshot tests use instead of the real one (`set_override`).
static OVERRIDE: Mutex<Option<Snapshot>> = Mutex::new(None);

/// Tests: the snapshot [`collect`] returns from now on (None: the real
/// one). The fakes' phones live at addresses no real network has.
#[doc(hidden)]
pub fn set_override(s: Option<Snapshot>) {
    assert_turn("hostnet::set_override");
    *OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()) = s; // gui-ok: tests only, never called by the window
}

/// This computer's network now. Reads files and starts the system's own
/// tools: **workers only** (never the GUI thread).
// gui-worker: called from jobs only
pub fn collect() -> Result<Snapshot, String> {
    if let Some(s) = OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(s);
    }
    if cfg!(target_os = "linux") {
        collect_linux()
    } else if cfg!(windows) {
        collect_windows()
    } else if cfg!(target_os = "macos") {
        collect_macos()
    } else {
        Err("reading the network is not supported on this system".into())
    }
}

// --- reading ------------------------------------------------------------------------------------

/// The folders a system tool is looked for in, and only there.
fn tool_dirs() -> Vec<std::path::PathBuf> {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        vec![
            root.join("System32"),
            root.join("System32").join("WindowsPowerShell").join("v1.0"),
        ]
    } else {
        ["/usr/sbin", "/sbin", "/usr/bin", "/bin"]
            .iter()
            .map(std::path::PathBuf::from)
            .collect()
    }
}

/// The absolute path of a system tool by its name (`.exe` on Windows), or
/// None where the system does not have it. Never the PATH, never the
/// program's own folder, never the current one.
pub fn system_tool(name: &str) -> Option<std::path::PathBuf> {
    let file = if cfg!(windows) && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    tool_dirs()
        .into_iter()
        .map(|d| d.join(&file))
        .find(|p| p.is_file())
}

/// A system program's standard output, waited for at most `within` (killed
/// after). `name` is looked up by [`system_tool`].
// gui-worker: called from jobs only
fn run_tool(name: &str, args: &[&str], within: Duration) -> Result<String, String> {
    let program = system_tool(name).ok_or_else(|| format!("{name} is not on this system"))?;
    let mut cmd = Command::new(&program);
    crate::detach::no_window(&mut cmd);
    cmd.args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // (nothing the tool finds by name comes from a folder anyone writes to;
    // PowerShell takes its modules from the system's folder only)
    let dirs: Vec<std::path::PathBuf> = tool_dirs();
    if let Ok(path) = std::env::join_paths(&dirs) {
        cmd.env("PATH", path);
    }
    if cfg!(windows)
        && let Some(sys) = dirs.first()
    {
        cmd.env(
            "PSModulePath",
            sys.join("WindowsPowerShell").join("v1.0").join("Modules"),
        );
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{name} could not be started: {e}"))?;
    let mut out = child.stdout.take().ok_or("no output")?;
    // (read on its own thread: a full pipe would stop the program before it
    // ends)
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut out).take(2 << 20).read_to_end(&mut buf);
        buf
    });
    let t = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if t.elapsed() < within => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(e) => return Err(format!("{name}: {e}")),
        }
    };
    let bytes = reader.join().unwrap_or_default();
    match status {
        Some(s) if s.success() => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Some(s) => Err(format!("{name} ended with {s}")),
        None => Err(format!("{name} did not answer in time")),
    }
}

const TOOL_WITHIN: Duration = Duration::from_secs(6);

// gui-worker: called from jobs only
fn collect_linux() -> Result<Snapshot, String> {
    let text =
        std::fs::read_to_string("/proc/net/route").map_err(|e| format!("/proc/net/route: {e}"))?;
    let routes = parse_linux_routes(&text);
    let neighbors = std::fs::read_to_string("/proc/net/arp")
        .map(|t| parse_proc_arp(&t))
        .unwrap_or_default();
    let mut ifaces = Vec::new();
    if let Ok(dir) = std::fs::read_dir("/sys/class/net") {
        for e in dir.flatten().take(256) {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == "lo" || name.len() > 32 {
                continue;
            }
            let p = e.path();
            let uevent = std::fs::read_to_string(p.join("uevent")).unwrap_or_default();
            let wireless = p.join("wireless").exists() || p.join("phy80211").exists();
            // (a Wi-Fi network's name: `iw` where the system has it - nothing
            // in /proc or /sys says it)
            let ssid = if wireless && system_tool("iw").is_some() {
                run_tool("iw", &["dev", &name, "link"], Duration::from_secs(2))
                    .ok()
                    .and_then(|t| parse_iw_link(&t))
            } else {
                None
            };
            ifaces.push(Iface {
                kind: linux_kind(&name, &uevent, wireless),
                label: String::new(),
                name,
                addrs: Vec::new(),
                gateway_serves: false,
                ssid,
            });
        }
    }
    ifaces.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Snapshot {
        ifaces,
        routes,
        neighbors,
    })
}

/// How long a PowerShell reading is taken as the current one (a connect
/// reads the network several times in a row; PowerShell's cold start is
/// seconds - review net-2 R8.1)...
const WINDOWS_FRESH: Duration = Duration::from_secs(5);
/// ...and for how long it stands in when PowerShell gives nothing this time
/// (blocked, slow, a cmdlet failing): the same network read a minute ago is
/// a better word than ipconfig's, which has no router address and no
/// Wi-Fi name, so the network identity would silently turn weak (R8.2).
const WINDOWS_STALE: Duration = Duration::from_secs(120);

static WINDOWS_CACHE: Mutex<Option<(std::time::Instant, Snapshot)>> = Mutex::new(None);

fn lock_cache(
    c: &Mutex<Option<(std::time::Instant, Snapshot)>>,
) -> std::sync::MutexGuard<'_, Option<(std::time::Instant, Snapshot)>> {
    c.lock().unwrap_or_else(|e| e.into_inner()) // gui-ok: a short lock, nothing held across a call
}

/// The cache's rule, apart from the system (tested): a fresh reading as it
/// is; else a new one; failing that a not too old one; failing that the
/// fallback's (whose network is only as strong as ipconfig's words).
fn windows_cached(
    cache: &Mutex<Option<(std::time::Instant, Snapshot)>>,
    now: std::time::Instant,
    read: impl FnOnce() -> Result<Snapshot, String>,
    fallback: impl FnOnce() -> Result<Snapshot, String>,
) -> Result<Snapshot, String> {
    let held = lock_cache(cache).clone();
    if let Some((at, s)) = &held
        && now.saturating_duration_since(*at) < WINDOWS_FRESH
    {
        return Ok(s.clone());
    }
    match read() {
        Ok(s) => {
            *lock_cache(cache) = Some((now, s.clone()));
            Ok(s)
        }
        Err(e) => {
            if let Some((at, s)) = held
                && now.saturating_duration_since(at) < WINDOWS_STALE
            {
                log::debug!("hostnet: PowerShell gave no network ({e}): the last reading stands");
                return Ok(s);
            }
            log::debug!("hostnet: PowerShell gave no network ({e}): ipconfig and route");
            fallback()
        }
    }
}

// gui-worker: called from jobs only
fn collect_windows() -> Result<Snapshot, String> {
    windows_cached(
        &WINDOWS_CACHE,
        std::time::Instant::now(),
        // (the network cmdlets as JSON: property names and numbers, whatever
        // the system's language; no label is read)
        || {
            run_tool(
                "powershell",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-NoLogo",
                    "-Command",
                    WINDOWS_SCRIPT,
                ],
                Duration::from_secs(12),
            )
            .and_then(|j| windows_snapshot_json(&j))
        },
        || {
            let ipconfig = run_tool("ipconfig", &["/all"], TOOL_WITHIN)?;
            let route = run_tool("route", &["print", "-4"], TOOL_WITHIN)?;
            Ok(windows_snapshot(&ipconfig, &route))
        },
    )
}

// gui-worker: called from jobs only
fn collect_macos() -> Result<Snapshot, String> {
    let netstat = run_tool("netstat", &["-rn", "-f", "inet"], TOOL_WITHIN)?;
    // (the port names are a help: without them the interfaces are "other")
    let ports =
        run_tool("networksetup", &["-listallhardwareports"], TOOL_WITHIN).unwrap_or_default();
    let mut s = macos_snapshot(&netstat, &ports);
    for i in s.ifaces.iter_mut().filter(|i| i.kind == IfaceKind::Wifi) {
        // (`networksetup`'s sentence is in the system's language: only what
        // follows its colon is read, and only from a line that has one)
        i.ssid = run_tool(
            "networksetup",
            &["-getairportnetwork", &i.name],
            Duration::from_secs(3),
        )
        .ok()
        .and_then(|t| parse_airport_network(&t));
    }
    Ok(s)
}

// --- Linux --------------------------------------------------------------------------------------

/// `/proc/net/route`: hexadecimal addresses as the kernel keeps them (the
/// bytes in network order, printed as a host number: little-endian here).
pub fn parse_linux_routes(text: &str) -> Vec<Route> {
    let hex = |s: &str| -> Option<Ipv4Addr> {
        let n = u32::from_str_radix(s, 16).ok()?;
        Some(Ipv4Addr::from(n.to_le_bytes()))
    };
    let mut out = Vec::new();
    for line in text.lines().skip(1).take(4096) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 8 {
            continue;
        }
        let (Some(dest), Some(gw), Some(mask)) = (hex(f[1]), hex(f[2]), hex(f[7])) else {
            continue;
        };
        let Ok(flags) = u32::from_str_radix(f[3], 16) else {
            continue;
        };
        // (RTF_UP)
        if flags & 1 == 0 {
            continue;
        }
        let m = u32::from(mask);
        // (a mask that is not a prefix is no route this reads)
        if m.leading_ones() + m.trailing_zeros() != 32 && m != 0 {
            continue;
        }
        out.push(Route {
            iface: f[0].to_owned(),
            dest,
            prefix: m.leading_ones() as u8,
            // (RTF_GATEWAY)
            gateway: (flags & 2 != 0 && !gw.is_unspecified()).then_some(gw),
        });
    }
    out
}

/// `/proc/net/arp`: complete entries only (flags 0x2), no all-zero address.
pub fn parse_proc_arp(text: &str) -> Vec<Neighbor> {
    let mut out = Vec::new();
    for line in text.lines().skip(1).take(4096) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 6 {
            continue;
        }
        let (Ok(ip), Some(mac)) = (f[0].parse::<Ipv4Addr>(), clean_mac(f[3])) else {
            continue;
        };
        let flags = u32::from_str_radix(f[2].trim_start_matches("0x"), 16).unwrap_or(0);
        if flags & 2 == 0 {
            continue;
        }
        out.push(Neighbor {
            ip,
            mac,
            iface: f[5].to_owned(),
        });
    }
    out
}

/// `iw dev <if> link`: the line `SSID: name` (`iw`'s words are not
/// translated).
pub fn parse_iw_link(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("SSID: "))
        .map(|s| buddy_adb::text::clean_line(s, 32))
        .filter(|s| !s.is_empty())
}

/// `networksetup -getairportnetwork en0`: `Current Wi-Fi Network: name` (the
/// words before the colon are translated; the name is what follows the
/// first ": "). A sentence without one - not joined - is no name.
pub fn parse_airport_network(text: &str) -> Option<String> {
    let line = text.lines().next()?;
    let (_, name) = line.split_once(": ")?;
    let name = buddy_adb::text::clean_line(name, 32);
    (!name.is_empty()).then_some(name)
}

/// The kind of a Linux interface: its name, its sysfs `uevent` (a Bluetooth
/// PAN says `DEVTYPE=bluetooth`) and whether it has the wireless nodes.
pub fn linux_kind(name: &str, uevent: &str, wireless: bool) -> IfaceKind {
    let devtype = uevent
        .lines()
        .find_map(|l| l.strip_prefix("DEVTYPE="))
        .unwrap_or("");
    if name.starts_with("bnep") || devtype.eq_ignore_ascii_case("bluetooth") {
        IfaceKind::Bluetooth
    } else if wireless || devtype.eq_ignore_ascii_case("wlan") || name.starts_with("wl") {
        IfaceKind::Wifi
    } else if name.starts_with("usb") || name.starts_with("rndis") || name.starts_with("ncm") {
        IfaceKind::Usb
    } else if name.starts_with("eth") || name.starts_with("en") {
        IfaceKind::Ethernet
    } else {
        IfaceKind::Other
    }
}

// --- Windows ------------------------------------------------------------------------------------

fn kind_from_words(text: &str) -> IfaceKind {
    let t = text.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| t.contains(w));
    if has(&["bluetooth"]) {
        IfaceKind::Bluetooth
    } else if has(&[
        "wi-fi", "wifi", "wlan", "wireless", "802.11", "drahtlos", "airport",
    ]) {
        IfaceKind::Wifi
    } else if has(&["rndis", "remote ndis", "usb", "iphone", "android", "tether"]) {
        IfaceKind::Usb
    } else if has(&["ethernet", "thunderbolt", "gigabit", "realtek", "intel(r)"]) {
        IfaceKind::Ethernet
    } else {
        IfaceKind::Other
    }
}

/// `ipconfig /all`: the adapters, read without the labels (they are in the
/// system's language). The block's own addresses are the ones followed by
/// a state in parentheses ("(Preferred)", "(Bevorzugt)"); an address that
/// comes again is a server of the adapter (gateway, DHCP, DNS).
pub fn parse_ipconfig(text: &str) -> Vec<Iface> {
    struct Block {
        header: String,
        values: Vec<String>,
        own: Vec<Ipv4Addr>,
        plain: Vec<Ipv4Addr>,
    }
    let mut blocks: Vec<Block> = Vec::new();
    for line in text.lines().take(20_000) {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            if let Some(h) = line.trim().strip_suffix(':') {
                blocks.push(Block {
                    header: h.trim().to_owned(),
                    values: Vec::new(),
                    own: Vec::new(),
                    plain: Vec::new(),
                });
            } else {
                // ("Windows IP Configuration": no adapter yet)
                blocks.clear();
            }
            continue;
        }
        let Some(b) = blocks.last_mut() else { continue };
        // "   Label . . . : value" - or a value alone (a second gateway).
        // The label ends in dots (". . . :", or "....:" with no space where
        // a language's label is as long as the column); the value follows
        // the first colon after them.
        let value = ipconfig_value(line);
        if value.is_empty() {
            continue;
        }
        let stated = value.contains('(');
        let token = value.split('(').next().unwrap_or("").trim();
        match token.parse::<Ipv4Addr>() {
            Ok(ip) if stated => b.own.push(ip),
            Ok(ip) => b.plain.push(ip),
            Err(_) => b.values.push(value.to_owned()),
        }
    }
    blocks
        .into_iter()
        .map(|b| {
            // (shown, never read for meaning: whatever the network said)
            let label =
                buddy_adb::text::clean_line(b.values.first().map_or("", String::as_str), 64);
            let gateway_serves = b.plain.iter().any(|g| {
                // (not a mask: a mask is not an address of a server)
                !is_mask(*g) && b.plain.iter().filter(|x| *x == g).count() >= 2
            });
            Iface {
                // (the adapter's own name from the header, nothing of what
                // DHCP told it: a "Connection-specific DNS Suffix" is
                // whatever the network says - review net-1 N8)
                kind: kind_from_words(&b.header),
                name: b.header,
                label,
                addrs: b.own,
                gateway_serves,
                ssid: None,
            }
        })
        .collect()
}

/// The value of an `ipconfig /all` line: what follows the label's colon.
/// A label has no colon of its own in any language `ipconfig` has; an
/// address's own colons (IPv6, `fe80::1%12`) come after the first one.
pub fn ipconfig_value(line: &str) -> &str {
    let t = line.trim();
    match t.find(':') {
        // (a bare IPv6 address alone on its line has colons and no label:
        // it parses as an address)
        Some(i) if t[..i].contains(['.', ' ']) || t[..i].is_empty() => t[i + 1..].trim(),
        Some(_) if t.parse::<std::net::Ipv6Addr>().is_ok() => t,
        Some(i) => t[i + 1..].trim(),
        None => t,
    }
}

fn is_mask(ip: Ipv4Addr) -> bool {
    let m = u32::from(ip);
    m != 0 && m.leading_ones() + m.trailing_zeros() == 32
}

/// `route print -4`: the rows of the active routes - destination, mask,
/// gateway ("On-link" in some words), interface address, metric. Routes
/// are named by the interface's address; [`windows_snapshot`] maps them to
/// adapters.
pub fn parse_route_print(text: &str) -> Vec<(Ipv4Addr, u8, Option<Ipv4Addr>, Ipv4Addr)> {
    let mut out = Vec::new();
    for line in text.lines().take(20_000) {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.len() < 5 {
            continue;
        }
        let (Ok(dest), Ok(mask)) = (t[0].parse::<Ipv4Addr>(), t[1].parse::<Ipv4Addr>()) else {
            continue;
        };
        if !t[t.len() - 1].bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(ifip) = t[t.len() - 2].parse::<Ipv4Addr>() else {
            continue;
        };
        let m = u32::from(mask);
        if m.leading_ones() + m.trailing_zeros() != 32 && m != 0 {
            continue;
        }
        // (the gateway is an address, or words - "On-link", "Auf Verbindung")
        let gateway = if t.len() == 5 {
            t[2].parse::<Ipv4Addr>().ok()
        } else {
            None
        };
        out.push((dest, m.leading_ones() as u8, gateway, ifip));
    }
    out
}

pub fn windows_snapshot(ipconfig: &str, route_print: &str) -> Snapshot {
    let ifaces = parse_ipconfig(ipconfig);
    let routes = parse_route_print(route_print)
        .into_iter()
        .filter_map(|(dest, prefix, gateway, ifip)| {
            let a = ifaces.iter().find(|i| i.addrs.contains(&ifip))?;
            Some(Route {
                iface: a.name.clone(),
                dest,
                prefix,
                gateway,
            })
        })
        .collect();
    Snapshot {
        ifaces,
        routes,
        neighbors: Vec::new(),
    }
}

/// What PowerShell is asked, once: the adapters, their addresses, the
/// IPv4 routes, the neighbours, the connection profiles (a Wi-Fi's name)
/// and each interface's DHCP flag - as one JSON document.
pub const WINDOWS_SCRIPT: &str = "$ErrorActionPreference='Stop';\
$a=@(try{Get-NetAdapter | Select-Object Name,InterfaceDescription,ifIndex,InterfaceType,NdisPhysicalMedium,MacAddress}catch{@()});\
$i=@(try{Get-NetIPAddress -AddressFamily IPv4 | Select-Object InterfaceIndex,IPAddress,PrefixLength}catch{@()});\
$r=@(try{Get-NetRoute -AddressFamily IPv4 | Select-Object InterfaceIndex,DestinationPrefix,NextHop}catch{@()});\
$n=@(try{Get-NetNeighbor -AddressFamily IPv4 | Select-Object InterfaceIndex,IPAddress,LinkLayerAddress,@{n='State';e={[int]$_.State}}}catch{@()});\
$p=@(try{Get-NetConnectionProfile | Select-Object InterfaceIndex,Name}catch{@()});\
$d=@(try{Get-NetIPInterface -AddressFamily IPv4 | Select-Object InterfaceIndex,@{n='Dhcp';e={[int]$_.Dhcp}}}catch{@()});\
@{adapters=$a;addrs=$i;routes=$r;neighbors=$n;profiles=$p;dhcp=$d} | ConvertTo-Json -Depth 4 -Compress";

/// A PowerShell value that is one object or a list of them (ConvertTo-Json
/// writes a lone element without the brackets).
fn json_list(v: Option<&serde_json::Value>) -> Vec<&serde_json::Value> {
    match v {
        Some(serde_json::Value::Array(a)) => a.iter().take(2048).collect(),
        Some(o @ serde_json::Value::Object(_)) => vec![o],
        _ => Vec::new(),
    }
}

/// The kind of a Windows adapter from what the system says in numbers:
/// `NdisPhysicalMedium` (10 Bluetooth, 1 and 9 wireless LAN, 14 802.3) and
/// `InterfaceType` (71 IEEE 802.11) - and, only for a USB tether, the
/// words of the driver's own description (never DHCP's, never a profile's).
pub fn windows_kind(medium: u64, if_type: u64, description: &str) -> IfaceKind {
    match (medium, if_type) {
        (10, _) => IfaceKind::Bluetooth,
        (1 | 9, _) | (_, 71) => IfaceKind::Wifi,
        _ => {
            let d = description.to_lowercase();
            if ["rndis", "remote ndis", "iphone", "usb ethernet", "tether"]
                .iter()
                .any(|w| d.contains(w))
            {
                IfaceKind::Usb
            } else if medium == 14 || if_type == 6 {
                IfaceKind::Ethernet
            } else {
                IfaceKind::Other
            }
        }
    }
}

/// [`WINDOWS_SCRIPT`]'s JSON as a snapshot.
pub fn windows_snapshot_json(json: &str) -> Result<Snapshot, String> {
    let v: serde_json::Value = serde_json::from_str(json.trim().trim_start_matches('\u{feff}'))
        .map_err(|e| e.to_string())?;
    let num = |o: &serde_json::Value, k: &str| o.get(k).and_then(serde_json::Value::as_u64);
    let text = |o: &serde_json::Value, k: &str| {
        o.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let adapters = json_list(v.get("adapters"));
    if adapters.is_empty() {
        return Err("no adapters".into());
    }
    let default_via: Vec<(u64, bool)> = {
        let routes = json_list(v.get("routes"));
        routes
            .iter()
            .filter(|r| {
                text(r, "DestinationPrefix").as_deref() == Some("0.0.0.0/0")
                    && text(r, "NextHop").is_some_and(|n| n != "0.0.0.0")
            })
            .filter_map(|r| Some((num(r, "InterfaceIndex")?, true)))
            .collect()
    };
    let dhcp_on = |idx: u64| {
        json_list(v.get("dhcp"))
            .iter()
            .any(|d| num(d, "InterfaceIndex") == Some(idx) && num(d, "Dhcp") == Some(1))
    };
    let mut ifaces = Vec::new();
    let mut names: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
    for a in adapters {
        let (Some(idx), Some(name)) = (num(a, "ifIndex"), text(a, "Name")) else {
            continue;
        };
        let name = buddy_adb::text::clean_line(&name, 64);
        let desc = text(a, "InterfaceDescription").unwrap_or_default();
        let addrs: Vec<Ipv4Addr> = json_list(v.get("addrs"))
            .iter()
            .filter(|x| num(x, "InterfaceIndex") == Some(idx))
            .filter_map(|x| text(x, "IPAddress")?.parse().ok())
            .collect();
        let kind = windows_kind(
            num(a, "NdisPhysicalMedium").unwrap_or(0),
            num(a, "InterfaceType").unwrap_or(0),
            &desc,
        );
        // (a Wi-Fi's connection profile is named after its network)
        let ssid = (kind == IfaceKind::Wifi)
            .then(|| {
                json_list(v.get("profiles"))
                    .iter()
                    .find(|p| num(p, "InterfaceIndex") == Some(idx))
                    .and_then(|p| text(p, "Name"))
                    .map(|n| buddy_adb::text::clean_line(&n, 32))
            })
            .flatten();
        names.insert(idx, name.clone());
        ifaces.push(Iface {
            gateway_serves: default_via.iter().any(|(i, _)| *i == idx) && dhcp_on(idx),
            label: buddy_adb::text::clean_line(&desc, 64),
            kind,
            name,
            addrs,
            ssid,
        });
    }
    let mut routes = Vec::new();
    for r in json_list(v.get("routes")) {
        let (Some(idx), Some(dest)) = (num(r, "InterfaceIndex"), text(r, "DestinationPrefix"))
        else {
            continue;
        };
        let Some(name) = names.get(&idx) else {
            continue;
        };
        let Some((d, p)) = dest.split_once('/') else {
            continue;
        };
        let (Ok(dest), Ok(prefix)) = (d.parse::<Ipv4Addr>(), p.parse::<u8>()) else {
            continue;
        };
        if prefix > 32 {
            continue;
        }
        let gateway = text(r, "NextHop")
            .and_then(|g| g.parse::<Ipv4Addr>().ok())
            .filter(|g| !g.is_unspecified());
        routes.push(Route {
            iface: name.clone(),
            dest,
            prefix,
            gateway,
        });
    }
    let neighbors = json_list(v.get("neighbors"))
        .iter()
        .filter(|n| num(n, "State").is_none_or(|s| s >= 2))
        .filter_map(|n| {
            Some(Neighbor {
                ip: text(n, "IPAddress")?.parse().ok()?,
                mac: clean_mac(&text(n, "LinkLayerAddress")?)?,
                iface: names.get(&num(n, "InterfaceIndex")?)?.clone(),
            })
        })
        .collect();
    Ok(Snapshot {
        ifaces,
        routes,
        neighbors,
    })
}

// --- macOS --------------------------------------------------------------------------------------

/// `netstat -rn -f inet`: destinations abbreviated as the BSDs do
/// (`192.168.44` is /24, `224.0.0/4`).
pub fn parse_netstat(text: &str) -> Vec<Route> {
    let mut out = Vec::new();
    let mut netif_col: Option<usize> = None;
    for line in text.lines().take(20_000) {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.first() == Some(&"Destination") {
            netif_col = t.iter().position(|w| *w == "Netif");
            continue;
        }
        let Some(col) = netif_col else { continue };
        if t.len() <= col {
            continue;
        }
        let Some((dest, prefix)) = bsd_destination(t[0]) else {
            continue;
        };
        out.push(Route {
            iface: t[col].to_owned(),
            dest,
            prefix,
            gateway: t[1].parse::<Ipv4Addr>().ok(),
        });
    }
    out
}

fn bsd_destination(s: &str) -> Option<(Ipv4Addr, u8)> {
    if s == "default" {
        return Some((Ipv4Addr::UNSPECIFIED, 0));
    }
    let (addr, explicit) = match s.split_once('/') {
        Some((a, p)) => (a, Some(p.parse::<u8>().ok().filter(|p| *p <= 32)?)),
        None => (s, None),
    };
    let mut octets = [0u8; 4];
    let parts: Vec<&str> = addr.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    for (i, p) in parts.iter().enumerate() {
        octets[i] = p.parse().ok()?;
    }
    let prefix = explicit.unwrap_or(parts.len() as u8 * 8);
    Some((Ipv4Addr::from(octets), prefix))
}

/// `networksetup -listallhardwareports`: (port, device) pairs.
pub fn parse_hardware_ports(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut port: Option<String> = None;
    for line in text.lines().take(2000) {
        if let Some(p) = line.strip_prefix("Hardware Port:") {
            port = Some(p.trim().to_owned());
        } else if let Some(d) = line.strip_prefix("Device:")
            && let Some(p) = port.take()
        {
            out.push((p, d.trim().to_owned()));
        }
    }
    out
}

pub fn macos_snapshot(netstat: &str, ports: &str) -> Snapshot {
    let routes = parse_netstat(netstat);
    let ports = parse_hardware_ports(ports);
    let mut names: Vec<String> = ports.iter().map(|(_, d)| d.clone()).collect();
    for r in &routes {
        if !names.contains(&r.iface) {
            names.push(r.iface.clone());
        }
    }
    let ifaces = names
        .into_iter()
        .filter(|n| n != "lo0")
        .map(|name| {
            let label = ports
                .iter()
                .find(|(_, d)| *d == name)
                .map(|(p, _)| p.clone())
                .unwrap_or_default();
            Iface {
                kind: kind_from_words(&label),
                name,
                label,
                addrs: Vec::new(),
                gateway_serves: false,
                ssid: None,
            }
        })
        .collect();
    Snapshot {
        ifaces,
        neighbors: parse_netstat_neighbors(netstat),
        routes,
    }
}

/// The host routes of `netstat -rn -f inet` that carry a link-layer address
/// where the gateway is (`192.168.44.1  a4:c3:f0:11:22:33  UHLWIir  en6`):
/// the neighbours the system knows.
pub fn parse_netstat_neighbors(text: &str) -> Vec<Neighbor> {
    let mut out = Vec::new();
    let mut netif_col: Option<usize> = None;
    for line in text.lines().take(20_000) {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.first() == Some(&"Destination") {
            netif_col = t.iter().position(|w| *w == "Netif");
            continue;
        }
        let Some(col) = netif_col else { continue };
        if t.len() <= col {
            continue;
        }
        let (Ok(ip), Some(mac)) = (t[0].parse::<Ipv4Addr>(), clean_mac(t[1])) else {
            continue;
        };
        out.push(Neighbor {
            ip,
            mac,
            iface: t[col].to_owned(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX_BT: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
bnep0\t00000000\t012CA8C0\t0003\t0\t0\t550\t00000000\t0\t0\t0
bnep0\t002CA8C0\t00000000\t0001\t0\t0\t550\t00FFFFFF\t0\t0\t0
eth0\t0000FEA9\t00000000\t0001\t0\t0\t1000\t0000FFFF\t0\t0\t0
eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
wlan0\t00000000\t0101A8C0\t0000\t0\t0\t600\t00000000\t0\t0\t0
";

    #[test]
    fn linux_routes() {
        let r = parse_linux_routes(LINUX_BT);
        // (the last one is down: flags 0)
        assert_eq!(r.len(), 4);
        assert_eq!(r[0].iface, "bnep0");
        assert!(r[0].is_default());
        assert_eq!(r[0].gateway, Some(Ipv4Addr::new(192, 168, 44, 1)));
        assert_eq!(r[1].dest, Ipv4Addr::new(192, 168, 44, 0));
        assert_eq!(r[1].prefix, 24);
        assert_eq!(r[1].gateway, None);
        assert!(r[1].is_direct_network());
        assert!(!r[2].is_direct_network(), "link-local 169.254/16");
        assert!(r[3].contains(Ipv4Addr::new(192, 168, 1, 77)));
        // junk lines are let go
        assert!(parse_linux_routes("Iface\nfoo bar\n\0\n").is_empty());
    }

    #[test]
    fn linux_kinds() {
        assert_eq!(linux_kind("bnep0", "", false), IfaceKind::Bluetooth);
        assert_eq!(
            linux_kind("pan0", "DEVTYPE=bluetooth\n", false),
            IfaceKind::Bluetooth
        );
        assert_eq!(
            linux_kind("wlp3s0", "DEVTYPE=wlan\n", true),
            IfaceKind::Wifi
        );
        assert_eq!(linux_kind("usb0", "", false), IfaceKind::Usb);
        assert_eq!(linux_kind("enp0s31f6", "", false), IfaceKind::Ethernet);
        assert_eq!(
            linux_kind("docker0", "DEVTYPE=bridge", false),
            IfaceKind::Other
        );
    }

    #[test]
    fn subnets() {
        let s = Snapshot {
            ifaces: vec![],
            routes: parse_linux_routes(LINUX_BT),
            ..Default::default()
        };
        assert!(s.shares_subnet("192.168.44.1".parse().unwrap()));
        assert!(s.shares_subnet("192.168.1.20".parse().unwrap()));
        // behind a default gateway is not "on the network"
        assert!(!s.shares_subnet("10.1.2.3".parse().unwrap()));
        assert!(!s.shares_subnet("fe80::1".parse().unwrap()));
        assert_eq!(
            s.route_for("10.1.2.3".parse().unwrap()).unwrap().iface,
            "bnep0"
        );
    }

    const IPCONFIG_EN: &str = "\
Windows IP Configuration

   Host Name . . . . . . . . . . . . : DESKTOP-1
   Primary Dns Suffix  . . . . . . . :

Ethernet adapter Ethernet:

   Media State . . . . . . . . . . . : Media disconnected
   Description . . . . . . . . . . . : Intel(R) Ethernet Connection

Ethernet adapter Bluetooth Network Connection:

   Connection-specific DNS Suffix  . :
   Description . . . . . . . . . . . : Bluetooth Device (Personal Area Network)
   Physical Address. . . . . . . . . : A4-C3-F0-11-22-33
   DHCP Enabled. . . . . . . . . . . : Yes
   IPv4 Address. . . . . . . . . . . : 192.168.44.37(Preferred)
   Subnet Mask . . . . . . . . . . . : 255.255.255.0
   Default Gateway . . . . . . . . . : 192.168.44.1
   DHCP Server . . . . . . . . . . . : 192.168.44.1
   DNS Servers . . . . . . . . . . . : 192.168.44.1
   NetBIOS over Tcpip. . . . . . . . : Enabled

Wireless LAN adapter Wi-Fi:

   Description . . . . . . . . . . . : Intel(R) Wi-Fi 6 AX201 160MHz
   IPv4 Address. . . . . . . . . . . : 192.168.1.50(Preferred)
   Subnet Mask . . . . . . . . . . . : 255.255.255.0
   Default Gateway . . . . . . . . . : fe80::1%12
                                       192.168.1.1
   DHCP Server . . . . . . . . . . . : 192.168.1.1
";

    // the same layout in German: labels are not read
    const IPCONFIG_DE: &str = "\
Windows-IP-Konfiguration

Ethernet-Adapter Bluetooth-Netzwerkverbindung:

   Beschreibung. . . . . . . . . . . : Bluetooth Device (Personal Area Network) #2
   IPv4-Adresse  . . . . . . . . . . : 192.168.44.9(Bevorzugt)
   Subnetzmaske  . . . . . . . . . . : 255.255.255.0
   Standardgateway . . . . . . . . . : 192.168.44.1
   DHCP-Server . . . . . . . . . . . : 192.168.44.1
";

    const ROUTE_PRINT: &str = "\
===========================================================================
IPv4 Route Table
===========================================================================
Active Routes:
Network Destination        Netmask          Gateway       Interface  Metric
          0.0.0.0          0.0.0.0     192.168.44.1    192.168.44.37     25
          0.0.0.0          0.0.0.0      192.168.1.1     192.168.1.50     35
     192.168.44.0    255.255.255.0         On-link     192.168.44.37    281
     192.168.1.0    255.255.255.0         On-link      192.168.1.50    291
        224.0.0.0        240.0.0.0         On-link     192.168.44.37    281
===========================================================================
Persistent Routes:
  None
";

    #[test]
    fn windows_adapters_and_routes() {
        let s = windows_snapshot(IPCONFIG_EN, ROUTE_PRINT);
        let bt = s
            .ifaces
            .iter()
            .find(|i| i.name.contains("Bluetooth"))
            .unwrap();
        assert_eq!(bt.kind, IfaceKind::Bluetooth);
        assert_eq!(bt.addrs, vec![Ipv4Addr::new(192, 168, 44, 37)]);
        assert!(bt.gateway_serves, "gateway, DHCP and DNS are one address");
        let wifi = s.ifaces.iter().find(|i| i.name.contains("Wi-Fi")).unwrap();
        assert_eq!(wifi.kind, IfaceKind::Wifi);
        assert!(wifi.gateway_serves);
        let eth = &s.ifaces[0];
        assert!(eth.addrs.is_empty(), "media disconnected: no address");
        // the routes are on the adapter that owns the interface address
        let d = s.routes.iter().find(|r| r.is_default()).unwrap();
        assert_eq!(d.iface, bt.name);
        assert_eq!(d.gateway, Some(Ipv4Addr::new(192, 168, 44, 1)));
        assert!(
            s.routes
                .iter()
                .any(|r| r.iface == bt.name && r.is_direct_network() && r.prefix == 24)
        );
        assert!(s.shares_subnet("192.168.44.1".parse().unwrap()));
        assert!(s.shares_subnet("192.168.1.2".parse().unwrap()));
        // (multicast is no network)
        assert!(!s.shares_subnet("230.1.1.1".parse().unwrap()));
    }

    #[test]
    fn windows_in_another_language() {
        let route = ROUTE_PRINT.replace("On-link", "Auf Verbindung");
        let s = windows_snapshot(IPCONFIG_DE, &route);
        assert_eq!(s.ifaces.len(), 1);
        assert_eq!(s.ifaces[0].kind, IfaceKind::Bluetooth);
        assert_eq!(s.ifaces[0].addrs, vec![Ipv4Addr::new(192, 168, 44, 9)]);
        assert!(s.ifaces[0].gateway_serves);
        // (these routes are for the other fixture's addresses: none match)
        assert!(s.routes.is_empty());
        let route = route.replace("192.168.44.37", "192.168.44.9");
        let s = windows_snapshot(IPCONFIG_DE, &route);
        assert!(s.routes.iter().any(|r| r.is_default()));
        assert!(
            s.routes
                .iter()
                .any(|r| r.gateway.is_none() && r.prefix == 24),
            "a two-word 'on-link' still reads as no gateway"
        );
    }

    const NETSTAT: &str = "\
Routing tables

Internet:
Destination        Gateway            Flags               Netif Expire
default            192.168.44.1       UGScg                 en6
default            192.168.1.1        UGScIg                en0
127                127.0.0.1          UCS                   lo0
169.254            link#4             UCS                   en0      !
192.168.1          link#4             UCS                   en0      !
192.168.44         link#14            UCS                   en6      !
192.168.44.1       a4:c3:f0:11:22:33  UHLWIir               en6   1186
224.0.0/4          link#4             UmCS                  en0      !
";

    const PORTS: &str = "\
Hardware Port: Wi-Fi
Device: en0
Ethernet Address: aa:bb:cc:dd:ee:ff

Hardware Port: Bluetooth PAN
Device: en6
Ethernet Address: aa:bb:cc:dd:ee:00

VLAN Configurations
===================
";

    #[test]
    fn macos_routes_and_ports() {
        let s = macos_snapshot(NETSTAT, PORTS);
        let r = &s.routes;
        assert!(r[0].is_default() && r[0].iface == "en6");
        assert_eq!(r[0].gateway, Some(Ipv4Addr::new(192, 168, 44, 1)));
        assert_eq!(r[3].dest, Ipv4Addr::new(169, 254, 0, 0));
        assert_eq!(r[3].prefix, 16);
        assert_eq!(r[3].gateway, None, "link#4 is no gateway");
        let net44 = r.iter().find(|r| r.dest == Ipv4Addr::new(192, 168, 44, 0));
        assert_eq!(net44.unwrap().prefix, 24);
        assert!(r.iter().any(|r| r.prefix == 4), "224.0.0/4");
        assert_eq!(
            s.iface("en6").unwrap().kind,
            IfaceKind::Bluetooth,
            "the port named it"
        );
        assert_eq!(s.iface("en0").unwrap().kind, IfaceKind::Wifi);
        assert!(s.iface("lo0").is_none());
        assert!(s.shares_subnet("192.168.44.1".parse().unwrap()));
        assert!(!s.shares_subnet("224.0.0.5".parse().unwrap()));
    }

    #[test]
    fn bsd_destinations() {
        assert_eq!(
            bsd_destination("192.168.44"),
            Some((Ipv4Addr::new(192, 168, 44, 0), 24))
        );
        assert_eq!(
            bsd_destination("10/8"),
            Some((Ipv4Addr::new(10, 0, 0, 0), 8))
        );
        assert_eq!(bsd_destination("1.2.3.4.5"), None);
        assert_eq!(bsd_destination("1.2.3/40"), None);
        assert_eq!(bsd_destination("link#4"), None);
    }

    // --- review net-1 N8, N10, N6 ------------------------------------------------------------

    /// What PowerShell's JSON looks like (one object where a list has one
    /// element, as ConvertTo-Json writes it): English, German or Japanese
    /// system alike - the names of the properties and numbers only.
    const PS_JSON: &str = r#"{"adapters":[
        {"Name":"Bluetooth-Netzwerkverbindung","InterfaceDescription":"Bluetooth Device (Personal Area Network)","ifIndex":14,"InterfaceType":6,"NdisPhysicalMedium":10,"MacAddress":"A4-C3-F0-11-22-33"},
        {"Name":"WLAN","InterfaceDescription":"Intel(R) Wi-Fi 6 AX201","ifIndex":7,"InterfaceType":71,"NdisPhysicalMedium":9,"MacAddress":"AA-BB-CC-DD-EE-FF"},
        {"Name":"Ethernet 3","InterfaceDescription":"Realtek PCIe GbE","ifIndex":3,"InterfaceType":6,"NdisPhysicalMedium":14,"MacAddress":"11-22-33-44-55-66"},
        {"Name":"Ethernet 5","InterfaceDescription":"Remote NDIS based Internet Sharing Device","ifIndex":9,"InterfaceType":6,"NdisPhysicalMedium":0,"MacAddress":"12-22-33-44-55-66"}],
      "addrs":[{"InterfaceIndex":14,"IPAddress":"192.168.44.37","PrefixLength":24},
        {"InterfaceIndex":7,"IPAddress":"192.168.1.50","PrefixLength":24},
        {"InterfaceIndex":14,"IPAddress":"fe80::1","PrefixLength":64}],
      "routes":[{"InterfaceIndex":14,"DestinationPrefix":"0.0.0.0/0","NextHop":"192.168.44.1"},
        {"InterfaceIndex":14,"DestinationPrefix":"192.168.44.0/24","NextHop":"0.0.0.0"},
        {"InterfaceIndex":7,"DestinationPrefix":"192.168.1.0/24","NextHop":"0.0.0.0"},
        {"InterfaceIndex":99,"DestinationPrefix":"10.0.0.0/8","NextHop":"0.0.0.0"}],
      "neighbors":[{"InterfaceIndex":14,"IPAddress":"192.168.44.1","LinkLayerAddress":"A4-C3-F0-11-22-33","State":5},
        {"InterfaceIndex":14,"IPAddress":"192.168.44.2","LinkLayerAddress":"00-00-00-00-00-00","State":1},
        {"InterfaceIndex":7,"IPAddress":"192.168.1.1","LinkLayerAddress":"10-20-30-40-50-60","State":4}],
      "profiles":{"InterfaceIndex":7,"Name":"Cafe \u0007 Wifi"},
      "dhcp":[{"InterfaceIndex":14,"Dhcp":1},{"InterfaceIndex":7,"Dhcp":1}]}"#;

    #[test]
    fn windows_from_powershells_json_in_any_language() {
        let s = windows_snapshot_json(PS_JSON).unwrap();
        let by = |n: &str| s.ifaces.iter().find(|i| i.name == n).unwrap();
        assert_eq!(
            by("Bluetooth-Netzwerkverbindung").kind,
            IfaceKind::Bluetooth
        );
        assert_eq!(by("WLAN").kind, IfaceKind::Wifi);
        assert_eq!(by("Ethernet 3").kind, IfaceKind::Ethernet);
        assert_eq!(
            by("Ethernet 5").kind,
            IfaceKind::Usb,
            "a tether by its driver"
        );
        assert_eq!(
            by("Bluetooth-Netzwerkverbindung").addrs,
            vec![Ipv4Addr::new(192, 168, 44, 37)],
            "IPv6 is not read"
        );
        // the Wi-Fi's name, cleaned of control characters; a lone profile
        // object is a list of one
        let ssid = by("WLAN").ssid.clone().unwrap();
        assert!(ssid.contains("Cafe") && ssid.contains("Wifi"), "{ssid:?}");
        assert!(!by("WLAN").ssid.as_deref().unwrap().contains('\u{7}'));
        assert!(by("Bluetooth-Netzwerkverbindung").gateway_serves);
        assert!(!by("Ethernet 3").gateway_serves);
        // routes by interface index; an unknown index is let go
        assert!(s.routes.iter().any(|r| r.is_default()
            && r.iface == "Bluetooth-Netzwerkverbindung"
            && r.gateway == Some(Ipv4Addr::new(192, 168, 44, 1))));
        assert!(
            !s.routes
                .iter()
                .any(|r| r.dest == Ipv4Addr::new(10, 0, 0, 0))
        );
        assert!(s.shares_subnet("192.168.44.1".parse().unwrap()));
        // neighbours: an incomplete or all-zero entry is none
        assert_eq!(
            s.neighbor_mac("192.168.44.1"[..].parse().unwrap()),
            Some("a4:c3:f0:11:22:33")
        );
        assert_eq!(s.neighbor_mac("192.168.44.2".parse().unwrap()), None);
        // garbage is an error, never a panic
        for bad in [
            "",
            "null",
            "[]",
            "{\"adapters\":[]}",
            "{\"adapters\":5}",
            "\u{0}\u{1}",
        ] {
            assert!(windows_snapshot_json(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_windows_adapter_is_not_kinded_by_what_dhcp_says() {
        // (a Wi-Fi whose DHCP domain says it is a Bluetooth network)
        let j = PS_JSON.replace("Intel(R) Wi-Fi 6 AX201", "bluetooth personal area network");
        let s = windows_snapshot_json(&j).unwrap();
        assert_eq!(
            s.ifaces.iter().find(|i| i.name == "WLAN").unwrap().kind,
            IfaceKind::Wifi
        );
        // the old ipconfig reading: the header alone, never a DHCP suffix
        let ipconfig = "\
Wireless LAN adapter Wi-Fi:

   Connection-specific DNS Suffix  . : bluetooth personal area network
   Description . . . . . . . . . . . : Intel(R) Wi-Fi 6 AX201
   IPv4 Address. . . . . . . . . . . : 192.168.1.50(Preferred)
";
        let i = parse_ipconfig(ipconfig);
        assert_eq!(i[0].kind, IfaceKind::Wifi, "{:?}", i[0]);
        // and what is shown of it holds no control character
        let nasty =
            "Ethernet adapter Eth:\n\n   Connection-specific DNS Suffix  . : evil\u{1b}[31m\u{7}\n";
        assert!(!parse_ipconfig(nasty)[0].label.contains('\u{1b}'));
    }

    /// Languages whose label is as long as the column: no space before the
    /// colon (French, Spanish, Russian, Japanese, Chinese samples).
    #[test]
    fn ipconfig_in_other_scripts() {
        let fr = "Carte Ethernet Connexion réseau Bluetooth :\n\n   Adresse IPv4. . . . . . . . . . . . . .: 192.168.44.37(préféré)\n   Masque de sous-réseau. . . . . . . . . : 255.255.255.0\n   Passerelle par défaut. . . . . . . . . : 192.168.44.1\n   Serveur DHCP . . . . . . . . . . . . . : 192.168.44.1\n";
        let es = "Adaptador de Ethernet Conexión de red Bluetooth:\n\n   Dirección IPv4. . . . . . . . . . . . . . : 192.168.44.37(Preferido)\n   Puerta de enlace predeterminada . . . . . : 192.168.44.1\n";
        let ru = "Ethernet адаптер Сетевое подключение Bluetooth:\n\n   IPv4-адрес. . . . . . . . . . . . : 192.168.44.37(Основной)\n   Основной шлюз. . . . . . . . . : 192.168.44.1\n";
        // ja and zh come from a data file: the glyph test reads code only
        let mut samples = vec![
            ("fr".to_string(), fr.to_string()),
            ("es".to_string(), es.to_string()),
            ("ru".to_string(), ru.to_string()),
        ];
        for l in include_str!("ipconfig_samples.tsv")
            .lines()
            .filter(|l| !l.starts_with('#'))
        {
            let (k, t) = l.split_once('\t').unwrap();
            samples.push((k.to_string(), t.replace("\\n", "\n")));
        }
        assert_eq!(samples.len(), 5);
        for (what, t) in samples.iter().map(|(a, b)| (a.as_str(), b.as_str())) {
            let i = parse_ipconfig(t);
            assert_eq!(i.len(), 1, "{what}");
            assert_eq!(
                i[0].addrs,
                vec![Ipv4Addr::new(192, 168, 44, 37)],
                "{what}: {:?}",
                i[0]
            );
        }
        assert_eq!(
            ipconfig_value("   Passerelle . . . .: fe80::1%12"),
            "fe80::1%12"
        );
        assert_eq!(
            ipconfig_value("                    192.168.1.1"),
            "192.168.1.1"
        );
        assert_eq!(ipconfig_value("   Gateway . . . : "), "");
    }

    #[test]
    fn route_print_with_its_other_sections() {
        let t = "\
===========================================================================
Interface List
 14...a4 c3 f0 11 22 33 ......Bluetooth Device (Personal Area Network)
  7...aa bb cc dd ee ff ......Intel(R) Wi-Fi 6 AX201
===========================================================================

IPv4 Route Table
===========================================================================
Active Routes:
Network Destination        Netmask          Gateway       Interface  Metric
          0.0.0.0          0.0.0.0     192.168.44.1    192.168.44.37     25
     192.168.44.0    255.255.255.0         On-link     192.168.44.37    281
===========================================================================
Persistent Routes:
  Network Address          Netmask  Gateway Address  Metric
          0.0.0.0          0.0.0.0      10.9.9.9       Default
";
        let r = parse_route_print(t);
        assert_eq!(
            r.len(),
            2,
            "the interface list and the persistent routes are no routes: {r:?}"
        );
        assert_eq!(r[1].2, None);
    }

    #[test]
    fn the_vpn_with_split_default_routes_is_no_direct_network() {
        let routes = parse_linux_routes(
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
tun0\t00000000\t0100000A\t0003\t0\t0\t0\t00000080\t0\t0\t0\n\
tun0\t00000080\t0100000A\t0003\t0\t0\t0\t00000080\t0\t0\t0\n\
tun0\t0000000A\t00000000\t0001\t0\t0\t0\t000000FF\t0\t0\t0\n",
        );
        let s = Snapshot {
            routes,
            ..Default::default()
        };
        // 10/8 on-link on the VPN makes every 10.x "shared" - and a
        // split default (0/1, 128/1) is never a direct network
        assert!(s.shares_subnet("10.1.2.3".parse().unwrap()));
        assert!(!s.shares_subnet("93.184.216.34".parse().unwrap()));
        assert!(
            s.routes
                .iter()
                .filter(|r| r.prefix == 1)
                .all(|r| !r.is_direct_network())
        );
    }

    #[test]
    fn neighbours_from_arp_and_netstat() {
        let arp = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.44.1     0x1         0x2         a4:c3:f0:11:22:33     *        bnep0
192.168.1.1      0x1         0x2         10:20:30:40:50:60     *        wlan0
192.168.1.77     0x1         0x0         00:00:00:00:00:00     *        wlan0
192.168.1.78     0x1         0x2         ff:ff:ff:ff:ff:ff     *        wlan0
junk
";
        let n = parse_proc_arp(arp);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].mac, "a4:c3:f0:11:22:33");
        let s = macos_snapshot(NETSTAT, PORTS);
        assert!(
            s.neighbors
                .iter()
                .any(|n| n.ip == Ipv4Addr::new(192, 168, 44, 1)
                    && n.mac == "a4:c3:f0:11:22:33"
                    && n.iface == "en6")
        );
        for bad in ["", "a4:c3", "zz:zz:zz:zz:zz:zz", "01:00:5e:00:00:01"] {
            assert!(clean_mac(bad).is_none(), "{bad}");
        }
        assert_eq!(
            clean_mac("A4-C3-F0-11-22-33").as_deref(),
            Some("a4:c3:f0:11:22:33")
        );
        assert_eq!(
            parse_iw_link("Connected to aa:bb\n\tSSID: Home\n").as_deref(),
            Some("Home")
        );
        assert_eq!(parse_iw_link("Not connected.\n"), None);
        assert_eq!(
            parse_airport_network("Current Wi-Fi Network: Home\n").as_deref(),
            Some("Home")
        );
        assert_eq!(
            parse_airport_network("Aktuelles Wi-Fi-Netzwerk: Zuhause").as_deref(),
            Some("Zuhause")
        );
        assert_eq!(
            parse_airport_network("You are not associated with an AirPort network.\n"),
            None
        );
    }

    /// Every number of a network says it: the router's address, the Wi-Fi's
    /// name and the prefix - so another network with the same numbers is
    /// not this one (a café's 192.168.1.0/24, a hotspot's 192.168.43.0/24).
    #[test]
    fn the_network_is_told_by_its_gateway_ssid_and_prefix() {
        let mk = |gw_mac: &str, ssid: &str| {
            let mut s = Snapshot {
                ifaces: vec![Iface {
                    name: "wlan0".into(),
                    label: String::new(),
                    kind: IfaceKind::Wifi,
                    addrs: vec![],
                    gateway_serves: false,
                    ssid: Some(ssid.into()),
                }],
                routes: parse_linux_routes(
                    "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n",
                ),
                ..Default::default()
            };
            s.neighbors.push(Neighbor {
                ip: Ipv4Addr::new(192, 168, 1, 1),
                mac: gw_mac.into(),
                iface: "wlan0".into(),
            });
            s.facts_for(Ipv4Addr::new(192, 168, 1, 20)).unwrap()
        };
        let home = mk("10:20:30:40:50:60", "Home");
        assert_eq!(home.prefix, "192.168.1.0/24");
        assert_eq!(home.gateway_mac.as_deref(), Some("10:20:30:40:50:60"));
        assert_eq!(home, mk("10:20:30:40:50:60", "Home"));
        assert_eq!(home.hash(), mk("10:20:30:40:50:60", "Home").hash());
        assert_ne!(
            home.hash(),
            mk("aa:20:30:40:50:60", "Home").hash(),
            "another router"
        );
        assert_ne!(
            home.hash(),
            mk("10:20:30:40:50:60", "Cafe").hash(),
            "another network name"
        );
        assert_eq!(home.hash().len(), 64);
        // an address no direct network holds has no facts
        assert!(
            Snapshot::default()
                .facts_for(Ipv4Addr::new(10, 1, 1, 1))
                .is_none()
        );
    }

    /// R8: a reading is reused for a few seconds, stands in for a failing
    /// PowerShell for two minutes, and only then is ipconfig's weaker one used.
    #[test]
    fn powershells_reading_is_cached_and_its_identity_is_not_dropped() {
        use std::time::Instant;
        let strong = Snapshot {
            neighbors: vec![Neighbor {
                ip: "192.168.1.1".parse().unwrap(),
                mac: "aa:bb:cc:dd:ee:ff".into(),
                iface: "Ethernet".into(),
            }],
            ..Default::default()
        };
        let weak = Snapshot::default();
        let cache = Mutex::new(None);
        let t0 = Instant::now();
        let calls = std::cell::Cell::new(0);
        let read = |s: &Snapshot| {
            calls.set(calls.get() + 1);
            Ok(s.clone())
        };
        // the first reading is made, the second (2 s on) is the cache's
        assert_eq!(
            windows_cached(&cache, t0, || read(&strong), || Ok(weak.clone())),
            Ok(strong.clone())
        );
        let later = t0 + Duration::from_secs(2);
        assert_eq!(
            windows_cached(&cache, later, || read(&weak), || Ok(weak.clone())),
            Ok(strong.clone())
        );
        assert_eq!(calls.get(), 1, "PowerShell ran once");
        // PowerShell fails a minute on: the last good reading stands - no weaker identity
        let minute = t0 + Duration::from_secs(60);
        assert_eq!(
            windows_cached(
                &cache,
                minute,
                || Err("timed out".into()),
                || Ok(weak.clone())
            ),
            Ok(strong.clone())
        );
        // ...but not for ever
        let long = t0 + Duration::from_secs(600);
        assert_eq!(
            windows_cached(
                &cache,
                long,
                || Err("timed out".into()),
                || Ok(weak.clone())
            ),
            Ok(weak.clone())
        );
        // nothing at all: the fallback's own error is the answer
        let none = Mutex::new(None);
        assert!(
            windows_cached(&none, t0, || Err("x".into()), || Err("no ipconfig".into())).is_err()
        );
    }

    /// R8.2: each part of the script is tried on its own: one failing
    /// cmdlet does not lose the whole reading.
    #[test]
    fn every_part_of_the_script_is_tried_on_its_own() {
        for v in ["$a=", "$i=", "$r=", "$n=", "$p=", "$d="] {
            let at = WINDOWS_SCRIPT.find(v).unwrap();
            let line = WINDOWS_SCRIPT[at..].split(");").next().unwrap();
            assert!(
                line.contains("try{") && line.contains("catch{@()}"),
                "{line}"
            );
        }
    }

    /// N10: no program is started by a bare name - only by the absolute
    /// path of a system folder - and a planted one is never found.
    #[test]
    fn no_tool_is_run_by_its_bare_name() {
        let src = include_str!("hostnet.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        // (the needles are built, so that this test's own text is no call to the checker)
        let any = ["Command", "::new("].concat();
        let ok = ["Command", "::new(&program)"].concat();
        for line in code.lines().filter(|l| l.contains(&any)) {
            assert!(line.contains(&ok), "{line}");
        }
        assert!(code.contains("fn system_tool"));
        // not found beside the program, in the current folder or on the PATH
        assert!(system_tool("definitely-not-a-system-tool").is_none());
        if cfg!(unix) {
            let t = system_tool("ls").or_else(|| system_tool("true"));
            assert!(t.is_some_and(|p| p.is_absolute()));
        }
    }

    #[test]
    fn the_override_serves_the_tests() {
        let _turn = Turn::exclusive();
        set_override(Some(Snapshot::default()));
        assert_eq!(collect().unwrap(), Snapshot::default());
        set_override(None);
    }
}
