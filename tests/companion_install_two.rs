//! Review 8, N8-L4: the companion installed on two phones at once. Each
//! install streams its own pin-checked bytes from memory (no copy file a
//! second install could rewrite or remove), each phone has its own "busy"
//! and its own result - and nothing is written to disk for an install (the
//! cache folder here cannot even be made).
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};

type State = Option<App>;

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        std::env::temp_dir(),
                        Default::default(),
                    )
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(&done) {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

#[test]
fn two_phones_get_the_companion_at_once_each_from_memory() {
    use axross_android_buddy::companion_get::{apk_name, sha256};
    use buddy_companion::setup::NEEDED_RELEASE;
    let base = buddy_fake::scratch::shared(format!("buddy-companion-two-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("apk")).unwrap();
    // a stand-in large enough that the two installs overlap
    let mut apk = b"PK\x03\x04".to_vec();
    apk.extend((0..8u32 << 20).map(|i| (i % 251) as u8));
    std::fs::write(base.join("apk").join(apk_name(NEEDED_RELEASE)), &apk).unwrap();
    // the cache folder cannot be made (a file is in its way): an install
    // writes nothing to disk
    std::fs::write(base.join("not-a-folder"), b"x").unwrap();
    let pin: String = sha256(&apk).iter().map(|b| format!("{b:02x}")).collect();
    // SAFETY: the one test of this binary; set before any worker reads them
    unsafe {
        std::env::set_var("BUDDY_COMPANION_TEST_PIN", &pin);
        std::env::set_var("BUDDY_COMPANION_APK_DIR", base.join("apk"));
        std::env::set_var("BUDDY_CACHE_DIR", base.join("not-a-folder"));
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
    }

    let f = FakeServer::start();
    let a = f.add_phone("TWO_A", Phone::new("Pixel_9"));
    let b = f.add_phone("TWO_B", Phone::new("Pixel_8"));
    let mut h = harness(f.addr);
    until(&mut h, "two phones listed and the bundle found", |app| {
        app.companion_bundle.is_some() && app.sessions.len() == 2
    });
    let mut keys: Vec<_> = h
        .state()
        .as_ref()
        .unwrap()
        .sessions
        .keys()
        .cloned()
        .collect();
    keys.sort_by(|x, y| x.serial.cmp(&y.serial));
    let (ka, kb) = (keys[0].clone(), keys[1].clone());
    assert_eq!(ka.serial, "TWO_A");
    // both opened, both on the Screen tab with the card
    for k in [&ka, &kb] {
        h.state_mut().as_mut().unwrap().selected = Some(k.clone());
        until(&mut h, "opened", |app| app.sessions[k].device.is_some());
        {
            let app = h.state_mut().as_mut().unwrap();
            let s = app.sessions.get_mut(k).unwrap();
            s.tab = Tab::Screen;
            let dev = s.device.clone().unwrap();
            s.screen.start(&app.jobs, k, &dev);
        }
        until(&mut h, "the card", |app| {
            app.sessions[k].screen.companion.is_some()
        });
        h.state_mut()
            .as_mut()
            .unwrap()
            .sessions
            .get_mut(k)
            .unwrap()
            .screen
            .stop();
    }
    // phone A answers slowly: its install still runs when B's starts
    f.phone(a).lock().unwrap().shell_delay_ms = 1500;

    // A's install, then B's
    h.state_mut().as_mut().unwrap().selected = Some(ka.clone());
    steps(&mut h, 3);
    h.get_by_label("Install from this download").click();
    steps(&mut h, 2);
    h.state_mut().as_mut().unwrap().selected = Some(kb.clone());
    steps(&mut h, 3);
    assert!(
        !h.get_by_label("Install from this download")
            .accesskit_node()
            .is_disabled(),
        "B's install is offered while A's runs"
    );
    h.get_by_label("Install from this download").click();
    steps(&mut h, 2);
    // back to A: still busy (B's install did not take A's "busy")
    h.state_mut().as_mut().unwrap().selected = Some(ka.clone());
    steps(&mut h, 3);
    assert!(
        f.phone(a).lock().unwrap().installed.is_empty(),
        "A was done too soon for this test"
    );
    assert!(
        h.get_by_label("Install from this download")
            .accesskit_node()
            .is_disabled(),
        "A's install button is enabled again while A's install runs"
    );
    assert!(h.query_by_label("Installing…").is_some());

    // both phones get the whole pinned APK, each card says so
    let t = Instant::now();
    loop {
        let done_a = f.phone(a).lock().unwrap().installed.len();
        let done_b = f.phone(b).lock().unwrap().installed.len();
        if done_a == 1 && done_b == 1 {
            break;
        }
        let errors: Vec<String> = h
            .query_all_by(|n| {
                n.value().is_some_and(|v| {
                    v.contains("folder") || v.contains("APK") || v.contains("grew")
                })
            })
            .filter_map(|n| n.accesskit_node().value())
            .collect();
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not both installed within 30 s (A {done_a}, B {done_b}); said: {errors:?}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(f.phone(a).lock().unwrap().installed[0] == apk);
    assert!(f.phone(b).lock().unwrap().installed[0] == apk);
    for k in [&ka, &kb] {
        h.state_mut().as_mut().unwrap().selected = Some(k.clone());
        let t = Instant::now();
        while h.query_by_label_contains("is installed").is_none() {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "{}'s card does not say it is installed",
                k.serial
            );
            h.step();
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    drop(h);
    let _ = std::fs::remove_dir_all(&base);
}
