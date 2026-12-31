//! The release this program carries (`setup::NEEDED_RELEASE`: the APK
//! beside the program, or the one downloaded by its pin) never goes over a
//! newer companion - one a companion update put on, verified by its
//! release's signed `SHA256SUMS` (src/companion_update.rs): the Companion
//! tab offers no install of it then, and the install itself
//! (ops::companion_install, the Screen and Messages cards' too) refuses
//! before anything reaches the phone. A regression test of the user's
//! report against 0.2.1 ("the update says 0.4.0, but it installs 0.3.1"),
//! the next companion release in place of 0.4.0. One test in this binary:
//! it sets the debug builds' test pin.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::companion_get::{apk_name, sha256};
use axross_android_buddy::companion_status::Install;
use axross_android_buddy::ops::{self, CompanionFrom};
use axross_android_buddy::ui::Tab;
use axross_android_buddy::update::Version;
use buddy_adb::{Adb, Server};
use buddy_companion::setup::{self, NEEDED_RELEASE as CARRIED};
use buddy_fake::apk::FakeManifest;
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 1400.0])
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

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A companion APK of `version` (versionCode X*10000 + Y*100 + Z).
fn companion(s: &TestSigner, version: Version) -> Vec<u8> {
    let Version(a, b, c) = version;
    buddy_fake::apk::apk(
        &FakeManifest {
            package: buddy_fake::companion::PACKAGE.into(),
            version_code: u64::from(a) * 10_000 + u64::from(b) * 100 + u64::from(c),
            version_name: version.to_string(),
            ..Default::default()
        },
        s,
        50_000,
    )
}

#[test]
fn the_carried_release_never_goes_over_a_verified_newer_companion() {
    let carried_v = Version::parse(CARRIED).unwrap();
    let Version(a, b, c) = carried_v;
    let newer_v = Version(a, b, c + 1);
    let newer = newer_v.to_string();
    let base = buddy_fake::scratch::shared(format!("buddy-carried-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let bundle = base.join("bundle");
    std::fs::create_dir_all(&bundle).unwrap();
    let signer = TestSigner::new("Companion Test");
    // the carried release beside the program, pinned (the debug builds'
    // test pin), as a release archive has it
    let carried = companion(&signer, carried_v);
    let carried_path = bundle.join(apk_name(CARRIED));
    std::fs::write(&carried_path, &carried).unwrap();
    // SAFETY: the one test in this binary; set before any worker reads them
    unsafe {
        std::env::set_var("BUDDY_COMPANION_TEST_PIN", hex(&sha256(&carried)));
        std::env::set_var("BUDDY_COMPANION_APK_DIR", &bundle);
        std::env::set_var("BUDDY_CACHE_DIR", base.join("cache"));
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
    }
    // the newer release a companion update put on: verified (its signed
    // SHA256SUMS, as companion_update::register makes it known)
    let newer_apk = companion(&signer, newer_v);
    setup::add_verified(
        &newer,
        sha256(&newer_apk),
        vec![(apk_name(&newer), sha256(&newer_apk))],
    );
    let f = FakeServer::start();
    let id = f.add_phone(
        "KEEP1",
        Phone::new("Pixel_9")
            .with_companion(FakeCompanion::new())
            .with_app(std::slice::from_ref(&newer_apk), &[0]),
    );
    let installed_before = f.phone(id).lock().unwrap().installed.len();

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
        app.sessions.get_mut(&key).unwrap().tab = Tab::Companion;
    }
    // the tab reads the phone: the verified newer release, trusted
    until(&mut h, "the companion read", |a| {
        a.sessions.values().next().is_some_and(|s| {
            s.companion.probe.as_ref().is_some_and(
                |p| matches!(&p.install, Install::Release { release, .. } if *release == newer),
            )
        })
    });
    for _ in 0..3 {
        h.step();
    }
    // no install of the older carried release offered over it
    for verb in ["Install", "Update", "Reinstall"] {
        let label = format!("{verb} {CARRIED} from this download");
        assert!(h.query_by_label(&label).is_none(), "{label} offered");
    }
    assert!(
        h.query_by_label_contains(&format!(
            "The companion {newer} on the phone is newer than the {CARRIED} this program carries"
        ))
        .is_some()
    );

    // the install itself (the cards' and the tab's way) refuses it before
    // the phone is touched
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let dev = app.sessions[&key].device.clone().unwrap();
        app.companion_results.clear();
        ops::companion_install(
            &app.jobs,
            key,
            dev,
            CompanionFrom::Bundled(carried_path.clone()),
        );
    }
    until(&mut h, "the install answered", |a| {
        !a.companion_results.is_empty()
    });
    let r = h
        .state()
        .as_ref()
        .unwrap()
        .companion_results
        .values()
        .next()
        .cloned()
        .unwrap();
    assert!(
        r.as_ref().is_err_and(|e| e.contains(&format!(
            "the companion {newer} on the phone is newer than the {CARRIED} this program carries: it is kept"
        ))),
        "{r:?}"
    );
    {
        let ph = f.phone(id);
        let p = ph.lock().unwrap();
        assert_eq!(
            p.installed.len(),
            installed_before,
            "an APK reached the phone"
        );
        let pkg = p
            .packages
            .iter()
            .find(|x| x.name == buddy_fake::companion::PACKAGE)
            .unwrap();
        assert_eq!(pkg.version_name, newer);
    }
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&base);
}
