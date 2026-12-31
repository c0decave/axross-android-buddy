//! Review 0.2.0 regressions, root extras "An app with its data"
//! (bootroot::backup_full / restore_data):
//! - security M2: the backup's package must be the one named, the archive's
//!   members are checked, the archive is never staged in the shared /tmp;
//! - security L2 / privacy M2: the phone's copy is private (umask 077, an
//!   unguessable folder, never `chmod 644`) and gone afterwards; the backup
//!   here is the user's alone (0700 folder, 0600 data.tar);
//! - security I3: system apps refused.

use std::path::PathBuf;
use std::time::Duration;

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::bootroot as br;
use buddy_device::tarcheck;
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
    let d = buddy_fake::scratch::shared(format!("rev020-rootdata-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn file(f: &FakeServer, id: u64, p: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(p) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

fn left_in_tmp(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .filter(|k| k.starts_with("/data/local/tmp/buddy-data-") || k.contains("/.buddy-restore-"))
        .collect()
}

/// (security M2 part 1) the notes' backup restored "as" another app.
#[test]
fn a_backup_of_another_app_is_refused() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "RST1", Phone::new("Pixel_7").rooted());
    let dir = tmp("a");
    let out =
        br::backup_full(&dev, "org.example.notes", &dir, &Cancel::new(), &mut |_| {}).unwrap();
    let prefs = b"/data/data/org.example.notes/shared_prefs/prefs.xml".to_vec();
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .insert(prefs.clone(), Node::file(b"notes' newer data"));
    let before = f.phone(id).lock().unwrap().commands.len();
    let e = br::restore_data(
        &dev,
        "com.example.other",
        &out.join("data.tar"),
        &Cancel::new(),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("this backup is of org.example.notes"), "{e}");
    assert_eq!(
        file(&f, id, &prefs).as_deref(),
        Some(&b"notes' newer data"[..])
    );
    let cmds = f.phone(id).lock().unwrap().commands[before..].join("\n");
    assert!(!cmds.contains("rm -rf /data/data/"), "{cmds}");
    // (no meta.json: refused too)
    let bare = tmp("a-bare");
    std::fs::copy(out.join("data.tar"), bare.join("data.tar")).unwrap();
    let e = br::restore_data(
        &dev,
        "org.example.notes",
        &bare.join("data.tar"),
        &Cancel::new(),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("meta.json"), "{e}");
}

/// (security M2 part 2) a member outside the app's folder.
#[test]
fn a_member_outside_the_package_is_refused() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "RST2", Phone::new("Pixel_7").rooted());
    let dir = tmp("b");
    let out =
        br::backup_full(&dev, "org.example.notes", &dir, &Cancel::new(), &mut |_| {}).unwrap();
    for members in [
        vec![
            ("org.example.notes/a", b'0', "", &b"x"[..]),
            ("com.android.settings/files/evil", b'0', "", &b"EVIL"[..]),
        ],
        vec![("/data/adb/service.d/evil.sh", b'0', "", &b"EVIL"[..])],
        vec![(
            "org.example.notes/../com.android.settings/files/evil",
            b'0',
            "",
            &b"EVIL"[..],
        )],
        vec![
            ("org.example.notes/x", b'2', "/data/adb/service.d", &b""[..]),
            ("org.example.notes/x/evil.sh", b'0', "", &b"EVIL"[..]),
        ],
    ] {
        std::fs::write(out.join("data.tar"), tarcheck::build(&members)).unwrap();
        let e = br::restore_data(
            &dev,
            "org.example.notes",
            &out.join("data.tar"),
            &Cancel::new(),
        );
        assert!(e.is_err(), "{members:?}");
    }
    assert_eq!(
        file(&f, id, b"/data/data/com.android.settings/files/evil"),
        None
    );
    // the fake's own format of 0.2.0-preview.1's repro: not a tar at all
    std::fs::write(
        out.join("data.tar"),
        b"FAKETAR1\norg.example.notes/a\t1\nx\ncom.android.settings/files/evil\t4\nEVIL",
    )
    .unwrap();
    assert!(
        br::restore_data(
            &dev,
            "org.example.notes",
            &out.join("data.tar"),
            &Cancel::new()
        )
        .is_err()
    );
    assert!(left_in_tmp(&f, id).is_empty(), "{:?}", left_in_tmp(&f, id));
}

/// (security M2 part 3, privacy R5) nothing is staged in the shared
/// temporary folder: a link planted where 0.2.0-preview.1 staged is not
/// written through.
#[cfg(unix)]
#[test]
fn nothing_is_staged_in_the_shared_tmp() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "RST3", Phone::new("Pixel_7").rooted());
    let dir = tmp("c");
    let out =
        br::backup_full(&dev, "org.example.notes", &dir, &Cancel::new(), &mut |_| {}).unwrap();
    let staged = buddy_fake::scratch::shared(format!("buddy-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged);
    std::fs::create_dir_all(&staged).unwrap();
    let victim = dir.join("victim.txt");
    std::fs::write(&victim, b"the user's own file").unwrap();
    std::os::unix::fs::symlink(&victim, staged.join("buddy-data-org.example.notes.tar")).unwrap();
    br::restore_data(
        &dev,
        "org.example.notes",
        &out.join("data.tar"),
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"the user's own file");
    let _ = std::fs::remove_dir_all(&staged);
    assert!(left_in_tmp(&f, id).is_empty(), "{:?}", left_in_tmp(&f, id));
}

/// (security L2, privacy M2/R4) private on the phone and here; the restore
/// swaps the app's folder only after the archive was extracted.
#[test]
fn the_app_data_stays_private_and_the_restore_swaps_last() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "RST4", Phone::new("Pixel_7").rooted());
    let dir = tmp("d");
    let out =
        br::backup_full(&dev, "org.example.notes", &dir, &Cancel::new(), &mut |_| {}).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&out), 0o700);
        assert_eq!(mode(&out.join("data.tar")), 0o600);
    }
    let checked = tarcheck::check_app_tar(
        &mut std::fs::File::open(out.join("data.tar")).unwrap(),
        "org.example.notes",
    )
    .unwrap();
    assert!(checked.members >= 2);
    let cmds = f.phone(id).lock().unwrap().commands.join("\n");
    assert!(!cmds.contains("chmod 644"), "{cmds}");
    assert!(
        cmds.contains("umask 077 && mkdir /data/local/tmp/buddy-data-"),
        "{cmds}"
    );
    assert!(left_in_tmp(&f, id).is_empty(), "{:?}", left_in_tmp(&f, id));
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
    assert!(file(&f, id, &prefs).unwrap().starts_with(b"<map>"));
    let cmds = f.phone(id).lock().unwrap().commands.join("\n");
    let x = cmds.find("tar -xf").unwrap();
    let aside = cmds.find("mv /data/data/org.example.notes ").unwrap();
    assert!(
        x < aside,
        "extracted before the app's folder is moved: {cmds}"
    );
    // (confirmation review L4) the old data is moved aside, never deleted
    // before the new folder is in place
    assert!(
        !cmds.contains("rm -rf /data/data/org.example.notes"),
        "{cmds}"
    );
    assert!(left_in_tmp(&f, id).is_empty(), "{:?}", left_in_tmp(&f, id));
}

/// (confirmation review L4) a leftover sweep never takes another job's
/// private folder (its extraction) that this process holds.
#[test]
fn the_sweep_leaves_a_held_restore_alone() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "RST8", Phone::new("Pixel_7").rooted());
    let hold = buddy_device::files::TmpHold::new("buddy-data-aaaaaaaaaaaaaaaa");
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        p.files.insert(
            b"/data/local/tmp/buddy-data-aaaaaaaaaaaaaaaa".to_vec(),
            Node::dir(),
        );
        p.files.insert(
            b"/data/local/tmp/buddy-data-aaaaaaaaaaaaaaaa/stage".to_vec(),
            Node::dir(),
        );
    }
    // (another root job starts: its sweep runs)
    let dir = tmp("h");
    br::backup_full(&dev, "org.example.notes", &dir, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .files
            .contains_key(b"/data/local/tmp/buddy-data-aaaaaaaaaaaaaaaa/stage".as_slice()),
        "a held extraction was swept"
    );
    drop(hold);
}

/// (security I3) a system app's data is never saved or replaced.
#[test]
fn system_apps_are_refused() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_7").rooted();
    for pkg in p.packages.iter_mut() {
        if pkg.name == "org.example.notes" {
            pkg.uid = 1000;
        }
    }
    let (dev, _) = open(&f, "RST5", p);
    let dir = tmp("e");
    let e = br::backup_full(&dev, "org.example.notes", &dir, &Cancel::new(), &mut |_| {})
        .unwrap_err()
        .to_string();
    assert!(e.contains("part of the system"), "{e}");
}

/// (privacy M2) a backup cut on the phone leaves nothing there: a stopped
/// job still deletes its copy (the clean-up is not cancelled with it), and
/// a leftover of an earlier run is swept at the next connect.
#[test]
fn leftovers_are_swept() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "RST6", Phone::new("Pixel_7").rooted());
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        p.files.insert(
            b"/data/local/tmp/buddy-data-0123456789abcdef".to_vec(),
            Node::dir(),
        );
        p.files.insert(
            b"/data/local/tmp/buddy-data-0123456789abcdef/data.tar".to_vec(),
            Node::file(b"an app's data"),
        );
        p.files.insert(
            b"/data/local/tmp/buddy-data-org.example.notes.tar".to_vec(),
            Node::file(b"0.2.0-preview.1's name"),
        );
        p.files
            .insert(b"/data/local/tmp/keep-me".to_vec(), Node::file(b"not ours"));
    }
    let gone = buddy_device::files::sweep_tmp(&dev, &Cancel::new()).unwrap();
    assert_eq!(gone, 2);
    assert!(left_in_tmp(&f, id).is_empty(), "{:?}", left_in_tmp(&f, id));
    assert!(file(&f, id, b"/data/local/tmp/keep-me").is_some());
    // (a name in use by this process is left alone)
    let hold = buddy_device::files::TmpHold::new("buddy-data-fedcba9876543210");
    f.phone(id).lock().unwrap().files.insert(
        b"/data/local/tmp/buddy-data-fedcba9876543210".to_vec(),
        Node::dir(),
    );
    buddy_device::files::sweep_tmp(&dev, &Cancel::new()).unwrap();
    assert_eq!(left_in_tmp(&f, id).len(), 1);
    drop(hold);
    buddy_device::files::sweep_tmp(&dev, &Cancel::new()).unwrap();
    assert!(left_in_tmp(&f, id).is_empty());
    // (a stopped backup: its clean-up still runs)
    let cancel = Cancel::new();
    cancel.cancel();
    let dir = tmp("f");
    assert!(br::backup_full(&dev, "org.example.notes", &dir, &cancel, &mut |_| {}).is_err());
    assert!(left_in_tmp(&f, id).is_empty(), "{:?}", left_in_tmp(&f, id));
}

/// (review 0.2.2 confirmation, L-c) a replace's checked copies left by a
/// quit or a cut cable (`.buddy-replace-*`) are swept once an hour old; a
/// newer one (a replace at work) is left alone.
#[test]
fn a_replaces_old_copies_are_swept() {
    let f = FakeServer::start();
    let (dev, id) = open(&f, "RST7", Phone::new("Pixel_7"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as u32;
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        for (name, mtime) in [("old0123456789", now - 7200), ("new0123456789", now - 60)] {
            let dir = format!("/data/local/tmp/.buddy-replace-{name}");
            let mut d = Node::dir();
            if let Node::Dir { mtime: m, .. } = &mut d {
                *m = mtime;
            }
            p.files.insert(dir.clone().into_bytes(), d);
            p.files.insert(
                format!("{dir}/0/app.apk").into_bytes(),
                Node::file(b"a checked copy"),
            );
        }
    }
    buddy_device::files::sweep_tmp(&dev, &Cancel::new()).unwrap();
    let left: Vec<String> = f
        .phone(id)
        .lock()
        .unwrap()
        .files
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .filter(|k| k.contains("/.buddy-replace-"))
        .collect();
    assert!(
        left.iter().all(|k| k.contains("new0123456789")) && !left.is_empty(),
        "{left:?}"
    );
}
