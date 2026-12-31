//! Flaky connections for the file manager and the apps: the cable pulled
//! in the middle of big pulls and pushes (no partial file reported or put
//! in place, a rerun completes), a server restart in the middle of a delete
//! (never another phone), an install whose answer is lost, and a slow,
//! lossy link. Each test has a time budget and a leak check.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::files::{self, Conflict};
use buddy_device::packages::{self, InstallOptions};
use buddy_fake::chaos::{ChaosProxy, Cut, Dir, Faults, Probe, serial, within};
use buddy_fake::{FakeServer, Hook, Node, Phone, tree};

fn chaos(budget: Duration, f: impl FnOnce() + Send + 'static) {
    let _g = serial();
    let before = Probe::now();
    within(budget, f);
    before.settles(1, Duration::from_secs(5)).unwrap();
}

fn device(addr: std::net::SocketAddr, serial: &str, id: u64) -> Device {
    let adb = Adb::new(Server::new(addr).unwrap());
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
    let d = base.join(format!("buddy-chaos-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn content(i: usize, len: usize) -> Vec<u8> {
    (0..len).map(|k| (k * 31 + i * 7 + k / 97) as u8).collect()
}

const FILES: usize = 24;
const SIZE: usize = 300_000;

fn phone_with_tree() -> Phone {
    let mut p = Phone::new("Pixel");
    let files: Vec<(Vec<u8>, Vec<u8>)> = (0..FILES)
        .map(|i| {
            (
                format!("/sdcard/DCIM/trip/IMG_{i:04}.jpg").into_bytes(),
                content(i, SIZE),
            )
        })
        .collect();
    let refs: Vec<(&[u8], &[u8])> = files
        .iter()
        .map(|(a, b)| (a.as_slice(), b.as_slice()))
        .collect();
    p.files = tree(&refs);
    // (slow enough to be in the middle when the cable goes)
    p.sync_delay_us = 3000;
    p
}

/// Every local file under `dir`: (name, bytes).
fn local_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        out.push((
            e.file_name().to_string_lossy().into_owned(),
            std::fs::read(e.path()).unwrap(),
        ));
    }
    out.sort();
    out
}

fn close(f: Arc<FakeServer>) {
    f.close_streams(None);
    drop(f);
}

/// The cable pulled in the middle of a 24-file pull: an error; every file
/// that is there is whole (a part file is never renamed into place), no part
/// file is left; plugged in again (a new transport id), the same pull with
/// "skip existing" completes - every file byte-exact.
#[test]
fn an_unplug_mid_pull_leaves_only_whole_files_and_a_rerun_completes() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("PULL1", phone_with_tree());
        let ph = f.phone(id);
        let dev = device(f.addr, "PULL1", id);
        let into = tmpdir("pull");
        let f2 = f.clone();
        let mut pulled = false;
        let r = files::pull(
            &dev,
            b"/sdcard/DCIM/trip",
            &into,
            Conflict::Skip,
            &Cancel::new(),
            &mut |p| {
                if !pulled && p.files_done >= 3 {
                    pulled = true;
                    f2.unplug(id);
                }
            },
        );
        assert!(pulled, "the cable was never pulled");
        assert!(r.is_err(), "an interrupted pull reported {r:?}");
        let dir = into.join("trip");
        let got = local_files(&dir);
        assert!(
            got.iter().all(|(n, _)| !n.contains("buddy-part")),
            "part files left: {got:?}"
        );
        assert!(got.len() < FILES, "all files there after an unplug?");
        for (n, b) in &got {
            let i: usize = n[4..8].parse().unwrap();
            assert!(*b == content(i, SIZE), "{n} is not whole");
        }
        // plugged in again: a new transport id
        let id2 = f.add("PULL1", "device", ph.clone());
        assert_ne!(id, id2);
        let dev2 = device(f.addr, "PULL1", id2);
        let r = files::pull(
            &dev2,
            b"/sdcard/DCIM/trip",
            &into,
            Conflict::Skip,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(r.files + r.skipped, FILES as u64);
        let got = local_files(&dir);
        assert_eq!(got.len(), FILES);
        for (n, b) in &got {
            let i: usize = n[4..8].parse().unwrap();
            assert!(*b == content(i, SIZE), "{n} differs after the rerun");
        }
        let _ = std::fs::remove_dir_all(&into);
        close(f);
    });
}

fn local_tree(name: &str) -> PathBuf {
    let d = tmpdir(name).join("album");
    std::fs::create_dir_all(&d).unwrap();
    for i in 0..FILES {
        std::fs::write(d.join(format!("track{i:04}.flac")), content(i, SIZE)).unwrap();
    }
    d
}

/// Phone files under `dir` (name, bytes), part files included.
fn phone_files(ph: &std::sync::Mutex<Phone>, dir: &[u8]) -> Vec<(String, Vec<u8>)> {
    let p = ph.lock().unwrap();
    let mut out = Vec::new();
    for (path, node) in &p.files {
        if let Some(rest) = path.strip_prefix(dir)
            && rest.first() == Some(&b'/')
            && !rest[1..].contains(&b'/')
            && let Node::File { data, .. } = node
        {
            out.push((
                String::from_utf8_lossy(&rest[1..]).into_owned(),
                data.clone(),
            ));
        }
    }
    out
}

/// Push: the cable pulled after some files: no file is put in place that
/// is not whole; a rerun (skip existing) completes byte-exact.
#[test]
fn an_unplug_mid_push_never_puts_a_partial_file_in_place() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let mut p = Phone::new("Pixel");
        p.files = tree(&[(b"/sdcard/Music/.keep", b"")]);
        p.sync_delay_us = 3000;
        let id = f.add_phone("PUSH1", p);
        let ph = f.phone(id);
        let dev = device(f.addr, "PUSH1", id);
        let src = local_tree("push");
        let f2 = f.clone();
        let mut pulled = false;
        let r = files::push(
            &dev,
            &src,
            b"/sdcard/Music",
            Conflict::Skip,
            &Cancel::new(),
            &mut |p| {
                if !pulled && p.bytes_done > (SIZE * 5) as u64 {
                    pulled = true;
                    f2.unplug(id);
                }
            },
        );
        assert!(pulled);
        assert!(r.is_err(), "{r:?}");
        for (n, b) in phone_files(&ph, b"/sdcard/Music/album") {
            if n.contains("buddy-part") {
                continue;
            }
            let i: usize = n[5..9].parse().unwrap();
            assert!(b == content(i, SIZE), "{n} in place but not whole");
        }
        let id2 = f.add("PUSH1", "device", ph.clone());
        let dev2 = device(f.addr, "PUSH1", id2);
        files::push(
            &dev2,
            &src,
            b"/sdcard/Music",
            Conflict::Skip,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let on_phone: Vec<_> = phone_files(&ph, b"/sdcard/Music/album")
            .into_iter()
            .filter(|(n, _)| !n.contains("buddy-part"))
            .collect();
        assert_eq!(on_phone.len(), FILES);
        for (n, b) in on_phone {
            let i: usize = n[5..9].parse().unwrap();
            assert!(b == content(i, SIZE), "{n} differs after the rerun");
        }
        let _ = std::fs::remove_dir_all(src.parent().unwrap());
        close(f);
    });
}

/// BUG-05: part files that were uploaded whole but not yet renamed stay on
/// the phone after an unplug: the lane cleans up only while the phone is
/// still there, and every run names its parts anew (a random marker), so a
/// rerun never finds them. Hidden dot-files pile up (a big video: GBs).
#[test]
fn an_unplug_mid_push_leaves_no_part_files_after_the_rerun() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let mut p = Phone::new("Pixel");
        p.files = tree(&[(b"/sdcard/Music/.keep", b"")]);
        p.sync_delay_us = 3000;
        let id = f.add_phone("PUSH2", p);
        let ph = f.phone(id);
        let dev = device(f.addr, "PUSH2", id);
        let src = local_tree("push2");
        let f2 = f.clone();
        let mut pulled = false;
        let _ = files::push(
            &dev,
            &src,
            b"/sdcard/Music",
            Conflict::Skip,
            &Cancel::new(),
            &mut |p| {
                if !pulled && p.bytes_done > (SIZE * 9) as u64 {
                    pulled = true;
                    f2.unplug(id);
                }
            },
        );
        let id2 = f.add("PUSH2", "device", ph.clone());
        let dev2 = device(f.addr, "PUSH2", id2);
        files::push(
            &dev2,
            &src,
            b"/sdcard/Music",
            Conflict::Skip,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let parts: Vec<String> = phone_files(&ph, b"/sdcard/Music/album")
            .into_iter()
            .map(|(n, _)| n)
            .filter(|n| n.contains("buddy-part"))
            .collect();
        let _ = std::fs::remove_dir_all(src.parent().unwrap());
        close(f);
        assert!(parts.is_empty(), "part files left on the phone: {parts:?}");
    });
}

/// A delete of 600 paths (many commands) on phone A; in the middle, the adb
/// server restarts and numbers the transports anew so that A's old id names
/// phone B: the delete stops, and B loses nothing.
#[test]
fn a_server_restart_mid_delete_never_reaches_the_other_phone() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let names: Vec<Vec<u8>> = (0..600)
            .map(|i| {
                format!("/sdcard/Download/a-rather-long-file-name-for-batching-{i:05}.bin")
                    .into_bytes()
            })
            .collect();
        let mk = |model: &str| {
            let mut p = Phone::new(model);
            let refs: Vec<(&[u8], &[u8])> =
                names.iter().map(|n| (n.as_slice(), &b"x"[..])).collect();
            p.files = tree(&refs);
            p.shell_delay_ms = 300;
            p
        };
        // B first, then A (A gets id 2): after the restart B is 1, A is 2 -
        // swap the order so A's old id names B
        let a_id = f.add_phone("PHONE_A", mk("A"));
        let b_id = f.add_phone("PHONE_B", mk("B"));
        assert_eq!((a_id, b_id), (1, 2));
        let dev_a = device(f.addr, "PHONE_A", a_id);
        let f2 = f.clone();
        let restarter = std::thread::spawn(move || {
            // after the first rm went
            let until = std::time::Instant::now() + Duration::from_secs(20);
            while std::time::Instant::now() < until {
                if f2.services().iter().any(|s| s.contains("rm '-rf'")) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // a restart that lists B first: A's old id 1 is B now
            let a = f2.phone(1);
            f2.remove(1);
            f2.add("PHONE_A", "device", a);
            f2.restart()
        });
        let t0 = std::time::Instant::now();
        let r = files::delete(&dev_a, &names, &Cancel::new());
        let took = t0.elapsed();
        let ids = restarter.join().unwrap();
        let rms = f
            .services()
            .iter()
            .filter(|s| s.contains("rm '-rf'"))
            .count();
        eprintln!("delete took {took:?}, {rms} rm commands: {r:?}");
        assert_eq!(ids, vec![1, 2]);
        assert!(r.is_err(), "the delete went on after the restart: {r:?}");
        let b = f.phone(1);
        let left_on_b = b
            .lock()
            .unwrap()
            .files
            .keys()
            .filter(|k| k.starts_with(b"/sdcard/Download/a-rather"))
            .count();
        assert_eq!(left_on_b, 600, "phone B lost files");
        close(f);
    });
}

/// BUG-03: an install whose answer is lost (the cable pulled, the server
/// restarted after the phone took the APK) is reported as refused by the
/// phone ("refused: S") - the app is installed. The user is told the
/// install failed; the truth is "unknown, look at the app list".
#[test]
fn an_install_whose_answer_is_lost_is_not_reported_as_refused() {
    chaos(Duration::from_secs(30), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("INST1", Phone::new("Pixel"));
        let px = ChaosProxy::start(f.addr);
        let dev = device(px.addr, "INST1", id);
        let dir = tmpdir("inst");
        let apk = dir.join("app.apk");
        let mut body = b"PK\x03\x04".to_vec();
        body.extend(content(1, 200_000));
        std::fs::write(&apk, &body).unwrap();
        // the answer is cut after its first byte ("OKAY" "OKAY" then "S|uccess")
        px.set(Faults {
            cut_after: Some((Dir::Down, 9, Cut::Fin)),
            ..Faults::default()
        });
        let r = packages::install(
            &dev,
            &apk,
            InstallOptions::default(),
            &Cancel::new(),
            &mut |_, _| {},
        );
        let installed = f.phone(id).lock().unwrap().installed.len();
        drop(px);
        let _ = std::fs::remove_dir_all(&dir);
        close(f);
        assert_eq!(installed, 1, "the phone has the app");
        match r {
            Ok(()) => {}
            Err(AdbError::Fail(m)) => panic!("reported as refused by the phone: {m:?}"),
            Err(e) => assert!(
                e.is_connection() || matches!(e, AdbError::Protocol(_)),
                "{e:?}"
            ),
        }
    });
}

/// 200 ms latency with jitter, a bandwidth cap, a stall every 5th chunk:
/// a 24-file push and pull on 4 lanes arrive byte-exact.
#[test]
fn a_slow_lossy_link_moves_a_tree_exactly() {
    chaos(Duration::from_secs(120), || {
        let f = Arc::new(FakeServer::start());
        let mut p = Phone::new("Pixel");
        p.files = tree(&[(b"/sdcard/Music/.keep", b"")]);
        let id = f.add_phone("SLOW2", p);
        let px = ChaosProxy::start(f.addr);
        let dev = device(px.addr, "SLOW2", id);
        px.set(Faults {
            latency: Duration::from_millis(200),
            jitter: Duration::from_millis(200),
            bandwidth: Some(2 << 20),
            stall_every: Some((5, Duration::from_millis(300))),
            ..Faults::default()
        });
        let src = local_tree("slow");
        files::push(
            &dev,
            &src,
            b"/sdcard/Music",
            Conflict::Skip,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let back = tmpdir("slowback");
        files::pull(
            &dev,
            b"/sdcard/Music/album",
            &back,
            Conflict::Skip,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let got = local_files(&back.join("album"));
        assert_eq!(got.len(), FILES);
        for (n, b) in &got {
            let i: usize = n[5..9].parse().unwrap();
            assert!(*b == content(i, SIZE), "{n} differs");
        }
        drop(px);
        let _ = std::fs::remove_dir_all(src.parent().unwrap());
        let _ = std::fs::remove_dir_all(&back);
        close(f);
    });
}

/// BUG-14: the "still this phone?" check before each command of a long job
/// (delete, mkdir, rename, each new transfer lane) runs with its own 15 s
/// deadline and without the job's cancel flag. On a hung server the user's
/// Cancel is not heard for up to 15 s per check (a delete: the first check
/// comes before anything else).
#[test]
fn cancel_is_heard_at_once_on_a_hung_server() {
    chaos(Duration::from_secs(40), || {
        let f = Arc::new(FakeServer::start());
        let mut p = Phone::new("Pixel");
        p.files = tree(&[(b"/sdcard/Download/a.bin", b"x")]);
        let id = f.add_phone("HUNG2", p);
        let px = ChaosProxy::start(f.addr);
        let dev = device(px.addr, "HUNG2", id);
        // the server hangs: connections are taken, never answered
        px.set(Faults {
            blackhole: true,
            ..Faults::default()
        });
        let cancel = Cancel::new();
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            c2.cancel();
        });
        let t0 = std::time::Instant::now();
        let r = files::delete(&dev, &[b"/sdcard/Download/a.bin".to_vec()], &cancel);
        let took = t0.elapsed();
        drop(px);
        close(f);
        assert!(r.is_err());
        assert!(took < Duration::from_secs(2), "Cancel took {took:?}");
    });
}

/// A phone whose storage ignores case, with `photo.JPG` in Download.
fn casefold_phone() -> Phone {
    let mut p = Phone::new("Pixel");
    p.casefold = true;
    p.files = tree(&[(b"/sdcard/Download/photo.JPG", b"the photo")]);
    p
}

fn names_in(ph: &std::sync::Mutex<Phone>, dir: &[u8]) -> Vec<String> {
    phone_files(ph, dir).into_iter().map(|(n, _)| n).collect()
}

/// 012-correctness F9 / confirmation N4: a case-only rename goes through a
/// temporary name in two steps; whole, it leaves nothing behind.
#[test]
fn a_case_only_rename_on_the_storage_leaves_no_temporary_name() {
    let f = FakeServer::start();
    let id = f.add_phone("REN0", casefold_phone());
    let dev = device(f.addr, "REN0", id);
    files::rename(
        &dev,
        b"/sdcard/Download/photo.JPG",
        b"/sdcard/Download/photo.jpg",
    )
    .unwrap();
    let ph = f.phone(id);
    assert_eq!(
        phone_files(&ph, b"/sdcard/Download"),
        vec![("photo.jpg".to_owned(), b"the photo".to_vec())]
    );
    // (it went in two steps through `.buddy-rename-<hex>.photo.jpg`)
    let cmds = ph.lock().unwrap().commands.clone();
    assert!(
        cmds.iter().any(
            |c| c.starts_with("mv -n -- /sdcard/Download/.buddy-rename-")
                && c.ends_with(".photo.jpg /sdcard/Download/photo.jpg")
        ),
        "{cmds:?}"
    );
}

/// The command of a cut rename may still be running on the phone and move
/// the file between the listing and its finishing: the listing shows the
/// name the file has, not the hidden one it saw first.
#[test]
fn a_rename_finished_by_the_phone_meanwhile_is_listed_under_its_new_name() {
    chaos(Duration::from_secs(60), || {
        let f = FakeServer::start();
        let mut p = casefold_phone();
        p.files = tree(&[(
            b"/sdcard/Download/.buddy-rename-0123456789ab.photo.jpg",
            b"the photo",
        )]);
        let id = f.add_phone("REN2", p);
        let dev = device(f.addr, "REN2", id);
        let ph = f.phone(id);
        let weak = Arc::downgrade(&ph);
        ph.lock().unwrap().hook = Some(Hook::new(move |c, ran| {
            if !ran
                && c.starts_with("mv -n -- /sdcard/Download/.buddy-rename-")
                && let Some(ph) = weak.upgrade()
            {
                let mut p = ph.lock().unwrap();
                let old = b"/sdcard/Download/.buddy-rename-0123456789ab.photo.jpg";
                if let Some(n) = p.files.remove(old.as_slice()) {
                    p.files.insert(b"/sdcard/Download/photo.jpg".to_vec(), n);
                }
            }
        }));
        let listed = files::list_finishing(
            &dev,
            b"/sdcard/Download",
            &Ctl::timeout(Duration::from_secs(10)),
        )
        .unwrap();
        let listed: Vec<&[u8]> = listed.iter().map(|e| e.name.as_slice()).collect();
        assert_eq!(listed, vec![&b"photo.jpg"[..]]);
    });
}

/// N4: the cable pulled between the rename's two steps. The error names
/// the temporary file; the folder's next listing (plugged in again) gives
/// it its new name - nothing stays hidden.
#[test]
fn a_case_only_rename_cut_between_its_steps_is_finished_at_the_next_listing() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("REN1", casefold_phone());
        let ph = f.phone(id);
        let dev = device(f.addr, "REN1", id);
        // the cable goes when the first step has run, its answer not sent:
        // the second is never asked for
        let pulled = Arc::new(AtomicBool::new(false));
        let (weak, p2) = (Arc::downgrade(&f), pulled.clone());
        ph.lock().unwrap().hook = Some(Hook::new(move |c, ran| {
            if ran
                && c.starts_with(
                    "mv -n -- /sdcard/Download/photo.JPG /sdcard/Download/.buddy-rename-",
                )
                && !p2.swap(true, Ordering::SeqCst)
                && let Some(f) = weak.upgrade()
            {
                f.unplug(id);
            }
        }));
        let r = files::rename(
            &dev,
            b"/sdcard/Download/photo.JPG",
            b"/sdcard/Download/photo.jpg",
        );
        assert!(pulled.load(Ordering::SeqCst), "the cable was never pulled");
        let e = r
            .expect_err("a rename cut half-way reported done")
            .to_string();
        let names = names_in(&ph, b"/sdcard/Download");
        assert_eq!(names.len(), 1, "{names:?}");
        let tmp = &names[0];
        assert!(
            tmp.starts_with(".buddy-rename-") && tmp.ends_with(".photo.jpg"),
            "{names:?}"
        );
        assert!(
            e.contains(tmp.as_str()),
            "the error does not name {tmp}: {e}"
        );
        // plugged in again: the listing finishes the rename
        let id2 = f.add("REN1", "device", ph.clone());
        let dev2 = device(f.addr, "REN1", id2);
        let listed = files::list_finishing(
            &dev2,
            b"/sdcard/Download",
            &Ctl::timeout(Duration::from_secs(10)),
        )
        .unwrap();
        let listed: Vec<&[u8]> = listed.iter().map(|e| e.name.as_slice()).collect();
        assert_eq!(listed, vec![&b"photo.jpg"[..]]);
        assert_eq!(
            phone_files(&ph, b"/sdcard/Download"),
            vec![("photo.jpg".to_owned(), b"the photo".to_vec())]
        );
        // a leftover whose new name was taken meanwhile stays listed
        ph.lock().unwrap().files.extend(tree(&[(
            b"/sdcard/Download/.buddy-rename-0123456789ab.photo.jpg",
            b"old",
        )]));
        let listed = files::list_finishing(
            &dev2,
            b"/sdcard/Download",
            &Ctl::timeout(Duration::from_secs(10)),
        )
        .unwrap();
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(
            files::rename_left(b".buddy-rename-0123456789ab.photo.jpg"),
            Some(&b"photo.jpg"[..])
        );
        assert_eq!(files::rename_left(b".buddy-rename-0123456789ab"), None);
        assert_eq!(files::rename_left(b".buddy-rename-zz23456789ab.x"), None);
        close(f);
    });
}

// --- the pipelined pull (a lane asks for up to 16 small files ahead) ---

const SMALL: usize = 4_000;
const SMALL_FILES: usize = 20;

fn small_phone(unreadable: &[usize]) -> Phone {
    let files: Vec<(Vec<u8>, Vec<u8>)> = (0..SMALL_FILES)
        .map(|i| {
            (
                format!("/sdcard/Pics/IMG_{i:04}.jpg").into_bytes(),
                content(i, SMALL),
            )
        })
        .collect();
    let refs: Vec<(&[u8], &[u8])> = files
        .iter()
        .map(|(a, b)| (a.as_slice(), b.as_slice()))
        .collect();
    let mut p = Phone::new("Pixel");
    p.files = tree(&refs);
    p.recv_fails = unreadable
        .iter()
        .map(|i| format!("/sdcard/Pics/IMG_{i:04}.jpg").into_bytes())
        .collect();
    p
}

fn index_of(name: &str) -> usize {
    name[4..8].parse().unwrap()
}

fn assert_whole(got: &[(String, Vec<u8>)]) {
    for (n, b) in got {
        assert!(!n.contains("part"), "a part file is left: {n}");
        assert!(*b == content(index_of(n), SMALL), "{n} is not whole");
    }
}

/// The 5th of 20 small files cannot be read: the pull fails cleanly, in
/// order (the four before it are whole, nothing after it is there), no
/// part file; with errors kept per file, the other 19 are whole.
#[test]
fn a_pipelined_pull_with_one_unreadable_file_fails_cleanly_and_in_order() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("AHEAD1", small_phone(&[4]));
        let dev = device(f.addr, "AHEAD1", id);
        let into = tmpdir("ahead1");
        let one = files::Opts {
            lanes: 1,
            ..files::Opts::new(Conflict::Skip)
        };
        let r = files::pull_with(
            &dev,
            b"/sdcard/Pics",
            &into,
            &one,
            &Cancel::new(),
            &mut |_| {},
        );
        assert!(r.is_err(), "an unreadable file did not fail the pull");
        let got = local_files(&into.join("Pics"));
        assert_whole(&got);
        let names: Vec<usize> = got.iter().map(|(n, _)| index_of(n)).collect();
        assert_eq!(names, vec![0, 1, 2, 3], "not the files before it, in order");
        // (the fault gone: the same pull completes)
        f.phone(id).lock().unwrap().recv_fails.clear();
        let r = files::pull_with(
            &dev,
            b"/sdcard/Pics",
            &into,
            &one,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap()
        .0;
        assert_eq!(r.files + r.skipped, SMALL_FILES as u64);
        assert_eq!(local_files(&into.join("Pics")).len(), SMALL_FILES);
        // (errors per file: the others all arrive)
        f.phone(id).lock().unwrap().recv_fails = vec![b"/sdcard/Pics/IMG_0004.jpg".to_vec()];
        let into2 = tmpdir("ahead1b");
        let keep = files::Opts {
            keep_going: true,
            ..one
        };
        let r = files::pull_with(
            &dev,
            b"/sdcard/Pics",
            &into2,
            &keep,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap()
        .0;
        assert_eq!(r.errors.len(), 1);
        assert_eq!(r.files, SMALL_FILES as u64 - 1);
        let got = local_files(&into2.join("Pics"));
        assert_eq!(got.len(), SMALL_FILES - 1);
        assert_whole(&got);
        assert!(got.iter().all(|(n, _)| index_of(n) != 4));
        let _ = std::fs::remove_dir_all(&into);
        let _ = std::fs::remove_dir_all(&into2);
        close(f);
    });
}

/// A cancel in the middle of a run of asked-ahead files: Cancelled, only
/// whole files, no part file, and a rerun completes.
#[test]
fn a_cancel_in_a_pipelined_pull_leaves_only_whole_files() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("AHEAD2", small_phone(&[]));
        let dev = device(f.addr, "AHEAD2", id);
        let into = tmpdir("ahead2");
        let one = files::Opts {
            lanes: 1,
            ..files::Opts::new(Conflict::Skip)
        };
        let cancel = Cancel::new();
        let c2 = cancel.clone();
        let r = files::pull_with(&dev, b"/sdcard/Pics", &into, &one, &cancel, &mut |p| {
            if p.files_done >= 7 {
                c2.cancel();
            }
        });
        // (the progress is reported on this thread while the lane runs on:
        // on a fast machine the lane may have pulled every file before the
        // seventh report is seen. Then the cancel came too late and the pull
        // is complete - never a part file; otherwise it is Cancelled.)
        let late = r.is_ok();
        assert!(
            late || matches!(r, Err(AdbError::Cancelled)),
            "got {:?}",
            r.err()
        );
        let got = local_files(&into.join("Pics"));
        assert_whole(&got);
        if late {
            assert_eq!(got.len(), SMALL_FILES);
        } else {
            assert!(got.len() >= 7 && got.len() < SMALL_FILES, "{}", got.len());
        }
        let r = files::pull_with(
            &dev,
            b"/sdcard/Pics",
            &into,
            &one,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap()
        .0;
        assert_eq!(r.files + r.skipped, SMALL_FILES as u64);
        let got = local_files(&into.join("Pics"));
        assert_eq!(got.len(), SMALL_FILES);
        assert_whole(&got);
        let _ = std::fs::remove_dir_all(&into);
        close(f);
    });
}

/// Newer-only with files asked ahead: a newer local copy of an asked-ahead
/// file is kept (its answer is read and dropped, the stream stays in
/// step), an older one is replaced, the rest arrive.
#[test]
fn a_skip_newer_conflict_on_an_asked_ahead_file_keeps_the_stream_in_step() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("AHEAD3", small_phone(&[]));
        let dev = device(f.addr, "AHEAD3", id);
        let into = tmpdir("ahead3");
        let dir = into.join("Pics");
        std::fs::create_dir_all(&dir).unwrap();
        let set = |name: &str, body: &[u8], secs_since_epoch: u64| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            let t = std::time::UNIX_EPOCH + Duration::from_secs(secs_since_epoch);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
        };
        // (the phone's files are from 1_700_000_000)
        set("IMG_0010.jpg", b"LOCAL-NEWER", 1_800_000_000);
        set("IMG_0012.jpg", b"LOCAL-OLDER", 1_600_000_000);
        let opts = files::Opts {
            lanes: 1,
            ..files::Opts::new(Conflict::Newer)
        };
        let r = files::pull_with(
            &dev,
            b"/sdcard/Pics",
            &into,
            &opts,
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap()
        .0;
        assert_eq!(r.skipped, 1);
        assert_eq!(r.files, SMALL_FILES as u64 - 1);
        assert_eq!(
            std::fs::read(dir.join("IMG_0010.jpg")).unwrap(),
            b"LOCAL-NEWER"
        );
        let got = local_files(&dir);
        assert_eq!(got.len(), SMALL_FILES);
        let rest: Vec<_> = got.into_iter().filter(|(n, _)| index_of(n) != 10).collect();
        assert_whole(&rest);
        let _ = std::fs::remove_dir_all(&into);
        close(f);
    });
}
