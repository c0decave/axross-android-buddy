//! Boot and root over ADB against fake phones: the relock check's report
//! on a stock and on a rooted phone, Magisk's steps (push, open, the newest
//! patched image), DSU's intent, modules, an app's data backed up and put
//! back.

use std::path::PathBuf;
use std::time::Duration;

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::bootroot::{self as br, ModuleAction};
use buddy_fake::{FakeServer, Node, Phone};

fn open(f: &FakeServer, serial: &str, phone: Phone) -> (Device, u64) {
    let id = f.add_phone(serial, phone);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let d = Device::open(
        &adb,
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    (d, id)
}

fn tmp(name: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-br-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_relock_check_on_a_stock_and_a_rooted_phone() {
    let f = FakeServer::start();
    let (stock, _) = open(&f, "STOCK1", Phone::new("Pixel_7").stock_unlocked());
    let r = br::stock_report(&br::read_stock_inputs(&stock, &Cancel::new()).unwrap());
    assert!(r.stock(), "{:?}", r.reasons());
    let (rooted, _) = open(&f, "ROOT1", Phone::new("Pixel_7").stock_unlocked().rooted());
    let i = br::read_stock_inputs(&rooted, &Cancel::new()).unwrap();
    let r = br::stock_report(&i);
    assert!(!r.stock());
    let why = r.reasons().join("\n");
    for w in [
        "Magisk",
        "/debug_ramdisk/su",
        "magisk_daemon",
        "Root mounts",
    ] {
        assert!(why.contains(w), "{w} missing in {why}");
    }
    // a test build
    let mut p = Phone::new("Pixel_7").stock_unlocked();
    p.props.insert("ro.build.tags".into(), "test-keys".into());
    p.props.insert("ro.build.type".into(), "userdebug".into());
    let (dbg, _) = open(&f, "DBG1", p);
    let r = br::stock_report(&br::read_stock_inputs(&dbg, &Cancel::new()).unwrap());
    assert!(r.reasons().iter().any(|x| x.contains("test-keys")));
    assert!(r.reasons().iter().any(|x| x.contains("userdebug")));
}

#[test]
fn magisk_steps_on_the_phone() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "MAG1", Phone::new("Pixel_7").rooted());
    let dir = tmp("magisk");
    let img = dir.join("init_boot.img");
    std::fs::write(&img, vec![7u8; 8192]).unwrap();
    let remote = br::push_to_download(&dev, &img, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(remote, b"/sdcard/Download/init_boot.img");
    let comp = br::open_app(&dev, br::MAGISK_PACKAGE).unwrap();
    assert_eq!(comp, "com.topjohnwu.magisk/.ui.MainActivity");
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.contains("am start -n com.topjohnwu.magisk/.ui.MainActivity"))
    );
    assert!(br::open_app(&dev, "org.absent.app").is_err());
    // none patched yet
    assert!(br::patched_images(&dev).unwrap().is_empty());
    assert!(
        br::pick_patched(Vec::new(), 0, None)
            .unwrap_err()
            .contains("no magisk_patched")
    );
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        for (name, t) in [
            ("magisk_patched-31100_old.img", 100),
            ("magisk_patched-31100_new.img", 200),
        ] {
            p.files.insert(
                format!("/storage/emulated/0/Download/{name}").into_bytes(),
                Node::File {
                    data: vec![1u8; 8192],
                    mode: 0o660,
                    mtime: 1_700_000_000 + t,
                },
            );
            p.files.insert(
                format!("/sdcard/Download/{name}").into_bytes(),
                Node::File {
                    data: vec![1u8; 8192],
                    mode: 0o660,
                    mtime: 1_700_000_000 + t,
                },
            );
        }
    }
    // (review 0.2.0 security H1) only an image made after this run's copy,
    // by the Magisk app
    let found = br::patched_images(&dev).unwrap();
    assert_eq!(found.len(), 2);
    let since = 1_700_000_150;
    let owners = br::media_owners(&dev, 35).unwrap().unwrap();
    // (no maker known: refused)
    let e = br::pick_patched(found.clone(), since, Some(&owners)).unwrap_err();
    assert!(e.contains("not made by the Magisk app"), "{e}");
    f.phone(id).lock().unwrap().media_owners = vec![
        (
            "magisk_patched-31100_new.img".into(),
            Some("com.example.evil".into()),
        ),
        (
            "magisk_patched-31100_old.img".into(),
            Some(br::MAGISK_PACKAGE.into()),
        ),
    ];
    let owners = br::media_owners(&dev, 35).unwrap().unwrap();
    // (the newest is another app's, Magisk's own is older than the copy)
    let e = br::pick_patched(found.clone(), since, Some(&owners)).unwrap_err();
    assert!(e.contains("com.example.evil"), "{e}");
    // (both older than the copy)
    let e = br::pick_patched(found.clone(), 1_700_000_300, Some(&owners)).unwrap_err();
    assert!(e.contains("older than this run's copy"), "{e}");
    f.phone(id).lock().unwrap().media_owners[0].1 = Some(br::MAGISK_PACKAGE.into());
    let owners = br::media_owners(&dev, 35).unwrap().unwrap();
    let p = br::pick_patched(found.clone(), since, Some(&owners)).unwrap();
    assert!(String::from_utf8_lossy(&p.path).ends_with("magisk_patched-31100_new.img"));
    assert_eq!(
        (p.size, p.owner.as_deref()),
        (8192, Some(br::MAGISK_PACKAGE))
    );
    // (Android 9: the phone can't say; the time still counts)
    assert_eq!(br::media_owners(&dev, 28).unwrap(), None);
    assert_eq!(
        br::pick_patched(found, since, None).unwrap().name,
        "magisk_patched-31100_new.img"
    );
    // DSU
    br::dsu_start(&dev, b"/sdcard/Download/gsi.zip", 8 << 30).unwrap();
    let cmds = f.phone(id).lock().unwrap().commands.join("\n");
    assert!(cmds.contains("am start-activity -n com.android.dynsystem/com.android.dynsystem.VerificationActivity -a android.os.image.action.START_INSTALL -d file:///storage/emulated/0/Download/gsi.zip --el KEY_USERDATA_SIZE 8589934592"), "{cmds}");
    assert!(br::dsu_start(&dev, b"/data/x.zip", 1).is_err());
    assert!(br::dsu_start(&dev, b"/sdcard/a b.zip", 1).is_err());
}

#[test]
fn modules_and_an_app_with_its_data() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "MOD1", Phone::new("Pixel_7").rooted());
    let m = br::modules(&dev).unwrap();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].name, "Test module");
    assert!(!m[0].disabled);
    br::module_set(&dev, "zygisk_test", ModuleAction::Disable).unwrap();
    assert!(br::modules(&dev).unwrap()[0].disabled);
    br::module_set(&dev, "zygisk_test", ModuleAction::Enable).unwrap();
    br::module_set(&dev, "zygisk_test", ModuleAction::Remove).unwrap();
    let m = br::modules(&dev).unwrap();
    assert!(!m[0].disabled && m[0].remove);
    assert!(br::module_set(&dev, "../../x", ModuleAction::Remove).is_err());
    // the data backed up, changed on the phone, put back
    let dir = tmp("data");
    let out =
        br::backup_full(&dev, "org.example.notes", &dir, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(out.join("data.tar").is_file());
    assert!(out.join("meta.json").is_file());
    let prefs = b"/data/data/org.example.notes/shared_prefs/prefs.xml".to_vec();
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .insert(prefs.clone(), Node::file(b"changed"));
    br::restore_data(
        &dev,
        "org.example.notes",
        &out.join("data.tar"),
        &Cancel::new(),
    )
    .unwrap();
    match f.phone(id).lock().unwrap().files.get(&prefs) {
        Some(Node::File { data, .. }) => assert!(
            data.starts_with(b"<map>"),
            "{:?}",
            String::from_utf8_lossy(data)
        ),
        other => panic!("{other:?}"),
    }
    let cmds = f.phone(id).lock().unwrap().commands.join("\n");
    assert!(
        cmds.contains("chown -R 10123:10123 /data/data/org.example.notes"),
        "{cmds}"
    );
    assert!(cmds.contains("am force-stop org.example.notes"));
    // a package that is not installed: nothing is touched
    assert!(
        br::restore_data(
            &dev,
            "org.absent.app",
            &out.join("data.tar"),
            &Cancel::new()
        )
        .is_err()
    );
    // without root: refused with why
    let (plain, _) = open(&f, "PLAIN1", Phone::new("Pixel_7"));
    assert!(
        br::backup_full(
            &plain,
            "org.example.notes",
            &dir,
            &Cancel::new(),
            &mut |_| {}
        )
        .is_err()
    );
}
