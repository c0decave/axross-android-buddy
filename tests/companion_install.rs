//! The companion offered to a phone that has none: the Screen tab's card,
//! the install from the APK beside the program (checked against its pin
//! before anything touches the phone), a wrong APK never installed - and
//! no network access without the download's click.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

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
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn a_phone_without_the_companion_gets_it_from_the_bundled_apk_only_if_pinned() {
    use axross_android_buddy::companion_get::{REQUESTS, apk_name, sha256};
    use buddy_companion::setup::NEEDED_RELEASE;
    let base = std::env::temp_dir().join(format!("buddy-companion-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let good = base.join("good");
    let bad = base.join("bad");
    std::fs::create_dir_all(&good).unwrap();
    std::fs::create_dir_all(&bad).unwrap();
    // the stand-in release and its pin (BUDDY_COMPANION_TEST_PIN: debug
    // builds only, as the other test trust switch)
    let apk = b"PK\x03\x04 the stand-in companion release".to_vec();
    std::fs::write(good.join(apk_name(NEEDED_RELEASE)), &apk).unwrap();
    std::fs::write(
        bad.join(apk_name(NEEDED_RELEASE)),
        b"PK\x03\x04 something else",
    )
    .unwrap();
    // SAFETY: one test in this binary; set before any worker reads them
    unsafe {
        std::env::set_var("BUDDY_COMPANION_TEST_PIN", hex(&sha256(&apk)));
        std::env::set_var("BUDDY_COMPANION_APK_DIR", &good);
        std::env::set_var("BUDDY_CACHE_DIR", base.join("cache"));
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
    }

    let f = FakeServer::start();
    let id = f.add_phone("NOCOMP2", Phone::new("Pixel_9"));
    let mut h = harness(f.addr);
    until(&mut h, "opened and the bundle looked for", |a| {
        a.companion_bundle.is_some()
            && a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
    });
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
    }
    until(&mut h, "the card", |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .screen
            .companion
            .is_some()
    });
    for _ in 0..3 {
        h.step();
    }
    assert!(
        h.query_by_label_contains("The companion app is not installed")
            .is_some()
    );
    // (a bundled one: no download offered)
    assert!(
        h.query_by_label("Download from GitHub and install")
            .is_none()
    );
    h.get_by_label("Install from this download").click();
    until(&mut h, "installed", |a| {
        a.companion_result
            .as_ref()
            .is_some_and(|(_, r)| r.as_ref().is_ok_and(|t| t.contains("is installed")))
    });
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label("How to switch it on").is_some());
    assert!(
        f.phone(id).lock().unwrap().installed.contains(&apk),
        "the pinned APK did not reach the phone"
    );

    // a wrong APK: never offered, never installed (no "install anyway")
    // SAFETY: as above
    unsafe { std::env::set_var("BUDDY_COMPANION_APK_DIR", &bad) };
    assert_eq!(axross_android_buddy::companion_get::bundled(), None);
    let before = f.phone(id).lock().unwrap().installed.len();
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let dev = app.sessions[&key].device.clone().unwrap();
        app.companion_result = None;
        axross_android_buddy::ops::companion_install(
            &app.jobs,
            key,
            dev,
            axross_android_buddy::ops::CompanionFrom::Bundled(bad.join(apk_name(NEEDED_RELEASE))),
        );
    }
    until(&mut h, "refused", |a| {
        a.companion_result.as_ref().is_some_and(|(_, r)| {
            r.as_ref()
                .is_err_and(|e| e.contains("is not the companion"))
        })
    });
    assert_eq!(f.phone(id).lock().unwrap().installed.len(), before);

    // and no request to any network, all along
    assert_eq!(REQUESTS.load(std::sync::atomic::Ordering::SeqCst), 0);
    h.state_mut()
        .as_mut()
        .unwrap()
        .sessions
        .values_mut()
        .for_each(|s| s.screen.stop());
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&base);
}
