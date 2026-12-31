//! The connection doctor in the real window (egui_kittest), review net-2
//! Part C: a fake for every way TLS fails, and each ends in a state with an
//! actionable next step - a button or exact words - never a bare error.
//!
//! Two kinds: the window shown a reading made of fake facts (every failure
//! mode, Windows and macOS included), and the whole path against the fake
//! adb server (its mDNS off, Wireless debugging off, a port that moved, a
//! pairing that was lost, a server that is gone, a router that isolates).
#![cfg(unix)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::doctor::{self, Cause, Facts, Gateway, MdnsFact, Os, Step};
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::netlink::detect::LinkKind;
use axross_android_buddy::tlsprobe::{self, Probe};
use axross_android_buddy::ui::wifi::WifiTab;
use axross_android_buddy::wifi::KnownPhone;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, MdnsMode, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// The computer's network and the probes' answers are the process's: the
/// tests of this binary take turns.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> (
    std::sync::MutexGuard<'static, ()>,
    axross_android_buddy::hostnet::Turn,
) {
    let g = TURN.lock().unwrap_or_else(|e| e.into_inner());
    (g, axross_android_buddy::hostnet::Turn::exclusive())
}

const GUID: &str = "adb-R58M12345-AbCdEf";
const IP: &str = "192.168.1.50";

fn harness(addr: SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1400.0, 1100.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        Default::default(),
                    );
                    a.settings_file = home.join(".buddy-settings.json");
                    // (nothing starts a real adb in these tests)
                    a.adb_start.set(false, None);
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn step(h: &mut Harness<'_, State>) {
    h.step();
    std::thread::sleep(Duration::from_millis(10));
}

fn until(
    h: &mut Harness<'_, State>,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(25),
            "not within 25 s: {what}\ndoctor: {:?}\nstatus: {:?}\nnote: {:?}",
            app(h)
                .wifi
                .doctor
                .diagnosis
                .as_ref()
                .map(|d| (&d.cause, &d.headline)),
            app(h).wifi.status,
            app(h).wifi.doctor.note
        );
        step(h);
    }
    step(h);
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn has_text(h: &Harness<'_, State>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

fn home(name: &str) -> PathBuf {
    let h = buddy_fake::scratch::shared(format!("buddy-doctor-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&h);
    std::fs::create_dir_all(&h).unwrap();
    h
}

fn lan(gateway: bool) -> Snapshot {
    Snapshot {
        ifaces: vec![Iface {
            name: "wlan0".into(),
            label: String::new(),
            kind: IfaceKind::Wifi,
            addrs: vec![],
            gateway_serves: false,
            ssid: Some("home-wifi".into()),
        }],
        routes: vec![
            Route {
                iface: "wlan0".into(),
                dest: "192.168.1.0".parse().unwrap(),
                prefix: 24,
                gateway: None,
            },
            // (a default route, so that the router is somebody)
            Route {
                iface: "wlan0".into(),
                dest: "0.0.0.0".parse().unwrap(),
                prefix: 0,
                gateway: gateway.then(|| "192.168.1.1".parse().unwrap()),
            },
        ],
        ..Default::default()
    }
}

fn open_doctor(h: &mut Harness<'_, State>, phone: Option<String>) {
    until(h, "the first frames", |h| {
        !app(h).devices.is_empty() || true
    });
    let a = app_mut(h);
    axross_android_buddy::ui::doctor::open_for(a, phone);
    step(h);
}

fn known(addr: Option<&str>) -> KnownPhone {
    KnownPhone {
        serial: "R58M12345".into(),
        guid: Some(GUID.into()),
        model: "Pixel 8".into(),
        last_addr: addr.map(str::to_owned),
        reconnect: false,
        sdk: Some(34),
        ..Default::default()
    }
}

fn phone() -> Arc<Mutex<Phone>> {
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    Arc::new(Mutex::new(p))
}

/// What the window must show for a diagnosis: its link and TLS lines, its
/// headline, and every step - a button for an action, the words for an
/// instruction - and at least one of them.
fn assert_actionable(h: &Harness<'_, State>, d: &doctor::Diagnosis) {
    assert!(has_text(h, "Wireless debugging (adb connection):"), "{d:?}");
    assert!(has_text(h, &d.headline), "headline {d:?}");
    assert!(has_text(h, "Next:"), "{d:?}");
    assert!(!d.steps.is_empty());
    for s in &d.steps {
        match s {
            Step::Do { label, .. } => {
                assert!(
                    h.query_all_by_role_and_label(egui::accesskit::Role::Button, label.as_str())
                        .next()
                        .is_some(),
                    "no button {label:?} for {:?}",
                    d.cause
                );
            }
            Step::Say(t) => {
                let head: String = t.chars().take(40).collect();
                assert!(has_text(h, &head), "instruction {head:?} for {:?}", d.cause);
            }
        }
    }
    // never a bare error: the error style's marker is not on this page
    assert!(!has_text(h, "Error:"), "{d:?}");
}

#[test]
fn every_failure_mode_shows_a_button_or_exact_words() {
    let _turn = turn();
    let f = FakeServer::start();
    let mut h = harness(f.addr, home("modes"));
    open_doctor(&mut h, None);
    let a: SocketAddr = format!("{IP}:37123").parse().unwrap();
    let old: SocketAddr = format!("{IP}:41000").parse().unwrap();
    let mut modes: Vec<(&str, Facts, Cause)> = Vec::new();
    let b = Facts::blank;
    let mut x = b();
    x.server_error = Some("connection refused".into());
    modes.push(("the adb server died", x, Cause::ServerDown));
    let mut x = b();
    x.sdk = Some(29);
    modes.push(("Android 10", x, Cause::AndroidTooOld));
    let mut x = b();
    x.link = LinkKind::BluetoothNet;
    modes.push(("Bluetooth tethering", x, Cause::OwnNetwork));
    let mut x = b();
    x.link = LinkKind::Hotspot;
    x.tls_absent_here = true;
    modes.push(("the phone's hotspot, checked", x, Cause::OwnNetwork));
    let mut x = b();
    x.target = Some(old);
    x.target_probe = Some(Probe::Refused);
    modes.push(("Wireless debugging off", x, Cause::WirelessDebuggingOff));
    let mut x = b();
    x.target = Some(old);
    x.target_probe = Some(Probe::Refused);
    x.connect_services = vec![a];
    x.announced_probe = Some(Probe::Tls);
    x.connect_error = Some("failed to connect: Connection refused".into());
    modes.push(("the port changed", x, Cause::PortChanged));
    let mut x = b();
    x.connect_services = vec![a];
    x.announced_probe = Some(Probe::Tls);
    x.connect_error = Some("failed to authenticate to x".into());
    modes.push(("the pairing is lost", x, Cause::PairingLost));
    let mut x = b();
    x.mdns = MdnsFact::Unavailable("ERROR: mdns discovery disabled".into());
    modes.push(("mDNS does not work", x, Cause::MdnsNotWorking));
    let mut x = b();
    x.os = Os::Windows;
    x.adb_path = Some("C:\\platform-tools\\adb.exe".into());
    x.target = Some(a);
    x.target_probe = Some(Probe::Tls);
    modes.push(("a Windows firewall", x, Cause::FirewallBlocksMdns));
    let mut x = b();
    x.os = Os::Mac;
    x.target = Some(a);
    x.target_probe = Some(Probe::Tls);
    modes.push(("a macOS firewall", x, Cause::FirewallBlocksMdns));
    let mut x = b();
    x.target = Some(a);
    x.target_probe = Some(Probe::Silent);
    x.gateway = Gateway::Reachable;
    modes.push(("client isolation", x, Cause::ClientIsolation));
    let mut x = b();
    x.target = Some(a);
    x.target_probe = Some(Probe::Unreachable("no route".into()));
    x.gateway = Gateway::Unreachable;
    modes.push(("not on the network", x, Cause::NoRoute));
    let mut x = b();
    x.connect_error = Some("timed out".into());
    modes.push(("a time-out", x, Cause::TimedOut));
    let mut x = b();
    x.pairing_open = true;
    modes.push(("a pairing dialog open", x, Cause::PairingOpen));
    let mut x = b();
    x.connect_services = vec![a];
    x.announced_probe = Some(Probe::Tls);
    modes.push(("ready to connect", x, Cause::Ready));
    for (what, facts, cause) in modes {
        app_mut(&mut h).wifi.doctor.set_facts(facts);
        step(&mut h);
        step(&mut h);
        let d = app(&h).wifi.doctor.diagnosis.clone().unwrap();
        assert_eq!(d.cause, cause, "{what}");
        assert_actionable(&h, &d);
    }
}

#[test]
fn the_exact_words_of_the_firewall_and_the_phones_menu_are_on_screen() {
    let _turn = turn();
    let f = FakeServer::start();
    let mut h = harness(f.addr, home("words"));
    open_doctor(&mut h, None);
    let a: SocketAddr = format!("{IP}:37123").parse().unwrap();
    let mut x = Facts::blank();
    x.os = Os::Windows;
    x.adb_path = Some("C:\\platform-tools\\adb.exe".into());
    x.target = Some(a);
    x.target_probe = Some(Probe::Tls);
    app_mut(&mut h).wifi.doctor.set_facts(x.clone());
    step(&mut h);
    assert!(has_text(&h, "netsh advfirewall firewall add rule"));
    assert!(has_text(&h, "C:\\platform-tools\\adb.exe"));
    x.os = Os::Mac;
    app_mut(&mut h).wifi.doctor.set_facts(x);
    step(&mut h);
    assert!(has_text(&h, "socketfilterfw --add"));
    let mut x = Facts::blank();
    x.target = Some(a);
    x.target_probe = Some(Probe::Refused);
    app_mut(&mut h).wifi.doctor.set_facts(x);
    step(&mut h);
    assert!(has_text(&h, "Developer options → Wireless debugging"));
}

#[test]
fn wireless_debugging_off_is_noticed_when_it_comes_on() {
    let _turn = turn();
    tlsprobe::set_override(&format!("{IP}:37123"), Some(Probe::Tls));
    tlsprobe::set_override(&format!("{IP}:41000"), Some(Probe::Refused));
    set_override(Some(lan(false)));
    let f = FakeServer::start();
    f.wifi_phone(GUID, IP, 37123, phone());
    f.set_paired(GUID, true);
    f.set_advertise(GUID, false);
    let mut h = harness(f.addr, home("off"));
    app_mut(&mut h)
        .settings
        .wifi_phones
        .push(known(Some(&format!("{IP}:41000"))));
    open_doctor(&mut h, Some(GUID.to_owned()));
    until(&mut h, "the reading", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::WirelessDebuggingOff)
    });
    let d = app(&h).wifi.doctor.diagnosis.clone().unwrap();
    assert_actionable(&h, &d);
    assert!(has_text(&h, "Developer options → Wireless debugging"));
    // "Watch for it", then the phone switches it on: found by itself
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Watch for it")
        .click_accesskit();
    step(&mut h);
    assert!(app(&h).wifi.doctor.watching);
    f.set_advertise(GUID, true);
    until(&mut h, "Wireless debugging noticed", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| matches!(d.cause, Cause::Ready | Cause::PortChanged))
    });
    assert!(!app(&h).wifi.doctor.watching, "the watch ended");
    assert!(has_text(&h, "Wireless debugging is on now"));
    assert!(has_text(&h, &format!("Connect to {IP}:37123")));
    // and the button connects, encrypted, with the checks of any connect
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        format!("Connect to {IP}:37123").as_str(),
    )
    .click_accesskit();
    until(&mut h, "connected", |h| {
        app(h)
            .devices
            .iter()
            .any(|e| e.serial.contains(IP) && e.state.usable())
    });
    tlsprobe::set_override(&format!("{IP}:37123"), None);
    tlsprobe::set_override(&format!("{IP}:41000"), None);
    set_override(None);
}

#[test]
fn a_port_that_moved_is_found_by_mdns_and_one_button_connects() {
    let _turn = turn();
    tlsprobe::set_override(&format!("{IP}:37999"), Some(Probe::Tls));
    tlsprobe::set_override(&format!("{IP}:41000"), Some(Probe::Refused));
    set_override(Some(lan(false)));
    let f = FakeServer::start();
    f.wifi_phone(GUID, IP, 37999, phone());
    f.set_paired(GUID, true);
    let mut h = harness(f.addr, home("moved"));
    app_mut(&mut h)
        .settings
        .wifi_phones
        .push(known(Some(&format!("{IP}:41000"))));
    // the earlier connect to the old port failed
    app_mut(&mut h).wifi.status = Some((
        format!("failed to connect to '{IP}:41000': Connection refused"),
        true,
    ));
    open_doctor(&mut h, Some(GUID.to_owned()));
    until(&mut h, "the reading", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::PortChanged)
    });
    assert!(has_text(&h, "The port changed"));
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        format!("Connect to {IP}:37999").as_str(),
    )
    .click_accesskit();
    until(&mut h, "connected at the new port", |h| {
        app(h)
            .devices
            .iter()
            .any(|e| e.serial.contains(IP) && e.state.usable())
    });
    tlsprobe::set_override(&format!("{IP}:37999"), None);
    tlsprobe::set_override(&format!("{IP}:41000"), None);
    set_override(None);
}

#[test]
fn a_lost_pairing_is_diagnosed_and_pair_again_opens_the_pairing() {
    let _turn = turn();
    tlsprobe::set_override(&format!("{IP}:37123"), Some(Probe::Tls));
    set_override(Some(lan(false)));
    let f = FakeServer::start();
    f.wifi_phone(GUID, IP, 37123, phone());
    // (unpaired on the phone: "Forget" under Paired devices)
    f.set_paired(GUID, false);
    let mut h = harness(f.addr, home("lost"));
    app_mut(&mut h)
        .settings
        .wifi_phones
        .push(known(Some(&format!("{IP}:37123"))));
    open_doctor(&mut h, Some(GUID.to_owned()));
    until(&mut h, "ready", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::Ready)
    });
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        format!("Connect to {IP}:37123").as_str(),
    )
    .click_accesskit();
    until(&mut h, "the connect's error", |h| {
        app(h).wifi.status.as_ref().is_some_and(|s| s.1)
    });
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Check again")
        .click_accesskit();
    until(&mut h, "the pairing lost", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::PairingLost)
    });
    assert!(has_text(&h, "Pair device with pairing code"));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Pair again")
        .click_accesskit();
    step(&mut h);
    assert_eq!(app(&h).wifi.tab, WifiTab::Code, "the pairing tab opened");
    tlsprobe::set_override(&format!("{IP}:37123"), None);
    set_override(None);
}

#[test]
fn mdns_that_does_not_work_offers_both_backends_and_the_address() {
    let _turn = turn();
    set_override(Some(lan(false)));
    let f = FakeServer::start();
    f.wifi_phone(GUID, IP, 37123, phone());
    f.set_mdns(MdnsMode::Off);
    let mut h = harness(f.addr, home("mdns"));
    open_doctor(&mut h, None);
    until(&mut h, "the reading", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::MdnsNotWorking)
    });
    let d = app(&h).wifi.doctor.diagnosis.clone().unwrap();
    assert_actionable(&h, &d);
    assert!(has(&h, "Restart adb with its own mDNS (openscreen)"));
    assert!(has(
        &h,
        "Restart adb with the system's mDNS (Bonjour/Avahi)"
    ));
    // a backend restart that cannot run (no adb program in this sandbox's
    // settings) says what to do instead - never a bare failure
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "Restart adb with its own mDNS (openscreen)",
    )
    .click_accesskit();
    until(&mut h, "the restart's word", |h| {
        app(h)
            .wifi
            .doctor
            .note
            .as_deref()
            .is_some_and(|n| n.contains("the adb program was not found"))
    });
    // the address typed by hand is the way without mDNS
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "Type the phone's address and port",
    )
    .click_accesskit();
    step(&mut h);
    assert_eq!(app(&h).wifi.tab, WifiTab::Known);
    set_override(None);
}

#[test]
fn a_dead_adb_server_is_diagnosed_and_retried_with_growing_pauses() {
    let _turn = turn();
    // an address nothing listens at
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let mut h = harness(dead, home("dead"));
    open_doctor(&mut h, None);
    until(&mut h, "the reading", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::ServerDown)
    });
    let d = app(&h).wifi.doctor.diagnosis.clone().unwrap();
    assert_actionable(&h, &d);
    assert!(has(&h, "Start the adb server again"));
    // it is retried by itself, and the pause grows
    assert!(app(&h).wifi.doctor.watching);
    assert!(has_text(&h, "Looking again in"));
    use axross_android_buddy::ui::doctor::watch_pause;
    let p: Vec<u64> = (0..7).map(|t| watch_pause(t).as_secs()).collect();
    assert_eq!(p, vec![2, 4, 8, 16, 30, 30, 30]);
    // the button: no adb program to start here, and it says what to run
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Start the adb server again")
        .click_accesskit();
    until(&mut h, "the restart's word", |h| {
        app(h)
            .wifi
            .doctor
            .note
            .as_deref()
            .is_some_and(|n| n.contains("the adb program was not found"))
    });
    // (the word says what to run, and no adb of this machine started)
    let note = app(&h).wifi.doctor.note.clone().unwrap();
    assert!(note.contains("adb start-server"), "{note}");
    assert!(!note.contains("runs again"), "{note}");
    assert_eq!(buddy_fastboot::run::violations(), 0);
}

#[test]
fn client_isolation_is_told_from_a_router_that_is_down_and_offers_the_hotspot() {
    let _turn = turn();
    // the phone does not answer, the router does
    tlsprobe::set_override(
        &format!("{IP}:37123"),
        Some(Probe::Unreachable("no answer".into())),
    );
    tlsprobe::set_override("192.168.1.1:80", Some(Probe::Refused));
    set_override(Some(lan(true)));
    let f = FakeServer::start();
    f.wifi_phone(GUID, IP, 37123, phone());
    f.set_advertise(GUID, false);
    let mut h = harness(f.addr, home("isolation"));
    app_mut(&mut h)
        .settings
        .wifi_phones
        .push(known(Some(&format!("{IP}:37123"))));
    open_doctor(&mut h, Some(GUID.to_owned()));
    until(&mut h, "client isolation", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::ClientIsolation)
    });
    let d = app(&h).wifi.doctor.diagnosis.clone().unwrap();
    assert_actionable(&h, &d);
    assert!(has_text(&h, "AP/client isolation"));
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "Use the phone's hotspot instead",
    )
    .click_accesskit();
    step(&mut h);
    assert_eq!(app(&h).wifi.tab, WifiTab::NoWifi);
    // the router down too: another words, another way
    tlsprobe::set_override("192.168.1.1:80", Some(Probe::Unreachable("x".into())));
    tlsprobe::set_override("192.168.1.1:443", Some(Probe::Unreachable("x".into())));
    tlsprobe::set_override("192.168.1.1:53", Some(Probe::Unreachable("x".into())));
    app_mut(&mut h).wifi.tab = WifiTab::Doctor;
    app_mut(&mut h).wifi.doctor.want_read = true;
    until(&mut h, "not on the network", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::NoRoute)
    });
    assert!(has_text(&h, "Join the Wi-Fi network the phone is on"));
    for p in [
        "192.168.1.1:80",
        "192.168.1.1:443",
        "192.168.1.1:53",
        &format!("{IP}:37123"),
    ] {
        tlsprobe::set_override(p, None);
    }
    set_override(None);
}

#[test]
fn a_phones_own_network_says_why_and_offers_the_older_way_only_after_the_check() {
    let _turn = turn();
    // Bluetooth tethering: nothing speaks TLS there
    let bt = Snapshot {
        ifaces: vec![Iface {
            name: "bnep0".into(),
            label: String::new(),
            kind: IfaceKind::Bluetooth,
            addrs: vec![],
            gateway_serves: false,
            ssid: None,
        }],
        routes: vec![Route {
            iface: "bnep0".into(),
            dest: "192.168.44.0".parse().unwrap(),
            prefix: 24,
            gateway: None,
        }],
        ..Default::default()
    };
    set_override(Some(bt));
    tlsprobe::set_override("192.168.44.1:5555", Some(Probe::Plain));
    let f = FakeServer::start();
    let mut h = harness(f.addr, home("own"));
    app_mut(&mut h).wifi.doctor.addr = "192.168.44.1:5555".into();
    // (a finding is stored for a phone: the one the older-way tab named)
    until(&mut h, "the first frames", |h| {
        !app(h).devices.is_empty() || true
    });
    axross_android_buddy::ui::doctor::open_for_subject(
        app_mut(&mut h),
        None,
        Some("R58M12345".into()),
    );
    step(&mut h);
    until(&mut h, "the reading", |h| {
        app(h)
            .wifi
            .doctor
            .diagnosis
            .as_ref()
            .is_some_and(|d| d.cause == Cause::OwnNetwork && d.link == LinkKind::BluetoothNet)
    });
    assert!(has_text(
        &h,
        "Wireless debugging does not run on the phone's own network"
    ));
    assert!(
        has_text(&h, "Wi-Fi client"),
        "the reason, from the platform"
    );
    // the check ran (this reading): the older way is now a button
    assert!(has(&h, "Use adb tcpip (not encrypted)"));
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "Use adb tcpip (not encrypted)",
    )
    .click_accesskit();
    step(&mut h);
    assert_eq!(app(&h).wifi.tab, WifiTab::Tcpip);
    tlsprobe::set_override("192.168.44.1:5555", None);
    set_override(None);
}

#[test]
fn an_opted_in_phone_that_can_use_tls_now_is_offered_the_switch() {
    let _turn = turn();
    set_override(Some(lan(false)));
    let f = FakeServer::start();
    let mut h = harness(f.addr, home("propose"));
    // an Android 14 phone that was reached with adb tcpip (opted in), on Wi-Fi now
    let mut k = known(Some(&format!("{IP}:5555")));
    k.guid = None;
    k.tcpip = true;
    k.plain_ok = true;
    app_mut(&mut h).settings.wifi_phones.push(k);
    until(&mut h, "the first frames", |h| {
        !app(h).devices.is_empty() || true
    });
    axross_android_buddy::ui::wifi::open(app_mut(&mut h));
    app_mut(&mut h).wifi.tab = WifiTab::Known;
    step(&mut h);
    step(&mut h);
    assert!(has_text(&h, "can use Wireless debugging now"));
    assert!(has(&h, "Switch to Wireless debugging (pair it)"));
    assert!(
        has(&h, "Connection doctor"),
        "the phone's own doctor button"
    );
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "Switch to Wireless debugging (pair it)",
    )
    .click_accesskit();
    step(&mut h);
    assert_eq!(app(&h).wifi.tab, WifiTab::Code);
    // the phone's doctor button opens the doctor on this phone
    app_mut(&mut h).wifi.tab = WifiTab::Known;
    step(&mut h);
    // (the tab's own label is a button of that name too: the phone's is the last)
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Connection doctor")
        .last()
        .expect("the phone's button")
        .click_accesskit();
    step(&mut h);
    assert_eq!(app(&h).wifi.tab, WifiTab::Doctor);
    set_override(None);
}

#[test]
fn an_old_phone_remembered_from_before_the_opt_in_asks_for_it_with_the_warning() {
    let _turn = turn();
    set_override(Some(lan(false)));
    let f = FakeServer::start();
    let mut h = harness(f.addr, home("optin"));
    let mut k = known(Some(&format!("{IP}:5555")));
    k.guid = None;
    k.tcpip = true;
    k.plain_ok = false;
    k.sdk = Some(28);
    app_mut(&mut h).settings.wifi_phones.push(k);
    until(&mut h, "the first frames", |h| {
        !app(h).devices.is_empty() || true
    });
    axross_android_buddy::ui::wifi::open(app_mut(&mut h));
    app_mut(&mut h).wifi.tab = WifiTab::Known;
    step(&mut h);
    step(&mut h);
    assert!(has_text(&h, "not connected again by itself"));
    assert!(has_text(&h, "NOT encrypted"), "the honest warning");
    assert!(has_text(&h, "API 28"));
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "Allow adb tcpip for this phone (not encrypted)",
    )
    .click_accesskit();
    step(&mut h);
    assert!(app(&h).settings.wifi_phones[0].plain_ok);
    // an Android 14 phone of the same kind is never offered the opt-in
    app_mut(&mut h).settings.wifi_phones[0].plain_ok = false;
    app_mut(&mut h).settings.wifi_phones[0].sdk = Some(34);
    step(&mut h);
    step(&mut h);
    assert!(!has(&h, "Allow adb tcpip for this phone (not encrypted)"));
    set_override(None);
}
