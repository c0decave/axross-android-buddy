//! Review 012 (correctness F3, F4, F7, F8, Info 9) against the fake phone:
//! an adbd without `stat_v2` (Android 7.1 and older) and its symlinked
//! `/sdcard`; names of 231-255 bytes; sizes of 4 GiB and more from a v1
//! server; a file of this computer that can't be written is that file's
//! error, never the connection's.

use std::time::Duration;

use buddy_adb::sync::size_is;
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::files::{self, Conflict};
use buddy_fake::{FakeServer, Node, Phone};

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
    let d = base.join(format!("buddy-edges-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A phone as Android 7 has it: no stat_v2 / ls_v2, `/sdcard` a link to
/// `/storage/emulated/0`.
fn android7() -> Phone {
    let mut ph = Phone {
        features: "shell_v2,cmd".into(),
        ..Phone::default()
    };
    let moved: Vec<(Vec<u8>, Node)> = ph
        .files
        .iter()
        .filter(|(k, _)| k.starts_with(b"/sdcard"))
        .map(|(k, n)| (k.clone(), n.clone()))
        .collect();
    for (k, n) in moved {
        ph.files.remove(&k);
        let mut nk = b"/storage/emulated/0".to_vec();
        nk.extend_from_slice(&k[b"/sdcard".len()..]);
        ph.files.insert(nk, n);
    }
    for d in [&b"/storage"[..], b"/storage/emulated"] {
        ph.files.insert(d.to_vec(), Node::dir());
    }
    ph.files.insert(
        b"/sdcard".to_vec(),
        Node::Symlink {
            target: b"/storage/emulated/0".to_vec(),
        },
    );
    ph
}

/// F3: the Files tab's start folder `/sdcard` (a link) lists on an adbd
/// whose STAT is an lstat; a link to a folder in a listing is a folder.
#[test]
fn the_sdcard_link_lists_on_an_adbd_without_stat_v2() {
    let f = FakeServer::start();
    let id = f.add_phone("COR7", android7());
    let dev = device(&f, "COR7", id);
    let ctl = Ctl::timeout(Duration::from_secs(5));
    assert!(files::list(&dev, b"/storage/emulated/0", &ctl).is_ok());
    let start = files::list(&dev, b"/sdcard", &ctl).expect("the start folder");
    assert!(start.iter().any(|e| e.name == b"Download"), "{start:?}");
    let root = files::list(&dev, b"/", &ctl).unwrap();
    let sd = root.iter().find(|e| e.name == b"sdcard").unwrap();
    assert!(sd.is_dir() && sd.link_dir, "{sd:?}");
    // a pull of the link's folder works too
    let dir = tmpdir("a7");
    let r = files::pull_with(
        &dev,
        b"/sdcard/Download",
        &dir,
        &files::Opts::manager(Conflict::Skip),
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap()
    .0;
    assert_eq!(r.failed(), 0, "{r:?}");
    assert!(dir.join("Download/hello.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// F4: a name of 240 bytes (80 CJK characters) is pulled, pushed and
/// copied inside the phone: the part files have short names of their own.
#[test]
fn a_long_name_is_copied_every_way() {
    let name: Vec<u8> = "写".repeat(80).into_bytes();
    let mut path = b"/sdcard/Download/".to_vec();
    path.extend_from_slice(&name);
    let mut ph = Phone::default();
    ph.files.insert(path.clone(), Node::file(b"long name"));
    let f = FakeServer::start();
    let id = f.add_phone("COR8", ph);
    let dev = device(&f, "COR8", id);
    let dir = tmpdir("long");
    let opts = files::Opts::manager(Conflict::Skip);
    let (rep, _) = files::pull_with(&dev, &path, &dir, &opts, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(rep.failed(), 0, "{:?}", rep.errors);
    let local = dir.join(String::from_utf8(name.clone()).unwrap());
    assert_eq!(std::fs::read(&local).unwrap(), b"long name");
    let (rep, _) = files::push_with(
        &dev,
        &local,
        b"/data/local/tmp",
        &opts,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep.failed(), 0, "{:?}", rep.errors);
    let (rep, _) = buddy_device::fileops::copy_within(
        &dev,
        std::slice::from_ref(&path),
        b"/sdcard",
        &opts,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep.failed(), 0, "{:?}", rep.errors);
    let _ = std::fs::remove_dir_all(&dir);
}

/// F7: a v1 server's sizes are the low 32 bits of the real ones: compared
/// so, a pushed file of 4 GiB and more is "in place".
#[test]
fn v1_sizes_are_compared_in_32_bits() {
    let big = 5u64 * 1024 * 1024 * 1024 + 7;
    assert!(size_is(false, big & 0xffff_ffff, big));
    assert!(!size_is(true, big & 0xffff_ffff, big));
    assert!(size_is(true, big, big));
    assert!(!size_is(false, 6, 7));
}

/// F8: a file of this computer that can't be written fails alone (with
/// keep_going), never as a "connection error" that stops every lane.
#[cfg(unix)]
#[test]
fn a_local_write_error_fails_one_file_not_the_job() {
    let mut ph = Phone::default();
    ph.files
        .insert(b"/sdcard/Download/a.txt".to_vec(), Node::file(b"aaa"));
    ph.files
        .insert(b"/sdcard/Download/b.txt".to_vec(), Node::file(b"bbb"));
    let f = FakeServer::start();
    let id = f.add_phone("F8", ph);
    let dev = device(&f, "F8", id);
    let dir = tmpdir("f8");
    // a folder where a.txt's part and file would go: only that file fails
    std::fs::create_dir_all(dir.join("Download/a.txt/x")).unwrap();
    let (rep, _) = files::pull_with(
        &dev,
        b"/sdcard/Download",
        &dir,
        &files::Opts::manager(Conflict::Overwrite),
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep.failed(), 1, "{rep:?}");
    assert!(
        !rep.errors[0].why.contains("connection error"),
        "{:?}",
        rep.errors
    );
    assert_eq!(
        std::fs::read(dir.join("Download/b.txt")).unwrap(),
        b"bbb",
        "{rep:?}"
    );
    assert!(!buddy_adb::AdbError::Local("x".into()).is_connection());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Confirmation N-I7: `pm install -g` came with Android 6 - an Android 5
/// phone gets the staged install without it (its `pm` refuses an unknown
/// option); Android 6 and later keep it.
#[test]
fn a_staged_install_passes_grant_only_from_android_6() {
    let f = FakeServer::start();
    let dir = tmpdir("ni7");
    let apk = dir.join("app.apk");
    std::fs::write(&apk, b"PK\x03\x04 an apk").unwrap();
    for (sdk, with_g) in [("21", false), ("23", true)] {
        let mut ph = Phone {
            features: "shell_v2".into(),
            ..Phone::default()
        };
        ph.props.insert("ro.build.version.sdk".into(), sdk.into());
        let serial = format!("NI7-{sdk}");
        let id = f.add_phone(&serial, ph);
        let dev = device(&f, &serial, id);
        buddy_device::packages::install(
            &dev,
            &apk,
            buddy_device::packages::InstallOptions {
                replace: true,
                downgrade: false,
                grant: true,
            },
            &Cancel::new(),
            &mut |_, _| {},
        )
        .unwrap();
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let pm: Vec<&String> = p
            .commands
            .iter()
            .filter(|c| c.starts_with("pm install"))
            .collect();
        assert_eq!(pm.len(), 1, "{:?}", p.commands);
        assert_eq!(pm[0].contains(" -g "), with_g, "sdk {sdk}: {pm:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// F6: Android 6 and older have no `cmd`: an APK from this computer goes
/// through /data/local/tmp and `pm install` there - never "cmd: not found"
/// - and nothing is left behind.
#[test]
fn an_install_works_without_cmd() {
    let ph = Phone {
        features: "shell_v2".into(),
        ..Phone::default()
    };
    let f = FakeServer::start();
    let id = f.add_phone("F6", ph);
    let dev = device(&f, "F6", id);
    let dir = tmpdir("f6");
    let apk = dir.join("app.apk");
    std::fs::write(&apk, b"PK\x03\x04 an apk of its own").unwrap();
    buddy_device::packages::install(
        &dev,
        &apk,
        buddy_device::packages::InstallOptions {
            replace: true,
            downgrade: false,
            grant: false,
        },
        &Cancel::new(),
        &mut |_, _| {},
    )
    .unwrap();
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert_eq!(p.installed, vec![b"PK\x03\x04 an apk of its own".to_vec()]);
    assert!(
        !p.commands.iter().any(|c| c.starts_with("cmd ")),
        "{:?}",
        p.commands
    );
    assert!(
        !p.files
            .keys()
            .any(|k| k.windows(15).any(|w| w == b".buddy-install-")),
        "left behind"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
