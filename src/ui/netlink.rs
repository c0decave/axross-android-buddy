//! "No shared Wi-Fi?" in the "Connect over Wi-Fi…" window: ADB through the
//! phone's own network - its Bluetooth tethering or its Wi-Fi hotspot -
//! with what the rest of the window shows of it: the link in the phone's
//! header ("Bluetooth network", "Phone hotspot", "Wi-Fi", "USB"), its
//! measured round trip and throughput, and the "slow link" the live view
//! and big transfers answer to. The window only draws and starts work
//! (crate::netlink's jobs); the steps are text for the user to do - buddy
//! changes nothing about either network.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use buddy_adb::wifi::ServiceKind;
use egui::{RichText, Ui};

use super::App;
use super::wifi as wifi_ui;
use crate::jobs::DeviceKey;
use crate::netlink::{
    self, Confidence, ConnectPlan, Detection, LinkKind, LinkNote, NetEvent, Quality,
};
use crate::wifi::Reached;

/// A phone's link is judged again (a detection read) when a network phone
/// is first seen and the last reading is older than this.
const DETECT_STALE: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct NetPanel {
    pub detection: Option<Detection>,
    /// The reading in flight: (its number, since).
    pub detecting: Option<(u64, Instant)>,
    pub detect_error: Option<String>,
    detected_at: Option<Instant>,
    seq: u64,
    /// The chosen candidate (an index into the detection's).
    pub chosen: Option<usize>,
    /// The phone's address on that network (filled from the candidate,
    /// editable) and the port (blank: the server's mDNS, else 5555).
    pub addr: String,
    pub port: String,
    /// Which known phone it is expected to be (an index into the settings'
    /// list); None: a phone not remembered yet.
    pub who: Option<usize>,
    /// What the user connected through this section, by transport serial.
    kinds: HashMap<String, LinkKind>,
    /// A phone's measured link (None: the measurement did not work).
    pub quality: HashMap<DeviceKey, Option<Quality>>,
    measuring: HashSet<DeviceKey>,
    /// What was measured of each phone, with the verdict and when to look
    /// again (review net-1 N7).
    stats: HashMap<DeviceKey, netlink::Stats>,
    /// The kind of link each phone was measured on: a change measures anew.
    measured_on: HashMap<DeviceKey, LinkKind>,
    /// Phones the user said are fast ("Treat as fast"): never slow by a
    /// measurement - except a Bluetooth network, which is slow by nature.
    fast_anyway: HashSet<String>,
    /// Network transports a reading was asked for.
    seen: HashSet<String>,
    auto_done: bool,
    /// The transports last told to the switches as Bluetooth ones.
    bt_serials: Vec<String>,
    /// The transports whose calls are stretched now (a slow link).
    factored: HashSet<String>,
}

impl NetPanel {
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// The tests: what the section would show for this reading.
    pub fn set_detection(&mut self, d: Detection) {
        self.detected_at = Some(Instant::now());
        self.detection = Some(d);
    }
}

/// The relay's transport is on the link its network connection is on, and
/// that one's measurement holds until it is measured itself.
pub(super) fn relay_link(app: &mut App, relay: &str, carrier: &str, kbit_s: Option<u32>) {
    let kind = kind_of(app, carrier);
    app.netlink.kinds.insert(relay.to_owned(), kind);
    let key = app
        .devices
        .iter()
        .find(|e| e.serial == relay)
        .map(DeviceKey::of);
    if let Some(key) = key
        && let Some(k) = kbit_s
    {
        app.netlink
            .quality
            .entry(key)
            .or_insert_with(|| Some(Quality::sample(0, Some(k))));
    }
}

/// The kind of link a transport is on: USB for a cable, else - for a
/// network transport - what the user connected it through, else what the
/// last reading says its address is on, else Wi-Fi.
pub fn kind_of(app: &App, serial: &str) -> LinkKind {
    if !crate::wifi::is_wireless(serial) {
        return LinkKind::Usb;
    }
    if let Some(k) = app.netlink.kinds.get(serial) {
        return *k;
    }
    let ip = buddy_adb::wifi::tcp_addr(serial)
        .or_else(|| {
            app.wifi
                .origin
                .get(serial)
                .and_then(|o| o.reached.addr.as_deref())
                .and_then(buddy_adb::wifi::parse_addr)
        })
        .map(|a| a.ip());
    if let (Some(std::net::IpAddr::V4(ip)), Some(d)) = (ip, &app.netlink.detection)
        && let Some(k) = d.kind_of(ip)
    {
        return k;
    }
    LinkKind::Wifi
}

/// What a phone's panes should know of its link (None for a cable and an
/// emulator: nothing to say).
pub fn note(app: &App, key: &DeviceKey) -> Option<LinkNote> {
    if !crate::wifi::is_wireless(&key.serial) {
        return None;
    }
    let kind = kind_of(app, &key.serial);
    let mut quality = app.netlink.quality.get(key).copied().flatten();
    // (the user's word that this link is fine - not for a Bluetooth network)
    if kind != LinkKind::BluetoothNet && app.netlink.fast_anyway.contains(&key.serial) {
        quality = Some(Quality {
            verdict: Some(false),
            ..quality.unwrap_or(Quality::sample(0, None))
        });
    }
    Some(LinkNote { kind, quality })
}

/// The link as the phone's header says it: "USB", "Wi-Fi", "Bluetooth
/// network", "Phone hotspot", an emulator as "Emulator" - with " (slow)"
/// where the link is.
pub fn label(app: &App, serial: &str) -> String {
    if serial.starts_with("emulator-") {
        return "Emulator".into();
    }
    let kind = kind_of(app, serial);
    let key = app
        .devices
        .iter()
        .find(|e| e.serial == serial)
        .map(DeviceKey::of);
    let slow = key
        .as_ref()
        .and_then(|k| note(app, k))
        .is_some_and(|n| n.slow());
    let mut t = if slow {
        format!("{}, slow link", kind.label())
    } else {
        kind.label().to_owned()
    };
    // (what the connection is, in every tab's header and the phone list:
    // review net-1 N3)
    if wifi_ui::security(app, serial).plain() {
        t.push_str(", not encrypted");
    }
    if !wifi_ui::verified(app, serial) {
        t.push_str(", not verified");
    }
    t
}

/// "Measure again": the link of this phone looked at anew now.
pub fn remeasure(app: &mut App, key: &DeviceKey) {
    if let Some(st) = app.netlink.stats.get_mut(key) {
        st.again(Instant::now());
    }
    app.netlink.quality.remove(key);
}

/// "Treat as fast" (or not): the user's word over the measuring, for a link
/// that is not a Bluetooth network.
pub fn treat_as_fast(app: &mut App, serial: &str, on: bool) {
    if on {
        app.netlink.fast_anyway.insert(serial.to_owned());
    } else {
        app.netlink.fast_anyway.remove(serial);
    }
}

/// Whether the user said this phone's link is fine.
pub fn is_fast_anyway(app: &App, serial: &str) -> bool {
    app.netlink.fast_anyway.contains(serial)
}

/// Starts a reading of this computer's network (on a worker).
pub fn detect(app: &mut App) {
    if app.netlink.detecting.is_some() {
        return;
    }
    let seq = app.netlink.next_seq();
    app.netlink.detecting = Some((seq, Instant::now()));
    app.netlink.detect_error = None;
    netlink::detect(&app.jobs, seq);
}

/// A worker's result.
pub fn event(app: &mut App, ev: NetEvent) {
    match ev {
        NetEvent::Detected { seq, result } => {
            if app.netlink.detecting.is_none_or(|(s, _)| s != seq) {
                return;
            }
            app.netlink.detecting = None;
            app.netlink.detected_at = Some(Instant::now());
            match result {
                Ok(d) => {
                    app.netlink.detect_error = None;
                    // (the first candidate offered, never taken: the user
                    // connects)
                    if app.netlink.chosen.is_none_or(|i| i >= d.candidates.len())
                        && let Some(c) = d.candidates.first()
                    {
                        app.netlink.chosen = Some(0);
                        if let Some(p) = c.phone {
                            app.netlink.addr = p.to_string();
                        }
                    }
                    app.netlink.detection = Some(d);
                }
                Err(e) => {
                    app.netlink.detect_error = Some(e);
                    app.netlink.detection = None;
                }
            }
        }
        NetEvent::Measured { key, result } => {
            app.netlink.measuring.remove(&key);
            let now = Instant::now();
            let st = app
                .netlink
                .stats
                .entry(key.clone())
                .or_insert_with(|| netlink::Stats::new(now));
            match result {
                Ok(q) => {
                    // (one sample is no verdict: several, and two looks in a
                    // row to change one)
                    let smoothed = st.add(now, q);
                    app.netlink.quality.insert(key, Some(smoothed));
                }
                // (a failed measuring says nothing about the link: what was
                // known stands, and it is tried again later)
                Err(_) => st.failed(now),
            }
        }
        NetEvent::Connected { seq, link, result } => connected(app, seq, link, result, false),
        NetEvent::Tcpip { seq, link, result } => connected(app, seq, link, result, true),
    }
}

fn connected(
    app: &mut App,
    seq: u64,
    link: LinkKind,
    result: Result<Reached, String>,
    tcpip: bool,
) {
    if app.wifi.busy.as_ref().is_some_and(|b| b.0 == seq) {
        app.wifi.busy = None;
    }
    match result {
        Ok(r) => {
            app.netlink.kinds.insert(r.serial.clone(), link);
            let basis = if tcpip {
                wifi_ui::Basis::Cable
            } else {
                wifi_ui::take_basis(app, seq)
            };
            wifi_ui::remember(app, &r, tcpip, basis);
            wifi_ui::follow(app, &r.serial);
            app.conn_log.push(
                Some(r.serial.clone()),
                format!(
                    "connected through {}{}",
                    link.through(),
                    if tcpip { " (adb tcpip)" } else { "" }
                ),
            );
            let more = if r.unauthorized {
                " Allow USB debugging on the phone (only for this computer)."
            } else if link == LinkKind::BluetoothNet {
                " The link is slow: the live view runs small, and large transfers are asked about."
            } else {
                ""
            };
            let name = if r.model.is_empty() {
                "the phone".to_owned()
            } else {
                r.model.clone()
            };
            wifi_ui::said(
                app,
                format!("Connected to {name} through {}.{more}", link.through()),
            );
        }
        Err(e) => wifi_ui::failed_connect(app, &e),
    }
}

/// Each frame: a reading when a network phone appears, a measurement of
/// each opened network phone (once), and what the panes are told.
pub fn logic(app: &mut App) {
    if !app.wifi.open {
        app.netlink.auto_done = false;
    }
    // a network phone seen for the first time: what network is it on
    let new: Vec<String> = app
        .devices
        .iter()
        .filter(|e| crate::wifi::is_wireless(&e.serial) && !app.netlink.seen.contains(&e.serial))
        .map(|e| e.serial.clone())
        .collect();
    if !new.is_empty() {
        app.netlink.seen.extend(new);
        let stale = app
            .netlink
            .detected_at
            .is_none_or(|t| t.elapsed() > DETECT_STALE);
        if stale {
            detect(app);
        }
    }
    // (a transport that left is forgotten: the next one at its address is
    // read again)
    if app.netlink.seen.len() > 64 {
        let listed: HashSet<&String> = app.devices.iter().map(|e| &e.serial).collect();
        app.netlink.seen.retain(|s| listed.contains(s));
    }
    // measure opened network phones: at first, again after a provisional
    // verdict, now and then while the phone is the one in use, after a
    // failure, and when its kind of link changed (review net-1 N7)
    let now = Instant::now();
    let mut start = Vec::new();
    let keys: Vec<DeviceKey> = app.sessions.keys().cloned().collect();
    for k in &keys {
        let kind = kind_of(app, &k.serial);
        if app.netlink.measured_on.get(k).is_some_and(|m| *m != kind)
            && let Some(st) = app.netlink.stats.get_mut(k)
        {
            st.again(now);
        }
        app.netlink.measured_on.insert(k.clone(), kind);
    }
    for s in app.sessions.values() {
        if !crate::wifi::is_wireless(&s.key.serial) || app.netlink.measuring.contains(&s.key) {
            continue;
        }
        let first = !app.netlink.stats.contains_key(&s.key);
        let due = app.netlink.stats.get(&s.key).is_none_or(|st| st.due(now));
        // (a settled one is looked at again only while it is the phone in use)
        let settled = app
            .netlink
            .stats
            .get(&s.key)
            .is_some_and(|st| st.verdict.is_some_and(|(_, ok)| ok));
        if !due || (settled && !first && app.selected.as_ref() != Some(&s.key)) {
            continue;
        }
        if let Some(d) = s.ready() {
            start.push((s.key.clone(), d.clone()));
        }
    }
    for (k, d) in start {
        app.netlink.measuring.insert(k.clone());
        netlink::measure(&app.jobs, k, d);
    }
    // (a phone that left takes its measuring with it)
    if app.netlink.stats.len() > 64 {
        let live: HashSet<&DeviceKey> = app.sessions.keys().collect();
        app.netlink.stats.retain(|k, _| live.contains(k));
        app.netlink.measured_on.retain(|k, _| live.contains(k));
        app.netlink.quality.retain(|k, _| live.contains(k));
    }
    if let Some(next) = app.netlink.stats.values().map(|s| s.next_at).min() {
        app.ctx.request_repaint_after(
            next.saturating_duration_since(now)
                .max(Duration::from_secs(1)),
        );
    }
    // the phones on a Bluetooth network: their switches for Bluetooth and
    // airplane mode would cut the link
    let bt: Vec<String> = app
        .devices
        .iter()
        .filter(|e| kind_of(app, &e.serial) == LinkKind::BluetoothNet)
        .map(|e| e.serial.clone())
        .collect();
    if bt != app.netlink.bt_serials {
        crate::switches::set_bluetooth_links(bt.clone());
        app.netlink.bt_serials = bt;
    }
    // the time a phone's calls are allowed grows while it is on a slow
    // link - that phone's, nobody else's (review net-1 N5)
    let mut factored: HashSet<String> = HashSet::new();
    for e in &app.devices {
        if !crate::wifi::is_wireless(&e.serial) {
            continue;
        }
        let f = netlink::time_factor_of(note(app, &DeviceKey::of(e)).as_ref());
        buddy_adb::ctl::set_link_factor(&e.serial, f);
        if f > 1 {
            factored.insert(e.serial.clone());
        }
    }
    for gone in app.netlink.factored.difference(&factored) {
        // (a phone that left, or whose link got good)
        if !app.devices.iter().any(|e| &e.serial == gone) {
            buddy_adb::ctl::set_link_factor(gone, 1);
        }
    }
    app.netlink.factored = factored;
    // the selected phone's link, for the panes that only warn (backup, bug
    // report, install, the views' launcher): in the frame's memory
    let sel = app.selected.as_ref().and_then(|k| note(app, k));
    app.ctx.data_mut(|d| d.insert_temp(note_id(), sel));
    // what the panes are told (the live view, the file transfers, the
    // PIN dialog)
    let keys: Vec<DeviceKey> = app.sessions.keys().cloned().collect();
    for k in keys {
        let n = note(app, &k);
        if let Some(s) = app.sessions.get_mut(&k) {
            s.screen.net = n;
            s.files.net = n;
            s.views.net = n;
        }
    }
}

fn note_id() -> egui::Id {
    egui::Id::unique("netlink-note")
}

/// A line before something that moves a lot over the link, when the phone's
/// is a slow one: what it is, and that it will take long (nothing else).
pub fn slow_banner(ui: &mut Ui, what: &str) {
    let Some(n) = ui
        .ctx()
        .data(|d| d.get_temp::<Option<LinkNote>>(note_id()))
        .flatten()
    else {
        return;
    };
    if !n.slow() {
        return;
    }
    ui.label(
        RichText::new(format!(
            "Slow link ({}): {what} - it can take long, and the link is busy meanwhile.",
            n.text()
        ))
        .color(ui.visuals().warn_fg_color),
    );
}

// --- the section --------------------------------------------------------------------------------

const BT_PHONE: &str = "On the phone: Settings → Network & internet → Hotspot & tethering → switch on Bluetooth tethering (the names differ a little by make). Then pair the phone with this computer in the computer's Bluetooth settings, if it is not paired yet.";

const BT_LINUX: &str = "Linux: pair the phone (Settings → Bluetooth, or `bluetoothctl`: scan on, pair, trust). Then join its network: with NetworkManager, the phone's entry in Settings → Bluetooth has \"Connect to network\"; from a terminal: `nmcli connection add type bluetooth con-name phone-pan autoconnect no bt-type panu bluetooth.bdaddr AA:BB:CC:DD:EE:FF`, then `nmcli connection up phone-pan` (the phone's address from `bluetoothctl devices`). Without NetworkManager: `bt-network -c AA:BB:CC:DD:EE:FF nap` (bluez-tools), then ask for an address with `dhclient bnep0`. The interface is called bnep0.";

const BT_WINDOWS: &str = "Windows: pair the phone (Settings → Bluetooth & devices → Add device). Then Settings → Bluetooth & devices → Devices → More Bluetooth settings → Devices and Printers → right-click the phone → Connect using → Access point. The adapter is called \"Bluetooth Network Connection\".";

const BT_MACOS: &str = "macOS: pair the phone (System Settings → Bluetooth). Then System Settings → Network → the \"…\" or \"+\" menu → Bluetooth PAN, and Connect. Newer macOS versions list Bluetooth PAN only for some devices; if the phone does not offer it, use its Wi-Fi hotspot instead.";

const HOTSPOT_PHONE: &str = "On the phone: Settings → Network & internet → Hotspot & tethering → Wi-Fi hotspot → switch it on; it shows the network's name and password. On this computer, join that Wi-Fi network like any other (the computer's Wi-Fi menu).";

const NOTES: &str = "Wireless debugging (Android 11 and newer) is a switch under Developer options on the phone, and Android runs it only while the phone is a client of a Wi-Fi network: on the phone's own hotspot or Bluetooth network it does not run. Press \"Check Wireless debugging here\" (the Connection doctor) to see; only when nothing answers is the older, not encrypted way below offered. Some hotspots keep their devices apart from each other (client isolation) - it never blocks the phone itself, but a firewall setting can.";

fn guide(ui: &mut Ui, title: &str, os: &str, text: &str) {
    let here = os.is_empty() || std::env::consts::OS == os;
    egui::CollapsingHeader::new(title)
        .id_salt(("netlink-guide", title))
        .default_open(here)
        .show(ui, |ui| {
            ui.label(text);
        });
}

/// The tab's body.
pub fn section(app: &mut App, ui: &mut Ui) {
    let pal = crate::theme::palette(ui.ctx());
    ui.strong("No shared Wi-Fi? Use the phone's own network");
    ui.label(
        "No cable and no Wi-Fi both share? The phone can make a network of its own: through Bluetooth (Bluetooth tethering) or as a Wi-Fi hotspot. Join it from this computer, then connect here. Buddy changes nothing of either network: the steps below are yours to do.",
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "Bluetooth is slow (about 1-3 Mbit/s): the live view is made small, big transfers are asked about, and the phone's header says \"Bluetooth network\". The hotspot is as fast as Wi-Fi.",
        )
        .small()
        .weak(),
    );
    ui.add_space(4.0);
    ui.label(RichText::new("Steps").strong());
    guide(ui, "Bluetooth tethering - on the phone", "", BT_PHONE);
    guide(ui, "Bluetooth - this computer (Linux)", "linux", BT_LINUX);
    guide(
        ui,
        "Bluetooth - this computer (Windows)",
        "windows",
        BT_WINDOWS,
    );
    guide(ui, "Bluetooth - this computer (macOS)", "macos", BT_MACOS);
    guide(ui, "Wi-Fi hotspot - the steps", "-", HOTSPOT_PHONE);
    guide(ui, "If it does not connect", "-", NOTES);
    ui.separator();

    // the first look, once a time the tab is shown (read-only)
    if !app.netlink.auto_done {
        app.netlink.auto_done = true;
        detect(app);
    }
    ui.horizontal(|ui| {
        let busy = app.netlink.detecting.is_some();
        if ui
            .add_enabled(!busy, egui::Button::new("Detect phone network"))
            .on_hover_text("Reads this computer's network interfaces and routes (nothing is sent, nothing changed) and names the ones that look like a phone's own network")
            .clicked()
        {
            detect(app);
        }
        if let Some((_, since)) = app.netlink.detecting {
            super::delayed_spinner(ui, Some(since));
        }
    });
    if let Some(e) = app.netlink.detect_error.clone() {
        super::error_label(
            ui,
            &format!(
                "The network could not be read: {e}. Next: type the phone's address below by hand, or check that this computer's network interface is up and press Detect again."
            ),
        );
    }
    let mut picked = None;
    if let Some(d) = &app.netlink.detection {
        if d.candidates.is_empty() {
            ui.label(
                RichText::new(
                    "No phone network found: this computer is not on a Bluetooth network or a phone's hotspot (as far as it can tell). Follow the steps above, then Detect again.",
                )
                .color(pal.warn),
            );
        }
        for (i, c) in d.candidates.iter().enumerate() {
            let on = app.netlink.chosen == Some(i);
            if ui
                .radio(on, c.title())
                .on_hover_text("Choose it: its address is filled in below")
                .clicked()
            {
                picked = Some(i);
            }
            ui.indent(("netlink-why", i), |ui| {
                if c.confidence == Confidence::Maybe {
                    ui.label(
                        RichText::new("Not sure it is a phone's: check the address below is the phone's before connecting.")
                            .small()
                            .color(pal.warn),
                    );
                }
                for r in &c.reasons {
                    ui.label(RichText::new(r).small().weak());
                }
            });
        }
        for p in &d.problems {
            ui.label(RichText::new(p).color(pal.warn));
        }
    }
    if let Some(i) = picked {
        app.netlink.chosen = Some(i);
        if let Some(p) = app
            .netlink
            .detection
            .as_ref()
            .and_then(|d| d.candidates.get(i))
            .and_then(|c| c.phone)
        {
            app.netlink.addr = p.to_string();
        }
    }
    ui.add_space(6.0);
    connect_block(app, ui);
    ui.add_space(6.0);
    tcpip_block(app, ui);
}

fn connect_block(app: &mut App, ui: &mut Ui) {
    let busy = app.wifi.busy.is_some();
    ui.label(RichText::new("Connect").strong());
    ui.label(
        "Android 11 and newer: switch on Wireless debugging on the phone and pair it once (the pairing code - below), then connect here with the port the Wireless debugging screen shows. A phone you did not choose from Known phones is taken at its word: it is shown as not verified until you say it is yours.",
    );
    let known = app.settings.wifi_phones.clone();
    egui::ComboBox::from_label("Which phone")
        .selected_text(match app.netlink.who.and_then(|i| known.get(i)) {
            Some(k) => format!(
                "{}  ·  {}",
                k.model,
                super::devices::short_serial(&k.serial, 8)
            ),
            None => "A phone not remembered yet".to_owned(),
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut app.netlink.who, None, "A phone not remembered yet");
            for (i, k) in known.iter().enumerate() {
                ui.selectable_value(
                    &mut app.netlink.who,
                    Some(i),
                    format!(
                        "{}  ·  {}",
                        k.model,
                        super::devices::short_serial(&k.serial, 8)
                    ),
                );
            }
        });
    egui::Grid::new("netlink-addr")
        .num_columns(2)
        .show(ui, |ui| {
            let l = ui.label("Phone's address");
            ui.add(
                egui::TextEdit::singleline(&mut app.netlink.addr)
                    .hint_text("192.168.44.1")
                    .desired_width(160.0),
            )
            .labelled_by(l.id);
            ui.end_row();
            let l = ui.label("Port");
            ui.add(
                egui::TextEdit::singleline(&mut app.netlink.port)
                    .hint_text("blank: found by the server, else 5555")
                    .desired_width(160.0),
            )
            .labelled_by(l.id);
            ui.end_row();
        });
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(!busy, egui::Button::new("Connect"))
            .on_hover_text("Connects at the phone's address on its own network")
            .clicked()
        {
            start_connect(app);
        }
        if ui
            .button("Pair with a code…")
            .on_hover_text("Opens the Pairing code tab with this address filled in (the pairing port is the one the pairing dialog shows)")
            .clicked()
        {
            let ip = app.netlink.addr.trim();
            app.wifi.pair_addr = format!("{ip}:");
            app.wifi.connect_addr = format!("{ip}:");
            app.wifi.tab = super::wifi::WifiTab::Code;
        }
    });
}

/// "Connect": the route is checked, then the phone is connected and
/// checked as any wireless phone.
pub fn start_connect(app: &mut App) {
    let ip: Ipv4Addr = match app.netlink.addr.trim().parse() {
        Ok(a) => a,
        Err(_) => {
            return wifi_ui::failed(app, crate::nextstep::Msg::InputNeeded("Enter the phone's IPv4 address on its network, e.g. 192.168.44.1 (Detect fills it in).".into()));
        }
    };
    if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() || ip.is_loopback() {
        return wifi_ui::failed(
            app,
            crate::nextstep::Msg::InputNeeded("That is not an address a phone can have.".into()),
        );
    }
    let typed = app.netlink.port.trim().to_owned();
    let who = app
        .netlink
        .who
        .and_then(|i| app.settings.wifi_phones.get(i).cloned());
    let (mut expect, mut guid, proof) = match &who {
        Some(k) => (Some(k.serial.clone()), k.guid.clone(), k.proof.clone()),
        None => (None, None, None),
    };
    let addr = if !typed.is_empty() {
        match typed.parse::<u16>() {
            Ok(p) if p != 0 && typed.bytes().all(|c| c.is_ascii_digit()) => {
                SocketAddr::new(ip.into(), p)
            }
            _ => {
                return wifi_ui::failed(
                    app,
                    crate::nextstep::Msg::InputNeeded(
                        "The port is a number: the Wireless debugging screen shows it.".into(),
                    ),
                );
            }
        }
    } else if let Some(s) = app.wifi.services.iter().find(|s| {
        s.kind == ServiceKind::Connect
            && s.addr.ip() == std::net::IpAddr::V4(ip)
            && who
                .as_ref()
                .is_none_or(|k| k.guid.is_none() || k.guid.as_deref() == Some(s.name.as_str()))
    }) {
        // (found by the server's mDNS on this very network: its name says
        // whose serial to expect)
        if expect.is_none() {
            expect = buddy_adb::wifi::serial_in_guid(&s.name).map(str::to_owned);
        }
        guid = Some(s.name.clone());
        s.addr
    } else {
        SocketAddr::new(ip.into(), buddy_adb::wifi::TCPIP_PORT)
    };
    let (link, want_iface) = link_for(app, ip);
    let seq = app.wifi.next_seq();
    // (a known phone asked for is held against what is remembered of it;
    // anything else - a name announced on the network included - is only
    // what it says: not verified, review net-1 N12)
    wifi_ui::set_basis(
        app,
        seq,
        if who.is_some() {
            wifi_ui::Basis::Known
        } else {
            wifi_ui::Basis::Typed
        },
    );
    app.wifi.busy = Some((
        seq,
        format!("Connecting through {}…", link.through()),
        Instant::now(),
    ));
    app.wifi.status = None;
    let plan = ConnectPlan {
        link,
        addr,
        expect,
        guid,
        proof,
        bt_addr: who.as_ref().and_then(|k| k.bt_addr.clone()),
        want_iface,
        slow: link == LinkKind::BluetoothNet,
        // (a known phone's own opt-in and the fresh finding for it on this
        // link - never a finding of another phone: review net-3 N3)
        tls_absent: who
            .as_ref()
            .is_some_and(|k| app.wifi.tls_absent_for(&k.serial, link)),
        opted_in: who.as_ref().is_some_and(|k| k.plain_ok),
        sdk_claim: None,
        stored_sdk: who.as_ref().and_then(|k| k.sdk),
        tls_seen: who.as_ref().is_some_and(|k| k.tls_seen),
    };
    netlink::connect(
        &app.jobs,
        app.adb.clone(),
        seq,
        plan,
        app.wifi.jobs_cancel().clone(),
    );
}

/// The kind of link `ip` is on, as the chosen candidate or the reading
/// says, and the interface it is to be reached through.
fn link_for(app: &App, ip: Ipv4Addr) -> (LinkKind, Option<String>) {
    let d = app.netlink.detection.as_ref();
    let chosen = d
        .zip(app.netlink.chosen)
        .and_then(|(d, i)| d.candidates.get(i))
        .filter(|c| c.contains(ip));
    match chosen {
        Some(c) => (c.kind, Some(c.iface.clone())),
        None => (
            d.and_then(|d| d.kind_of(ip)).unwrap_or(LinkKind::Wifi),
            None,
        ),
    }
}

fn tcpip_block(app: &mut App, ui: &mut Ui) {
    let pal = crate::theme::palette(ui.ctx());
    ui.separator();
    ui.label(
        RichText::new("Older phones, or Wireless debugging will not run (adb tcpip)").strong(),
    );
    ui.label(
        "The phone is on the cable once, and this computer is on the phone's network at the same time. It is switched to listen on a port, then connected at its address above; the cable can go after.",
    );
    ui.label(
        RichText::new(
            "Careful: adb tcpip is not encrypted, and the phone does not prove itself to this computer. Everything sent over it - files, typed text, an unlock PIN - can be read by a device on the network, and the phone accepts ADB connections on that port from the whole network until it restarts. On Bluetooth only your own computer is on it - on a hotspot, anyone who knows its password is. Switch back to USB when done (Known phones / the phone's row).",
        )
        .color(pal.bad),
    );
    let usb: Vec<buddy_adb::DeviceEntry> = app
        .devices
        .iter()
        .filter(|e| e.state.usable() && !crate::wifi::is_wireless(&e.serial))
        .cloned()
        .collect();
    if usb.is_empty() {
        ui.label(RichText::new("No phone on USB: connect one with the cable first.").weak());
        return;
    }
    if app
        .wifi
        .tcpip_phone
        .as_ref()
        .is_none_or(|k| !usb.iter().any(|e| &DeviceKey::of(e) == k))
    {
        app.wifi.tcpip_phone = usb.first().map(DeviceKey::of);
    }
    let title = |e: &buddy_adb::DeviceEntry| {
        if e.model.is_empty() {
            e.serial.clone()
        } else {
            format!("{}  ·  {}", e.model.replace('_', " "), e.serial)
        }
    };
    let current = usb
        .iter()
        .find(|e| Some(DeviceKey::of(e)) == app.wifi.tcpip_phone)
        .map(title)
        .unwrap_or_default();
    egui::ComboBox::from_label("Phone on USB (for the switch)")
        .selected_text(current)
        .show_ui(ui, |ui| {
            for e in &usb {
                ui.selectable_value(&mut app.wifi.tcpip_phone, Some(DeviceKey::of(e)), title(e));
            }
        });
    let busy = app.wifi.busy.is_some();
    let port = app.wifi.tcpip_port;
    let link = app
        .netlink
        .addr
        .trim()
        .parse::<Ipv4Addr>()
        .map_or(LinkKind::BluetoothNet, |ip| link_for(app, ip).0);
    let allowed = super::plainway::card(app, ui, link);
    if ui
        .add_enabled(
            !busy && allowed,
            egui::Button::new(format!("Switch to port {port} and connect")),
        )
        .clicked()
    {
        start_tcpip(app);
    }
}

/// `adb tcpip` for the chosen USB phone, then connected at the address
/// typed above.
pub fn start_tcpip(app: &mut App) {
    let Some(key) = app.wifi.tcpip_phone.clone() else {
        return wifi_ui::failed(
            app,
            crate::nextstep::Msg::InputNeeded("Choose the phone on USB first".into()),
        );
    };
    let ip: Ipv4Addr = match app.netlink.addr.trim().parse() {
        Ok(a) => a,
        Err(_) => {
            return wifi_ui::failed(
                app,
                crate::nextstep::Msg::InputNeeded(
                    "Enter the phone's address on its network above first (Detect fills it in)."
                        .into(),
                ),
            );
        }
    };
    let (link, want_iface) = link_for(app, ip);
    let seq = app.wifi.next_seq();
    app.wifi.busy = Some((
        seq,
        "Switching to the network (adb tcpip)…".into(),
        Instant::now(),
    ));
    app.wifi.status = None;
    let plan = ConnectPlan {
        link,
        addr: SocketAddr::new(ip.into(), app.wifi.tcpip_port),
        expect: None,
        guid: None,
        proof: None,
        bt_addr: None,
        want_iface,
        slow: link == LinkKind::BluetoothNet,
        tls_absent: app.wifi.tls_absent_for(&key.serial, link),
        opted_in: app.wifi.plain_optin.contains(&key.serial),
        sdk_claim: app.wifi.sdk_of.get(&key.serial).and_then(|r| {
            matches!(r, wifi_ui::SdkRead::Claimed(_))
                .then(|| r.sdk())
                .flatten()
        }),
        stored_sdk: None,
        tls_seen: false,
    };
    netlink::tcpip(
        &app.jobs,
        app.adb.clone(),
        seq,
        key,
        plan,
        app.wifi.jobs_cancel().clone(),
    );
}
