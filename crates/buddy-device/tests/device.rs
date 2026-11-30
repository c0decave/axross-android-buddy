//! buddy-device against the fake phone.

use std::time::Duration;

use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::files::{self, Conflict};
use buddy_device::{Device, identity, info, logcat, packages};
use buddy_fake::{FakeServer, Phone};

fn device(f: &FakeServer, serial: &str, id: u64) -> Device {
    let adb = Adb::new(Server::new(f.addr).unwrap());
    Device::open(
        &adb,
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

fn tmpdir(name: &str) -> std::path::PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn list_mkdir_rename_delete() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let d = device(&f, "S1", id);
    let ctl = Ctl::timeout(Duration::from_secs(5));
    let l = files::list(&d, b"/sdcard", &ctl).unwrap();
    let names: Vec<_> = l
        .iter()
        .map(|e| String::from_utf8_lossy(&e.name).into_owned())
        .collect();
    assert_eq!(names, vec!["DCIM", "Download"]);
    files::mkdir(&d, b"/sdcard/New folder/sub").unwrap();
    assert!(
        files::stat(&d, b"/sdcard/New folder/sub", &ctl)
            .unwrap()
            .unwrap()
            .is_dir()
    );
    files::rename(&d, b"/sdcard/New folder", b"/sdcard/it's\nodd").unwrap();
    assert!(
        files::stat(&d, b"/sdcard/it's\nodd/sub", &ctl)
            .unwrap()
            .is_some()
    );
    // the new name taken: refused
    assert!(matches!(
        files::rename(&d, b"/sdcard/DCIM", b"/sdcard/Download"),
        Err(AdbError::Refused(_))
    ));
    let cancel = Cancel::new();
    files::delete(&d, &[b"/sdcard/it's\nodd".to_vec()], &cancel).unwrap();
    assert!(
        files::stat(&d, b"/sdcard/it's\nodd", &ctl)
            .unwrap()
            .is_none()
    );
    // roots never, not even with a trailing dot or ..
    assert!(matches!(
        files::delete(&d, &[b"/sdcard/Download/../".to_vec()], &cancel),
        Err(AdbError::Refused(_))
    ));
    assert!(
        files::stat(&d, b"/sdcard/Download", &ctl)
            .unwrap()
            .is_some()
    );
}

#[test]
fn pull_and_push_folders() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let d = device(&f, "S1", id);
    let local = tmpdir("pullpush");
    let cancel = Cancel::new();
    let mut last = files::Progress::default();
    let r = files::pull(
        &d,
        b"/sdcard",
        &local,
        Conflict::Overwrite,
        &cancel,
        &mut |p| last = p.clone(),
    )
    .unwrap();
    assert_eq!(r.files, 2);
    assert_eq!(last.files_done, 2);
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!(
        std::fs::read(local.join("sdcard/Download/hello.txt")).unwrap(),
        b"hello from the phone\n"
    );
    // no part files left
    let leftovers: Vec<_> = std::fs::read_dir(local.join("sdcard/Download"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("buddy-part"))
        .collect();
    assert!(leftovers.is_empty());
    // and back, into another folder
    files::mkdir(&d, b"/sdcard/back").unwrap();
    let r = files::push(
        &d,
        &local.join("sdcard"),
        b"/sdcard/back",
        Conflict::Overwrite,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 2);
    let phone = f.phone(id);
    let p = phone.lock().unwrap();
    assert!(
        p.files
            .contains_key(&b"/sdcard/back/sdcard/DCIM/Camera/IMG_0001.jpg"[..])
    );
    assert!(
        !p.files
            .keys()
            .any(|k| k.windows(10).any(|w| w == b"buddy-part"))
    );
    drop(p);
    // skip keeps what is there
    let r = files::push(
        &d,
        &local.join("sdcard"),
        b"/sdcard/back",
        Conflict::Skip,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.skipped), (0, 2));
    let _ = std::fs::remove_dir_all(&local);
}

#[test]
fn a_cancelled_transfer_stops() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let d = device(&f, "S1", id);
    let local = tmpdir("cancel");
    let cancel = Cancel::new();
    cancel.cancel();
    let r = files::pull(
        &d,
        b"/sdcard",
        &local,
        Conflict::Overwrite,
        &cancel,
        &mut |_| {},
    );
    assert_eq!(r.unwrap_err(), AdbError::Cancelled);
    let _ = std::fs::remove_dir_all(&local);
}

#[test]
fn packages_list_install_uninstall_export() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let d = device(&f, "S1", id);
    let cancel = Cancel::new();
    let l = packages::list(&d, &cancel).unwrap();
    assert_eq!(l.len(), 2);
    let notes = l.iter().find(|p| p.name == "org.example.notes").unwrap();
    assert_eq!(notes.version_code, Some(42));
    assert!(!notes.system);
    assert!(
        l.iter()
            .find(|p| p.name == "com.android.settings")
            .unwrap()
            .system
    );
    // install: a ZIP is streamed; anything else refused before sending
    let dir = tmpdir("apk");
    let apk = dir.join("a.apk");
    std::fs::write(&apk, b"PK\x03\x04rest").unwrap();
    packages::install(
        &d,
        &apk,
        packages::InstallOptions {
            replace: true,
            ..Default::default()
        },
        &cancel,
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(f.phone(id).lock().unwrap().installed.len(), 1);
    let txt = dir.join("b.apk");
    std::fs::write(&txt, b"not a zip").unwrap();
    assert!(matches!(
        packages::install(&d, &txt, Default::default(), &cancel, &mut |_, _| {}),
        Err(AdbError::Refused(_))
    ));
    // export pulls the APK (the fake has none at that path: not found)
    assert!(packages::export(&d, "org.example.notes", &dir, &cancel, &mut |_| {}).is_err());
    f.phone(id).lock().unwrap().files.insert(
        b"/data/app/~~a==/org.example.notes-b==/base.apk".to_vec(),
        buddy_fake::Node::file(b"PK\x03\x04apk"),
    );
    let out = packages::export(&d, "org.example.notes", &dir, &cancel, &mut |_| {}).unwrap();
    assert_eq!(
        std::fs::read(out.join("base.apk")).unwrap(),
        b"PK\x03\x04apk"
    );
    packages::uninstall(&d, "org.example.notes").unwrap();
    assert!(packages::uninstall(&d, "org.example.notes").is_err());
    assert!(matches!(
        packages::uninstall(&d, "x; reboot"),
        Err(AdbError::Refused(_))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn logcat_follows_and_splits_lines() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let d = device(&f, "S1", id);
    let cancel = Cancel::new();
    let mut got = Vec::new();
    let c2 = cancel.clone();
    let r = logcat::follow(&d, 100, &cancel, &mut |b| {
        got.extend(b);
        if got.len() >= 3 {
            c2.cancel();
        }
        true
    });
    assert_eq!(r, Err(AdbError::Cancelled));
    assert_eq!(got.len(), 3);
    assert_eq!(got[1].msg, "a crash");
    assert_eq!(got[2].msg, "with a second line");
    assert_eq!(got[2].level, logcat::Level::Error);
}

#[test]
fn info_props_and_screenshot() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::new("Pixel_9"));
    let d = device(&f, "S1", id);
    let i = info::read(&d).unwrap();
    assert!(
        i.props
            .contains(&("ro.product.model".into(), "Pixel_9".into()))
    );
    let fact = |k: &str| i.facts.iter().find(|(l, _)| l == k).unwrap().1.clone();
    assert_eq!(fact("Battery"), "87 %, charging, 29.1 °C");
    assert_eq!(fact("Display"), "1080x2400 px, 420 dpi");
    assert_eq!(fact("Shell user"), "shell (uid 2000)");
    // a value that imitates the separator of another cannot shift the rest
    f.phone(id)
        .lock()
        .unwrap()
        .props
        .insert("ro.product.model".into(), "evil\nBUDDYfake\nmore".into());
    let p = info::props(&d, &["ro.product.model", "ro.product.device"]).unwrap();
    assert_eq!(p[1].1, "fake");
    assert!(info::screenshot(&d).unwrap().starts_with(b"\x89PNG"));
    f.phone(id).lock().unwrap().screencap =
        b"not a png at all, but long enough to be checked".to_vec();
    assert!(info::screenshot(&d).is_err());
}

#[test]
fn identity_catches_a_replug_and_a_twin() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let d = device(&f, "S1", id);
    let me = identity::read(&d).unwrap();
    identity::verify(&d, &me).unwrap();
    // a reboot (new boot id)
    f.phone(id).lock().unwrap().boot_id = "another".into();
    assert!(identity::verify(&d, &me).is_err());
    f.phone(id).lock().unwrap().boot_id = me.boot_id.clone();
    // a twin with the same serial appears
    let twin = f.add_phone("S1", Phone::default());
    assert!(identity::verify(&d, &me).is_err());
    f.remove(twin);
    identity::verify(&d, &me).unwrap();
    // replugged: the old transport is gone
    let new = f.replug(id);
    assert!(identity::verify(&d, &me).is_err());
    assert!(identity::verify(&device(&f, "S1", new), &me).is_err());
}
