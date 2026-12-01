//! buddy-fastboot against the fake fastboot program.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use buddy_fastboot::{
    Change, Fastboot, Identity, Lock, Slot, check_image, image::same_file, run::journal,
};
use serde_json::json;

struct Fake {
    fb: Fastboot,
    state: PathBuf,
    dir: PathBuf,
}

fn fake(name: &str, devices: serde_json::Value, flash_ms: u64) -> Fake {
    let dir = std::env::temp_dir().join(format!("buddy-fbt-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("state.json");
    std::fs::write(
        &state,
        serde_json::to_vec(&json!({"devices": devices, "log": [], "flash_ms": flash_ms})).unwrap(),
    )
    .unwrap();
    // (the variable is per process: each test its own file, set before each run)
    unsafe { std::env::set_var("FAKE_FASTBOOT_STATE", &state) };
    Fake {
        fb: Fastboot {
            path: PathBuf::from(env!("CARGO_BIN_EXE_fake-fastboot")),
        },
        state,
        dir,
    }
}

fn phone(serial: &str, usb: &str) -> serde_json::Value {
    json!({"serial": serial, "usb": usb, "vars": {
        "product": "fake", "serialno": serial, "unlocked": "no", "current-slot": "a",
        "is-userspace": "no", "partition-size:boot_a": "0x4000000"}})
}

fn log(f: &Fake) -> Vec<Vec<String>> {
    let s: serde_json::Value = serde_json::from_slice(&std::fs::read(&f.state).unwrap()).unwrap();
    serde_json::from_value(s["log"].clone()).unwrap()
}

/// One test at a time: the fake's state file is named by an environment variable.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn devices_vars_and_a_journaled_change() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake("basic", json!([phone("FB1", "1-2")]), 0);
    let devs = f.fb.devices().unwrap();
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].usb, "1-2");
    let vars = f.fb.getvar_all("FB1").unwrap();
    assert_eq!(vars["product"], "fake");
    assert_eq!(vars["partition-size:boot_a"], "0x4000000");
    let id = Identity::of(&devs[0], &vars);
    let (out, journal_path) =
        f.fb.change(
            "FB1",
            &Change::SetActive(Slot::B),
            &f.dir.join("journal"),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(out.status, Some(0));
    let text = std::fs::read_to_string(&journal_path).unwrap();
    assert!(text.starts_with("BUDDY-JOURNAL "));
    assert_eq!(journal::outcome(&text), Some(0), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&journal_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(f.dir.join("journal"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    // the slot changed: the identity check now refuses
    let now = f.fb.getvar_all("FB1").unwrap();
    assert!(id.same(&f.fb.devices().unwrap(), &now).is_err());
    assert!(log(&f).iter().any(|a| a == &["-s", "FB1", "getvar", "all"]));
    // every run named its phone (but the list of phones)
    assert!(log(&f).iter().all(|a| a[0] == "-s" || a[0] == "devices"));
    assert_eq!(journal::recent(&f.dir.join("journal"), 10).len(), 1);
}

#[test]
fn a_twin_or_a_replug_is_caught() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake(
        "twins",
        json!([phone("FB1", "1-2"), phone("FB1", "1-3")]),
        0,
    );
    let devs = f.fb.devices().unwrap();
    let vars = f.fb.getvar_all("FB1").unwrap();
    let id = Identity::of(&devs[0], &vars);
    assert!(id.same(&devs, &vars).is_err(), "two phones with one serial");
    let moved = vec![buddy_fastboot::FbDevice {
        serial: "FB1".into(),
        usb: "2-1".into(),
    }];
    assert!(id.same(&moved, &vars).is_err(), "another port");
}

#[test]
fn a_failed_flash_is_an_error_and_its_journal_says_so() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake("fail", json!([phone("FB1", "1-2")]), 0);
    let c = Change::Flash {
        partition: "boot_a".into(),
        image: f.dir.join("missing.img"),
        slot: None,
    };
    let e =
        f.fb.change("FB1", &c, &f.dir.join("journal"), &AtomicBool::new(false))
            .unwrap_err();
    assert!(
        matches!(
            e,
            buddy_fastboot::Error::Failed {
                status: Some(1),
                ..
            }
        ),
        "{e:?}"
    );
    let (p, rc) = journal::recent(&f.dir.join("journal"), 1).remove(0);
    assert_eq!(rc, Some(1), "{}", std::fs::read_to_string(p).unwrap());
}

#[test]
fn stop_ends_a_slow_flash_and_the_image_stamp_holds() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake("stop", json!([phone("FB1", "1-2")]), 20_000);
    let img = f.dir.join("boot.img");
    std::fs::write(&img, [b"ANDROID!".as_slice(), &[0u8; 2000]].concat()).unwrap();
    let check = check_image(&img, "boot_a", Some(0x4000000)).unwrap();
    assert!(check.warnings.is_empty());
    same_file(&img, &check.stamp).unwrap();
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        c2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let t = std::time::Instant::now();
    let c = Change::Flash {
        partition: "boot_a".into(),
        image: img.clone(),
        slot: None,
    };
    let e =
        f.fb.change("FB1", &c, &f.dir.join("journal"), &cancel)
            .unwrap_err();
    assert_eq!(e, buddy_fastboot::Error::Cancelled);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        t.elapsed()
    );
    // the journal says it never ended
    let (_, rc) = journal::recent(&f.dir.join("journal"), 1).remove(0);
    assert_eq!(rc, None);
}

#[test]
fn lock_and_unlock() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake("lock", json!([phone("FB1", "1-2")]), 0);
    f.fb.change(
        "FB1",
        &Change::Flashing(Lock::Unlock),
        &f.dir.join("j"),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(f.fb.getvar_all("FB1").unwrap()["unlocked"], "yes");
    assert!(
        f.fb.change(
            "B@D;x",
            &Change::Flashing(Lock::Lock),
            &f.dir.join("j"),
            &AtomicBool::new(false)
        )
        .is_err()
    );
}
