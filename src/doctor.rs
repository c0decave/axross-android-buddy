//! The connection doctor (review net-2 Part C): for one phone, which link
//! it is on, whether TLS (Wireless debugging) works, **why not**, and the
//! next step - always a button or an exact instruction, never a bare error.
//!
//! Two halves, so every failure has a test: [`collect`] asks the system
//! (the adb server, its mDNS, a probe of the address - [`crate::tlsprobe`],
//! the router) and writes down [`Facts`]; [`diagnose`] is a pure function
//! from the facts to a [`Diagnosis`]. The tests give `diagnose` a set of
//! facts per failure mode (and every combination of them: each ends in a
//! next step), and run `collect` against the fake server's modes.
//!
//! The facts the AOSP sources give (docs/PHONE-NETWORK.md, "What Wireless
//! debugging needs") are the rules: Android 10 and older have none; from
//! Android 11 it runs only while the phone is a Wi-Fi *client* of a network
//! the user trusts, stops when that Wi-Fi goes off, is left, or its BSSID
//! changes; its port is picked by the system each time it starts; a pairing
//! lasts until it is revoked (keys unused for a week expire on phones that
//! have the setting); the adb server finds it by mDNS - Bonjour or its own
//! openscreen, `ADB_MDNS_OPENSCREEN=1` - and connects by itself only to
//! instances it knows from pairing.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use buddy_adb::wifi::{MdnsStatus, ServiceKind};
use buddy_adb::{Adb, Cancel, Ctl};

use crate::netlink::detect::LinkKind;
use crate::tlsprobe::Probe;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    Mac,
}

impl Os {
    pub fn here() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gateway {
    Unknown,
    Reachable,
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdnsFact {
    Working,
    Unavailable(String),
}

/// What the reading of one phone on one link says of TLS being possible
/// (review net-3 N3): not "nothing was seen" but what was actually
/// checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsCheck {
    /// A Wireless debugging listener answers (or is announced) here.
    Found,
    /// None, and this is how that was shown - for this phone, on this link.
    Absent(String),
    /// Nothing could be checked: why, and what to do.
    NotChecked(String),
}

/// What the doctor found out. Every field is a plain fact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub os: Os,
    pub link: LinkKind,
    /// The phone's Android API level, where known.
    pub sdk: Option<u32>,
    /// The adb server did not answer (why), or `None`: it did.
    pub server_error: Option<String>,
    pub mdns: MdnsFact,
    /// The phone's connect services the server's mDNS lists now (its own,
    /// by GUID where it has one; else all).
    pub connect_services: Vec<SocketAddr>,
    /// This phone's connect services announced at a link-local IPv6
    /// address with no interface (review net-6 R6-5): not probed and not
    /// connected - such an address cannot be reached as it stands.
    pub scopeless: Vec<SocketAddr>,
    /// The names of this computer's network interfaces (loopback left out),
    /// offered as the zone of a scope-less link-local address (review net-7
    /// R7-3).
    pub zones: Vec<String>,
    /// A pairing dialog is open on a phone (service listed).
    pub pairing_open: bool,
    /// The address this phone was last reached at, or the one typed.
    pub target: Option<SocketAddr>,
    pub target_probe: Option<Probe>,
    /// The probe of the first announced connect service.
    pub announced_probe: Option<Probe>,
    /// What the last connect said (its words), if one failed.
    pub connect_error: Option<String>,
    pub gateway: Gateway,
    /// The phone is connected by TLS now (a listed transport it was reached
    /// by TLS).
    pub connected_tls: bool,
    /// A check on this link already found no TLS listener (the user may be
    /// offered the older way): set by the window from its stored, fresh
    /// findings for this phone on this link ([`crate::tlsplan::ABSENCE_TTL`]).
    pub tls_absent_here: bool,
    /// What this reading itself shows of TLS here ([`TlsCheck`]).
    pub tls_check: TlsCheck,
    /// The adb program the server runs from, where known (the firewall
    /// instruction names it).
    pub adb_path: Option<String>,
}

impl Facts {
    /// Nothing known, a shared Wi-Fi: what the tests start from.
    pub fn blank() -> Facts {
        Facts {
            os: Os::Linux,
            link: LinkKind::Wifi,
            sdk: Some(34),
            server_error: None,
            mdns: MdnsFact::Working,
            connect_services: Vec::new(),
            scopeless: Vec::new(),
            zones: Vec::new(),
            pairing_open: false,
            target: None,
            target_probe: None,
            announced_probe: None,
            connect_error: None,
            gateway: Gateway::Unknown,
            connected_tls: false,
            tls_absent_here: false,
            tls_check: TlsCheck::NotChecked("nothing was read".into()),
            adb_path: None,
        }
    }
}

/// How the server finds phones on the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdnsBackend {
    /// The server's own (`ADB_MDNS_OPENSCREEN=1`).
    Openscreen,
    /// The system's Bonjour / Avahi daemon (`ADB_MDNS_OPENSCREEN=0`).
    System,
}

impl MdnsBackend {
    pub fn env(self) -> (&'static str, &'static str) {
        match self {
            MdnsBackend::Openscreen => ("ADB_MDNS_OPENSCREEN", "1"),
            MdnsBackend::System => ("ADB_MDNS_OPENSCREEN", "0"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MdnsBackend::Openscreen => "Restart adb with its own mDNS (openscreen)",
            MdnsBackend::System => "Restart adb with the system's mDNS (Bonjour/Avahi)",
        }
    }
}

/// What a button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Connect to this address (the checks of any connect follow).
    Connect(SocketAddr),
    /// The pairing tabs.
    Pair,
    /// Read everything again, now.
    Recheck,
    /// Read again every few seconds until it changes (Wireless debugging
    /// switched on, a port that moved).
    Watch,
    /// Start the adb server again.
    RestartServer,
    /// Restart the adb server with the other mDNS backend.
    Mdns(MdnsBackend),
    /// Type the phone's `ip:port` (the Connect box).
    EnterAddress,
    /// The phone's own network (hotspot, Bluetooth).
    OwnNetwork,
    /// The older way, `adb tcpip` (not encrypted).
    OlderWay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A button.
    Do {
        label: String,
        hint: String,
        action: Action,
    },
    /// An instruction for the user, exact.
    Say(String),
}

impl Step {
    fn say(t: impl Into<String>) -> Step {
        Step::Say(t.into())
    }

    fn act(label: impl Into<String>, hint: impl Into<String>, action: Action) -> Step {
        Step::Do {
            label: label.into(),
            hint: hint.into(),
            action,
        }
    }
}

/// What is wrong (or that nothing is).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Working,
    /// Wireless debugging is on and the phone answers: connect.
    Ready,
    ServerDown,
    AndroidTooOld,
    /// The phone's own network: Wireless debugging needs a Wi-Fi client.
    OwnNetwork,
    WirelessDebuggingOff,
    PortChanged,
    PairingLost,
    PairingOpen,
    MdnsNotWorking,
    /// mDNS sees nothing here although the phone answers directly: this
    /// computer's firewall (Windows, macOS) drops the answers.
    FirewallBlocksMdns,
    ClientIsolation,
    /// The phone is announced at a link-local IPv6 address without the
    /// interface it is on: it cannot be connected as written.
    AnnouncedWithoutInterface,
    NoRoute,
    TimedOut,
    Unknown,
}

impl Cause {
    /// Every cause: [`sample_facts`] must reach each (the dead-end test).
    pub const ALL: [Cause; 16] = [
        Cause::Working,
        Cause::Ready,
        Cause::ServerDown,
        Cause::AndroidTooOld,
        Cause::OwnNetwork,
        Cause::WirelessDebuggingOff,
        Cause::PortChanged,
        Cause::PairingLost,
        Cause::PairingOpen,
        Cause::MdnsNotWorking,
        Cause::FirewallBlocksMdns,
        Cause::ClientIsolation,
        Cause::AnnouncedWithoutInterface,
        Cause::NoRoute,
        Cause::TimedOut,
        Cause::Unknown,
    ];
}

/// Facts that make [`diagnose`] answer `cause` (an exhaustive match: a new
/// cause does not build until it has one - the dead-end test then checks it
/// has steps).
#[doc(hidden)]
pub fn sample_facts(cause: Cause) -> Facts {
    let a: SocketAddr = "192.168.1.50:37123".parse().unwrap();
    let old: SocketAddr = "192.168.1.50:41000".parse().unwrap();
    let mut f = Facts::blank();
    match cause {
        Cause::ServerDown => f.server_error = Some("connection refused".into()),
        Cause::Working => f.connected_tls = true,
        Cause::AndroidTooOld => f.sdk = Some(29),
        Cause::OwnNetwork => f.link = LinkKind::BluetoothNet,
        Cause::WirelessDebuggingOff => {
            f.target = Some(old);
            f.target_probe = Some(Probe::Refused);
        }
        Cause::PortChanged => {
            f.target = Some(old);
            f.target_probe = Some(Probe::Refused);
            f.connect_services = vec![a];
            f.announced_probe = Some(Probe::Tls);
            f.connect_error =
                Some("failed to connect to '192.168.1.50:41000': Connection refused".into());
        }
        Cause::PairingLost => {
            f.connect_services = vec![a];
            f.announced_probe = Some(Probe::Tls);
            f.connect_error = Some("failed to authenticate to 192.168.1.50:37123".into());
        }
        Cause::PairingOpen => f.pairing_open = true,
        Cause::MdnsNotWorking => {
            f.mdns = MdnsFact::Unavailable("ERROR: mdns discovery disabled".into())
        }
        Cause::FirewallBlocksMdns => {
            f.os = Os::Windows;
            f.target = Some(a);
            f.target_probe = Some(Probe::Tls);
        }
        Cause::ClientIsolation => {
            f.target = Some(a);
            f.target_probe = Some(Probe::Unreachable("no answer".into()));
            f.gateway = Gateway::Reachable;
        }
        Cause::NoRoute => {
            f.target = Some(a);
            f.target_probe = Some(Probe::Unreachable("no route".into()));
            f.gateway = Gateway::Unreachable;
        }
        Cause::AnnouncedWithoutInterface => {
            f.scopeless = vec!["[fe80::1]:37123".parse().unwrap()];
        }
        Cause::TimedOut => f.connect_error = Some("timed out".into()),
        Cause::Ready => {
            f.connect_services = vec![a];
            f.announced_probe = Some(Probe::Tls);
        }
        Cause::Unknown => {
            f.connect_services = vec![a];
            f.announced_probe = Some(Probe::Plain);
        }
    }
    f
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsState {
    Working,
    /// Can work: what is needed is one click.
    Ready,
    /// Not on this phone or this link.
    Impossible,
    /// Should work, does not: see why.
    Failing,
}

impl TlsState {
    pub fn word(self) -> &'static str {
        match self {
            TlsState::Working => {
                "working (adb connected; encryption not confirmed, who answered not proven)"
            }
            TlsState::Ready => "can be connected now",
            TlsState::Impossible => "cannot run here",
            TlsState::Failing => "not working yet",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnosis {
    pub link: LinkKind,
    pub cause: Cause,
    pub tls: TlsState,
    /// One line: what is the matter.
    pub headline: String,
    /// Why, in words.
    pub why: String,
    /// What to do: always at least one.
    pub steps: Vec<Step>,
}

/// The firewall words, exact, for the system this runs on.
pub fn firewall_help(os: Os, adb_path: Option<&str>) -> String {
    let p = adb_path.unwrap_or("<the full path of adb>");
    match os {
        Os::Windows => format!(
            "Windows Defender Firewall drops what adb's mDNS waits for. Allow adb: Start → \"Allow an app through Windows Firewall\" → Change settings → Allow another app… → Browse to {p} → Add, and tick Private and Public. Or, in a Command Prompt run as administrator: netsh advfirewall firewall add rule name=\"adb mDNS\" dir=in action=allow protocol=UDP localport=5353 program=\"{p}\""
        ),
        Os::Mac => format!(
            "The macOS firewall drops what adb's mDNS waits for. System Settings → Network → Firewall → Options… → find adb (or this program) and set \"Allow incoming connections\", and turn off \"Block all incoming connections\". Or in Terminal: sudo /usr/libexec/ApplicationFirewall/socketfilterfw --add {p} && sudo /usr/libexec/ApplicationFirewall/socketfilterfw --unblockapp {p}"
        ),
        Os::Linux => "If a firewall is on (ufw, firewalld), allow UDP port 5353 (mDNS) in: for example sudo ufw allow 5353/udp, or sudo firewall-cmd --add-service=mdns.".into(),
    }
}

fn mdns_steps(f: &Facts) -> Vec<Step> {
    let mut v = vec![
        Step::act(
            MdnsBackend::Openscreen.label(),
            "The adb server's own mDNS needs nothing installed (ADB_MDNS_OPENSCREEN=1)",
            Action::Mdns(MdnsBackend::Openscreen),
        ),
        Step::act(
            MdnsBackend::System.label(),
            "Uses Bonjour (Windows, macOS) or Avahi (Linux) if it runs (ADB_MDNS_OPENSCREEN=0)",
            Action::Mdns(MdnsBackend::System),
        ),
        Step::act(
            "Type the phone's address and port",
            "Wireless debugging's screen shows IP address & Port: connecting by hand needs no mDNS",
            Action::EnterAddress,
        ),
    ];
    if f.os != Os::Linux {
        v.push(Step::say(firewall_help(f.os, f.adb_path.as_deref())));
    }
    v
}

fn auth_error(t: &str) -> bool {
    let l = t.to_lowercase();
    l.contains("authenticate")
        || l.contains("protocol fault")
        || l.contains("unauthorized")
        || l.contains("handshake")
        || l.contains("certificate")
}

fn timed_out(t: &str) -> bool {
    let l = t.to_lowercase();
    l.contains("timed out") || l.contains("timeout") || l.contains("did not answer")
}

/// From the facts to what to say and do. Pure; every path ends in a step.
pub fn diagnose(f: &Facts) -> Diagnosis {
    let d = |cause: Cause, tls: TlsState, headline: &str, why: String, steps: Vec<Step>| {
        debug_assert!(!steps.is_empty());
        Diagnosis {
            link: f.link,
            cause,
            tls,
            headline: headline.to_owned(),
            why,
            steps,
        }
    };
    // 1. the adb server itself
    if let Some(e) = &f.server_error {
        return d(
            Cause::ServerDown,
            TlsState::Failing,
            "The adb server does not answer",
            format!(
                "Nothing could be asked of it ({e}). It may have been stopped, crashed, or be stuck."
            ),
            vec![
                Step::act(
                    "Start the adb server again",
                    "Stops a stuck one and starts it (same port)",
                    Action::RestartServer,
                ),
                Step::say(
                    "If it does not come back: run `adb kill-server` and `adb start-server` in a terminal, and check that nothing else uses the port 5037.",
                ),
            ],
        );
    }
    // 2. working
    if f.connected_tls {
        return d(
            Cause::Working,
            TlsState::Working,
            "Wireless debugging is working",
            "This phone is connected through the adb server as a Wireless debugging phone. The adb server does not report whether its connection is TLS, so buddy cannot confirm that it is encrypted, and whether it is your phone is a separate question: \"verified\" in its row says so (a pinned companion key, or the identity check of a known phone). For private data use the companion's secure channel.".into(),
            vec![Step::say(
                "Nothing to fix. If something else is slow, the link's speed is shown in the phone's row.",
            )],
        );
    }
    // 3. the Android has none
    if let Some(s) = f.sdk.filter(|s| *s < crate::tlsplan::FIRST_TLS_SDK) {
        return d(
            Cause::AndroidTooOld,
            TlsState::Impossible,
            "This Android has no Wireless debugging",
            format!("Wireless debugging came with Android 11 (API 30); this phone is API {s}."),
            vec![
                Step::act(
                    "Use adb tcpip (not encrypted)",
                    "Needs this phone's opt-in and the cable once",
                    Action::OlderWay,
                ),
                Step::say("Or keep the cable: a cable needs no encryption."),
            ],
        );
    }
    let own = matches!(f.link, LinkKind::BluetoothNet | LinkKind::Hotspot);
    let tls_seen = f.target_probe == Some(Probe::Tls) || f.announced_probe == Some(Probe::Tls);
    // 4. the phone's own network
    if own && !tls_seen && f.connect_services.is_empty() {
        let mut steps = vec![
            Step::say(
                "To use Wireless debugging, connect the phone to a Wi-Fi network (the same as this computer, or any: it only needs to be a client of one) and switch Wireless debugging on in Developer options. Android turns it off when Wi-Fi is off, or the network is left or changed.",
            ),
            Step::act(
                "Check Wireless debugging here",
                "Looks for a Wireless debugging listener on this link (if the phone is on a Wi-Fi network too, it may listen here as well)",
                Action::Recheck,
            ),
        ];
        if f.tls_absent_here {
            steps.push(Step::act(
                "Use adb tcpip (not encrypted)",
                "The last resort: needs this phone's opt-in, and the cable once",
                Action::OlderWay,
            ));
        } else if let TlsCheck::NotChecked(why) = &f.tls_check {
            // (no listener seen is not "none exists": say what could not be
            // read and how to read it - net-3 N3)
            steps.push(Step::say(format!(
                "Could not check whether this phone listens here: {why} Type the port from the phone's Wireless debugging screen (Connect by address), or switch Wireless debugging on and check again."
            )));
            steps.push(Step::act(
                "Type the phone's address and port",
                "From Wireless debugging's screen",
                Action::EnterAddress,
            ));
        }
        return d(
            Cause::OwnNetwork,
            TlsState::Impossible,
            "Wireless debugging does not run on the phone's own network",
            format!(
                "On {} the phone is the network, not a client of a Wi-Fi network - and Android runs Wireless debugging only while the phone is a Wi-Fi client (AdbDebuggingManager stops it otherwise).",
                f.link.through()
            ),
            steps,
        );
    }
    // 5. a connect that failed on authentication: the pairing is gone
    if let Some(e) = f.connect_error.as_deref().filter(|e| auth_error(e)) {
        return d(
            Cause::PairingLost,
            TlsState::Failing,
            "The pairing is lost or expired",
            format!(
                "The phone answers but does not accept this computer's key ({e}). It was unpaired on the phone (\"Forget\" under Paired devices), Wireless debugging was reset, or its authorization expired."
            ),
            vec![
                Step::act(
                    "Pair again",
                    "Opens the pairing tabs (QR code or pairing code)",
                    Action::Pair,
                ),
                Step::say(
                    "On the phone: Developer options → Wireless debugging → Pair device with pairing code (or Pair device with QR code), then pair here.",
                ),
            ],
        );
    }
    // 6. announced: connect there
    if let Some(&a) = f.connect_services.first() {
        let moved = f.target.is_some_and(|t| t != a)
            && matches!(
                f.target_probe,
                Some(Probe::Refused | Probe::Unreachable(_)) | None
            )
            && f.connect_error.is_some();
        let ok = f.announced_probe.as_ref().is_none_or(|p| *p == Probe::Tls);
        if ok && moved {
            return d(
                Cause::PortChanged,
                TlsState::Ready,
                "The port changed",
                format!(
                    "Wireless debugging picks a new port each time it is switched on, or the phone restarts: it was at {}, it is at {a} now (found by mDNS).",
                    f.target.map(|t| t.to_string()).unwrap_or_default()
                ),
                vec![Step::act(
                    format!("Connect to {a}"),
                    "The new port, found by the server's mDNS",
                    Action::Connect(a),
                )],
            );
        }
        if ok {
            return d(
                Cause::Ready,
                TlsState::Ready,
                "Wireless debugging is on and the phone answers",
                format!("The phone announces Wireless debugging at {a}."),
                vec![Step::act(
                    format!("Connect to {a}"),
                    "The adb server makes the connection; it does not report whether it is encrypted, and who answered is checked by the connect, not by TLS",
                    Action::Connect(a),
                )],
            );
        }
        // announced, but nothing good answers there
        return unreachable_diag(f, a, &d);
    }
    // 6b. announced only at a link-local IPv6 address without its interface
    if f.connect_services.is_empty()
        && let Some(&a) = f.scopeless.first()
    {
        let ip = a.ip();
        let port = a.port();
        return d(
            Cause::AnnouncedWithoutInterface,
            TlsState::Failing,
            "The address needs the network interface it is on",
            format!(
                "[{ip}]:{port} is a link-local IPv6 address. Such an address only works with the interface it is on (the part after the % sign), and nothing says which. It was not tried, so this is not a sign that the phone or the network is broken."
            ),
            vec![
                Step::say(if f.zones.is_empty() {
                    format!(
                        "Type the address with this computer's interface name, for example [{ip}%wlan0]:{port} (on Linux the name is in `ip link`; on macOS `ifconfig`; on Windows the number from `netsh interface ipv6 show interface`), or"
                    )
                } else {
                    let list: Vec<String> = f
                        .zones
                        .iter()
                        .map(|z| format!("[{ip}%{z}]:{port}"))
                        .collect();
                    format!(
                        "Type the address with the interface the phone is on - this computer's interfaces are: {}. Choose the Wi-Fi, USB-tethering or Bluetooth one the phone is connected through, for example {}; or",
                        f.zones.join(", "),
                        list[0]
                    )
                }),
                Step::say(
                    "use the phone's IPv4 address from Settings > Developer options > Wireless debugging (the address and port shown there): it needs no interface name.",
                ),
            ],
        );
    }
    // 7. nothing announced
    if let MdnsFact::Unavailable(e) = &f.mdns {
        // (the phone may answer directly: a typed address works without mDNS)
        if let Some(t) = f.target.filter(|_| f.target_probe == Some(Probe::Tls)) {
            return d(
                Cause::MdnsNotWorking,
                TlsState::Ready,
                "mDNS is not working, but the phone answers directly",
                format!(
                    "The adb server's mDNS reports: {e}. The phone at {t} speaks TLS adb, so connecting by address works."
                ),
                std::iter::once(Step::act(
                    format!("Connect to {t}"),
                    "By address: no mDNS needed",
                    Action::Connect(t),
                ))
                .chain(mdns_steps(f))
                .collect(),
            );
        }
        return d(
            Cause::MdnsNotWorking,
            TlsState::Failing,
            "mDNS is not working",
            format!(
                "The adb server cannot find phones by name ({e}). Wireless debugging announces itself by mDNS; with none, only an address typed by hand finds it."
            ),
            mdns_steps(f),
        );
    }
    if f.pairing_open {
        return d(
            Cause::PairingOpen,
            TlsState::Failing,
            "The phone waits to be paired",
            "A pairing dialog is open on the phone (\"Pair device with pairing code\"), and no paired phone is announced.".into(),
            vec![
                Step::act("Pair now", "Opens the pairing tabs", Action::Pair),
                Step::say("Enter the six-digit code the phone shows, with the address and port beside it."),
            ],
        );
    }
    // mDNS works and sees no connect service for this phone
    match (&f.target, &f.target_probe) {
        (Some(t), Some(Probe::Tls)) => {
            // (the phone answers directly: mDNS cannot see it - the network
            // keeps multicast out, or this computer's firewall does)
            let mut steps = vec![Step::act(
                format!("Connect to {t}"),
                "By address: no mDNS needed",
                Action::Connect(*t),
            )];
            if f.os != Os::Linux {
                steps.push(Step::say(firewall_help(f.os, f.adb_path.as_deref())));
            } else {
                steps.push(Step::say("Some routers keep multicast (mDNS) from crossing between Wi-Fi and cable, or between access points: then the address is the way. For a firewall on this computer: allow UDP 5353."));
            }
            d(
                Cause::FirewallBlocksMdns,
                TlsState::Ready,
                "The phone answers, but mDNS does not see it",
                format!(
                    "The phone at {t} speaks TLS adb, yet the server's mDNS lists nothing for it. On {} the usual cause is this computer's firewall dropping the answers.",
                    match f.os {
                        Os::Windows => "Windows",
                        Os::Mac => "macOS",
                        Os::Linux => "this system",
                    }
                ),
                steps,
            )
        }
        (Some(t), Some(Probe::Refused)) => d(
            Cause::WirelessDebuggingOff,
            TlsState::Failing,
            "Wireless debugging is off - or its port changed",
            format!(
                "Nothing listens at {t} any more, and mDNS shows no phone. Wireless debugging is switched off, the phone left this network or its Wi-Fi was turned off (Android stops it then), or it restarted and picked a new port."
            ),
            wd_off_steps(),
        ),
        (Some(t), Some(Probe::Unreachable(e))) if f.gateway == Gateway::Unreachable => d(
            Cause::NoRoute,
            TlsState::Failing,
            "This computer cannot reach that network",
            format!(
                "{t} is not reachable ({e}), and neither is the router: this computer is not on the phone's network."
            ),
            vec![
                Step::say(
                    "Join the Wi-Fi network the phone is on (or connect the phone to this computer's), then check again.",
                ),
                Step::act("Check again", "Reads everything again", Action::Recheck),
            ],
        ),
        (Some(t), Some(Probe::Unreachable(_) | Probe::Silent)) => isolation(f, *t, &d),
        (Some(t), Some(Probe::Plain)) => d(
            Cause::WirelessDebuggingOff,
            TlsState::Failing,
            "The address answers with plain adb, not Wireless debugging",
            format!(
                "{t} is an adb tcpip port (not encrypted), not Wireless debugging's. Wireless debugging is off, or this is the wrong port."
            ),
            wd_off_steps(),
        ),
        _ => {
            if f.connect_error.as_deref().is_some_and(timed_out) {
                return d(
                    Cause::TimedOut,
                    TlsState::Failing,
                    "The connect timed out",
                    format!(
                        "{} A slow or busy link, a phone that went to sleep, or a stuck adb server.",
                        f.connect_error.clone().unwrap_or_default()
                    ),
                    vec![
                        Step::act(
                            "Try again now",
                            "The next tries wait longer each time",
                            Action::Recheck,
                        ),
                        Step::act(
                            "Start the adb server again",
                            "If it keeps timing out",
                            Action::RestartServer,
                        ),
                        Step::say(
                            "Wake the phone, keep its screen on while Wireless debugging's screen is open, and stay close to the router.",
                        ),
                    ],
                );
            }
            d(
                Cause::WirelessDebuggingOff,
                TlsState::Failing,
                "No phone with Wireless debugging is announced",
                "mDNS works and lists no phone: Wireless debugging is off, the phone is on another network, or it is not paired with this computer.".into(),
                wd_off_steps(),
            )
        }
    }
}

fn wd_off_steps() -> Vec<Step> {
    vec![
        Step::say(
            "On the phone: Settings → System → Developer options → Wireless debugging → switch it on (the phone must be connected to the Wi-Fi network this computer is on; Android turns it off when Wi-Fi goes off or the network changes).",
        ),
        Step::act(
            "Watch for it",
            "Looks again every few seconds and offers the connect as soon as the phone announces itself",
            Action::Watch,
        ),
        Step::act(
            "Type the phone's address and port",
            "If you can read them on Wireless debugging's screen",
            Action::EnterAddress,
        ),
    ]
}

type Make<'a> = &'a dyn Fn(Cause, TlsState, &str, String, Vec<Step>) -> Diagnosis;

fn unreachable_diag(f: &Facts, a: SocketAddr, d: Make<'_>) -> Diagnosis {
    match &f.announced_probe {
        Some(Probe::Plain) => d(
            Cause::Unknown,
            TlsState::Failing,
            "The announced port answers with plain adb",
            format!(
                "{a} is announced as Wireless debugging but speaks adb without TLS: something else is answering there. It is not connected."
            ),
            vec![
                Step::say(
                    "Do not use it. Switch Wireless debugging off and on on the phone, and check again; if it stays, someone on this network announces a service that is not your phone.",
                ),
                Step::act("Check again", "Reads everything again", Action::Recheck),
            ],
        ),
        Some(Probe::Refused) => d(
            Cause::PortChanged,
            TlsState::Failing,
            "The port changed",
            format!(
                "mDNS still lists {a}, but nothing listens there now: the list is stale (the phone switched Wireless debugging off and on, or restarted)."
            ),
            vec![
                Step::act(
                    "Check again",
                    "mDNS drops a stale name after a moment",
                    Action::Recheck,
                ),
                Step::act(
                    "Watch for it",
                    "Looks again every few seconds",
                    Action::Watch,
                ),
            ],
        ),
        _ => isolation(f, a, d),
    }
}

/// The address does not answer: the router, the network, or the phone.
fn isolation(f: &Facts, t: SocketAddr, d: Make<'_>) -> Diagnosis {
    match f.gateway {
        Gateway::Reachable => d(
            Cause::ClientIsolation,
            TlsState::Failing,
            "The router answers, the phone does not: client isolation",
            format!(
                "This computer reaches the router, but not the phone at {t}. Routers with \"AP isolation\", \"client isolation\" or a \"guest network\" keep Wi-Fi devices apart from each other - the usual reason when everything else is right."
            ),
            {
                let mut v = vec![
                    Step::say(
                        "Fix on the router: turn off AP/client isolation (or put the computer and the phone on the same, non-guest network).",
                    ),
                    Step::act(
                        "Use the phone's hotspot instead",
                        "Joins the phone's own network: no router between them",
                        Action::OwnNetwork,
                    ),
                    Step::act("Check again", "After the change", Action::Recheck),
                ];
                if f.os != Os::Linux {
                    v.push(Step::say(firewall_help(f.os, f.adb_path.as_deref())));
                }
                v
            },
        ),
        Gateway::Unreachable => d(
            Cause::NoRoute,
            TlsState::Failing,
            "This computer is not on the phone's network",
            format!(
                "Neither {t} nor the router answers: this computer is not on that network (or its Wi-Fi is off)."
            ),
            vec![
                Step::say("Join the Wi-Fi network the phone is on, then check again."),
                Step::act("Check again", "Reads everything again", Action::Recheck),
            ],
        ),
        Gateway::Unknown => d(
            Cause::TimedOut,
            TlsState::Failing,
            "The phone does not answer",
            format!(
                "{t} did not answer in time. The phone is asleep or away, the link is down, or something between drops it."
            ),
            vec![
                Step::act(
                    "Try again now",
                    "The next tries wait longer each time",
                    Action::Recheck,
                ),
                Step::say(
                    "Wake the phone and keep Wireless debugging's screen open; then check that this computer and the phone are on the same network.",
                ),
                Step::act(
                    "Use the phone's hotspot instead",
                    "No router between them",
                    Action::OwnNetwork,
                ),
            ],
        ),
    }
}

// --- collecting ---------------------------------------------------------------------------------

/// What to ask about.
#[derive(Clone, Debug, Default)]
pub struct Input {
    /// The remembered phone's GUID (its connect service's name).
    pub guid: Option<String>,
    /// Where it was last reached, or the address typed.
    pub addr: Option<String>,
    pub sdk: Option<u32>,
    pub link_hint: Option<LinkKind>,
    pub connect_error: Option<String>,
    pub connected_tls: bool,
    pub tls_absent_here: bool,
    pub adb_path: Option<String>,
    /// The phone's own serial (what its Wireless debugging service's name
    /// carries), where known: with the GUID it says which services are
    /// this phone's.
    pub serial: Option<String>,
}

/// The connect services of the server's list that are THIS phone's: its
/// remembered service name, or its own serial in the name - and on an
/// address a phone can have on a private or link-local network. An
/// unauthenticated announcement of anything else is never probed, also when
/// the phone is not identified (review net-4 N10).
pub fn announced_for(
    list: &[buddy_adb::wifi::MdnsService],
    guid: Option<&str>,
    serial: Option<&str>,
) -> Vec<std::net::SocketAddr> {
    list.iter()
        .filter(|s| {
            s.kind == ServiceKind::Connect
                && crate::wifi::plausible_peer(s.addr.ip())
                && !scopeless(&s.addr)
                && (guid.is_some_and(|g| s.name == g)
                    || serial
                        .is_some_and(|hw| buddy_adb::wifi::serial_in_guid(&s.name) == Some(hw)))
        })
        .map(|s| s.addr)
        .collect()
}

/// A link-local IPv6 address with no interface (zone): it cannot be
/// connected at all (the system says "invalid argument"), so it is neither
/// probed nor offered as an address - and is not a sign of a broken route
/// (review net-6 R6-5).
pub fn scopeless(a: &SocketAddr) -> bool {
    match a {
        SocketAddr::V6(v) => (v.ip().segments()[0] & 0xffc0) == 0xfe80 && v.scope_id() == 0,
        SocketAddr::V4(_) => false,
    }
}

/// The interface names a scope-less link-local address may be typed with.
pub fn zone_choices(s: &crate::hostnet::Snapshot) -> Vec<String> {
    let mut v: Vec<String> = s
        .ifaces
        .iter()
        .map(|i| i.name.clone())
        .filter(|n| n != "lo")
        .filter(|n| {
            !n.is_empty()
                && n.len() <= 15
                && n.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
        .collect();
    let mut seen = std::collections::HashSet::new();
    v.retain(|n| seen.insert(n.clone()));
    v.truncate(8);
    v
}

/// The phone's own announced connect services that [`scopeless`] holds back.
pub fn scopeless_for(
    list: &[buddy_adb::wifi::MdnsService],
    guid: Option<&str>,
    serial: Option<&str>,
) -> Vec<std::net::SocketAddr> {
    list.iter()
        .filter(|s| {
            s.kind == ServiceKind::Connect
                && scopeless(&s.addr)
                && (guid.is_some_and(|g| s.name == g)
                    || serial
                        .is_some_and(|hw| buddy_adb::wifi::serial_in_guid(&s.name) == Some(hw)))
        })
        .map(|s| s.addr)
        .collect()
}

/// Asks the system. Workers only; cancellable; every step bounded.
// gui-worker: called from the doctor job only
pub fn collect(adb: &Adb, input: &Input, cancel: &Cancel) -> Facts {
    let mut f = Facts::blank();
    f.os = Os::here();
    f.sdk = input.sdk;
    f.connect_error = input.connect_error.clone();
    f.connected_tls = input.connected_tls;
    f.tls_absent_here = input.tls_absent_here;
    f.adb_path = input.adb_path.clone();
    // (the server's service list was read, and the phone is identified by
    // GUID or serial: its absence from it is a finding about this phone)
    let mut listed_ok = false;
    let ctl = Ctl::timeout(Duration::from_secs(4)).with_cancel(cancel);
    if let Err(e) = adb.version(&ctl) {
        f.server_error = Some(e.to_string());
        return f;
    }
    f.mdns = match adb.mdns_check(&ctl) {
        Ok(MdnsStatus::Available(_)) => MdnsFact::Working,
        Ok(MdnsStatus::Unavailable(m)) => MdnsFact::Unavailable(m),
        Err(e) => MdnsFact::Unavailable(e.to_string()),
    };
    if f.mdns == MdnsFact::Working
        && let Ok(list) = adb.mdns_services(&ctl)
    {
        f.pairing_open = list.iter().any(|s| s.kind == ServiceKind::Pairing);
        let identified = input.guid.is_some() || input.serial.is_some();
        f.connect_services = announced_for(&list, input.guid.as_deref(), input.serial.as_deref());
        f.scopeless = scopeless_for(&list, input.guid.as_deref(), input.serial.as_deref());
        listed_ok = identified;
    }
    f.target = input.addr.as_deref().and_then(buddy_adb::wifi::parse_addr);
    let within = Duration::from_secs(3);
    // (a typed link-local IPv6 address without its interface cannot be
    // connected: not probed - "invalid argument" is no sign of the network -
    // and held like an announced one, review net-7 R7-3)
    if let Some(t) = f.target.filter(scopeless) {
        if !f.scopeless.contains(&t) {
            f.scopeless.push(t);
        }
        f.target = None;
        f.zones = crate::hostnet::collect()
            .map(|s| zone_choices(&s))
            .unwrap_or_default();
    }
    f.target_probe = f.target.map(|t| crate::tlsprobe::probe(t, within, cancel));
    f.announced_probe = f
        .connect_services
        .first()
        .map(|a| crate::tlsprobe::probe(*a, within, cancel));
    let probed_ip = f
        .connect_services
        .first()
        .copied()
        .or(f.target)
        .map(|a| a.ip());
    f.tls_check = if !f.connect_services.is_empty()
        || f.target_probe == Some(Probe::Tls)
        || f.announced_probe == Some(Probe::Tls)
    {
        TlsCheck::Found
    } else if listed_ok {
        TlsCheck::Absent(
            "the adb server's mDNS works and lists no Wireless debugging service for this phone"
                .into(),
        )
    } else if let Some(p @ (Probe::Refused | Probe::Plain | Probe::NotAdb)) =
        f.target_probe.as_ref()
    {
        TlsCheck::Absent(format!(
            "the address {} answered {} on this link",
            f.target.map(|t| t.to_string()).unwrap_or_default(),
            match p {
                Probe::Refused => "\"nothing listens\"",
                Probe::Plain => "with plain adb (no TLS)",
                _ => "with something that is not adb",
            }
        ))
    } else {
        TlsCheck::NotChecked(
            if f.mdns == MdnsFact::Working {
                "the phone is not identified (no remembered GUID or serial) and no address was probed."
            } else {
                "the adb server's mDNS is not working and no address was probed."
            }
            .into(),
        )
    };
    // the link and the router, from this computer's own tables
    if let Ok(snap) = crate::hostnet::collect() {
        if let Some(IpAddr::V4(ip)) = probed_ip {
            f.link = input.link_hint.unwrap_or_else(|| {
                crate::netlink::detect::analyze(&snap)
                    .kind_of(ip)
                    .unwrap_or(LinkKind::Wifi)
            });
            // (the route's gateway; on a network this computer is directly
            // on, the default route's of the same interface: the router)
            let route = snap.route_for(ip);
            let gw = route.and_then(|r| r.gateway).or_else(|| {
                let iface = route?.iface.clone();
                snap.routes
                    .iter()
                    .find(|r| r.prefix == 0 && r.iface == iface)
                    .and_then(|r| r.gateway)
            });
            f.gateway = match gw {
                Some(g) => router_answers(g, cancel),
                // (no router is known: the phone's own answer is all there is)
                None => Gateway::Unknown,
            };
        }
    } else if let Some(h) = input.link_hint {
        f.link = h;
    }
    f
}

/// Whether anything answers at the router's address: a refused port is an
/// answer, so is any reply; only silence and "no route" are not.
fn router_answers(g: Ipv4Addr, cancel: &Cancel) -> Gateway {
    // (all ports at once: a router that drops everything costs one probe's
    // wait, not three - on Windows that wait is 3 s, see tlsprobe)
    let (tx, rx) = std::sync::mpsc::channel();
    for port in [80u16, 443, 53] {
        let (tx, cancel) = (tx.clone(), cancel.clone());
        std::thread::spawn(move || {
            let p = crate::tlsprobe::probe(
                SocketAddr::new(g.into(), port),
                Duration::from_millis(900),
                &cancel,
            );
            let _ = tx.send(!matches!(p, Probe::Unreachable(_)));
        });
    }
    drop(tx);
    if rx.iter().any(|answered| answered) {
        Gateway::Reachable
    } else {
        Gateway::Unreachable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn has_button(d: &Diagnosis, a: &Action) -> bool {
        d.steps
            .iter()
            .any(|s| matches!(s, Step::Do { action, .. } if action == a))
    }

    /// R4-7 / N10: only an announcement that is the selected phone's, on an
    /// address a phone can have, is ever probed.
    #[test]
    fn only_this_phones_announcements_on_private_addresses_are_probed() {
        use buddy_adb::wifi::{MdnsService, ServiceKind};
        let svc = |name: &str, a: &str| MdnsService {
            name: name.into(),
            kind: ServiceKind::Connect,
            addr: addr(a),
        };
        let list = vec![
            svc("adb-R58M123-AbCdEf", "192.168.1.50:37123"),
            // the same name on a public address: never probed
            svc("adb-R58M123-AbCdEf", "8.8.8.8:37123"),
            // another phone's, however private
            svc("adb-OTHER99-QwErTy", "192.168.1.60:40000"),
            // a stranger's announcement with this phone's serial but a public address
            svc("adb-R58M123-Zzzzzz", "203.0.113.9:5555"),
            // the serial in another name, private: this phone (its own serial)
            svc("adb-R58M123-Zzzzzz", "10.0.0.7:5555"),
        ];
        let by_guid = announced_for(&list, Some("adb-R58M123-AbCdEf"), None);
        assert_eq!(by_guid, vec![addr("192.168.1.50:37123")]);
        let by_serial = announced_for(&list, None, Some("R58M123"));
        assert_eq!(
            by_serial,
            vec![addr("192.168.1.50:37123"), addr("10.0.0.7:5555")]
        );
        // a phone that is not identified: nothing is probed
        assert!(announced_for(&list, None, None).is_empty());
    }

    fn has_words(d: &Diagnosis, w: &str) -> bool {
        d.steps
            .iter()
            .any(|s| matches!(s, Step::Say(t) if t.contains(w)))
    }

    /// The matrix, one failure mode per case: the cause, TLS's state, and
    /// the concrete next step (a button or exact words).
    #[test]
    fn every_failure_mode_names_its_cause_and_its_next_step() {
        let a = addr("192.168.1.50:37123");
        let old = addr("192.168.1.50:41000");
        let mut cases: Vec<(&str, Facts, Cause, TlsState)> = Vec::new();
        let mut f = Facts::blank();
        f.server_error = Some("connection refused".into());
        cases.push(("server died", f, Cause::ServerDown, TlsState::Failing));
        let mut f = Facts::blank();
        f.connected_tls = true;
        cases.push(("working", f, Cause::Working, TlsState::Working));
        let mut f = Facts::blank();
        f.sdk = Some(29);
        cases.push(("android 10", f, Cause::AndroidTooOld, TlsState::Impossible));
        let mut f = Facts::blank();
        f.link = LinkKind::BluetoothNet;
        cases.push(("bluetooth", f, Cause::OwnNetwork, TlsState::Impossible));
        let mut f = Facts::blank();
        f.target = Some(old);
        f.target_probe = Some(Probe::Refused);
        cases.push(("wd off", f, Cause::WirelessDebuggingOff, TlsState::Failing));
        let mut f = Facts::blank();
        f.target = Some(old);
        f.target_probe = Some(Probe::Refused);
        f.connect_services = vec![a];
        f.announced_probe = Some(Probe::Tls);
        f.connect_error =
            Some("failed to connect to '192.168.1.50:41000': Connection refused".into());
        cases.push(("port changed", f, Cause::PortChanged, TlsState::Ready));
        let mut f = Facts::blank();
        f.connect_services = vec![a];
        f.announced_probe = Some(Probe::Tls);
        f.connect_error = Some("failed to authenticate to 192.168.1.50:37123".into());
        cases.push(("pairing lost", f, Cause::PairingLost, TlsState::Failing));
        let mut f = Facts::blank();
        f.mdns = MdnsFact::Unavailable("ERROR: mdns discovery disabled".into());
        cases.push(("mdns off", f, Cause::MdnsNotWorking, TlsState::Failing));
        let mut f = Facts::blank();
        f.os = Os::Windows;
        f.target = Some(a);
        f.target_probe = Some(Probe::Tls);
        cases.push((
            "windows firewall",
            f,
            Cause::FirewallBlocksMdns,
            TlsState::Ready,
        ));
        let mut f = Facts::blank();
        f.target = Some(a);
        f.target_probe = Some(Probe::Unreachable("no answer".into()));
        f.gateway = Gateway::Reachable;
        cases.push((
            "client isolation",
            f,
            Cause::ClientIsolation,
            TlsState::Failing,
        ));
        let mut f = Facts::blank();
        f.target = Some(a);
        f.target_probe = Some(Probe::Unreachable("no route".into()));
        f.gateway = Gateway::Unreachable;
        cases.push(("not on the network", f, Cause::NoRoute, TlsState::Failing));
        let mut f = Facts::blank();
        f.connect_error = Some("timed out".into());
        cases.push(("timed out", f, Cause::TimedOut, TlsState::Failing));
        let mut f = Facts::blank();
        f.pairing_open = true;
        cases.push((
            "pairing dialog open",
            f,
            Cause::PairingOpen,
            TlsState::Failing,
        ));
        let mut f = Facts::blank();
        f.connect_services = vec![a];
        f.announced_probe = Some(Probe::Tls);
        cases.push(("ready", f, Cause::Ready, TlsState::Ready));
        for (what, f, cause, tls) in cases {
            let d = diagnose(&f);
            assert_eq!((d.cause, d.tls), (cause, tls), "{what}: {d:?}");
            assert!(!d.steps.is_empty(), "{what}: no next step");
            assert!(!d.headline.is_empty() && !d.why.is_empty(), "{what}");
        }
    }

    #[test]
    fn the_steps_are_the_exact_ones() {
        let a = addr("192.168.1.50:37123");
        // the new port is a button that connects there
        let mut f = Facts::blank();
        f.target = Some(addr("192.168.1.50:41000"));
        f.target_probe = Some(Probe::Refused);
        f.connect_services = vec![a];
        f.announced_probe = Some(Probe::Tls);
        f.connect_error = Some("refused".into());
        assert!(has_button(&diagnose(&f), &Action::Connect(a)));
        // a lost pairing: a button to pair again and the phone's menu path
        let mut f = Facts::blank();
        f.connect_error = Some("failed to authenticate to x".into());
        let d = diagnose(&f);
        assert!(has_button(&d, &Action::Pair));
        assert!(has_words(&d, "Pair device with pairing code"));
        // Wireless debugging off: the exact path, a watch button
        let mut f = Facts::blank();
        f.target = Some(a);
        f.target_probe = Some(Probe::Refused);
        let d = diagnose(&f);
        assert!(has_words(&d, "Developer options → Wireless debugging"));
        assert!(has_button(&d, &Action::Watch));
        // mDNS off: both backends and the manual address
        let mut f = Facts::blank();
        f.mdns = MdnsFact::Unavailable("off".into());
        let d = diagnose(&f);
        assert!(has_button(&d, &Action::Mdns(MdnsBackend::Openscreen)));
        assert!(has_button(&d, &Action::Mdns(MdnsBackend::System)));
        assert!(has_button(&d, &Action::EnterAddress));
        // a firewall: the exact words, the path of adb in them
        let mut f = Facts::blank();
        f.os = Os::Windows;
        f.adb_path = Some("C:\\platform-tools\\adb.exe".into());
        f.target = Some(a);
        f.target_probe = Some(Probe::Tls);
        let d = diagnose(&f);
        assert!(has_words(&d, "netsh advfirewall firewall add rule"));
        assert!(has_words(&d, "C:\\platform-tools\\adb.exe"));
        f.os = Os::Mac;
        assert!(has_words(&diagnose(&f), "socketfilterfw --add"));
        // client isolation: the router's setting and the phone's hotspot
        let mut f = Facts::blank();
        f.target = Some(a);
        f.target_probe = Some(Probe::Silent);
        f.gateway = Gateway::Reachable;
        let d = diagnose(&f);
        assert!(has_button(&d, &Action::OwnNetwork));
        assert!(has_words(&d, "AP/client isolation"));
        // the server: restart it
        let mut f = Facts::blank();
        f.server_error = Some("x".into());
        assert!(has_button(&diagnose(&f), &Action::RestartServer));
        // the older way appears only after the own-network check found no TLS
        let mut f = Facts::blank();
        f.link = LinkKind::Hotspot;
        assert!(!has_button(&diagnose(&f), &Action::OlderWay));
        f.tls_absent_here = true;
        assert!(has_button(&diagnose(&f), &Action::OlderWay));
        // ... and on shared Wi-Fi with Android 11+ never
        let mut f = Facts::blank();
        f.tls_absent_here = true;
        f.target = Some(a);
        f.target_probe = Some(Probe::Refused);
        assert!(!has_button(&diagnose(&f), &Action::OlderWay));
    }

    /// No dead end, anywhere: whatever the combination of facts, there is a
    /// diagnosis with words and a next step that is a button or words.
    #[test]
    fn no_combination_of_facts_is_a_dead_end() {
        let probes = [
            None,
            Some(Probe::Tls),
            Some(Probe::Plain),
            Some(Probe::NotAdb),
            Some(Probe::Silent),
            Some(Probe::Refused),
            Some(Probe::Unreachable("x".into())),
        ];
        let errors = [
            None,
            Some("failed to authenticate to x"),
            Some("timed out"),
            Some("Connection refused"),
            Some("weird"),
        ];
        let a = addr("10.0.0.5:37000");
        let mut n = 0;
        for server in [None, Some("down".to_owned())] {
            for mdns in [MdnsFact::Working, MdnsFact::Unavailable("off".into())] {
                for link in [LinkKind::Wifi, LinkKind::BluetoothNet, LinkKind::Hotspot] {
                    for sdk in [None, Some(28), Some(34)] {
                        for os in [Os::Linux, Os::Windows, Os::Mac] {
                            for services in [vec![], vec![a]] {
                                for tp in &probes {
                                    for ap in [
                                        None,
                                        Some(Probe::Tls),
                                        Some(Probe::Refused),
                                        Some(Probe::Plain),
                                        Some(Probe::Silent),
                                    ] {
                                        for e in errors {
                                            for gw in [
                                                Gateway::Unknown,
                                                Gateway::Reachable,
                                                Gateway::Unreachable,
                                            ] {
                                                let f = Facts {
                                                    os,
                                                    link,
                                                    sdk,
                                                    server_error: server.clone(),
                                                    mdns: mdns.clone(),
                                                    connect_services: services.clone(),
                                                    scopeless: Vec::new(),
                                                    zones: Vec::new(),
                                                    pairing_open: n % 7 == 0,
                                                    target: (n % 3 != 0).then_some(a),
                                                    target_probe: tp.clone(),
                                                    announced_probe: ap.clone(),
                                                    connect_error: e.map(str::to_owned),
                                                    gateway: gw,
                                                    connected_tls: n % 11 == 0,
                                                    tls_absent_here: n % 5 == 0,
                                                    tls_check: match n % 3 {
                                                        0 => TlsCheck::Found,
                                                        1 => TlsCheck::Absent("x".into()),
                                                        _ => TlsCheck::NotChecked("y".into()),
                                                    },
                                                    adb_path: None,
                                                };
                                                n += 1;
                                                let d = diagnose(&f);
                                                assert!(!d.steps.is_empty(), "{f:?}");
                                                assert!(
                                                    d.steps.iter().all(|s| match s {
                                                        Step::Say(t) => t.len() > 20,
                                                        Step::Do { label, hint, .. } =>
                                                            !label.is_empty() && !hint.is_empty(),
                                                    }),
                                                    "{f:?}"
                                                );
                                                assert!(
                                                    d.headline.len() > 10 && d.why.len() > 20,
                                                    "{f:?}"
                                                );
                                                // plaintext is never the only way out on a link where TLS can run
                                                if link == LinkKind::Wifi && sdk != Some(28) {
                                                    assert!(
                                                        !has_button(&d, &Action::OlderWay),
                                                        "{f:?}"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(n > 10_000, "{n}");
    }

    #[test]
    fn the_mdns_backends_are_the_servers_own_variable() {
        assert_eq!(MdnsBackend::Openscreen.env(), ("ADB_MDNS_OPENSCREEN", "1"));
        assert_eq!(MdnsBackend::System.env(), ("ADB_MDNS_OPENSCREEN", "0"));
    }
}
