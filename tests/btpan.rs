//! ADB through the phone's own network - Bluetooth tethering and the Wi-Fi
//! hotspot - against the fake server with a Bluetooth-like link
//! (`FakeServer::with_link`: a long round trip, 150 kB/s), frame by frame
//! within the freeze rule's budgets:
//!
//! - the detection from route tables (the OS's tables are replaced by
//!   fixtures: `hostnet::set_override`) and what it offers, never takes;
//! - connecting at the phone's address on that network, checked as any
//!   wireless phone is (an unknown phone, a known one, another phone at the
//!   address, nothing listening, no route);
//! - `adb tcpip` over the cable once, then the phone's address;
//! - the link in the phone's header and the slow-link switch: measured
//!   round trip and throughput, the live view's small options, the question
//!   before a large transfer;
//! - the same phone on a fast fake link is not slow.
#![cfg(unix)]

mod common;
use common::thread_cpu;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::fileops::{Dest, FileJob, Srcs};
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::netlink::{Confidence, LinkKind, LinkNote};
use axross_android_buddy::ui::netlink as netui;
use axross_android_buddy::ui::wifi::{self, WifiTab};
use buddy_adb::{Adb, Server};
use buddy_device::files::Conflict;
use buddy_fake::{FakeServer, Phone};

const FRAME_WALL: Duration = Duration::from_millis(250);
const FRAME_CPU: Duration = Duration::from_millis(50);

fn tmp(name: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-btpan-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The computer's network is the process's: the tests share this lock, and
/// each sets the table it needs under it.
static NET: Mutex<()> = Mutex::new(());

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

fn route(iface: &str, dest: &str, prefix: u8, gateway: Option<&str>) -> Route {
    Route {
        iface: iface.into(),
        dest: dest.parse().unwrap(),
        prefix,
        gateway: gateway.map(|g| g.parse().unwrap()),
    }
}

/// bnep0 joined to a phone's Bluetooth tethering (Linux's table).
fn bluetooth() -> Snapshot {
    Snapshot {
        ifaces: vec![iface("bnep0", IfaceKind::Bluetooth)],
        routes: vec![
            route("bnep0", "0.0.0.0", 0, Some("192.168.44.1")),
            route("bnep0", "192.168.44.0", 24, None),
        ],
        ..Default::default()
    }
}

/// wlan0 joined to a phone's hotspot.
fn hotspot() -> Snapshot {
    Snapshot {
        ifaces: vec![iface("wlan0", IfaceKind::Wifi)],
        routes: vec![
            route("wlan0", "0.0.0.0", 0, Some("192.168.43.1")),
            route("wlan0", "192.168.43.0", 24, None),
        ],
        ..Default::default()
    }
}

struct Gui {
    ctx: egui::Context,
    app: App,
    frames: u32,
    _net: std::sync::MutexGuard<'static, ()>,
    _turn: axross_android_buddy::hostnet::Turn,
}

impl Gui {
    fn new(f: &FakeServer, name: &str, net: Snapshot) -> Gui {
        let guard = NET.lock().unwrap_or_else(|e| e.into_inner());
        let turn = axross_android_buddy::hostnet::Turn::exclusive();
        axross_android_buddy::tlsprobe::set_override(
            "*",
            Some(axross_android_buddy::tlsprobe::Probe::Plain),
        );
        set_override(Some(net));
        let ctx = egui::Context::default();
        let home = tmp(name);
        let mut app = App::with_settings(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            home.clone(),
            Default::default(),
        );
        app.settings_file = home.join("settings.json");
        let mut g = Gui {
            ctx,
            app,
            frames: 0,
            _net: guard,
            _turn: turn,
        };
        for _ in 0..3 {
            g.run();
        }
        g
    }

    fn run(&mut self) -> (Duration, Duration) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let t = Instant::now();
        let (cpu, rq) = (thread_cpu(), common::thread_runq());
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        common::unloaded(t.elapsed(), thread_cpu().saturating_sub(cpu), rq)
    }

    fn frame(&mut self) {
        let (wall, cpu) = self.run();
        self.frames += 1;
        assert!(wall < FRAME_WALL, "frame {} took {wall:?}", self.frames);
        assert!(cpu < FRAME_CPU, "frame {} used {cpu:?} of CPU", self.frames);
        std::thread::sleep(Duration::from_millis(15));
    }

    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(
                t.elapsed() < limit,
                "not within {limit:?}: {what}\nstatus: {:?}\nlist: {:?}",
                self.app.wifi.status,
                self.app
                    .devices
                    .iter()
                    .map(|e| (&e.serial, &e.state))
                    .collect::<Vec<_>>()
            );
            self.frame();
        }
    }

    fn for_time(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.frame();
        }
    }

    fn listed(&self, serial: &str) -> bool {
        self.app
            .devices
            .iter()
            .any(|e| e.serial == serial && e.state.usable())
    }
}

fn status(app: &App) -> String {
    app.wifi
        .status
        .as_ref()
        .map(|s| s.0.clone())
        .unwrap_or_default()
}

/// A phone on the cable, switched to listen on `ip:5555` (as `adb tcpip`
/// leaves it): the phone's own address on its network.
fn listening(f: &FakeServer, serial: &str, ip: &str) -> Arc<Mutex<Phone>> {
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), serial.into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    p.wifi_ip = Some(ip.to_owned());
    let p = Arc::new(Mutex::new(p));
    let id = f.add(serial, "device", p.clone());
    Adb::new(Server::new(f.addr).unwrap())
        .tcpip(
            &buddy_adb::Transport {
                serial: serial.into(),
                transport_id: Some(id),
            },
            5555,
            &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
        )
        .unwrap();
    p
}

/// What a Bluetooth link manages: a long round trip, 150 kB/s.
fn bt_link() -> FakeServer {
    FakeServer::start().with_link(Duration::from_millis(50), 150_000)
}

fn open_section(g: &mut Gui) {
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::NoWifi;
    g.frame();
}

fn connect_through(g: &mut Gui, port: &str) {
    g.until(Duration::from_secs(10), "the detection", |a| {
        a.netlink.detection.is_some()
    });
    g.app.netlink.port = port.into();
    netui::start_connect(&mut g.app);
}

#[test]
fn bluetooth_is_detected_offered_and_connected_through() {
    let f = bt_link();
    let _p = listening(&f, "R58M12345", "192.168.44.1");
    let mut g = Gui::new(&f, "bt", bluetooth());
    open_section(&mut g);
    g.until(Duration::from_secs(10), "the detection", |a| {
        a.netlink.detection.is_some()
    });
    // offered: the phone's network, its address filled in - nothing connected
    {
        let d = g.app.netlink.detection.as_ref().unwrap();
        assert_eq!(d.candidates.len(), 1);
        let c = &d.candidates[0];
        assert_eq!(c.kind, LinkKind::BluetoothNet);
        assert_eq!(c.confidence, Confidence::Likely);
        assert_eq!(g.app.netlink.addr, "192.168.44.1");
    }
    g.for_time(Duration::from_millis(500));
    assert!(!g.listed("192.168.44.1:5555"), "nothing connects by itself");
    // the user's click
    connect_through(&mut g, "5555");
    g.until(Duration::from_secs(30), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.44.1:5555")
    });
    assert!(
        status(&g.app).contains("the Bluetooth network"),
        "{}",
        status(&g.app)
    );
    // remembered by its identity, as a Wi-Fi phone is - and its link is
    // the Bluetooth network's, in the phone's header
    let k = &g.app.settings.wifi_phones[0];
    assert_eq!(k.serial, "R58M12345");
    assert!(k.proof.is_some());
    assert_eq!(
        netui::kind_of(&g.app, "192.168.44.1:5555"),
        LinkKind::BluetoothNet
    );
    assert!(
        netui::label(&g.app, "192.168.44.1:5555").starts_with("Bluetooth network"),
        "{}",
        netui::label(&g.app, "192.168.44.1:5555")
    );
}

#[test]
fn the_slow_link_is_measured_and_switches_the_view_and_the_transfers() {
    let f = bt_link();
    let _p = listening(&f, "R58M12345", "192.168.44.1");
    let mut g = Gui::new(&f, "slow", bluetooth());
    open_section(&mut g);
    connect_through(&mut g, "5555");
    g.until(Duration::from_secs(30), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.44.1:5555")
    });
    let e = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.44.1:5555")
        .unwrap()
        .clone();
    let key = DeviceKey::of(&e);
    g.app.selected = Some(key.clone());
    wifi::close(&mut g.app, &g.ctx.clone());
    // opened, then measured once: a long round trip and a low throughput
    g.until(Duration::from_secs(60), "measured", |a| {
        matches!(a.netlink.quality.get(&key), Some(Some(_)))
    });
    let q = g.app.netlink.quality[&key].unwrap();
    assert!(q.rtt_ms >= 40, "{q:?}");
    let kbit = q.kbit_s.expect("the probe ran");
    assert!(
        kbit < 2_500 && kbit > 100,
        "150 kB/s is about 1.2 Mbit/s: {kbit} kbit/s"
    );
    assert!(q.slow());
    // the header says so
    let l = netui::label(&g.app, &key.serial);
    assert!(
        l.contains("Bluetooth network") && l.contains("slow link"),
        "{l}"
    );
    // the panes were told, and every call is allowed longer meanwhile
    g.frame();
    // (the factor follows what was measured: a loaded machine measures
    // less than the fake's 150 kB/s, and below 1 Mbit/s it is larger)
    let factor = axross_android_buddy::netlink::time_factor_of(Some(&LinkNote {
        kind: LinkKind::BluetoothNet,
        quality: g.app.netlink.quality[&key],
    }));
    assert!(factor >= 3, "{factor}");
    assert_eq!(buddy_adb::ctl::link_factor(&key.serial), factor);
    assert_eq!(
        buddy_adb::ctl::link_factor("some-usb-phone"),
        1,
        "a slow phone stretches nobody else's calls"
    );
    let s = g.app.sessions.get(&key).unwrap();
    assert!(s.screen.net.is_some_and(|n| n.slow()));
    // the live view starts small, unless the user wants it whole
    let defaults = axross_android_buddy::link::LinkOptions::default();
    let small = s.screen.for_link(defaults);
    assert!(small.params.max_size <= 720 && small.params.max_fps <= 10);
    assert!(small.params.bit_rate <= 600_000);
    assert!(small.mirror_every >= Duration::from_millis(1500));
    // a large transfer is asked about first (nothing started), then goes
    // on "Start anyway"
    let dev = s.device.clone().expect("opened");
    let jobs = g.app.jobs.clone();
    let job = FileJob {
        srcs: Srcs::Pc(vec![PathBuf::from("/nonexistent/big-folder")]),
        dest: Dest::Phone(b"/sdcard/".to_vec()),
        moving: false,
        conflict: Conflict::Skip,
    };
    let s = g.app.sessions.get_mut(&key).unwrap();
    s.files
        .start_job(&jobs, &key, Some(&dev), job.clone(), None);
    let q = s.files.slow_held().expect("held: the sizes are not known");
    assert!(q.contains("slow link") && q.contains("folders"), "{q}");
    assert!(s.files.transfers.is_empty());
    s.files.confirm_slow(&jobs);
    assert_eq!(s.files.transfers.len(), 1);
    assert!(s.files.slow_held().is_none());
    // full quality, asked for
    s.screen.full_quality = true;
    assert_eq!(
        s.screen.for_link(defaults).params.max_size,
        defaults.params.max_size
    );
}

#[test]
fn a_fast_link_is_not_slow() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345", "192.168.1.50");
    let lan = Snapshot {
        ifaces: vec![iface("wlan0", IfaceKind::Wifi)],
        routes: vec![route("wlan0", "192.168.1.0", 24, None)],
        ..Default::default()
    };
    let mut g = Gui::new(&f, "fast", lan);
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(20), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    let e = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .unwrap()
        .clone();
    let key = DeviceKey::of(&e);
    g.app.selected = Some(key.clone());
    g.until(Duration::from_secs(30), "measured", |a| {
        matches!(a.netlink.quality.get(&key), Some(Some(_)))
    });
    let q = g.app.netlink.quality[&key].unwrap();
    assert!(!q.slow(), "{q:?}");
    // (an address nothing shows to be wireless debugging is plaintext, and a
    // phone first met by address is not verified: review net-1 N1, N3)
    assert_eq!(
        netui::label(&g.app, &key.serial),
        "Wi-Fi, not encrypted, not verified"
    );
    g.frame();
    assert_eq!(buddy_adb::ctl::link_factor(&key.serial), 1);
    let s = g.app.sessions.get(&key).unwrap();
    let defaults = axross_android_buddy::link::LinkOptions::default();
    assert_eq!(s.screen.for_link(defaults), defaults);
    // no question before a transfer
    assert!(s.screen.net.is_some_and(|n| !n.slow()));
}

#[test]
fn a_hotspot_is_offered_and_named() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345", "192.168.43.1");
    let mut g = Gui::new(&f, "hotspot", hotspot());
    open_section(&mut g);
    g.until(Duration::from_secs(10), "the detection", |a| {
        a.netlink.detection.is_some()
    });
    let c = &g.app.netlink.detection.as_ref().unwrap().candidates[0];
    assert_eq!(c.kind, LinkKind::Hotspot);
    assert_eq!(c.confidence, Confidence::Likely);
    assert_eq!(g.app.netlink.addr, "192.168.43.1");
    connect_through(&mut g, "5555");
    g.until(Duration::from_secs(20), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.43.1:5555")
    });
    assert!(status(&g.app).contains("hotspot"), "{}", status(&g.app));
    assert_eq!(
        netui::label(&g.app, "192.168.43.1:5555"),
        "Phone hotspot, not encrypted, not verified"
    );
}

#[test]
fn errors_say_what_is_wrong() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345", "192.168.44.1");
    // no route: this computer is not on the phone's network
    let mut g = Gui::new(
        &f,
        "errors",
        Snapshot {
            ifaces: vec![iface("eth0", IfaceKind::Ethernet)],
            routes: vec![route("eth0", "10.0.0.0", 24, None)],
            ..Default::default()
        },
    );
    open_section(&mut g);
    g.until(Duration::from_secs(10), "the detection", |a| {
        a.netlink.detection.is_some()
    });
    assert!(
        g.app
            .netlink
            .detection
            .as_ref()
            .unwrap()
            .candidates
            .is_empty()
    );
    g.app.netlink.addr = "192.168.44.1".into();
    g.app.netlink.port = "5555".into();
    netui::start_connect(&mut g.app);
    g.until(Duration::from_secs(10), "the word", |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some()
    });
    assert!(
        status(&g.app).contains("not on the phone's network"),
        "{}",
        status(&g.app)
    );
    // on the network, but nothing listens at that port: Wireless debugging
    // is off (or another port)
    set_override(Some(bluetooth()));
    g.app.netlink.detection = None;
    netui::detect(&mut g.app);
    g.until(Duration::from_secs(10), "the new reading", |a| {
        a.netlink.detection.is_some()
    });
    g.app.netlink.port = "37999".into();
    netui::start_connect(&mut g.app);
    g.until(Duration::from_secs(20), "the word", |a| {
        a.wifi.busy.is_none() && a.wifi.status.as_ref().is_some_and(|s| s.1)
    });
    let s = status(&g.app);
    assert!(s.contains("Wireless debugging is off"), "{s}");
    // a typo in the address
    g.app.netlink.addr = "192.168.44".into();
    netui::start_connect(&mut g.app);
    assert!(
        status(&g.app).contains("IPv4 address"),
        "{}",
        status(&g.app)
    );
    // a port that is no number
    g.app.netlink.addr = "192.168.44.1".into();
    g.app.netlink.port = "55x5".into();
    netui::start_connect(&mut g.app);
    assert!(status(&g.app).contains("number"), "{}", status(&g.app));
    assert!(!g.listed("192.168.44.1:5555"));
}

#[test]
fn another_phone_at_the_address_is_not_the_known_one() {
    let f = FakeServer::start();
    let _p = listening(&f, "OTHER0001", "192.168.44.1");
    let mut g = Gui::new(&f, "other", bluetooth());
    g.app
        .settings
        .wifi_phones
        .push(axross_android_buddy::wifi::KnownPhone {
            serial: "R58M12345".into(),
            guid: None,
            model: "Pixel 8".into(),
            last_addr: None,
            reconnect: true,
            tcpip: true,
            cache_id: None,
            proof: None,
            ..Default::default()
        });
    open_section(&mut g);
    g.until(Duration::from_secs(10), "the detection", |a| {
        a.netlink.detection.is_some()
    });
    g.app.netlink.who = Some(0);
    g.app.netlink.port = "5555".into();
    netui::start_connect(&mut g.app);
    g.until(Duration::from_secs(30), "the word", |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some()
    });
    assert!(
        status(&g.app).contains("another phone"),
        "{}",
        status(&g.app)
    );
    g.until(Duration::from_secs(10), "let go", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.44.1:5555")
    });
}

#[test]
fn adb_tcpip_over_the_cable_once_then_the_phones_address() {
    let f = bt_link();
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    p.props.insert("ro.build.version.sdk".into(), "34".into());
    p.wifi_ip = Some("192.168.44.1".into());
    let p = Arc::new(Mutex::new(p));
    f.add("R58M12345", "device", p.clone());
    let mut g = Gui::new(&f, "tcpipbt", bluetooth());
    g.until(Duration::from_secs(10), "the USB phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    open_section(&mut g);
    g.until(Duration::from_secs(10), "the detection", |a| {
        a.netlink.detection.is_some()
    });
    g.app.wifi.tcpip_phone = g.app.selected.clone();
    // TLS first: before a check on this link found no Wireless debugging
    // listener, and with no opt-in, the worker does not switch the phone
    netui::start_tcpip(&mut g.app);
    g.until(Duration::from_secs(30), "the refusal", |a| {
        a.wifi.busy.is_none() && a.wifi.status.as_ref().is_some_and(|s| s.1)
    });
    assert!(
        status(&g.app).contains("not yet shown impossible"),
        "{}",
        status(&g.app)
    );
    assert_eq!(f.tcpip_port(&p), None, "nothing was switched");
    // the check found none (the doctor's reading), and the user opted in
    g.app.wifi.tls_absent.insert(
        ("R58M12345".into(), LinkKind::BluetoothNet),
        (
            Instant::now(),
            "the server's mDNS lists no service for this phone".into(),
        ),
    );
    netui::start_tcpip(&mut g.app);
    g.until(Duration::from_secs(30), "the opt-in's refusal", |a| {
        a.wifi.busy.is_none()
            && a.wifi
                .status
                .as_ref()
                .is_some_and(|s| s.1 && s.0.contains("opt-in"))
    });
    g.app.wifi.plain_optin.insert("R58M12345".into());
    netui::start_tcpip(&mut g.app);
    g.until(
        Duration::from_secs(60),
        "connected at the phone's address",
        |a| a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.44.1:5555"),
    );
    assert_eq!(f.tcpip_port(&p), Some(5555));
    assert!(g.app.wifi.origin["192.168.44.1:5555"].tcpip);
    assert!(g.app.settings.wifi_phones[0].tcpip);
    assert_eq!(
        netui::kind_of(&g.app, "192.168.44.1:5555"),
        LinkKind::BluetoothNet
    );
}
