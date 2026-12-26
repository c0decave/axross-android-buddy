//! What this computer's own network looks like, read-only: its interfaces
//! and IPv4 routes, from the operating system's own tables and tools (no
//! dependency, nothing sent on the network, nothing changed).
//!
//! - Linux: `/proc/net/route` and `/sys/class/net/*`;
//! - Windows: `ipconfig /all` and `route print -4` (read in a way that does
//!   not depend on the system's language: addresses and the dotted layout
//!   are read, not the labels);
//! - macOS: `netstat -rn -f inet` and `networksetup -listallhardwareports`.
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

/// The snapshot tests use instead of the real one (`set_override`).
static OVERRIDE: Mutex<Option<Snapshot>> = Mutex::new(None);

/// Tests: the snapshot [`collect`] returns from now on (None: the real
/// one). The fakes' phones live at addresses no real network has.
#[doc(hidden)]
pub fn set_override(s: Option<Snapshot>) {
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

/// A program's standard output, waited for at most `within` (killed after).
// gui-worker: called from jobs only
fn run_tool(program: &str, args: &[&str], within: Duration) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::detach::no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{program} could not be started: {e}"))?;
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
            Err(e) => return Err(format!("{program}: {e}")),
        }
    };
    let bytes = reader.join().unwrap_or_default();
    match status {
        Some(s) if s.success() => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Some(s) => Err(format!("{program} ended with {s}")),
        None => Err(format!("{program} did not answer in time")),
    }
}

const TOOL_WITHIN: Duration = Duration::from_secs(6);

// gui-worker: called from jobs only
fn collect_linux() -> Result<Snapshot, String> {
    let text =
        std::fs::read_to_string("/proc/net/route").map_err(|e| format!("/proc/net/route: {e}"))?;
    let routes = parse_linux_routes(&text);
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
            ifaces.push(Iface {
                kind: linux_kind(&name, &uevent, wireless),
                label: String::new(),
                name,
                addrs: Vec::new(),
                gateway_serves: false,
            });
        }
    }
    ifaces.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Snapshot { ifaces, routes })
}

// gui-worker: called from jobs only
fn collect_windows() -> Result<Snapshot, String> {
    let ipconfig = run_tool("ipconfig", &["/all"], TOOL_WITHIN)?;
    let route = run_tool("route", &["print", "-4"], TOOL_WITHIN)?;
    Ok(windows_snapshot(&ipconfig, &route))
}

// gui-worker: called from jobs only
fn collect_macos() -> Result<Snapshot, String> {
    let netstat = run_tool("netstat", &["-rn", "-f", "inet"], TOOL_WITHIN)?;
    // (the port names are a help: without them the interfaces are "other")
    let ports =
        run_tool("networksetup", &["-listallhardwareports"], TOOL_WITHIN).unwrap_or_default();
    Ok(macos_snapshot(&netstat, &ports))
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
        // "   Label . . . : value" - or a value alone (a second gateway)
        let value = match line.find(" : ") {
            Some(i) => line[i + 3..].trim(),
            None => match line.trim().strip_suffix(':') {
                Some(_) => "",
                None => line.trim(),
            },
        };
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
            let label = b.values.first().cloned().unwrap_or_default();
            let gateway_serves = b.plain.iter().any(|g| {
                // (not a mask: a mask is not an address of a server)
                !is_mask(*g) && b.plain.iter().filter(|x| *x == g).count() >= 2
            });
            Iface {
                kind: kind_from_words(&format!("{} {}", b.header, b.values.join(" "))),
                name: b.header,
                label,
                addrs: b.own,
                gateway_serves,
            }
        })
        .collect()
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
    Snapshot { ifaces, routes }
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
            }
        })
        .collect();
    Snapshot { ifaces, routes }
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

    #[test]
    fn the_override_serves_the_tests() {
        set_override(Some(Snapshot::default()));
        assert_eq!(collect().unwrap(), Snapshot::default());
        set_override(None);
    }
}
