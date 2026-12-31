//! Review net-9 R9-3, R9-4: the companion's install - the APK that is on the
//! phone afterwards is the pinned one, signed by the pinned certificate, or
//! the install is refused with the next step - and over a link whose
//! question is open nothing is pushed at all.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::companion_get::{apk_name, sha256};
use axross_android_buddy::ops::{CompanionFrom, companion_install};
use buddy_adb::{Adb, Cancel, Server};
use buddy_companion::setup::NEEDED_RELEASE;
use buddy_fake::apk::FakeManifest;
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;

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

fn signed_companion(s: &TestSigner) -> Vec<u8> {
    buddy_fake::apk::apk(
        &FakeManifest {
            package: buddy_fake::companion::PACKAGE.into(),
            version_code: 40_100,
            version_name: NEEDED_RELEASE.into(),
            ..Default::default()
        },
        s,
        200_000,
    )
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// One phone, one stand-in release pinned by its SHA-256 (as a debug build's
/// test pin) - signed by a certificate that is NOT the companion's pinned
/// one. Run on a cable (open), the install goes through and the read-back
/// refuses it; on a link whose question is open nothing is pushed.
#[test]
fn r9_3_an_install_signed_by_another_certificate_is_refused_after_it_and_a_shut_link_pushes_nothing()
 {
    let base = buddy_fake::scratch::shared(format!("buddy-net9-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("apk");
    std::fs::create_dir_all(&dir).unwrap();
    let signer = TestSigner::new("Someone Else");
    let apk = signed_companion(&signer);
    std::fs::write(dir.join(apk_name(NEEDED_RELEASE)), &apk).unwrap();
    // SAFETY: the only test of this binary; set before any worker reads them
    unsafe {
        std::env::set_var("BUDDY_COMPANION_TEST_PIN", hex(&sha256(&apk)));
        std::env::set_var("BUDDY_COMPANION_APK_DIR", &dir);
        std::env::set_var("BUDDY_CACHE_DIR", base.join("cache"));
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
    }
    let _turn = axross_android_buddy::hostnet::Turn::exclusive();
    axross_android_buddy::tlsprobe::set_override(
        "*",
        Some(axross_android_buddy::tlsprobe::Probe::Plain),
    );
    const SERIAL: &str = "192.168.77.9:5555";
    let f = FakeServer::start();
    let id = f.add_phone(SERIAL, Phone::new("Pixel_9"));
    let mut h = harness(f.addr);
    until(&mut h, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let (key, dev, jobs) = {
        let app = h.state().as_ref().unwrap();
        let key = app.selected.clone().unwrap();
        (
            key.clone(),
            app.sessions[&key].device.clone().unwrap(),
            app.jobs.clone(),
        )
    };
    let from = CompanionFrom::Bundled(dir.join(apk_name(NEEDED_RELEASE)));

    // the link's question open: nothing read, nothing pushed, a next step
    assert!(!axross_android_buddy::linkgate::private_adb_ok(SERIAL));
    companion_install(&jobs, key.clone(), dev.clone(), from);
    until(&mut h, "the refusal of the shut link", |a| {
        a.companion_results.values().any(|r| {
            r.as_ref()
                .is_err_and(|e| e.contains("not installed or changed") && e.contains("by cable"))
        })
    });
    assert!(
        f.phone(id).lock().unwrap().installed.is_empty(),
        "an APK was pushed over a link that was not accepted"
    );

    // the question answered: it is installed (the digest is the pinned one),
    // and the signer read back is not the companion's: refused, next step
    axross_android_buddy::ui::wifi::acknowledge(h.state_mut().as_mut().unwrap(), SERIAL);
    h.step();
    assert!(axross_android_buddy::linkgate::private_adb_ok(SERIAL));
    h.state_mut().as_mut().unwrap().companion_results.clear();
    companion_install(
        &jobs,
        key,
        dev.clone(),
        CompanionFrom::Bundled(dir.join(apk_name(NEEDED_RELEASE))),
    );
    until(&mut h, "the refusal of the signer", |a| {
        a.companion_results.values().any(|r| {
            r.as_ref().is_err_and(|e| {
                e.contains("signed with another certificate") && e.contains("Next:")
            })
        })
    });

    // the check itself, on what is on the phone now (on a worker thread:
    // the window's thread makes no adb call)
    let phone_cert = sha256(&signer.cert);
    std::thread::spawn(move || {
        use axross_android_buddy::companion_update::verify_installed;
        verify_installed(&dev, &sha256(&apk), &phone_cert, &Cancel::new())
            .expect("the signer that is on the phone, when it is the one expected");
        let e = verify_installed(&dev, &sha256(b"another apk"), &phone_cert, &Cancel::new())
            .unwrap_err();
        assert!(e.contains("not the APK that was sent"), "{e}");
        let e = verify_installed(&dev, &sha256(&apk), &[9u8; 32], &Cancel::new()).unwrap_err();
        assert!(
            e.contains("signed with another certificate") && e.contains("Next:"),
            "{e}"
        );
    })
    .join()
    .unwrap();
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&base);
}
