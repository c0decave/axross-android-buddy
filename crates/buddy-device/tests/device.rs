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
    // for the current user only (review 1, M8)
    let user = packages::current_user(&d).unwrap();
    assert_eq!(user, 0);
    packages::uninstall(&d, "org.example.notes", user).unwrap();
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c == "pm uninstall --user 0 org.example.notes"),
        "not for one user"
    );
    assert!(packages::uninstall(&d, "org.example.notes", user).is_err());
    assert!(matches!(
        packages::uninstall(&d, "x; reboot", user),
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

// --- P2: big trees, kept times, sync, previews ---

use buddy_device::{foldersync, preview, transfer};

fn big_phone(n: usize, delay_us: u64) -> Phone {
    let mut p = Phone {
        sync_delay_us: delay_us,
        ..Phone::default()
    };
    p.files
        .insert(b"/sdcard/big".to_vec(), buddy_fake::Node::dir());
    for d in 0..10 {
        p.files.insert(
            format!("/sdcard/big/d{d}").into_bytes(),
            buddy_fake::Node::dir(),
        );
    }
    for i in 0..n {
        p.files.insert(
            format!("/sdcard/big/d{}/f{i:05}.txt", i % 10).into_bytes(),
            buddy_fake::Node::file(format!("file {i}\n").as_bytes()),
        );
    }
    p
}

#[test]
fn a_big_tree_on_four_lanes_is_faster_than_on_one() {
    let f = FakeServer::start();
    let id = f.add_phone("BIG", big_phone(400, 2000));
    let d = device(&f, "BIG", id);
    let cancel = Cancel::new();
    let one = tmpdir("lanes1");
    let t = std::time::Instant::now();
    // (the pull of one lane: one sync connection at a time for its files)
    let r1 = transfer::pull_lanes(
        &d,
        b"/sdcard/big",
        &one,
        transfer::Conflict::Overwrite,
        1,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    let t1 = t.elapsed();
    let four = tmpdir("lanes4");
    let t = std::time::Instant::now();
    let mut last = files::Progress::default();
    let r4 = transfer::pull_lanes(
        &d,
        b"/sdcard/big",
        &four,
        transfer::Conflict::Overwrite,
        4,
        &cancel,
        &mut |p| last = p.clone(),
    )
    .unwrap();
    let t4 = t.elapsed();
    let peak4 = f.phone(id).lock().unwrap().sync_peak;
    assert_eq!(r1.files, 400);
    assert_eq!(r4.files, 400);
    assert_eq!(last.files_done, 400);
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!(
        std::fs::read(four.join("big/d3/f00123.txt")).unwrap(),
        b"file 123\n"
    );
    eprintln!("1 lane {t1:?}, 4 lanes {t4:?}, at most {peak4} sync connections at once");
    // (counted, not timed: a shared CI runner's clock made "4 lanes in
    // half the time" flaky - 012-ui I4; the lanes ran side by side)
    assert!(
        peak4 >= 3,
        "4 lanes: at most {peak4} sync connections at once"
    );
    let _ = std::fs::remove_dir_all(&one);
    let _ = std::fs::remove_dir_all(&four);
}

#[test]
fn a_big_push_renames_in_batches_and_keeps_times() {
    let f = FakeServer::start();
    let id = f.add_phone("BIGP", Phone::default());
    let d = device(&f, "BIGP", id);
    let dir = tmpdir("bigpush");
    let top = dir.join("tree");
    for k in 0..5 {
        std::fs::create_dir_all(top.join(format!("sub{k}"))).unwrap();
    }
    for i in 0..300 {
        let p = top.join(format!("sub{}/n{i}.bin", i % 5));
        std::fs::write(&p, vec![i as u8; 100 + i]).unwrap();
    }
    let when = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    std::fs::OpenOptions::new()
        .write(true)
        .open(top.join("sub0/n0.bin"))
        .unwrap()
        .set_modified(when)
        .unwrap();
    let r = files::push(
        &d,
        &top,
        b"/sdcard",
        files::Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 300);
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let on_phone = p
        .files
        .keys()
        .filter(|k| k.starts_with(b"/sdcard/tree/sub"))
        .filter(|k| k.ends_with(b".bin"))
        .count();
    assert_eq!(on_phone, 300);
    assert!(
        !p.files
            .keys()
            .any(|k| k.windows(10).any(|w| w == b"buddy-part"))
    );
    // folders in one mkdir, renames in batches - not a command per file
    let mkdirs = p.commands.iter().filter(|c| c.starts_with("mkdir")).count();
    let mvs = p.commands.iter().filter(|c| c.starts_with("mv")).count();
    assert!(mkdirs <= 2, "{mkdirs} mkdir commands");
    assert_eq!(mvs, 300, "each file renamed");
    match p.files.get(&b"/sdcard/tree/sub0/n0.bin"[..]).unwrap() {
        buddy_fake::Node::File { mtime, .. } => assert_eq!(*mtime, 1_600_000_000),
        n => panic!("{n:?}"),
    }
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn newer_only_and_kept_times_on_pull() {
    let f = FakeServer::start();
    let id = f.add_phone("NEW", Phone::default());
    let d = device(&f, "NEW", id);
    let dir = tmpdir("newer");
    files::pull(
        &d,
        b"/sdcard/Download/hello.txt",
        &dir,
        files::Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    let m = std::fs::metadata(dir.join("hello.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(transfer::secs(m), 1_700_000_000, "the phone's time kept");
    // the phone's copy changes but keeps an older time: Newer skips it
    if let Some(buddy_fake::Node::File { data, .. }) = f
        .phone(id)
        .lock()
        .unwrap()
        .files
        .get_mut(&b"/sdcard/Download/hello.txt"[..])
    {
        *data = b"changed".to_vec();
    }
    let r = files::pull(
        &d,
        b"/sdcard/Download/hello.txt",
        &dir,
        files::Conflict::Newer,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.skipped), (0, 1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folder_sync_both_ways() {
    let f = FakeServer::start();
    let id = f.add_phone("SYNC", Phone::default());
    let d = device(&f, "SYNC", id);
    let pc = tmpdir("sync");
    let t = |s: u64| std::time::UNIX_EPOCH + Duration::from_secs(s);
    let write = |name: &str, body: &[u8], secs: u64| {
        let p = pc.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(t(secs))
            .unwrap();
    };
    write("only-pc.txt", b"pc", 1_700_000_100);
    write("same.txt", b"same", 1_700_000_000);
    write("pc-newer.txt", b"pc wins", 1_700_000_900);
    write("phone-newer.txt", b"old", 1_700_000_000);
    write("sub/deep.txt", b"deep", 1_700_000_000);
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        let mut put = |name: &str, body: &[u8], mtime: u32| {
            p.files.insert(
                format!("/sdcard/S/{name}").into_bytes(),
                buddy_fake::Node::File {
                    data: body.to_vec(),
                    mode: 0o660,
                    mtime,
                },
            );
        };
        put("only-phone.txt", b"phone", 1_700_000_100);
        put("same.txt", b"same", 1_700_000_001);
        put("pc-newer.txt", b"old", 1_700_000_000);
        put("phone-newer.txt", b"phone wins", 1_700_000_900);
        p.files
            .insert(b"/sdcard/S".to_vec(), buddy_fake::Node::dir());
    }
    let cancel = Cancel::new();
    let one_way = foldersync::plan(
        &d,
        &pc,
        b"/sdcard/S",
        foldersync::Direction::ToPhone,
        &cancel,
    )
    .unwrap();
    assert_eq!(
        (one_way.to_phone, one_way.to_pc),
        (4, 0),
        "{:?}",
        one_way.sample
    );
    let plan =
        foldersync::plan(&d, &pc, b"/sdcard/S", foldersync::Direction::Both, &cancel).unwrap();
    assert_eq!(plan.same, 1);
    assert_eq!((plan.to_phone, plan.to_pc), (3, 2), "{:?}", plan.sample);
    let r = foldersync::run(&d, plan, &cancel, &mut |_| {}).unwrap();
    assert_eq!(r.files, 5);
    assert_eq!(
        std::fs::read(pc.join("phone-newer.txt")).unwrap(),
        b"phone wins"
    );
    assert_eq!(std::fs::read(pc.join("only-phone.txt")).unwrap(), b"phone");
    match f
        .phone(id)
        .lock()
        .unwrap()
        .files
        .get(&b"/sdcard/S/sub/deep.txt"[..])
    {
        Some(buddy_fake::Node::File { data, .. }) => assert_eq!(data, b"deep"),
        n => panic!("{n:?}"),
    }
    // afterwards both sides are the same
    let again =
        foldersync::plan(&d, &pc, b"/sdcard/S", foldersync::Direction::Both, &cancel).unwrap();
    assert!(again.is_empty(), "{:?}", again.sample);
    let _ = std::fs::remove_dir_all(&pc);
}

#[test]
fn previews_by_their_bytes() {
    let f = FakeServer::start();
    let id = f.add_phone("PRE", Phone::default());
    let d = device(&f, "PRE", id);
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        p.files.insert(
            b"/sdcard/pic.txt".to_vec(),
            buddy_fake::Node::file(buddy_fake::phone_png()),
        );
        p.files.insert(
            b"/sdcard/long.log".to_vec(),
            buddy_fake::Node::file("line\n".repeat(100_000).as_bytes()),
        );
        p.files.insert(
            b"/sdcard/blob.jpg".to_vec(),
            buddy_fake::Node::file(&[0u8, 1, 2, 3]),
        );
    }
    let c = Cancel::new();
    let png = preview::read_phone(
        &d,
        b"/sdcard/pic.txt",
        buddy_fake::phone_png().len() as u64,
        &c,
    )
    .unwrap();
    assert_eq!(
        png.kind,
        preview::Kind::Png,
        "a picture by its bytes, whatever its name"
    );
    assert!(!png.cut);
    let log = preview::read_phone(&d, b"/sdcard/long.log", 500_000, &c).unwrap();
    assert_eq!(log.kind, preview::Kind::Text);
    assert!(log.cut);
    assert_eq!(log.bytes.len(), preview::TEXT_MAX);
    let blob = preview::read_phone(&d, b"/sdcard/blob.jpg", 4, &c).unwrap();
    assert_eq!(
        blob.kind,
        preview::Kind::Binary,
        "not a JPEG, whatever its name"
    );
}

// --- P3: apps and system ---

#[test]
fn permissions_enable_split_install_backup_root() {
    let f = FakeServer::start();
    let id = f.add_phone("APPS", Phone::default());
    let d = device(&f, "APPS", id);
    let det = packages::details(&d, "org.example.notes").unwrap();
    assert_eq!(det.version_name, "4.2");
    assert_eq!(det.version_code, Some(42));
    assert_eq!(det.runtime.len(), 2);
    assert!(
        packages::set_permission(&d, "org.example.notes", "android.permission.CAMERA", true)
            .unwrap()
    );
    assert!(
        packages::details(&d, "org.example.notes")
            .unwrap()
            .runtime
            .contains(&("android.permission.CAMERA".into(), true))
    );
    assert!(
        packages::set_permission(
            &d,
            "org.example.notes",
            "android.permission.NOT_THERE",
            true
        )
        .is_err()
    );
    assert!(packages::set_permission(&d, "org.example.notes", "x; reboot", true).is_err());
    packages::set_enabled(&d, "org.example.notes", false).unwrap();
    let l = packages::list(&d, &Cancel::new()).unwrap();
    assert!(
        l.iter()
            .find(|p| p.name == "org.example.notes")
            .unwrap()
            .disabled
    );
    packages::set_enabled(&d, "org.example.notes", true).unwrap();
    // a base APK and a split, one session
    let dir = tmpdir("split");
    let (base, split) = (dir.join("base.apk"), dir.join("split_config.arm64.apk"));
    std::fs::write(&base, b"PK\x03\x04base").unwrap();
    std::fs::write(&split, b"PK\x03\x04split").unwrap();
    packages::install_split(
        &d,
        &[base.clone(), split],
        Default::default(),
        &Cancel::new(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(
        f.phone(id).lock().unwrap().installed,
        vec![b"PK\x03\x04base".to_vec(), b"PK\x03\x04split".to_vec()]
    );
    let txt = dir.join("x.apk");
    std::fs::write(&txt, b"nope").unwrap();
    assert!(
        packages::install_split(
            &d,
            &[base, txt],
            Default::default(),
            &Cancel::new(),
            &mut |_, _| {}
        )
        .is_err()
    );
    // a backup with its meta.json
    f.phone(id).lock().unwrap().files.insert(
        b"/data/app/~~a==/org.example.notes-b==/base.apk".to_vec(),
        buddy_fake::Node::file(b"PK\x03\x04apk"),
    );
    let out = packages::backup(&d, "org.example.notes", &dir, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(out.ends_with("org.example.notes-42"));
    let meta = std::fs::read_to_string(out.join("meta.json")).unwrap();
    assert!(meta.contains("\"version_name\": \"4.2\""), "{meta}");
    assert!(
        meta.contains(&buddy_fake::companion::sha256_hex(b"PK\x03\x04apk")),
        "{meta}"
    );
    // root: none, then su
    assert_eq!(packages::detect_root(&d).unwrap(), packages::Root::No);
    f.phone(id).lock().unwrap().su = true;
    assert_eq!(packages::detect_root(&d).unwrap(), packages::Root::Su);
    let _ = std::fs::remove_dir_all(&dir);
}

// --- P5: the network over ADB ---

#[test]
fn sockets_with_their_apps_and_the_overview() {
    let f = FakeServer::start();
    let id = f.add_phone("NET", Phone::default());
    let d = device(&f, "NET", id);
    let socks = buddy_device::net::sockets(&d).unwrap();
    assert_eq!(socks.len(), 4);
    let names = buddy_device::net::uid_names(&packages::list(&d, &Cancel::new()).unwrap());
    let web = socks
        .iter()
        .find(|s| s.remote.1 == 443 && s.proto == "tcp")
        .unwrap();
    assert_eq!(names[&web.uid], vec!["org.example.notes".to_owned()]);
    assert!(
        socks
            .iter()
            .any(|s| s.proto == "udp" && s.uid == 1051 && s.listening())
    );
    let o = buddy_device::net::overview(&d).unwrap();
    let get = |k: &str| o.facts.iter().find(|(l, _)| l == k).map(|(_, v)| v.clone());
    assert_eq!(get("Active network").as_deref(), Some("100"));
    assert_eq!(get("Network").as_deref(), Some("WIFI"));
    assert_eq!(get("Private DNS").as_deref(), Some("strict: dns.example"));
}
