//! "Connect over Wi-Fi…" in the real window, driven as a user would
//! (egui_kittest: clicks on accessibility names) against the fake server:
//! the button in the device list, the four tabs and their instructions,
//! the QR code, pairing by code, the phone's Wi-Fi row (signal, Disconnect),
//! the known phone, the tcpip warning - every step within the freeze
//! rule's budgets (wall clock and this thread's CPU time).
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const GUID: &str = "adb-R58M12345-AbCdEf";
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
    Harness::builder()
        .with_size([1400.0, 900.0])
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

/// One frame, within the budgets (the first frames build the fonts: not
/// counted).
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

#[test]
fn the_wifi_panel_pairs_shows_and_disconnects() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    let p = Arc::new(Mutex::new(p));
    f.wifi_phone(GUID, "192.168.1.20", 37123, p);
    f.open_pairing_code(GUID, 41001, "123456");
    let home = std::env::temp_dir().join(format!("buddy-wifi-gui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let mut h = harness(f.addr, home);
    let mut n = 0;
    until(&mut h, &mut n, "the button", |h| {
        has(h, "Connect over Wi-Fi…")
    });
    h.get_by_label("Connect over Wi-Fi…").click();
    until(&mut h, &mut n, "the window", |h| {
        has(h, "Connect over Wi-Fi")
    });
    for t in [
        "QR code",
        "Pairing code",
        "Known phones",
        "Older phones (adb tcpip)",
    ] {
        assert!(has(&h, t), "tab {t}");
    }
    // the QR tab: the menu path, the code, a new one on request
    until(&mut h, &mut n, "a QR code", |h| app(h).wifi.qr.is_some());
    assert!(has_text(&h, "Pair device with QR code"));
    assert!(has(&h, "New QR code"));
    let first = app(&h).wifi.qr.as_ref().unwrap().name.clone();
    h.get_by_label("New QR code").click_accesskit();
    step(&mut h, &mut n);
    step(&mut h, &mut n);
    assert_ne!(app(&h).wifi.qr.as_ref().unwrap().name, first);

    // the code tab: typed, paired, connected (pressed as a screen reader
    // does: the dialog of the design may reach below the window)
    h.get_by_label("Pairing code").click_accesskit();
    until(&mut h, &mut n, "the code tab", |h| {
        has(h, "IP address & port")
    });
    assert!(has_text(&h, "Pair device with pairing code"));
    app_mut(&mut h).wifi.pair_addr = "192.168.1.20:41001".into();
    app_mut(&mut h).wifi.pair_code = "123456".into();
    step(&mut h, &mut n);
    h.get_by_label("Pair").click_accesskit();
    // (0.2.0: the phones' rows - Wi-Fi, the signal, Disconnect - are on
    // the All phones page)
    app_mut(&mut h).multi.open = true;
    until(&mut h, &mut n, "paired and connected", |h| {
        has_text(h, "Paired with") && h.query_all_by_label("Disconnect").next().is_some()
    });
    assert!(app(&h).wifi.pair_code.is_empty());
    // the device list: Wi-Fi, and the signal once the phone is open
    until(&mut h, &mut n, "the signal", |h| {
        has_text(h, "good, -58 dBm")
    });

    // known phones: remembered, with its switches
    h.get_by_label("Known phones").click();
    until(&mut h, &mut n, "the known phone", |h| {
        has(h, "Reconnect when it drops") && has(h, "Forget")
    });
    assert!(has_text(&h, "connected over Wi-Fi"));

    // the tcpip tab warns before anything
    h.get_by_label("Older phones (adb tcpip)").click();
    until(&mut h, &mut n, "the warning", |h| {
        has_text(
            h,
            "accepts ADB connections on this port from the whole network",
        )
    });

    // Disconnect (the phone table's; pressed as a screen reader does: the
    // Wi-Fi window lies over the table)
    h.query_all_by_label("Disconnect")
        .next()
        .unwrap()
        .click_accesskit();
    until(&mut h, &mut n, "disconnected", |h| {
        !app(h).devices.iter().any(|e| e.serial.contains(GUID))
    });
    assert!(has_text(&h, "Disconnected."));
    // and closed: the QR code and the follower go
    let ctx = h.ctx.clone();
    axross_android_buddy::ui::wifi::close(app_mut(&mut h), &ctx);
    until(&mut h, &mut n, "closed", |h| !has(h, "Known phones"));
    assert!(app(&h).wifi.qr.is_none());
}
