//! The file manager's jobs (src/fileops.rs, 0.1.2) against the fake phone:
//! copy and move each way (this computer, the phone, across), the
//! conflicts, a cancel in the middle, a move whose copy does not verify
//! (its sources kept), odd names, a folder never into itself, roots never
//! moved or deleted - and the cable pulled in the middle of a move (the
//! sources intact).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axross_android_buddy::fileops::{self, Dest, FileJob, Srcs};
use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::files::{Conflict, Opts};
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
    let d = base.join(format!("buddy-fm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn data(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

fn run(
    dev: Option<&Device>,
    job: &FileJob,
    i: Option<&identity::Identity>,
) -> Result<buddy_device::files::Report, AdbError> {
    fileops::run(dev, job, i, &Cancel::new(), &mut |_| {})
}

/// A local tree: album/{one.txt, sub/two.txt}.
fn album(dir: &Path) -> PathBuf {
    let a = dir.join("album");
    std::fs::create_dir_all(a.join("sub")).unwrap();
    std::fs::write(a.join("one.txt"), b"one").unwrap();
    std::fs::write(a.join("sub/two.txt"), b"two two").unwrap();
    a
}

#[test]
fn copies_each_way() {
    let f = FakeServer::start();
    let id = f.add_phone("FM1", Phone::default());
    let d = device(&f, "FM1", id);
    let dir = tmpdir("copy");
    let a = album(&dir);
    // PC -> phone
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Pc(vec![a.clone()]),
            dest: Dest::Phone(b"/sdcard/Download".to_vec()),
            moving: false,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!((r.files, r.failed()), (2, 0), "{r:?}");
    assert_eq!(
        data(&f, id, b"/sdcard/Download/album/sub/two.txt").unwrap(),
        b"two two"
    );
    assert!(a.join("one.txt").exists(), "a copy kept its source");
    // phone -> PC
    let back = dir.join("back");
    std::fs::create_dir_all(&back).unwrap();
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/Download/hello.txt".to_vec()]),
            dest: Dest::Pc(back.clone()),
            moving: false,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(
        std::fs::read(back.join("hello.txt")).unwrap(),
        b"hello from the phone\n"
    );
    // PC -> PC
    let r = run(
        None,
        &FileJob {
            srcs: Srcs::Pc(vec![a.clone()]),
            dest: Dest::Pc(back.clone()),
            moving: false,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!((r.files, r.failed()), (2, 0));
    assert_eq!(
        std::fs::read(back.join("album/sub/two.txt")).unwrap(),
        b"two two"
    );
    // phone -> phone
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/Download/album".to_vec()]),
            dest: Dest::Phone(b"/sdcard/DCIM".to_vec()),
            moving: false,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!((r.files, r.failed()), (2, 0));
    assert_eq!(data(&f, id, b"/sdcard/DCIM/album/one.txt").unwrap(), b"one");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn moves_each_way_remove_only_verified_sources() {
    let f = FakeServer::start();
    let id = f.add_phone("FM2", Phone::default());
    let d = device(&f, "FM2", id);
    let me = identity::read(&d).unwrap();
    let dir = tmpdir("move");
    let a = album(&dir);
    // across without the question's identity: refused, nothing done
    let job = FileJob {
        srcs: Srcs::Pc(vec![a.clone()]),
        dest: Dest::Phone(b"/sdcard/Download".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    assert!(matches!(
        run(Some(&d), &job, None),
        Err(AdbError::Refused(_))
    ));
    assert!(data(&f, id, b"/sdcard/Download/album/one.txt").is_none());
    // a file that exists there with Skip: copied are the others; the
    // skipped one's source stays
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .extend(tree(&[(b"/sdcard/Download/album/one.txt", b"phone's")]));
    let r = run(Some(&d), &job, Some(&me)).unwrap();
    assert_eq!((r.files, r.skipped, r.failed()), (1, 1, 0), "{r:?}");
    assert_eq!((r.hashed, r.deleted), (1, 1));
    assert!(!a.join("sub/two.txt").exists(), "the moved file stayed");
    assert!(!a.join("sub").exists(), "its empty folder stayed");
    assert_eq!(
        std::fs::read(a.join("one.txt")).unwrap(),
        b"one",
        "the skipped file went"
    );
    assert_eq!(
        data(&f, id, b"/sdcard/Download/album/one.txt").unwrap(),
        b"phone's"
    );
    assert_eq!(
        data(&f, id, b"/sdcard/Download/album/sub/two.txt").unwrap(),
        b"two two"
    );
    // phone -> PC
    let into = dir.join("in");
    std::fs::create_dir_all(&into).unwrap();
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/Download/album".to_vec()]),
            dest: Dest::Pc(into.clone()),
            moving: true,
            conflict: Conflict::Skip,
        },
        Some(&me),
    )
    .unwrap();
    assert_eq!((r.files, r.failed(), r.deleted), (2, 0, 2), "{r:?}");
    assert_eq!(
        std::fs::read(into.join("album/one.txt")).unwrap(),
        b"phone's"
    );
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .files
            .contains_key(b"/sdcard/Download/album".as_slice()),
        "the phone's folder stayed"
    );
    // PC -> PC (a rename)
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let r = run(
        None,
        &FileJob {
            srcs: Srcs::Pc(vec![into.join("album")]),
            dest: Dest::Pc(other.clone()),
            moving: true,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!(r.files, 1);
    assert!(other.join("album/sub/two.txt").exists());
    assert!(!into.join("album").exists());
    // phone -> phone across file systems
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/Download/hello.txt".to_vec()]),
            dest: Dest::Phone(b"/data/local/tmp".to_vec()),
            moving: true,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!((r.files, r.deleted), (1, 1), "{r:?}");
    assert!(data(&f, id, b"/sdcard/Download/hello.txt").is_none());
    assert_eq!(
        data(&f, id, b"/data/local/tmp/hello.txt").unwrap(),
        b"hello from the phone\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn conflicts_skip_overwrite_rename_newer() {
    let dir = tmpdir("conflicts");
    let src = dir.join("src");
    let dst = dir.join("dst");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(src.join("a.txt"), b"new").unwrap();
    std::fs::write(dst.join("a.txt"), b"old").unwrap();
    let t = |secs| std::time::UNIX_EPOCH + Duration::from_secs(secs);
    let set = |p: &Path, s| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(t(s))
            .unwrap()
    };
    set(&src.join("a.txt"), 1_700_000_000);
    set(&dst.join("a.txt"), 1_700_000_100);
    let job = |c| FileJob {
        srcs: Srcs::Pc(vec![src.join("a.txt")]),
        dest: Dest::Pc(dst.clone()),
        moving: false,
        conflict: c,
    };
    let r = run(None, &job(Conflict::Skip), None).unwrap();
    assert_eq!((r.files, r.skipped), (0, 1));
    // the target is newer: "if newer" leaves it
    let r = run(None, &job(Conflict::Newer), None).unwrap();
    assert_eq!((r.files, r.skipped), (0, 1));
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old");
    let r = run(None, &job(Conflict::Rename), None).unwrap();
    assert_eq!((r.files, r.renamed), (1, 1));
    assert_eq!(std::fs::read(dst.join("a (2).txt")).unwrap(), b"new");
    let r = run(None, &job(Conflict::Overwrite), None).unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"new");
    // the source newer now: "if newer" copies
    set(&src.join("a.txt"), 1_700_000_500);
    std::fs::write(dst.join("a.txt"), b"old").unwrap();
    set(&dst.join("a.txt"), 1_700_000_100);
    let r = run(None, &job(Conflict::Newer), None).unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"new");
    // a copy into its own folder: a free name
    let r = run(
        None,
        &FileJob {
            srcs: Srcs::Pc(vec![dst.join("a.txt")]),
            dest: Dest::Pc(dst.clone()),
            moving: false,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!(r.files, 1);
    assert!(dst.join("a (3).txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn odd_names_and_never_into_itself() {
    let f = FakeServer::start();
    let id = f.add_phone("FM3", Phone::default());
    let d = device(&f, "FM3", id);
    let dir = tmpdir("odd");
    // (a newline and quotes in a name: unix only)
    let name = if cfg!(unix) {
        "it's \"odd\"\nwith $(x) ä✓ `y`;"
    } else {
        "it's odd ä✓ (x);"
    };
    let odd = dir.join(name);
    std::fs::create_dir_all(&odd).unwrap();
    std::fs::write(odd.join("in side.txt"), b"inside").unwrap();
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Pc(vec![odd.clone()]),
            dest: Dest::Phone(b"/sdcard/Download".to_vec()),
            moving: false,
            conflict: Conflict::Skip,
        },
        None,
    )
    .unwrap();
    assert_eq!((r.files, r.failed()), (1, 0), "{r:?}");
    let mut p = b"/sdcard/Download/".to_vec();
    p.extend_from_slice(name.as_bytes());
    let mut file = p.clone();
    file.extend_from_slice(b"/in side.txt");
    assert_eq!(data(&f, id, &file).unwrap(), b"inside");
    // and back, under a free name next to the original
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Phone(vec![p.clone()]),
            dest: Dest::Pc(dir.clone()),
            moving: false,
            conflict: Conflict::Rename,
        },
        None,
    )
    .unwrap();
    assert_eq!((r.files, r.renamed), (1, 1), "{r:?}");
    assert!(
        dir.join(fileops::numbered_name(name, 2))
            .join("in side.txt")
            .exists()
    );
    // a folder into itself (or below it): refused, both kinds, both sides
    for moving in [false, true] {
        let e = run(
            None,
            &FileJob {
                srcs: Srcs::Pc(vec![odd.clone()]),
                dest: Dest::Pc(odd.clone()),
                moving,
                conflict: Conflict::Skip,
            },
            None,
        );
        assert!(matches!(e, Err(AdbError::Refused(_))), "{e:?}");
        std::fs::create_dir_all(odd.join("below")).unwrap();
        let e = run(
            None,
            &FileJob {
                srcs: Srcs::Pc(vec![odd.clone()]),
                dest: Dest::Pc(odd.join("below")),
                moving,
                conflict: Conflict::Skip,
            },
            None,
        );
        assert!(matches!(e, Err(AdbError::Refused(_))), "{e:?}");
        let e = run(
            Some(&d),
            &FileJob {
                srcs: Srcs::Phone(vec![b"/sdcard/Download".to_vec()]),
                dest: Dest::Phone(p.clone()),
                moving,
                conflict: Conflict::Skip,
            },
            None,
        );
        assert!(matches!(e, Err(AdbError::Refused(_))), "{e:?}");
    }
    assert!(odd.join("in side.txt").exists());
    // the home folder and a root are never moved or deleted
    if let Some(home) = dirs_home() {
        assert!(fileops::delete_local(&[home], &Cancel::new()).is_err());
    }
    assert!(fileops::delete_local(&[PathBuf::from("/")], &Cancel::new()).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[test]
fn a_move_whose_copy_does_not_verify_keeps_every_source() {
    let f = FakeServer::start();
    let p = Phone {
        corrupt: true,
        ..Default::default()
    };
    let id = f.add_phone("FM4", p);
    let d = device(&f, "FM4", id);
    let me = identity::read(&d).unwrap();
    let dir = tmpdir("verify");
    let a = album(&dir);
    let r = run(
        Some(&d),
        &FileJob {
            srcs: Srcs::Pc(vec![a.clone()]),
            dest: Dest::Phone(b"/sdcard/Download".to_vec()),
            moving: true,
            conflict: Conflict::Skip,
        },
        Some(&me),
    )
    .unwrap();
    assert!(r.failed() > 0, "{r:?}");
    assert_eq!(r.deleted, 0);
    assert!(
        r.errors.iter().any(|e| e.why.contains("SHA-256")),
        "{:?}",
        r.errors
    );
    assert_eq!(std::fs::read(a.join("one.txt")).unwrap(), b"one");
    assert_eq!(std::fs::read(a.join("sub/two.txt")).unwrap(), b"two two");
    let _ = std::fs::remove_dir_all(&dir);
}

const N: usize = 24;
const SIZE: usize = 200_000;

fn content(i: usize) -> Vec<u8> {
    (0..SIZE).map(|k| (k * 31 + i * 7 + k / 97) as u8).collect()
}

fn local_big(dir: &Path) -> PathBuf {
    let t = dir.join("trip");
    std::fs::create_dir_all(&t).unwrap();
    for i in 0..N {
        std::fs::write(t.join(format!("IMG_{i:04}.jpg")), content(i)).unwrap();
    }
    t
}

fn local_whole(t: &Path) {
    for i in 0..N {
        assert_eq!(
            std::fs::read(t.join(format!("IMG_{i:04}.jpg"))).unwrap(),
            content(i),
            "IMG_{i:04} changed"
        );
    }
}

fn phone_big() -> Phone {
    let mut p = Phone::new("Pixel");
    let files: Vec<(Vec<u8>, Vec<u8>)> = (0..N)
        .map(|i| {
            (
                format!("/sdcard/DCIM/trip/IMG_{i:04}.jpg").into_bytes(),
                content(i),
            )
        })
        .collect();
    let refs: Vec<(&[u8], &[u8])> = files
        .iter()
        .map(|(a, b)| (a.as_slice(), b.as_slice()))
        .collect();
    p.files = tree(&refs);
    p.files.insert(b"/sdcard/Download".to_vec(), Node::dir());
    // (slow enough to be in the middle)
    p.sync_delay_us = 3000;
    p
}

fn phone_whole(ph: &std::sync::Mutex<Phone>) {
    let p = ph.lock().unwrap();
    for i in 0..N {
        let got = match p
            .files
            .get(format!("/sdcard/DCIM/trip/IMG_{i:04}.jpg").as_bytes())
        {
            Some(Node::File { data, .. }) => data.clone(),
            _ => panic!("the phone's IMG_{i:04} is gone"),
        };
        assert!(got == content(i), "the phone's IMG_{i:04} changed");
    }
}

#[test]
fn a_cancel_in_the_middle_of_a_move_keeps_every_source() {
    let f = FakeServer::start();
    let id = f.add_phone("FM5", phone_big());
    let d = device(&f, "FM5", id);
    let me = identity::read(&d).unwrap();
    let dir = tmpdir("cancel");
    let t = local_big(&dir);
    for job in [
        FileJob {
            srcs: Srcs::Pc(vec![t.clone()]),
            dest: Dest::Phone(b"/sdcard/Download".to_vec()),
            moving: true,
            conflict: Conflict::Skip,
        },
        FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/DCIM/trip".to_vec()]),
            dest: Dest::Pc(
                dir.join("..")
                    .join(format!("buddy-fm-cancel-in-{}", std::process::id())),
            ),
            moving: true,
            conflict: Conflict::Skip,
        },
    ] {
        if let Dest::Pc(p) = &job.dest {
            std::fs::create_dir_all(p).unwrap();
        }
        let cancel = Cancel::new();
        let c2 = cancel.clone();
        let mut done = false;
        let r = fileops::run(Some(&d), &job, Some(&me), &cancel, &mut |p| {
            if !done && p.files_done >= 3 {
                done = true;
                c2.cancel();
            }
        });
        assert!(done, "never cancelled");
        assert!(matches!(r, Err(AdbError::Cancelled)), "{r:?}");
        local_whole(&t);
        phone_whole(&f.phone(id));
        if let Dest::Pc(p) = &job.dest {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Chaos: the cable pulled in the middle of a move, each way: an error,
/// and every source still there, whole.
#[test]
fn an_unplug_in_the_middle_of_a_move_leaves_the_sources_intact() {
    let _g = buddy_fake::chaos::serial();
    let f = Arc::new(FakeServer::start());
    let dir = tmpdir("unplug");
    let t = local_big(&dir);
    for (k, to_phone) in [(0, true), (1, false)] {
        let serial = format!("UNPLUG{k}");
        let id = f.add_phone(&serial, phone_big());
        let ph = f.phone(id);
        let d = device(&f, &serial, id);
        let me = identity::read(&d).unwrap();
        let into = dir.join(format!("into{k}"));
        std::fs::create_dir_all(&into).unwrap();
        let job = if to_phone {
            FileJob {
                srcs: Srcs::Pc(vec![t.clone()]),
                dest: Dest::Phone(b"/sdcard/Download".to_vec()),
                moving: true,
                conflict: Conflict::Skip,
            }
        } else {
            FileJob {
                srcs: Srcs::Phone(vec![b"/sdcard/DCIM/trip".to_vec()]),
                dest: Dest::Pc(into.clone()),
                moving: true,
                conflict: Conflict::Skip,
            }
        };
        let f2 = f.clone();
        let mut pulled = false;
        let r = fileops::run(Some(&d), &job, Some(&me), &Cancel::new(), &mut |p| {
            if !pulled && p.files_done >= 3 {
                pulled = true;
                f2.unplug(id);
            }
        });
        assert!(pulled, "the cable was never pulled");
        assert!(r.is_err(), "an interrupted move reported {r:?}");
        local_whole(&t);
        phone_whole(&ph);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_local_copy_notes_errors_per_file_and_goes_on() {
    let dir = tmpdir("errs");
    let src = dir.join("src");
    std::fs::create_dir_all(src.join("b")).unwrap();
    std::fs::write(src.join("a.txt"), b"a").unwrap();
    std::fs::write(src.join("c.txt"), b"c").unwrap();
    let dst = dir.join("dst");
    std::fs::create_dir_all(dst.join("src/a.txt")).unwrap();
    let (r, done) = fileops::copy_local(
        std::slice::from_ref(&src),
        &dst,
        &Opts::manager(Conflict::Overwrite),
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.failed()), (1, 1), "{r:?}");
    assert!(r.errors[0].path.ends_with("a.txt"), "{:?}", r.errors);
    assert_eq!(done.len(), 1);
    assert_eq!(std::fs::read(dst.join("src/c.txt")).unwrap(), b"c");
    let _ = std::fs::remove_dir_all(&dir);
}
