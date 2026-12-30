//! The encrypted connection through the program's own window and supervisor:
//! a paired phone on a plaintext link (`adb tcpip`), the fake companion's
//! relay, a fake adbd behind it. The window brings the relay up by itself,
//! goes over to it, marks every page, shuts the network connection, and after
//! a Stop on the phone stays down until the user acts.
#![cfg(unix)]

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::linksec::{
    CARRIER_TEXT, OVER_ADB_MARK, SEALED_CHIP, SEALED_STRIP, Security,
};
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::relay::{State as Relay, Step};
use axross_android_buddy::ui::wifi::Gate;
use buddy_adb::{Adb, Server};
use buddy_companion::relay::end::EndReason;
use buddy_companion::relay::supervisor::{Blocked, Stage};
use buddy_fake::{FakeCompanion, FakeIdentity, FakeRelay, FakeServer, Phone};
use common::reach::unreachable;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const CARRIER: &str = "192.168.1.50:5555";
const PHONE: &str = "R58M12345";
const CARD: &str = "This phone's connection is not encrypted";
const CONTINUE: &str = "Continue anyway (this phone, this session)";
const BRING_UP: &str = "Bring up the encrypted connection";

/// (the address, the key and the policy table are the process's)
static ONE: Mutex<()> = Mutex::new(());

fn tmp(name: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-relay-gui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn env_dirs() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let d = tmp("env");
        // SAFETY: once, before any worker of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_STATE_DIR", d.join("state"));
            std::env::set_var("BUDDY_CONFIG_DIR", d.join("config"));
            std::env::set_var("BUDDY_COMPANION_UNPINNED", "1");
        }
    });
}

fn buddy_key() -> &'static buddy_companion::secure::BuddyKey {
    static KEY: OnceLock<buddy_companion::secure::BuddyKey> = OnceLock::new();
    KEY.get_or_init(|| {
        let key = buddy_companion::secure::BuddyKey::generate();
        let path = axross_android_buddy::settings::path().with_file_name("companion-key.pk8");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, buddy_companion::secure::hex(key.to_pkcs8())).unwrap();
        key
    })
}

fn lan() -> Snapshot {
    Snapshot {
        ifaces: vec![Iface {
            name: "wlan0".into(),
            label: String::new(),
            kind: IfaceKind::Wifi,
            addrs: vec![],
            gateway_serves: false,
            ssid: Some("home-wifi".into()),
        }],
        routes: vec![Route {
            iface: "wlan0".into(),
            dest: "192.168.1.0".parse().unwrap(),
            prefix: 24,
            gateway: None,
        }],
        ..Default::default()
    }
}

struct World {
    h: Harness<'static, State>,
    relay: FakeRelay,
    front: FakeServer,
    /// The phone as it is behind the relay.
    inner: Arc<Mutex<Phone>>,
    carrier: Arc<Mutex<Phone>>,
    carrier_key: DeviceKey,
    _behind: FakeServer,
    _adbd: buddy_fake::adbd::FakeAdbd,
}

fn a_phone(companion: FakeCompanion) -> Phone {
    let mut p = Phone::new("Pixel_8").with_companion(companion);
    p.props.insert("ro.serialno".into(), PHONE.into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    p.abstract_sockets.insert("axross-companion".into());
    p
}

fn world(name: &str, switch: bool) -> World {
    env_dirs();
    set_override(Some(lan()));
    axross_android_buddy::tlsprobe::set_override(
        "*",
        Some(axross_android_buddy::tlsprobe::Probe::Plain),
    );
    buddy_companion::secure::set_policy(CARRIER, None);
    buddy_companion::secure::set_enforcing(false);
    let key = buddy_key().public();
    let identity = FakeIdentity::ed25519();
    let pin = buddy_companion::secure::PublicKey::from_parts(
        identity.alg(),
        &buddy_fake::secure::hex(&identity.public()),
    )
    .unwrap()
    .to_pin_string();
    let companion = || FakeCompanion {
        identity: Some(identity.clone()),
        enforce_pin: true,
        paired_buddy: Some((key.alg().name().into(), key.bytes().to_vec())),
        ..FakeCompanion::new()
    };
    // the phone behind the relay: what its adbd serves
    let inner = Arc::new(Mutex::new(a_phone(companion())));
    let behind = FakeServer::start_direct();
    behind.add(PHONE, "device", inner.clone());
    let adbd = buddy_fake::adbd::FakeAdbd::start(
        buddy_fake::adbd::Greeting::Auth,
        buddy_fake::relaypath::backend(behind.addr, &inner),
    )
    .unwrap();
    let relay = FakeRelay::new(adbd.addr());
    relay.set_switch(switch);
    let mut c = companion();
    c.relay = Some(relay.clone());
    // the phone as the network reaches it
    let carrier = Arc::new(Mutex::new(a_phone(c)));
    let front = FakeServer::start_direct();
    front.add(CARRIER, "device", carrier.clone());
    front.expect_connect("127.0.0.1:*", inner.clone());
    let addr = front.addr;
    let home = tmp(name);
    let mut h: Harness<'static, State> = Harness::builder()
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
                    a.settings_file = home.join("settings.json");
                    a.settings.companion_pins.insert(PHONE.into(), pin.clone());
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    step(&mut h);
    until(&mut h, "the phone is listed", |a| {
        a.devices.iter().any(|e| e.serial == CARRIER)
    });
    let carrier_key = app(&h)
        .devices
        .iter()
        .find(|e| e.serial == CARRIER)
        .map(DeviceKey::of)
        .unwrap();
    app_mut(&mut h).selected = Some(carrier_key.clone());
    World {
        h,
        relay,
        front,
        inner,
        carrier,
        carrier_key,
        _behind: behind,
        _adbd: adbd,
    }
}

/// One frame; it must not block (the freeze rule).
fn step(h: &mut Harness<'_, State>) {
    let t = Instant::now();
    h.step();
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "a frame took {:?}",
        t.elapsed()
    );
    std::thread::sleep(Duration::from_millis(10));
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn until(h: &mut Harness<'_, State>, what: &str, mut done: impl FnMut(&App) -> bool) {
    let t = Instant::now();
    while !done(app(h)) {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}: {:?}",
            app(h).relay.snapshot(PHONE)
        );
        step(h);
    }
    for _ in 0..3 {
        step(h);
    }
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        step(h);
    }
}

fn has_text(h: &Harness<'_, State>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

fn click(h: &mut Harness<'_, State>, label: &str) {
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, label)
        .next()
        .unwrap_or_else(|| panic!("no button {label:?}"))
        .click();
    steps(h, 3);
}

fn state_of(a: &App) -> Relay {
    axross_android_buddy::ui::relay::words_for(a, CARRIER).state
}

fn sealed_selected(a: &App) -> bool {
    a.selected
        .as_ref()
        .is_some_and(|k| axross_android_buddy::ui::wifi::security(a, &k.serial) == Security::Sealed)
}

fn goto(w: &mut World, tab: Tab) {
    let k = app(&w.h).selected.clone().unwrap();
    app_mut(&mut w.h).sessions.get_mut(&k).unwrap().tab = tab;
    steps(&mut w.h, 4);
}

#[test]
fn the_window_brings_it_up_marks_every_page_and_stays_down_after_stop() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("up", true);
    until(&mut w.h, "the relay is up and shown", sealed_selected);
    let sealed = app(&w.h).selected.clone().unwrap();
    assert!(sealed.serial.starts_with("127.0.0.1:"));
    assert_eq!(state_of(app(&w.h)), Relay::On);
    // every page: no question, the chip, the strip, never the "in the clear" mark
    for tab in Tab::ALL {
        goto(&mut w, tab);
        assert!(!has_text(&w.h, CARD), "{tab:?} asks");
        assert!(!has_text(&w.h, OVER_ADB_MARK), "{tab:?}");
        assert!(has_text(&w.h, SEALED_CHIP), "{tab:?} has no chip");
        if tab != Tab::Boot {
            assert!(has_text(&w.h, SEALED_STRIP), "{tab:?} has no strip");
        }
    }
    until(&mut w.h, "the files are listed over it", |a| {
        a.sessions.get(&sealed).is_some_and(|s| s.device.is_some())
    });
    // the network connection under it carries nothing else
    let a = app(&w.h);
    assert_eq!(
        axross_android_buddy::ui::wifi::gate(a, CARRIER),
        Gate::Carrier
    );
    assert!(!axross_android_buddy::linkgate::private_adb_ok(CARRIER));
    assert!(axross_android_buddy::linkgate::private_adb_ok(
        &sealed.serial
    ));
    let carrier_key = w.carrier_key.clone();
    app_mut(&mut w.h).selected = Some(carrier_key.clone());
    steps(&mut w.h, 5);
    app_mut(&mut w.h)
        .sessions
        .get_mut(&carrier_key)
        .unwrap()
        .tab = Tab::Files;
    steps(&mut w.h, 5);
    assert!(has_text(&w.h, CARRIER_TEXT));
    assert!(!has_text(&w.h, CONTINUE));
    click(&mut w.h, "Go to the encrypted connection");
    assert!(sealed_selected(app(&w.h)));

    // Stop on the phone: down, held, the pages shut, nothing in the clear
    let opens = w.relay.opens();
    w.relay.end(EndReason::StoppedByUser);
    until(&mut w.h, "stopped", |a| state_of(a) == Relay::Stopped);
    steps(&mut w.h, 300);
    assert_eq!(
        state_of(app(&w.h)),
        Relay::Stopped,
        "it came back by itself"
    );
    assert_eq!(w.relay.opens(), opens);
    assert_eq!(w.relay.sessions(), 0);
    assert!(!axross_android_buddy::linkgate::private_adb_ok(
        &sealed.serial
    ));
    assert_eq!(
        axross_android_buddy::ui::wifi::security(app(&w.h), &sealed.serial),
        Security::Plaintext
    );
    // the selection did not move to the clear connection
    assert_eq!(app(&w.h).selected.as_ref().unwrap().serial, sealed.serial);
    assert!(has_text(&w.h, "Stop was pressed on the phone."));
    assert_eq!(
        app(&w.h).settings.relay_held.get(PHONE).map(String::as_str),
        Some("stopped_by_user")
    );
    // the network connection asks again, as before the relay
    app_mut(&mut w.h).selected = Some(carrier_key.clone());
    steps(&mut w.h, 5);
    assert_eq!(
        axross_android_buddy::ui::wifi::gate(app(&w.h), CARRIER),
        Gate::Plain
    );
    assert!(has_text(&w.h, CARD));
    assert!(has_text(&w.h, BRING_UP));
    // the user asks for it again: it comes up
    click(&mut w.h, BRING_UP);
    click(&mut w.h, "Start again");
    until(&mut w.h, "up again", sealed_selected);
    assert!(app(&w.h).settings.relay_held.is_empty());
    let _ = (&w.front, &w.inner, &w.carrier);
}

#[test]
fn the_setup_goes_step_by_step_and_turning_off_returns_to_the_question() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("setup", false);
    goto(&mut w, Tab::Files);
    until(&mut w.h, "the switch is found off", |a| {
        state_of(a) == Relay::NotPossible
            && a.relay.snapshot(PHONE).is_some_and(|s| {
                axross_android_buddy::ui::relay::step_of(true, true, Some(&s.stage)) == Step::Switch
            })
    });
    assert!(has_text(&w.h, CARD));
    click(&mut w.h, BRING_UP);
    assert!(has_text(
        &w.h,
        "4. \"adb relay\" turned on in the app (now)"
    ));
    assert!(has_text(&w.h, "Only you can turn it on, there."));
    // the phone's user turns it on: the program sees it by itself
    w.carrier
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("relay", true);
    until(&mut w.h, "up", sealed_selected);
    assert!(has_text(&w.h, "Now: on, encrypted and verified"));
    // the Companion tab and the phone list say the same
    goto(&mut w, Tab::Companion);
    assert!(has_text(
        &w.h,
        "Encrypted connection: on, encrypted and verified."
    ));
    click(&mut w.h, "Turn off");
    until(&mut w.h, "off", |a| state_of(a) == Relay::Off);
    steps(&mut w.h, 30);
    assert_eq!(w.relay.sessions(), 0);
    assert_eq!(app(&w.h).settings.relay_off, [PHONE.to_owned()]);
    let carrier_key = w.carrier_key.clone();
    app_mut(&mut w.h).selected = Some(carrier_key);
    goto(&mut w, Tab::Files);
    assert!(has_text(&w.h, CARD), "the clear connection asks again");
    click(&mut w.h, BRING_UP);
    click(&mut w.h, "Turn on");
    until(&mut w.h, "up again", sealed_selected);
}

/// An answer given for the clear connection before the relay does not stand
/// after it: when the relay goes, the connection asks again.
#[test]
fn an_earlier_continue_anyway_is_not_a_way_back() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("ack", false);
    goto(&mut w, Tab::Files);
    until(&mut w.h, "the card", |a| {
        axross_android_buddy::ui::wifi::gate(a, CARRIER) == Gate::Plain
    });
    steps(&mut w.h, 5);
    click(&mut w.h, CONTINUE);
    assert_eq!(
        axross_android_buddy::ui::wifi::gate(app(&w.h), CARRIER),
        Gate::Open
    );
    w.carrier
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("relay", true);
    axross_android_buddy::ui::relay::turn_on(app_mut(&mut w.h), PHONE);
    until(&mut w.h, "up", sealed_selected);
    w.relay.end(EndReason::SwitchedOff);
    until(&mut w.h, "stopped", |a| state_of(a) == Relay::Stopped);
    until(&mut w.h, "asks again", |a| {
        axross_android_buddy::ui::wifi::gate(a, CARRIER) == Gate::Plain
    });
    assert!(!axross_android_buddy::linkgate::private_adb_ok(CARRIER));
}

/// Every control of the setup, the cards and the marked pages is in reach at
/// 100, 125 and 150 % in the default window, and in the smallest one.
#[test]
fn the_relay_s_screens_keep_every_control_in_reach_at_every_scale() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("layout", false);
    goto(&mut w, Tab::Files);
    until(&mut w.h, "the switch is found off", |a| {
        state_of(a) == Relay::NotPossible
            && a.relay
                .snapshot(PHONE)
                .is_some_and(|s| s.relay_serial.is_none())
            && axross_android_buddy::ui::wifi::gate(a, CARRIER) == Gate::Plain
    });
    reachable(&mut w, "the plain card");
    resize(&mut w, [1400.0, 1100.0]);
    click(&mut w.h, BRING_UP);
    reachable(&mut w, "the setup at the switch");
    w.carrier
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("relay", true);
    resize(&mut w, [1400.0, 1100.0]);
    until(&mut w.h, "up", sealed_selected);
    reachable(&mut w, "the setup when on");
    app_mut(&mut w.h).relay.setup = None;
    for tab in [Tab::Files, Tab::Companion] {
        resize(&mut w, [1400.0, 1100.0]);
        goto(&mut w, tab);
        reachable(&mut w, "a sealed page");
    }
    resize(&mut w, [1400.0, 1100.0]);
    w.relay.end(EndReason::StoppedByUser);
    until(&mut w.h, "stopped", |a| state_of(a) == Relay::Stopped);
    reachable(&mut w, "the page of the stopped relay");
}

fn resize(w: &mut World, size: [f32; 2]) {
    w.h.set_size(size.into());
    steps(&mut w.h, 4);
}

fn reachable(w: &mut World, what: &str) {
    let mut bad = Vec::new();
    for (px, scale) in [
        ([1200.0, 780.0], 1.0_f32),
        ([1200.0, 780.0], 1.25),
        ([1200.0, 780.0], 1.5),
        ([720.0, 480.0], 1.0),
        ([720.0, 480.0], 1.5),
    ] {
        let size = [px[0] / scale, px[1] / scale];
        resize(w, size);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size.into());
        for b in unreachable(&mut w.h, screen) {
            bad.push(format!("{px:?} at {scale}: {b}"));
        }
    }
    assert!(bad.is_empty(), "{what}: out of reach:\n{}", bad.join("\n"));
}

/// What answers behind the relay names another serial number: it is never
/// marked sealed, and nothing of this phone's pages goes to it.
#[test]
fn another_phone_behind_the_relay_is_refused() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("other", true);
    w.inner
        .lock()
        .unwrap()
        .props
        .insert("ro.serialno".into(), "SOMEONE-ELSE".into());
    goto(&mut w, Tab::Files);
    let t = Instant::now();
    loop {
        step(&mut w.h);
        let s = app(&w.h).relay.snapshot(PHONE);
        assert!(!sealed_selected(app(&w.h)));
        assert_ne!(state_of(app(&w.h)), Relay::On);
        if matches!(
            s.map(|s| s.stage),
            Some(Stage::Blocked(Blocked::OtherPhone))
        ) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "never refused");
    }
    let s = app(&w.h).relay.snapshot(PHONE).unwrap();
    assert!(!axross_android_buddy::linkgate::private_adb_ok(
        &s.relay_serial.unwrap()
    ));
}
