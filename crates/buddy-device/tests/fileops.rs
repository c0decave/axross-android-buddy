//! The file manager's work inside the phone (0.1.2), against the fake
//! phone: copy and move between the phone's folders (a rename on one file
//! system, a verified copy across), the conflicts, names with spaces,
//! quotes, newlines and any bytes, a folder never into itself, a copy that
//! does not verify keeps its source, a folder's size, SHA-256 on the
//! phone, APKs installed from the phone (direct, staged, splits), and the
//! transfers' new choices (rename, errors per file, the copies listed).

use std::time::Duration;

use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::fileops::{self, Size};
use buddy_device::files::{self, Conflict, Opts};
use buddy_device::packages::{self, InstallOptions};
use buddy_fake::{FakeServer, Node, Phone, tree};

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
    let d = base.join(format!("buddy-fileops-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Names a shell would get wrong unquoted.
const ODD: &[u8] = b"it's a \"name\"\nwith $(rm -rf x) & \xc3\xa4\xe2\x9c\x93 `x`;";

fn phone() -> Phone {
    let mut odd = b"/sdcard/Music/".to_vec();
    odd.extend_from_slice(ODD);
    let mut odd_in = odd.clone();
    odd_in.extend_from_slice(b"/song one.mp3");
    let mut p = Phone::new("Pixel");
    p.files = tree(&[
        (b"/sdcard/Music/a.mp3", b"aaaa"),
        (b"/sdcard/Music/album/b.mp3", b"bbbbbb"),
        (b"/sdcard/Music/album/deep/c.mp3", b"cc"),
        (&odd_in, b"odd song"),
        (b"/sdcard/Download/x.txt", b"old x"),
        (b"/data/local/tmp/.keep", b""),
    ]);
    p
}

fn data(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

fn exists(f: &FakeServer, id: u64, path: &[u8]) -> bool {
    f.phone(id).lock().unwrap().files.contains_key(path)
}

fn odd(prefix: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut v = prefix.to_vec();
    v.extend_from_slice(ODD);
    v.extend_from_slice(rest);
    v
}

#[test]
fn copy_inside_the_phone_with_odd_names_and_conflicts() {
    let f = FakeServer::start();
    let id = f.add_phone("C1", phone());
    let d = device(&f, "C1", id);
    let c = Cancel::new();
    let srcs = vec![
        b"/sdcard/Music/a.mp3".to_vec(),
        b"/sdcard/Music/album".to_vec(),
        odd(b"/sdcard/Music/", b""),
    ];
    let (r, pairs) = fileops::copy_within(
        &d,
        &srcs,
        b"/sdcard/Download",
        &Opts::manager(Conflict::Skip),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 4, "{r:?}");
    assert_eq!(r.failed(), 0, "{r:?}");
    assert_eq!(pairs.len(), 4);
    assert_eq!(data(&f, id, b"/sdcard/Download/a.mp3").unwrap(), b"aaaa");
    assert_eq!(
        data(&f, id, b"/sdcard/Download/album/deep/c.mp3").unwrap(),
        b"cc"
    );
    assert_eq!(
        data(&f, id, &odd(b"/sdcard/Download/", b"/song one.mp3")).unwrap(),
        b"odd song"
    );
    // the sources are all still there
    assert!(exists(&f, id, b"/sdcard/Music/album/deep/c.mp3"));
    // no part file left
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .files
            .keys()
            .any(|k| k.windows(11).any(|w| w == b"buddy-part-")),
        "a part file left"
    );
    // again with Skip: all skipped
    let (r, _) = fileops::copy_within(
        &d,
        &srcs[..1],
        b"/sdcard/Download",
        &Opts::manager(Conflict::Skip),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.skipped), (0, 1));
    // Rename: a free name
    let (r, _) = fileops::copy_within(
        &d,
        &srcs[..1],
        b"/sdcard/Download",
        &Opts::manager(Conflict::Rename),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.renamed), (1, 1));
    assert!(exists(&f, id, b"/sdcard/Download/a (2).mp3"));
    // into its own folder: a copy under a free name, whatever the choice
    let (r, _) = fileops::copy_within(
        &d,
        &[b"/sdcard/Download/x.txt".to_vec()],
        b"/sdcard/Download",
        &Opts::manager(Conflict::Skip),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(
        data(&f, id, b"/sdcard/Download/x (2).txt").unwrap(),
        b"old x"
    );
    // Overwrite: the target replaced
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .insert(b"/sdcard/Music/x.txt".to_vec(), Node::file(b"new x"));
    let (r, _) = fileops::copy_within(
        &d,
        &[b"/sdcard/Music/x.txt".to_vec()],
        b"/sdcard/Download",
        &Opts::manager(Conflict::Overwrite),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(data(&f, id, b"/sdcard/Download/x.txt").unwrap(), b"new x");
    // every path went in quoted: the odd name's "$(rm" never ran
    assert!(exists(&f, id, &odd(b"/sdcard/Music/", b"/song one.mp3")));
}

#[test]
fn a_folder_never_goes_into_itself() {
    let f = FakeServer::start();
    let id = f.add_phone("C2", phone());
    let d = device(&f, "C2", id);
    let c = Cancel::new();
    for dest in [
        &b"/sdcard/Music/album"[..],
        b"/sdcard/Music/album/deep",
        // (an alias: the phone resolves /storage/emulated/0 to /sdcard's)
        b"/storage/emulated/0/Music/album/deep",
    ] {
        let e = fileops::copy_within(
            &d,
            &[b"/sdcard/Music/album".to_vec()],
            dest,
            &Opts::manager(Conflict::Skip),
            &c,
            &mut |_| {},
        );
        assert!(
            matches!(e, Err(AdbError::Refused(_))),
            "copy into {dest:?}: {e:?}"
        );
        let e = fileops::move_within(
            &d,
            &[b"/sdcard/Music/album".to_vec()],
            dest,
            Conflict::Skip,
            &c,
            &mut |_| {},
        );
        assert!(
            matches!(e, Err(AdbError::Refused(_))),
            "move into {dest:?}: {e:?}"
        );
    }
    // a root is never moved
    let e = fileops::move_within(
        &d,
        &[b"/sdcard".to_vec()],
        b"/data/local/tmp",
        Conflict::Skip,
        &c,
        &mut |_| {},
    );
    assert!(matches!(e, Err(AdbError::Refused(_))), "{e:?}");
    assert!(exists(&f, id, b"/sdcard/Music/album/deep/c.mp3"));
}

#[test]
fn a_move_on_one_file_system_is_a_rename() {
    let f = FakeServer::start();
    let id = f.add_phone("M1", phone());
    let d = device(&f, "M1", id);
    let r = fileops::move_within(
        &d,
        &[b"/sdcard/Music/album".to_vec(), odd(b"/sdcard/Music/", b"")],
        b"/sdcard/Download",
        Conflict::Skip,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.failed(), r.hashed), (2, 0, 0), "{r:?}");
    assert!(exists(&f, id, b"/sdcard/Download/album/deep/c.mp3"));
    assert!(!exists(&f, id, b"/sdcard/Music/album"));
    assert!(exists(&f, id, &odd(b"/sdcard/Download/", b"/song one.mp3")));
    let cmds = f.phone(id).lock().unwrap().commands.clone();
    assert!(
        cmds.iter()
            .any(|c| c.starts_with("mv -n -- /sdcard/Music/album"))
    );
    assert!(
        !cmds.iter().any(|c| c.starts_with("cp ")),
        "copied: {cmds:?}"
    );
    // a clash with Skip: left
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .insert(b"/sdcard/Music/x.txt".to_vec(), Node::file(b"new x"));
    let r = fileops::move_within(
        &d,
        &[b"/sdcard/Music/x.txt".to_vec()],
        b"/sdcard/Download",
        Conflict::Skip,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.skipped), (0, 1));
    assert_eq!(data(&f, id, b"/sdcard/Music/x.txt").unwrap(), b"new x");
    assert_eq!(data(&f, id, b"/sdcard/Download/x.txt").unwrap(), b"old x");
    // Overwrite: file over file
    let r = fileops::move_within(
        &d,
        &[b"/sdcard/Music/x.txt".to_vec()],
        b"/sdcard/Download",
        Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(data(&f, id, b"/sdcard/Download/x.txt").unwrap(), b"new x");
    assert!(!exists(&f, id, b"/sdcard/Music/x.txt"));
}

#[test]
fn a_move_across_file_systems_copies_verifies_and_then_removes() {
    let f = FakeServer::start();
    let id = f.add_phone("M2", phone());
    let d = device(&f, "M2", id);
    let r = fileops::move_within(
        &d,
        &[b"/sdcard/Music/album".to_vec()],
        b"/data/local/tmp",
        Conflict::Skip,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.failed(), 0, "{r:?}");
    assert_eq!((r.files, r.hashed, r.deleted), (2, 2, 2), "{r:?}");
    assert_eq!(
        data(&f, id, b"/data/local/tmp/album/deep/c.mp3").unwrap(),
        b"cc"
    );
    // the files and then their (now empty) folders went
    assert!(!exists(&f, id, b"/sdcard/Music/album"), "the folder stayed");
    let cmds = f.phone(id).lock().unwrap().commands.clone();
    assert!(cmds.iter().any(|c| c.starts_with("sha256sum -- ")));
}

#[test]
fn a_move_whose_copy_does_not_verify_keeps_its_source() {
    let f = FakeServer::start();
    let mut p = phone();
    // every file the phone writes gets a byte changed (sizes still agree)
    p.corrupt = true;
    let id = f.add_phone("M3", p);
    let d = device(&f, "M3", id);
    let r = fileops::move_within(
        &d,
        &[b"/sdcard/Music/album".to_vec()],
        b"/data/local/tmp",
        Conflict::Skip,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert!(r.failed() > 0, "{r:?}");
    assert_eq!(r.deleted, 0);
    assert!(
        r.errors.iter().any(|e| e.why.contains("SHA-256")),
        "{:?}",
        r.errors
    );
    assert_eq!(
        data(&f, id, b"/sdcard/Music/album/deep/c.mp3").unwrap(),
        b"cc"
    );
    assert_eq!(
        data(&f, id, b"/sdcard/Music/album/b.mp3").unwrap(),
        b"bbbbbb"
    );
}

#[test]
fn sizes_sums_and_file_systems() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", phone());
    let d = device(&f, "S1", id);
    let c = Cancel::new();
    let s = fileops::tree_size(&d, b"/sdcard/Music", &c).unwrap();
    assert_eq!(
        s,
        Size {
            bytes: 4 + 6 + 2 + 8,
            files: 4,
            folders: 3,
            unreadable: 0
        }
    );
    let sums = fileops::sha256_many(
        &d,
        &[
            b"/sdcard/Music/a.mp3".to_vec(),
            b"/sdcard/none".to_vec(),
            odd(b"/sdcard/Music/", b"/song one.mp3"),
        ],
        &c,
    )
    .unwrap();
    assert_eq!(
        sums[0].as_deref(),
        Some("61be55a8e2f6b4e172338bddf184d6dbee29c98853e0a0485ecee7f27b9af0b4")
    );
    assert_eq!(sums[1], None);
    assert!(sums[2].is_some());
    assert_eq!(
        fileops::same_fs(&d, b"/sdcard/Music", b"/sdcard/Download", &c).unwrap(),
        Some(true)
    );
    assert_eq!(
        fileops::same_fs(&d, b"/sdcard/Music", b"/data/local/tmp", &c).unwrap(),
        Some(false)
    );
}

#[test]
fn apks_on_the_phone_install_direct_or_staged() {
    let f = FakeServer::start();
    let mut p = phone();
    p.files.insert(
        b"/sdcard/Download/app.apk".to_vec(),
        Node::file(b"PK\x03\x04base"),
    );
    p.files.insert(
        b"/sdcard/Download/split_en.apk".to_vec(),
        Node::file(b"PK\x03\x04split"),
    );
    p.files
        .insert(b"/sdcard/Download/no.apk".to_vec(), Node::file(b"nope"));
    let id = f.add_phone("I1", p);
    let d = device(&f, "I1", id);
    let c = Cancel::new();
    let opts = InstallOptions {
        replace: true,
        ..Default::default()
    };
    packages::install_phone(&d, &[b"/sdcard/Download/app.apk".to_vec()], opts, &c).unwrap();
    assert_eq!(
        f.phone(id).lock().unwrap().installed,
        vec![b"PK\x03\x04base".to_vec()]
    );
    // a split set in one session
    packages::install_phone(
        &d,
        &[
            b"/sdcard/Download/app.apk".to_vec(),
            b"/sdcard/Download/split_en.apk".to_vec(),
        ],
        opts,
        &c,
    )
    .unwrap();
    assert_eq!(f.phone(id).lock().unwrap().installed.len(), 3);
    // not an APK: refused by the phone, said
    let e = packages::install_phone(&d, &[b"/sdcard/Download/no.apk".to_vec()], opts, &c);
    assert!(e.is_err(), "{e:?}");
    // the package manager can't read the shared storage: staged
    f.phone(id).lock().unwrap().pm_reads_tmp_only = true;
    f.phone(id).lock().unwrap().installed.clear();
    packages::install_phone(&d, &[b"/sdcard/Download/app.apk".to_vec()], opts, &c).unwrap();
    packages::install_phone(
        &d,
        &[
            b"/sdcard/Download/app.apk".to_vec(),
            b"/sdcard/Download/split_en.apk".to_vec(),
        ],
        opts,
        &c,
    )
    .unwrap();
    let ph = f.phone(id);
    let ph = ph.lock().unwrap();
    assert_eq!(ph.installed.len(), 3);
    assert!(
        ph.commands.iter().any(
            |c| c.starts_with("cp -- /sdcard/Download/app.apk /data/local/tmp/.buddy-install-")
        ),
        "{:?}",
        ph.commands
    );
    // the staged copies are gone again
    assert!(
        !ph.files
            .keys()
            .any(|k| k.starts_with(b"/data/local/tmp/.buddy-install-")),
        "staged files left"
    );
}

#[test]
fn transfers_rename_on_clash_and_note_errors_per_file() {
    let f = FakeServer::start();
    let id = f.add_phone("T1", phone());
    let d = device(&f, "T1", id);
    let c = Cancel::new();
    let dir = tmpdir("t1");
    std::fs::write(dir.join("a.mp3"), b"here").unwrap();
    // pull with Rename: "a (2).mp3"
    let (r, copied) = files::pull_with(
        &d,
        b"/sdcard/Music/a.mp3",
        &dir,
        &Opts::manager(Conflict::Rename),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.renamed), (1, 1));
    assert_eq!(std::fs::read(dir.join("a (2).mp3")).unwrap(), b"aaaa");
    assert_eq!(std::fs::read(dir.join("a.mp3")).unwrap(), b"here");
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0].phone, b"/sdcard/Music/a.mp3");
    // push with Rename: "x (2).txt" on the phone
    std::fs::write(dir.join("x.txt"), b"pc x").unwrap();
    let (r, copied) = files::push_with(
        &d,
        &dir.join("x.txt"),
        b"/sdcard/Download",
        &Opts::manager(Conflict::Rename),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.renamed), (1, 1), "{r:?}");
    assert_eq!(
        data(&f, id, b"/sdcard/Download/x (2).txt").unwrap(),
        b"pc x"
    );
    assert_eq!(copied[0].phone, b"/sdcard/Download/x (2).txt");
    // a folder in a file's place: that file's error, the others go on
    let up = dir.join("up");
    std::fs::create_dir_all(&up).unwrap();
    std::fs::write(up.join("one.txt"), b"1").unwrap();
    std::fs::write(up.join("two.txt"), b"2").unwrap();
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .insert(b"/sdcard/Download/up/one.txt".to_vec(), Node::dir());
    let (r, copied) = files::push_with(
        &d,
        &up,
        b"/sdcard/Download",
        &Opts::manager(Conflict::Overwrite),
        &c,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.failed()), (1, 1), "{r:?}");
    assert!(r.errors[0].path.contains("one.txt"), "{:?}", r.errors);
    assert_eq!(copied.len(), 1);
    assert_eq!(data(&f, id, b"/sdcard/Download/up/two.txt").unwrap(), b"2");
    // without keep_going it stops, as before
    let e = files::push(
        &d,
        &up,
        b"/sdcard/Download",
        Conflict::Overwrite,
        &c,
        &mut |_| {},
    );
    assert!(e.is_err(), "{e:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
