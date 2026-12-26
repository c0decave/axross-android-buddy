//! Is this computer on the phone's own network? Reads the snapshot of the
//! computer's interfaces and routes ([`crate::hostnet`]) and says which
//! of them look like a phone's Bluetooth tethering (PAN) or hotspot - and
//! where the phone is on it. Sans I/O: text in, a judgement out.
//!
//! The rule is **never to be sure on a guess**. A Bluetooth interface on
//! the usual Android PAN network is "likely"; a hotspot's usual network on
//! a Wi-Fi interface with the router at its first address is "likely"; what
//! only resembles one (a Bluetooth network of another shape, a random 10.x
//! on Wi-Fi, a hotspot's network on a cable) is "maybe". Either way the
//! result is a thing to offer: nothing connects until the user clicks, and
//! what answers is checked as any phone is.

use std::net::Ipv4Addr;

use crate::hostnet::{Iface, IfaceKind, Route, Snapshot};

/// How the computer reaches a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkKind {
    Usb,
    Wifi,
    /// Bluetooth tethering (PAN): about 1-3 Mbit/s.
    BluetoothNet,
    /// The phone's own Wi-Fi hotspot.
    Hotspot,
}

impl LinkKind {
    /// "the Bluetooth network", "the phone's hotspot": for "through ...".
    pub fn through(self) -> &'static str {
        match self {
            LinkKind::Usb => "the cable",
            LinkKind::Wifi => "Wi-Fi",
            LinkKind::BluetoothNet => "the Bluetooth network",
            LinkKind::Hotspot => "the phone's hotspot",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LinkKind::Usb => "USB",
            LinkKind::Wifi => "Wi-Fi",
            LinkKind::BluetoothNet => "Bluetooth network",
            LinkKind::Hotspot => "Phone hotspot",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confidence {
    Likely,
    Maybe,
}

/// One network that may be a phone's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub iface: String,
    pub iface_label: String,
    pub kind: LinkKind,
    pub confidence: Confidence,
    /// Where the phone is on it: the gateway where there is one, else the
    /// first address of the network (a guess - `phone_is_gateway` says).
    pub phone: Option<Ipv4Addr>,
    pub phone_is_gateway: bool,
    pub subnet: Option<(Ipv4Addr, u8)>,
    /// Why it was named, in words for the user.
    pub reasons: Vec<String>,
}

impl Candidate {
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        self.phone == Some(ip)
            || self.subnet.is_some_and(|(n, p)| {
                let m = crate::hostnet::prefix_mask(p);
                u32::from(ip) & m == u32::from(n) & m
            })
    }

    /// "Bluetooth network (bnep0): probably the phone's - 192.168.44.1".
    pub fn title(&self) -> String {
        let how = match self.confidence {
            Confidence::Likely => "probably the phone's network",
            Confidence::Maybe => "maybe the phone's network",
        };
        let at = self
            .phone
            .map(|p| {
                format!(
                    ", the phone at {p}{}",
                    if self.phone_is_gateway {
                        ""
                    } else {
                        " (a guess: no gateway)"
                    }
                )
            })
            .unwrap_or_default();
        format!("{} ({}): {how}{at}", self.kind.label(), self.iface)
    }
}

/// What was found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detection {
    /// Likely ones first.
    pub candidates: Vec<Candidate>,
    /// Things to tell the user when nothing was found (a Bluetooth
    /// interface without an address, ...).
    pub problems: Vec<String>,
    /// What it was judged from (the connect checks its route against it).
    pub snapshot: Snapshot,
}

impl Detection {
    /// The kind of link an address is on, as far as this says: Bluetooth by
    /// the fact of the interface (an address on a Bluetooth network is
    /// reached over Bluetooth), a hotspot only where it was likely.
    pub fn kind_of(&self, ip: Ipv4Addr) -> Option<LinkKind> {
        self.candidates
            .iter()
            .filter(|c| {
                c.contains(ip)
                    && (c.kind == LinkKind::BluetoothNet || c.confidence == Confidence::Likely)
            })
            .map(|c| c.kind)
            .next()
    }
}

const BT_NET: (Ipv4Addr, u8) = (Ipv4Addr::new(192, 168, 44, 0), 24);

/// The hotspot networks the phones are known to make: (network, prefix,
/// what it is).
const HOTSPOT_NETS: [(Ipv4Addr, u8, &str); 3] = [
    (
        Ipv4Addr::new(192, 168, 43, 0),
        24,
        "Android's usual hotspot network (192.168.43.x)",
    ),
    (
        Ipv4Addr::new(172, 20, 10, 0),
        28,
        "an iPhone's hotspot network (172.20.10.x)",
    ),
    (
        Ipv4Addr::new(192, 168, 49, 0),
        24,
        "a Wi-Fi Direct group's network (192.168.49.x)",
    ),
];

fn in_net(ip: Ipv4Addr, net: Ipv4Addr, prefix: u8) -> bool {
    let m = crate::hostnet::prefix_mask(prefix);
    u32::from(ip) & m == u32::from(net) & m
}

/// The first address of a network (where phones put themselves).
fn first_host(net: Ipv4Addr) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(net).wrapping_add(1))
}

/// What the snapshot says about phone networks.
pub fn analyze(snap: &Snapshot) -> Detection {
    let mut candidates = Vec::new();
    let mut problems = Vec::new();
    for iface in &snap.ifaces {
        let routes: Vec<&Route> = snap
            .routes
            .iter()
            .filter(|r| r.iface == iface.name)
            .collect();
        let gateway = routes
            .iter()
            .find(|r| r.is_default())
            .and_then(|r| r.gateway);
        let net = routes
            .iter()
            .find(|r| r.is_direct_network())
            .map(|r| (r.dest, r.prefix));
        let own_only_apipa = !routes.is_empty()
            && routes
                .iter()
                .all(|r| r.dest.is_link_local() || r.dest.is_multicast());
        if iface.kind == IfaceKind::Bluetooth {
            match bluetooth(iface, gateway, net) {
                Some(c) => candidates.push(c),
                None => problems.push(if own_only_apipa {
                    format!(
                        "{} is a Bluetooth network, but the phone gave it no address (only 169.254.x.x): the phone's Bluetooth tethering may be off, or the connection not joined yet.",
                        shown(iface)
                    )
                } else {
                    format!(
                        "{} is a Bluetooth network adapter without an IPv4 address: the phone's network is not joined (or its Bluetooth tethering is off).",
                        shown(iface)
                    )
                }),
            }
        } else if let Some(c) = hotspot(iface, gateway, net) {
            candidates.push(c);
        }
    }
    candidates.sort_by_key(|c| {
        (
            c.confidence == Confidence::Maybe,
            c.kind != LinkKind::BluetoothNet,
        )
    });
    Detection {
        candidates,
        problems,
        snapshot: snap.clone(),
    }
}

fn shown(i: &Iface) -> String {
    if i.label.is_empty() || i.label == i.name {
        format!("\"{}\"", i.name)
    } else {
        format!("\"{}\" ({})", i.name, i.label)
    }
}

fn bluetooth(
    iface: &Iface,
    gateway: Option<Ipv4Addr>,
    net: Option<(Ipv4Addr, u8)>,
) -> Option<Candidate> {
    // (a link-local 169.254 network is no answer from a DHCP server)
    let net = net.filter(|(n, _)| !n.is_link_local());
    if gateway.is_none() && net.is_none() {
        return None;
    }
    let (phone, is_gw) = match (gateway, net) {
        (Some(g), _) => (Some(g), true),
        (None, Some((n, _))) => (
            Some(first_host(n)).filter(|p| !iface.addrs.contains(p)),
            false,
        ),
        (None, None) => (None, false),
    };
    let usual = [gateway, net.map(|n| n.0)]
        .into_iter()
        .flatten()
        .any(|a| in_net(a, BT_NET.0, BT_NET.1));
    let mut reasons = vec![format!(
        "{} is a Bluetooth network connection (PAN)",
        shown(iface)
    )];
    if usual {
        reasons.push(
            "its network is 192.168.44.x, the one Android's Bluetooth tethering makes".into(),
        );
    } else {
        reasons.push(
            "its network is not 192.168.44.x, which is Android's usual for Bluetooth tethering - it may be another device's"
                .into(),
        );
    }
    match (gateway, is_gw) {
        (Some(g), _) => {
            reasons.push(format!(
                "its default gateway is {g}: the device that shares its network"
            ));
            if iface.gateway_serves {
                reasons.push("the gateway is also the DHCP and DNS server, as a phone's is".into());
            }
        }
        _ => reasons.push("no default gateway: the phone's address is a guess".into()),
    }
    Some(Candidate {
        iface: iface.name.clone(),
        iface_label: iface.label.clone(),
        kind: LinkKind::BluetoothNet,
        confidence: if usual && is_gw {
            Confidence::Likely
        } else {
            Confidence::Maybe
        },
        phone,
        phone_is_gateway: is_gw,
        subnet: net,
        reasons,
    })
}

fn hotspot(
    iface: &Iface,
    gateway: Option<Ipv4Addr>,
    net: Option<(Ipv4Addr, u8)>,
) -> Option<Candidate> {
    if iface.kind == IfaceKind::Usb {
        return None;
    }
    let gateway_net = gateway.and_then(|g| {
        HOTSPOT_NETS
            .iter()
            .find(|(n, p, _)| in_net(g, *n, *p))
            .copied()
    });
    let known = gateway_net.or_else(|| {
        net.and_then(|(n, _)| {
            HOTSPOT_NETS
                .iter()
                .find(|(h, p, _)| in_net(n, *h, *p))
                .copied()
        })
    });
    let wifi = iface.kind == IfaceKind::Wifi;
    let mut reasons = Vec::new();
    let (confidence, phone, is_gw, what);
    if let Some((n, _, name)) = known {
        what = name.to_owned();
        let at_first =
            gateway == Some(first_host(n)) || gateway.is_some_and(|g| g == first_host(n));
        reasons.push(format!("the network is {name}"));
        if wifi {
            reasons.push(format!("{} is a Wi-Fi interface", shown(iface)));
        } else {
            reasons.push(format!(
                "{} is not a Wi-Fi interface (a hotspot is joined over Wi-Fi)",
                shown(iface)
            ));
        }
        // (the phone as the access point is the first address; a router
        // that happens to have the same network is the same - hence only
        // "probably")
        confidence = if wifi && at_first {
            Confidence::Likely
        } else {
            Confidence::Maybe
        };
        phone = gateway.or(Some(first_host(n)));
        is_gw = gateway.is_some();
    } else if wifi
        && let Some(g) = gateway
        && g.octets()[0] == 10
        && let Some((n, p)) = net
        && (24..=29).contains(&p)
        && in_net(g, n, p)
    {
        // (some phones make a random 10.x network for the hotspot)
        what = "a small 10.x network".to_owned();
        reasons.push(
            "a small 10.x network on Wi-Fi: some phones' hotspots use one - so do some routers"
                .into(),
        );
        confidence = Confidence::Maybe;
        phone = Some(g);
        is_gw = true;
    } else {
        return None;
    }
    if is_gw && iface.gateway_serves {
        reasons.push("the gateway is also the DHCP and DNS server".into());
    }
    let _ = what;
    Some(Candidate {
        iface: iface.name.clone(),
        iface_label: iface.label.clone(),
        kind: LinkKind::Hotspot,
        confidence,
        phone,
        phone_is_gateway: is_gw,
        subnet: net,
        reasons,
    })
}

/// Whether the computer can reach `ip` the way `want` says (an interface):
/// a route must exist, and it must be the phone's network - never the
/// ordinary network's gateway standing in for it.
pub fn preflight(snap: &Snapshot, ip: Ipv4Addr, want: Option<&str>) -> Result<(), String> {
    let Some(r) = snap.route_for(ip) else {
        return Err(format!(
            "this computer has no route to {ip}: it is not on the phone's network (join it first - Bluetooth: connect to the phone's network; hotspot: join its Wi-Fi)"
        ));
    };
    if let Some(w) = want
        && r.iface != w
    {
        return Err(format!(
            "{ip} would be reached through \"{}\", not through the phone's network (\"{w}\"): that network is not joined (any more)",
            r.iface
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostnet::{Snapshot, macos_snapshot, parse_linux_routes, windows_snapshot};

    fn iface(name: &str, kind: IfaceKind) -> Iface {
        Iface {
            name: name.into(),
            label: String::new(),
            kind,
            addrs: vec![],
            gateway_serves: false,
            ssid: None,
        }
    }

    fn linux(routes: &str, ifaces: Vec<Iface>) -> Snapshot {
        Snapshot {
            ifaces,
            routes: parse_linux_routes(routes),
            ..Default::default()
        }
    }

    const BT_ROUTES: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
bnep0\t00000000\t012CA8C0\t0003\t0\t0\t550\t00000000\t0\t0\t0
bnep0\t002CA8C0\t00000000\t0001\t0\t0\t550\t00FFFFFF\t0\t0\t0
";

    #[test]
    fn linux_bluetooth_pan_is_likely_the_phone() {
        let d = analyze(&linux(
            BT_ROUTES,
            vec![iface("bnep0", IfaceKind::Bluetooth)],
        ));
        assert_eq!(d.candidates.len(), 1);
        let c = &d.candidates[0];
        assert_eq!(c.kind, LinkKind::BluetoothNet);
        assert_eq!(c.confidence, Confidence::Likely);
        assert_eq!(c.phone, Some(Ipv4Addr::new(192, 168, 44, 1)));
        assert!(c.phone_is_gateway);
        assert!(c.title().contains("probably the phone's network"));
        assert!(c.title().contains("192.168.44.1"));
        assert_eq!(
            d.kind_of(Ipv4Addr::new(192, 168, 44, 20)),
            Some(LinkKind::BluetoothNet)
        );
        assert_eq!(d.kind_of(Ipv4Addr::new(192, 168, 1, 20)), None);
    }

    #[test]
    fn a_bluetooth_network_of_another_shape_is_a_maybe() {
        // 10.0.0.0/24 behind bnep0
        let routes = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
bnep0\t00000000\t0100000A\t0003\t0\t0\t550\t00000000\t0\t0\t0
bnep0\t0000000A\t00000000\t0001\t0\t0\t550\t00FFFFFF\t0\t0\t0
";
        let d = analyze(&linux(routes, vec![iface("bnep0", IfaceKind::Bluetooth)]));
        let c = &d.candidates[0];
        assert_eq!(c.confidence, Confidence::Maybe);
        assert!(c.title().contains("maybe"));
        assert!(c.reasons.iter().any(|r| r.contains("not 192.168.44.x")));
    }

    #[test]
    fn without_a_gateway_the_phone_is_a_guess_and_says_so() {
        let routes = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
bnep0\t002CA8C0\t00000000\t0001\t0\t0\t550\t00FFFFFF\t0\t0\t0
";
        let d = analyze(&linux(routes, vec![iface("bnep0", IfaceKind::Bluetooth)]));
        let c = &d.candidates[0];
        assert_eq!(c.confidence, Confidence::Maybe);
        assert_eq!(c.phone, Some(Ipv4Addr::new(192, 168, 44, 1)));
        assert!(!c.phone_is_gateway);
        assert!(c.title().contains("a guess"));
    }

    #[test]
    fn a_bluetooth_adapter_without_an_address_is_a_problem_not_a_candidate() {
        let d = analyze(&linux(
            "Iface\tDestination\n",
            vec![iface("bnep0", IfaceKind::Bluetooth)],
        ));
        assert!(d.candidates.is_empty());
        assert_eq!(d.problems.len(), 1);
        assert!(d.problems[0].contains("without an IPv4 address"));
        // only an APIPA address: the phone's DHCP did not answer
        let routes = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
bnep0\t0000FEA9\t00000000\t0001\t0\t0\t1000\t0000FFFF\t0\t0\t0
";
        let d = analyze(&linux(routes, vec![iface("bnep0", IfaceKind::Bluetooth)]));
        assert!(d.candidates.is_empty());
        assert!(d.problems[0].contains("169.254"));
    }

    #[test]
    fn the_usual_hotspots() {
        // Android's 192.168.43.1 on Wi-Fi
        let routes = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t012BA8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlan0\t002BA8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
";
        let d = analyze(&linux(routes, vec![iface("wlan0", IfaceKind::Wifi)]));
        let c = &d.candidates[0];
        assert_eq!(c.kind, LinkKind::Hotspot);
        assert_eq!(c.confidence, Confidence::Likely);
        assert_eq!(c.phone, Some(Ipv4Addr::new(192, 168, 43, 1)));
        // the same network on a cable: only a maybe
        let d = analyze(&linux(
            &routes.replace("wlan0", "eth0"),
            vec![iface("eth0", IfaceKind::Ethernet)],
        ));
        assert_eq!(d.candidates[0].confidence, Confidence::Maybe);
        // the gateway not at the first address: a maybe
        let routes2 = routes.replace("012BA8C0", "FE2BA8C0");
        let d = analyze(&linux(&routes2, vec![iface("wlan0", IfaceKind::Wifi)]));
        assert_eq!(d.candidates[0].confidence, Confidence::Maybe);
        // a home network is none
        let home = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
";
        let d = analyze(&linux(home, vec![iface("wlan0", IfaceKind::Wifi)]));
        assert!(d.candidates.is_empty());
        // a hotspot is no USB tethering
        let d = analyze(&linux(
            &routes.replace("wlan0", "usb0"),
            vec![iface("usb0", IfaceKind::Usb)],
        ));
        assert!(d.candidates.is_empty());
    }

    #[test]
    fn an_iphone_hotspot_and_a_random_ten_net() {
        let ios = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t010A14AC\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlan0\t000A14AC\t00000000\t0001\t0\t0\t600\tF0FFFFFF\t0\t0\t0
";
        let d = analyze(&linux(ios, vec![iface("wlan0", IfaceKind::Wifi)]));
        assert_eq!(d.candidates[0].kind, LinkKind::Hotspot);
        assert!(d.candidates[0].reasons[0].contains("172.20.10"));
        let ten = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0102030A\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlan0\t0002030A\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
";
        let d = analyze(&linux(ten, vec![iface("wlan0", IfaceKind::Wifi)]));
        assert_eq!(d.candidates[0].confidence, Confidence::Maybe);
        assert!(
            d.candidates[0]
                .title()
                .contains("maybe the phone's network")
        );
        // not as a hotspot-sure thing: it is never classified by kind_of
        assert_eq!(d.kind_of(Ipv4Addr::new(10, 3, 2, 1)), None);
    }

    const IPCONFIG: &str = "\
Ethernet adapter Bluetooth Network Connection:

   Description . . . . . . . . . . . : Bluetooth Device (Personal Area Network)
   IPv4 Address. . . . . . . . . . . : 192.168.44.37(Preferred)
   Subnet Mask . . . . . . . . . . . : 255.255.255.0
   Default Gateway . . . . . . . . . : 192.168.44.1
   DHCP Server . . . . . . . . . . . : 192.168.44.1
   DNS Servers . . . . . . . . . . . : 192.168.44.1
";
    const ROUTE: &str = "\
Active Routes:
Network Destination        Netmask          Gateway       Interface  Metric
          0.0.0.0          0.0.0.0     192.168.44.1    192.168.44.37     25
     192.168.44.0    255.255.255.0         On-link     192.168.44.37    281
";

    #[test]
    fn windows_bluetooth_network_connection() {
        let d = analyze(&windows_snapshot(IPCONFIG, ROUTE));
        assert_eq!(d.candidates.len(), 1);
        let c = &d.candidates[0];
        assert_eq!(c.kind, LinkKind::BluetoothNet);
        assert_eq!(c.confidence, Confidence::Likely);
        assert!(
            c.reasons.iter().any(|r| r.contains("DHCP and DNS")),
            "{:?}",
            c.reasons
        );
        // media disconnected: a problem, no candidate
        let none = analyze(&windows_snapshot(
            "Ethernet adapter Bluetooth Network Connection:\n\n   Media State . . . . : Media disconnected\n   Description . . . . : Bluetooth Device (Personal Area Network)\n",
            "",
        ));
        assert!(none.candidates.is_empty());
        assert_eq!(none.problems.len(), 1);
    }

    #[test]
    fn macos_bluetooth_pan_and_ios_hotspot() {
        let netstat = "\
Routing tables

Internet:
Destination        Gateway            Flags               Netif Expire
default            192.168.44.1       UGScg                 en6
192.168.44         link#14            UCS                   en6      !
";
        let ports =
            "Hardware Port: Wi-Fi\nDevice: en0\n\nHardware Port: Bluetooth PAN\nDevice: en6\n";
        let d = analyze(&macos_snapshot(netstat, ports));
        assert_eq!(d.candidates.len(), 1);
        assert_eq!(d.candidates[0].kind, LinkKind::BluetoothNet);
        assert_eq!(d.candidates[0].confidence, Confidence::Likely);
        // an iPhone's hotspot on Wi-Fi
        let netstat = "\
Internet:
Destination        Gateway            Flags               Netif Expire
default            172.20.10.1        UGScg                 en0
172.20.10/28       link#4             UCS                   en0      !
";
        let d = analyze(&macos_snapshot(netstat, ports));
        assert_eq!(d.candidates[0].kind, LinkKind::Hotspot);
        assert_eq!(d.candidates[0].confidence, Confidence::Likely);
        assert_eq!(d.candidates[0].phone, Some(Ipv4Addr::new(172, 20, 10, 1)));
    }

    #[test]
    fn likely_ones_come_first_and_preflight_names_the_route() {
        let routes = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
bnep0\t00000000\t012CA8C0\t0003\t0\t0\t550\t00000000\t0\t0\t0
bnep0\t002CA8C0\t00000000\t0001\t0\t0\t550\t00FFFFFF\t0\t0\t0
eth0\t0000000A\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
";
        let snap = linux(
            routes,
            vec![
                iface("eth0", IfaceKind::Ethernet),
                iface("bnep0", IfaceKind::Bluetooth),
            ],
        );
        let d = analyze(&snap);
        assert_eq!(d.candidates[0].iface, "bnep0");
        assert!(preflight(&snap, Ipv4Addr::new(192, 168, 44, 1), Some("bnep0")).is_ok());
        // a route that is the ordinary network's, not the phone's
        let e = preflight(&snap, Ipv4Addr::new(10, 0, 0, 7), Some("bnep0")).unwrap_err();
        assert!(
            e.contains("eth0") && e.contains("not through the phone's network"),
            "{e}"
        );
        // no route at all
        let only = linux(
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\neth0\t0000000A\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n",
            vec![],
        );
        let e = preflight(&only, Ipv4Addr::new(192, 168, 44, 1), None).unwrap_err();
        assert!(e.contains("no route"), "{e}");
    }
}
