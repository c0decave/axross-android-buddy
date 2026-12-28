//! "No shared Wi-Fi?" in the real window, driven as a user would
//! (egui_kittest: clicks on accessibility names) against the fake server:
//! the tab, the steps per system, Detect phone network, the chosen network
//! and its address, Connect - and the clear words when it cannot (no route,
//! nothing listening) - every step within the freeze rule's budgets.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const STEP_WALL: Duration = Duration::from_millis(250);
const STEP_CPU: Duration = Duration::from_millis(50);

fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write into, a clock id libc defines
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0);
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    axross_android_buddy::tlsprobe::set_override(
        "*",
        Some(axross_android_buddy::tlsprobe::Probe::Plain),
    );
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

fn step(h: &mut Harness<'_, State>, n: &mut u32) {
    let t = Instant::now();
    let cpu = thread_cpu();
    h.step();
    let (wall, cpu) = (t.elapsed(), thread_cpu().saturating_sub(cpu));
    *n += 1;
    if *n > 3 {
        assert!(wall < STEP_WALL, "step {n} took {wall:?}");
        assert!(cpu < STEP_CPU, "step {n} used {cpu:?} of CPU");
    }
    std::thread::sleep(Duration::from_millis(10));
}

fn until(
    h: &mut Harness<'_, State>,
    n: &mut u32,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        step(h, n);
    }
    step(h, n);
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn has_text(h: &Harness<'_, State>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

fn bluetooth() -> Snapshot {
    Snapshot {
        ifaces: vec![Iface {
            name: "bnep0".into(),
            label: String::new(),
            kind: IfaceKind::Bluetooth,
            addrs: vec![],
            gateway_serves: false,
            ssid: None,
        }],
        routes: vec![
            Route {
                iface: "bnep0".into(),
                dest: "0.0.0.0".parse().unwrap(),
                prefix: 0,
                gateway: Some("192.168.44.1".parse().unwrap()),
            },
            Route {
                iface: "bnep0".into(),
                dest: "192.168.44.0".parse().unwrap(),
                prefix: 24,
                gateway: None,
            },
        ],
        ..Default::default()
    }
}

#[test]
fn the_no_shared_wifi_tab_guides_detects_and_connects() {
    // (the computer's network is the process's: this test holds its turn)
    static NET: Mutex<()> = Mutex::new(());
    let _net = NET.lock().unwrap_or_else(|e| e.into_inner());
    let _turn = axross_android_buddy::hostnet::Turn::exclusive();
    set_override(Some(bluetooth()));
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    p.wifi_ip = Some("192.168.44.1".into());
    let p = Arc::new(Mutex::new(p));
    let id = f.add("R58M12345", "device", p.clone());
    Adb::new(Server::new(f.addr).unwrap())
        .tcpip(
            &buddy_adb::Transport {
                serial: "R58M12345".into(),
                transport_id: Some(id),
            },
            5555,
            &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
        )
        .unwrap();
    let home = std::env::temp_dir().join(format!("buddy-btpan-gui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let mut h = harness(f.addr, home);
    let mut n = 0;
    // (the All phones page has the button)
    until(&mut h, &mut n, "the first frames", |h| {
        !app(h).devices.is_empty()
    });
    app_mut(&mut h).multi.open = true;
    until(&mut h, &mut n, "the button", |h| {
        has(h, "Connect over Wi-Fi…")
    });
    h.get_by_label("Connect over Wi-Fi…").click();
    until(&mut h, &mut n, "the window", |h| has(h, "No shared Wi-Fi?"));
    h.get_by_label("No shared Wi-Fi?").click();
    until(&mut h, &mut n, "the section", |h| {
        has(h, "Detect phone network")
    });
    // the steps, per system (the headers open to the system's own)
    assert!(has_text(&h, "Bluetooth tethering - on the phone"));
    assert!(has_text(&h, "Bluetooth - this computer (Linux)"));
    assert!(has_text(&h, "Bluetooth - this computer (Windows)"));
    assert!(has_text(&h, "Bluetooth - this computer (macOS)"));
    assert!(has_text(&h, "Wi-Fi hotspot"));
    assert!(has_text(
        &h,
        "Settings → Network & internet → Hotspot & tethering"
    ));
    // the first look runs by itself and offers - it does not connect
    until(&mut h, &mut n, "the reading", |h| {
        has_text(h, "probably the phone's network")
    });
    assert!(has_text(&h, "Bluetooth network (bnep0)"));
    assert!(has_text(&h, "192.168.44.1"));
    assert!(app(&h).devices.iter().all(|e| e.serial == "R58M12345"));
    // detect again by the button
    h.get_by_label("Detect phone network").click();
    step(&mut h, &mut n);
    until(&mut h, &mut n, "again", |h| {
        app(h).netlink.detecting.is_none() && has_text(h, "probably the phone's network")
    });
    // connect: the port typed (the phone listens on 5555)
    app_mut(&mut h).netlink.port = "5555".into();
    step(&mut h, &mut n);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Connect")
        .click_accesskit();
    until(&mut h, &mut n, "connected", |h| {
        has_text(h, "through the Bluetooth network")
    });
    assert!(
        app(&h)
            .devices
            .iter()
            .any(|e| e.serial == "192.168.44.1:5555")
    );
    // the phone's header says how it is connected
    assert!(
        axross_android_buddy::ui::netlink::label(app(&h), "192.168.44.1:5555")
            .starts_with("Bluetooth network")
    );
    // (a wrong port: the words of "Wireless debugging is off")
    app_mut(&mut h).netlink.port = "37999".into();
    app_mut(&mut h).netlink.addr = "192.168.44.1".into();
    step(&mut h, &mut n);
    h.get_by_label("Disconnect").click_accesskit();
    until(&mut h, &mut n, "gone", |h| {
        !app(h)
            .devices
            .iter()
            .any(|e| e.serial == "192.168.44.1:5555")
    });
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Connect")
        .click_accesskit();
    until(&mut h, &mut n, "the error", |h| {
        has_text(h, "Wireless debugging is off")
    });
}
