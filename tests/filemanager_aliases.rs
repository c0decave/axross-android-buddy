//! Review 012 (security L1-L3, correctness F1): one file or folder under
//! two names. A move into the folder a source is already in, reached by
//! another path, must never remove the only copy; a root of the storage
//! is never moved or deleted by any name (an alias, a mount view); a link
//! is moved as the link, never what it leads to.

use std::path::PathBuf;
use std::time::Duration;

use axross_android_buddy::fileops::{self, Dest, FileJob, Srcs};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::files::{self, Conflict};
use buddy_device::identity;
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

fn tmpdir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-fma-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Correctness F1 on this computer: `Docs/Photos` moved into `link` (a
/// link to `Docs`) with "overwrite" - the folder it is in already, by
/// another name. Nothing is copied onto itself and nothing is removed.
#[cfg(unix)]
#[test]
fn a_move_into_its_own_folder_by_an_alias_keeps_the_only_copy() {
    let d = tmpdir("alias");
    let docs = d.join("Docs");
    let photos = docs.join("Photos");
    std::fs::create_dir_all(&photos).unwrap();
    std::fs::write(photos.join("a.jpg"), b"precious photo a").unwrap();
    std::fs::write(photos.join("b.jpg"), b"precious photo b").unwrap();
    std::os::unix::fs::symlink(&docs, d.join("link")).unwrap();
    for conflict in [
        Conflict::Overwrite,
        Conflict::Skip,
        Conflict::Newer,
        Conflict::Rename,
    ] {
        let job = FileJob {
            srcs: Srcs::Pc(vec![photos.clone()]),
            dest: Dest::Pc(d.join("link")),
            moving: true,
            conflict,
        };
        let r = fileops::run(None, &job, None, &Cancel::new(), &mut |_| {}).unwrap();
        assert_eq!(r.deleted, 0, "{conflict:?}: {r:?}");
        assert_eq!(
            std::fs::read(photos.join("a.jpg")).unwrap(),
            b"precious photo a",
            "{conflict:?}"
        );
        assert_eq!(
            std::fs::read(photos.join("b.jpg")).unwrap(),
            b"precious photo b"
        );
    }
    // a folder that holds a link back to the source: refused before a copy
    let other = d.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    std::os::unix::fs::symlink(&photos, other.join("Photos")).unwrap();
    let job = FileJob {
        srcs: Srcs::Pc(vec![photos.clone()]),
        dest: Dest::Pc(other.clone()),
        moving: true,
        conflict: Conflict::Overwrite,
    };
    let r = fileops::run(None, &job, None, &Cancel::new(), &mut |_| {});
    // (the link in the way is a "file": a folder merged onto a link
    // is the link's folder - the source itself)
    let r = r.unwrap();
    assert_eq!(r.deleted, 0, "{r:?}");
    assert!(photos.join("a.jpg").exists() && photos.join("b.jpg").exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// Correctness F1 on the phone: `/sdcard/DCIM/Camera` into
/// `/storage/emulated/0/DCIM` (the same folder under its real name) is
/// "already there": skipped, nothing copied onto itself or removed.
#[test]
fn a_phone_move_into_its_own_folder_by_an_alias_is_left() {
    let f = FakeServer::start();
    let id = f.add_phone("COR1", Phone::default());
    let dev = device(&f, "COR1", id);
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        p.files.insert(b"/storage".to_vec(), Node::dir());
        p.files.insert(b"/storage/emulated".to_vec(), Node::dir());
        p.files.insert(b"/storage/emulated/0".to_vec(), Node::dir());
        p.files
            .insert(b"/storage/emulated/0/DCIM".to_vec(), Node::dir());
        p.files
            .insert(b"/storage/emulated/0/DCIM/Camera".to_vec(), Node::dir());
        p.files.insert(
            b"/storage/emulated/0/DCIM/Camera/IMG_0001.jpg".to_vec(),
            Node::file(&[0xff, 0xd8, 0xff, 0xe0]),
        );
    }
    for conflict in [Conflict::Overwrite, Conflict::Skip, Conflict::Rename] {
        let job = FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/DCIM/Camera".to_vec()]),
            dest: Dest::Phone(b"/storage/emulated/0/DCIM".to_vec()),
            moving: true,
            conflict,
        };
        let r = fileops::run(Some(&dev), &job, None, &Cancel::new(), &mut |_| {}).unwrap();
        assert_eq!(r.deleted, 0, "{conflict:?}: {r:?}");
        assert_eq!(r.skipped, 1, "{conflict:?}: {r:?}");
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert!(
            p.files
                .contains_key(b"/sdcard/DCIM/Camera/IMG_0001.jpg".as_slice())
        );
        assert!(
            !p.commands.iter().any(|c| c.starts_with("rm ")),
            "{conflict:?}"
        );
    }
    // a copy there goes under a free name (it is its own folder)
    let r = buddy_device::fileops::copy_within(
        &dev,
        &[b"/sdcard/DCIM/Camera/IMG_0001.jpg".to_vec()],
        b"/storage/emulated/0/DCIM/Camera",
        &files::Opts::manager(Conflict::Skip),
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap()
    .0;
    assert_eq!(r.renamed, 1, "{r:?}");
}

/// A target folder that is a source folder under another name (a bind
/// mount, a link the user made): refused before anything is copied.
#[test]
fn a_phone_target_that_is_the_source_by_identity_is_refused() {
    let f = FakeServer::start();
    let mut p = Phone {
        files: tree(&[
            (b"/sdcard/Music/album/t1.mp3", b"track one"),
            (b"/data/local/tmp/.keep", b""),
        ]),
        ..Phone::default()
    };
    p.files
        .insert(b"/data/local/tmp/stuff".to_vec(), Node::dir());
    p.files
        .insert(b"/data/local/tmp/stuff/album".to_vec(), Node::dir());
    // /data/local/tmp/stuff/album is /sdcard/Music/album, mounted there
    p.binds.push((
        b"/data/local/tmp/stuff/album".to_vec(),
        b"/sdcard/Music/album".to_vec(),
    ));
    let id = f.add_phone("BIND", p);
    let dev = device(&f, "BIND", id);
    let r = buddy_device::fileops::move_within(
        &dev,
        &[b"/sdcard/Music/album".to_vec()],
        b"/data/local/tmp/stuff",
        Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    );
    let ph = f.phone(id);
    let ph = ph.lock().unwrap();
    assert!(
        ph.files
            .contains_key(b"/sdcard/Music/album/t1.mp3".as_slice()),
        "{r:?}"
    );
    assert!(!ph.commands.iter().any(|c| c.starts_with("rm ")), "{r:?}");
    if let Ok(r) = r {
        assert_eq!(r.deleted, 0, "{r:?}");
        assert!(r.failed() > 0, "{r:?}");
    }
}

/// Security L1: a phone -> PC move of an alias of the storage
/// (`/proc/self/root/sdcard`) is refused as Delete and a move inside the
/// phone refuse it: nothing leaves the phone.
#[test]
fn a_pull_move_of_a_storage_alias_is_refused() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel");
    p.files = tree(&[
        (b"/proc/self/root/sdcard/DCIM/a.jpg", b"aaaa"),
        (b"/proc/self/root/sdcard/Download/b.pdf", b"bbbbbb"),
    ]);
    p.links.push((b"/proc/self/root".to_vec(), b"/".to_vec()));
    let id = f.add_phone("S1", p);
    let d = device(&f, "S1", id);
    let alias = b"/proc/self/root/sdcard".to_vec();
    assert!(files::delete(&d, std::slice::from_ref(&alias), &Cancel::new()).is_err());
    let mv = buddy_device::fileops::move_within(
        &d,
        std::slice::from_ref(&alias),
        b"/data/local/tmp",
        Conflict::Skip,
        &Cancel::new(),
        &mut |_| {},
    );
    assert!(mv.is_err(), "move_within was not refused: {mv:?}");
    let me = identity::read(&d).unwrap();
    let dir = tmpdir("s1");
    let r = fileops::run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Phone(vec![alias.clone()]),
            dest: Dest::Pc(dir.clone()),
            moving: true,
            conflict: Conflict::Skip,
        },
        Some(&me),
        &Cancel::new(),
        &mut |_| {},
    );
    let left = f
        .phone(id)
        .lock()
        .unwrap()
        .files
        .keys()
        .filter(|k| k.ends_with(b".jpg") || k.ends_with(b".pdf"))
        .count();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(r.is_err(), "the pull move was not refused: {r:?}");
    assert_eq!(left, 2, "files left the phone");
}

/// Security L2: the storage under its mount views (5 path parts, mount
/// points that `readlink -f` gives back unchanged) is never deleted - by
/// shape, and by identity where a view has another shape.
#[test]
fn the_storage_under_its_mount_views_is_never_deleted() {
    for path in [
        &b"/mnt/user/0/emulated/0"[..],
        b"/mnt/user/0/emulated",
        b"/mnt/user/0/self/primary",
        b"/mnt/runtime/write/emulated/0",
        b"/mnt/runtime/default/emulated/0",
        b"/mnt/pass_through/0/emulated/0",
        b"/mnt/pass_through/0",
        b"/mnt/installer/0/emulated/0",
        b"/mnt/androidwritable/0/emulated/0",
        b"/mnt/expand/1234/media/0",
        b"/data/media/0/.",
        b"/storage/emulated/10",
    ] {
        assert!(
            !files::may_delete(path),
            "{}",
            String::from_utf8_lossy(path)
        );
    }
    for path in [
        &b"/mnt/media_rw/1234-ABCD/DCIM"[..],
        b"/sdcard/Download/x",
        b"/storage/1234-ABCD/DCIM",
        b"/data/local/tmp/x",
    ] {
        assert!(files::may_delete(path), "{}", String::from_utf8_lossy(path));
    }
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel");
    p.files = tree(&[
        (b"/mnt/user/0/emulated/0/DCIM/a.jpg", b"aaaa"),
        (b"/storage/emulated/0/DCIM/a.jpg", b"aaaa"),
        (b"/data/local/tmp/v/x", b"x"),
    ]);
    // a view of another shape: refused by its identity
    p.binds.push((
        b"/data/local/tmp/v".to_vec(),
        b"/storage/emulated/0".to_vec(),
    ));
    let id = f.add_phone("S2", p);
    let d = device(&f, "S2", id);
    let r = files::delete(&d, &[b"/mnt/user/0/emulated/0".to_vec()], &Cancel::new());
    assert!(r.is_err(), "{r:?}");
    let r = files::delete(&d, &[b"/data/local/tmp/v".to_vec()], &Cancel::new());
    assert!(r.is_err(), "a view of the storage was deleted: {r:?}");
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        p.files
            .contains_key(b"/mnt/user/0/emulated/0/DCIM/a.jpg".as_slice())
    );
    assert!(p.files.contains_key(b"/data/local/tmp/v/x".as_slice()));
}

/// Security L3: a link moved to another file system on the phone is moved
/// as the link (or left, where the target takes no link) - what it leads
/// to is never copied and removed. To this computer a link is not moved.
#[test]
fn a_link_is_moved_as_a_link_never_what_it_leads_to() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel");
    p.files = tree(&[
        (b"/sdcard/DCIM/a.jpg", b"aaaa"),
        (b"/sdcard/DCIM/b.jpg", b"bbbb"),
        (b"/sdcard/Download/.keep", b""),
        (b"/data/local/tmp/.keep", b""),
    ]);
    p.files.insert(
        b"/data/local/tmp/photos".to_vec(),
        Node::Symlink {
            target: b"/sdcard/DCIM".to_vec(),
        },
    );
    let id = f.add_phone("L3", p);
    let d = device(&f, "L3", id);
    let r = buddy_device::fileops::move_within(
        &d,
        &[b"/data/local/tmp/photos".to_vec()],
        b"/sdcard/Download",
        Conflict::Skip,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    {
        let ph = f.phone(id);
        let ph = ph.lock().unwrap();
        assert!(
            ph.files.contains_key(b"/sdcard/DCIM/a.jpg".as_slice()),
            "{r:?}"
        );
        assert!(
            ph.files.contains_key(b"/sdcard/DCIM/b.jpg".as_slice()),
            "{r:?}"
        );
        assert!(
            !ph.commands.iter().any(|c| c.starts_with("cp ")),
            "what the link leads to was copied: {:?}",
            ph.commands
        );
        // (the fake's mv moves the link itself)
        assert!(
            matches!(
                ph.files.get(b"/sdcard/Download/photos".as_slice()),
                Some(Node::Symlink { .. })
            ),
            "{r:?}"
        );
    }
    assert_eq!(r.deleted, 0, "{r:?}");
    // to this computer: refused, nothing removed
    f.phone(id).lock().unwrap().files.insert(
        b"/data/local/tmp/again".to_vec(),
        Node::Symlink {
            target: b"/sdcard/DCIM".to_vec(),
        },
    );
    let me = identity::read(&d).unwrap();
    let dir = tmpdir("l3");
    let r = fileops::run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Phone(vec![b"/data/local/tmp/again".to_vec()]),
            dest: Dest::Pc(dir.clone()),
            moving: true,
            conflict: Conflict::Skip,
        },
        Some(&me),
        &Cancel::new(),
        &mut |_| {},
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(r.is_err(), "{r:?}");
    let ph = f.phone(id);
    let ph = ph.lock().unwrap();
    assert!(ph.files.contains_key(b"/sdcard/DCIM/a.jpg".as_slice()));
}

/// Confirmation review 0.1.2, its repro c1: F1 through the FUSE mount view
/// (a bind, no link leads there) with every conflict mode - the source's
/// folder by identity: left, no `rm`.
#[test]
fn a_move_into_its_own_folder_through_the_mnt_view_is_left() {
    let f = FakeServer::start();
    let mut p = Phone::default();
    for d in [
        &b"/storage"[..],
        b"/storage/emulated",
        b"/storage/emulated/0",
        b"/storage/emulated/0/DCIM",
        b"/storage/emulated/0/DCIM/Camera",
        b"/mnt",
        b"/mnt/user",
        b"/mnt/user/0",
        b"/mnt/user/0/emulated",
        b"/mnt/user/0/emulated/0",
        b"/mnt/user/0/emulated/0/DCIM",
    ] {
        p.files.insert(d.to_vec(), Node::dir());
    }
    p.files.insert(
        b"/storage/emulated/0/DCIM/Camera/IMG_1.jpg".to_vec(),
        Node::file(b"only copy"),
    );
    p.binds.push((
        b"/mnt/user/0/emulated/0/DCIM".to_vec(),
        b"/storage/emulated/0/DCIM".to_vec(),
    ));
    let id = f.add_phone("C1", p);
    let dev = device(&f, "C1", id);
    for conflict in [
        Conflict::Overwrite,
        Conflict::Skip,
        Conflict::Newer,
        Conflict::Rename,
    ] {
        let job = FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/DCIM/Camera".to_vec()]),
            dest: Dest::Phone(b"/mnt/user/0/emulated/0/DCIM".to_vec()),
            moving: true,
            conflict,
        };
        let r = fileops::run(Some(&dev), &job, None, &Cancel::new(), &mut |_| {});
        let ph = f.phone(id);
        let ph = ph.lock().unwrap();
        assert!(
            ph.files
                .contains_key(b"/storage/emulated/0/DCIM/Camera/IMG_1.jpg".as_slice()),
            "{conflict:?} {r:?}"
        );
        assert!(
            !ph.commands.iter().any(|c| c.starts_with("rm ")),
            "{conflict:?} {r:?} {:?}",
            ph.commands
        );
    }
}

/// An Android 5 phone as the confirmation review drew it (N2): toolbox
/// without `stat -c`, `/sdcard` a link to `/mnt/shell/emulated/0`, and
/// `/storage/emulated/0` a mount of it - `readlink -f` differs, and no
/// identity says they are one folder.
fn old_phone() -> Phone {
    let mut p = Phone {
        no_stat: true,
        links: vec![(b"/sdcard".to_vec(), b"/mnt/shell/emulated/0".to_vec())],
        binds: vec![(
            b"/storage/emulated/0".to_vec(),
            b"/mnt/shell/emulated/0".to_vec(),
        )],
        ..Phone::default()
    };
    p.files.extend(tree(&[
        (b"/sdcard/DCIM/Camera/IMG_0002.jpg", b"only copy"),
        (
            b"/storage/emulated/0/DCIM/Camera/IMG_0001.jpg",
            &[0xff, 0xd8, 0xff, 0xe0],
        ),
        (
            b"/storage/emulated/0/DCIM/Camera/IMG_0002.jpg",
            b"only copy",
        ),
    ]));
    p
}

/// N2 on the phone: a move into a folder that is there, where the phone
/// can't say which folder a path is, is refused and says why - it may be
/// the source under another name. Nothing is copied or removed. A copy
/// goes on: it can't lose anything.
#[test]
fn a_phone_move_onto_a_folder_without_an_identity_is_refused() {
    let f = FakeServer::start();
    let id = f.add_phone("N2P", old_phone());
    let dev = device(&f, "N2P", id);
    for conflict in [Conflict::Overwrite, Conflict::Skip, Conflict::Newer] {
        let job = FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/DCIM/Camera".to_vec()]),
            dest: Dest::Phone(b"/storage/emulated/0/DCIM".to_vec()),
            moving: true,
            conflict,
        };
        let r = fileops::run(Some(&dev), &job, None, &Cancel::new(), &mut |_| {}).unwrap();
        assert_eq!(
            (r.deleted, r.files, r.failed()),
            (0, 0, 1),
            "{conflict:?}: {r:?}"
        );
        assert!(
            r.errors[0].why.contains("can't say") && r.errors[0].why.contains("another name"),
            "{conflict:?}: {r:?}"
        );
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert!(
            p.files
                .contains_key(b"/sdcard/DCIM/Camera/IMG_0002.jpg".as_slice())
        );
        assert!(
            !p.commands
                .iter()
                .any(|c| c.starts_with("rm ") || c.starts_with("cp ")),
            "{conflict:?}: {:?}",
            p.commands
        );
    }
    // a folder that is not there: nothing in the way, the move goes
    let job = FileJob {
        srcs: Srcs::Phone(vec![b"/sdcard/DCIM/Camera".to_vec()]),
        dest: Dest::Phone(b"/sdcard/Pictures".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .insert(b"/sdcard/Pictures".to_vec(), Node::dir());
    let r = fileops::run(Some(&dev), &job, None, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(r.failed(), 0, "{r:?}");
    let p = f.phone(id);
    assert!(
        p.lock()
            .unwrap()
            .files
            .contains_key(b"/sdcard/Pictures/Camera/IMG_0002.jpg".as_slice())
    );
    // a copy onto it goes on: through a part file, a file copied onto
    // itself gets its own content back - and no source is removed
    let id = f.add_phone("N2C", old_phone());
    let dev = device(&f, "N2C", id);
    let (r, _) = buddy_device::fileops::copy_within(
        &dev,
        &[b"/sdcard/DCIM/Camera".to_vec()],
        b"/storage/emulated/0/DCIM",
        &files::Opts::manager(Conflict::Overwrite),
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.failed(), 0, "{r:?}");
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(!p.commands.iter().any(|c| c.starts_with("rm ")));
    match p.files.get(b"/sdcard/DCIM/Camera/IMG_0002.jpg".as_slice()) {
        Some(Node::File { data, .. }) => assert_eq!(data, b"only copy"),
        n => panic!("{n:?}"),
    }
}

/// N2 on this computer: the review's Windows case - `Docs/Photos` moved
/// into `J`, a junction to `Docs` on a volume where `canonicalize` fails -
/// here a link whose paths get no identity. Refused with the reason, the
/// photos kept; with identities, it is "already there" (F1).
#[cfg(unix)]
#[test]
fn a_move_onto_a_folder_without_an_identity_is_refused() {
    let d = tmpdir("noid");
    let docs = d.join("Docs");
    let photos = docs.join("Photos");
    std::fs::create_dir_all(&photos).unwrap();
    std::fs::write(photos.join("a.jpg"), b"precious photo a").unwrap();
    let j = d.join("J");
    std::os::unix::fs::symlink(&docs, &j).unwrap();
    for conflict in [Conflict::Overwrite, Conflict::Skip, Conflict::Newer] {
        let job = FileJob {
            srcs: Srcs::Pc(vec![photos.clone()]),
            dest: Dest::Pc(j.clone()),
            moving: true,
            conflict,
        };
        let r = fileops::with_unreadable_ids(&j, || {
            fileops::run(None, &job, None, &Cancel::new(), &mut |_| {})
        })
        .unwrap();
        assert_eq!((r.deleted, r.failed()), (0, 1), "{conflict:?}: {r:?}");
        assert_eq!(r.errors[0].why, fileops::UNKNOWN_LOCAL_IDENTITY);
        assert_eq!(
            std::fs::read(photos.join("a.jpg")).unwrap(),
            b"precious photo a"
        );
        // (with identities: the folder it is in already)
        let r = fileops::run(None, &job, None, &Cancel::new(), &mut |_| {}).unwrap();
        assert_eq!((r.deleted, r.skipped), (0, 1), "{conflict:?}: {r:?}");
    }
    // a target that is not there: the move goes
    let job = FileJob {
        srcs: Srcs::Pc(vec![photos.clone()]),
        dest: Dest::Pc(d.join("Elsewhere")),
        moving: true,
        conflict: Conflict::Skip,
    };
    std::fs::create_dir_all(d.join("Elsewhere")).unwrap();
    let r = fileops::with_unreadable_ids(&d.join("Elsewhere"), || {
        fileops::run(None, &job, None, &Cancel::new(), &mut |_| {})
    })
    .unwrap();
    assert_eq!(r.failed(), 0, "{r:?}");
    assert_eq!(
        std::fs::read(d.join("Elsewhere/Photos/a.jpg")).unwrap(),
        b"precious photo a"
    );
    let _ = std::fs::remove_dir_all(&d);
}
