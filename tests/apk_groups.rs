//! Review 012 (correctness F12): several APKs selected that are not one
//! app's base and splits are installed each on its own - one install
//! session for two apps fails in pm.

use std::time::{Duration, Instant};

use axross_android_buddy::ops::{self, ApkSource, one_app};
use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::{FakeServer, Phone};

#[test]
fn which_apks_are_one_app() {
    let v =
        |names: &[&str]| -> Vec<Vec<u8>> { names.iter().map(|n| n.as_bytes().to_vec()).collect() };
    assert!(one_app(&v(&["base.apk", "split_config.arm64_v8a.apk"])));
    assert!(one_app(&v(&["app.apk", "split_de.apk"])));
    assert!(one_app(&v(&["Base.APK", "x.apk"])));
    assert!(one_app(&v(&["app.apk", "config.xxhdpi.apk"])));
    assert!(!one_app(&v(&["firefox.apk", "signal.apk"])));
}

#[test]
fn two_apps_are_installed_each_on_its_own() {
    // (the smallest socket buffers on both ends, as on Windows)
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("APKS", Phone::default());
    let dev = Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &Transport {
            serial: "APKS".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let dir = buddy_fake::scratch::shared(format!("buddy-apks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("firefox.apk"), b"PK\x03\x04 firefox").unwrap();
    std::fs::write(dir.join("signal.apk"), b"PK\x03\x04 signal").unwrap();
    let ctx = egui::Context::default();
    let (jobs, rx) = axross_android_buddy::jobs::Jobs::new(&ctx);
    ops::install_apks(
        &jobs,
        axross_android_buddy::jobs::DeviceKey {
            serial: "APKS".into(),
            transport_id: Some(id),
        },
        dev,
        ApkSource::Pc(vec![dir.join("firefox.apk"), dir.join("signal.apk")]),
        Default::default(),
    );
    let t = Instant::now();
    while f.phone(id).lock().unwrap().installed.len() < 2 {
        assert!(t.elapsed() < Duration::from_secs(20), "not installed");
        while rx.try_recv().is_ok() {}
        std::thread::sleep(Duration::from_millis(20));
    }
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        !p.commands.iter().any(|c| c.contains("install-create")),
        "one session for two apps: {:?}",
        p.commands
    );
    let _ = std::fs::remove_dir_all(&dir);
}
