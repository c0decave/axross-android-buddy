//! Review 012 (robustness): the file manager's jobs under chaos - an
//! unplug at each phase of a move (copy, verify, remove), a source that
//! changes after its copy (M2), a cancel between the copy and the removal
//! (L1: what was done is told), duplicate jobs (L2: no copy claims a name
//! another took), and big folders within a time budget.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axross_android_buddy::fileops::{self, Dest, FileJob, Srcs};
use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::files::{Conflict, Opts};
use buddy_device::identity;
use buddy_fake::chaos::{Probe, within};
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
    let d = base.join(format!("buddy-r012rob-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn data(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    let ph = PHONES.with(|m| m.borrow().get(&(f.addr.port(), id)).cloned());
    let ph = ph.unwrap_or_else(|| f.phone(id));
    match ph.lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

/// The phones by (server port, id).
type Phones = std::collections::HashMap<(u16, u64), Arc<std::sync::Mutex<Phone>>>;

thread_local! {
    /// The phones by (server port, id): still readable after an unplug.
    static PHONES: std::cell::RefCell<Phones> = Default::default();
}

fn keep(f: &FakeServer, id: u64) {
    let ph = f.phone(id);
    PHONES.with(|m| m.borrow_mut().insert((f.addr.port(), id), ph));
}

fn parts_left(f: &FakeServer, id: u64) -> Vec<String> {
    PHONES
        .with(|m| m.borrow().get(&(f.addr.port(), id)).cloned())
        .unwrap_or_else(|| f.phone(id))
        .lock()
        .unwrap()
        .files
        .keys()
        .filter(|k| k.windows(12).any(|w| w == b".buddy-part-"))
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect()
}

/// Waits (on a thread) for a command containing `needle`, then pulls the
/// cable.
fn unplug_on(f: Arc<FakeServer>, id: u64, needle: &'static str) -> Arc<AtomicBool> {
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let ph = f.phone(id);
    std::thread::spawn(move || {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(20) {
            let seen = ph
                .lock()
                .unwrap()
                .commands
                .iter()
                .any(|c| c.contains(needle));
            if seen {
                f.unplug(id);
                d2.store(true, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    done
}

fn music_phone() -> Phone {
    let mut p = Phone::new("Pixel");
    let mut files: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for i in 0..40 {
        files.push((
            format!("/sdcard/Music/album/t{i:02}.mp3").into_bytes(),
            format!("track {i} ").repeat(50).into_bytes(),
        ));
    }
    let refs: Vec<(&[u8], &[u8])> = files
        .iter()
        .map(|(a, b)| (a.as_slice(), b.as_slice()))
        .collect();
    let mut t = tree(&refs);
    t.extend(tree(&[(b"/data/local/tmp/.keep", b"")]));
    p.files = t;
    p
}

/// R1: an in-phone move across file systems (copy, verify, remove), the
/// cable pulled in each phase: every track is somewhere, whole; no part
/// file under a real name.
#[test]
fn r1_an_unplug_in_each_phase_of_an_in_phone_move_loses_nothing() {
    let _g = buddy_fake::chaos::serial();
    for (k, phase) in ["cp -p", "sha256sum", "rm -f"].into_iter().enumerate() {
        let f = Arc::new(FakeServer::start());
        let serial = format!("R1P{k}");
        let id = f.add_phone(&serial, music_phone());
        let d = device(&f, &serial, id);
        keep(&f, id);
        // (slow commands: the unplug lands inside the phase)
        f.phone(id).lock().unwrap().shell_delay_ms = 30;
        let fired = unplug_on(f.clone(), id, phase);
        let r = buddy_device::fileops::move_within(
            &d,
            &[b"/sdcard/Music/album".to_vec()],
            b"/data/local/tmp",
            Conflict::Skip,
            &Cancel::new(),
            &mut |_| {},
        );
        assert!(fired.load(Ordering::SeqCst), "{phase}: never unplugged");
        eprintln!("R1 {phase}: {r:?}");
        for i in 0..40 {
            let want = format!("track {i} ").repeat(50).into_bytes();
            let src = data(
                &f,
                id,
                format!("/sdcard/Music/album/t{i:02}.mp3").as_bytes(),
            );
            let dst = data(
                &f,
                id,
                format!("/data/local/tmp/album/t{i:02}.mp3").as_bytes(),
            );
            assert!(
                src.as_ref() == Some(&want) || dst.as_ref() == Some(&want),
                "{phase}: track {i} lost (src {:?}, dst {:?})",
                src.map(|v| v.len()),
                dst.map(|v| v.len())
            );
            if let Some(dd) = dst {
                assert_eq!(dd, want, "{phase}: a short copy under the real name");
            }
        }
        eprintln!(
            "R1 {phase}: part files left: {:?}",
            parts_left(&f, id).len()
        );
    }
}

/// R2 (M2): a move phone -> PC of a job above the hash limit (made small
/// here): a phone file that is still written (a download, a recording)
/// after it was copied is kept on the phone - its newer bytes are never
/// lost.
#[test]
fn r2_a_phone_file_written_after_its_copy_is_not_deleted() {
    let _g = buddy_fake::chaos::serial();
    let f = Arc::new(FakeServer::start());
    let mut p = Phone::new("Pixel");
    let big = vec![7u8; 8192];
    p.files = tree(&[
        (&b"/sdcard/Download/movie.mkv"[..], &big[..]),
        (&b"/sdcard/Download/grow.part.txt"[..], &b"first half"[..]),
    ]);
    // (slow commands: the app writes on before the job looks again)
    p.shell_delay_ms = 40;
    let id = f.add_phone("R2", p);
    let d = device(&f, "R2", id);
    keep(&f, id);
    let me = identity::read(&d).unwrap();
    let dir = tmpdir("grow");
    // the phone's app writes on, once the copy of grow.part.txt is in place
    let (f2, dir2) = (f.clone(), dir.clone());
    let grew = Arc::new(AtomicBool::new(false));
    let g2 = grew.clone();
    std::thread::spawn(move || {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(60) {
            if dir2.join("grow.part.txt").exists() {
                let ph = f2.phone(id);
                let mut p = ph.lock().unwrap();
                if let Some(Node::File { data, mtime, .. }) = p
                    .files
                    .get_mut(b"/sdcard/Download/grow.part.txt".as_slice())
                {
                    data.extend_from_slice(b" and the second half");
                    *mtime += 1;
                }
                g2.store(true, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let r = buddy_device::fileops::with_hash_limit(4096, || {
        fileops::run(
            Some(&d),
            &FileJob {
                srcs: Srcs::Phone(vec![
                    b"/sdcard/Download/movie.mkv".to_vec(),
                    b"/sdcard/Download/grow.part.txt".to_vec(),
                ]),
                dest: Dest::Pc(dir.clone()),
                moving: true,
                conflict: Conflict::Skip,
            },
            Some(&me),
            &Cancel::new(),
            &mut |_| {},
        )
    });
    eprintln!("R2: {r:?}, grew: {}", grew.load(Ordering::SeqCst));
    assert!(grew.load(Ordering::SeqCst), "the file never grew");
    let r = r.unwrap();
    assert_eq!(r.hashed, 0, "above the limit: no hash ({r:?})");
    let local = std::fs::read(dir.join("grow.part.txt")).unwrap();
    let phone = data(&f, id, b"/sdcard/Download/grow.part.txt");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        phone.is_some() || local.ends_with(b"second half"),
        "the second half is lost: the phone's file was removed, the copy has {:?}",
        String::from_utf8_lossy(&local)
    );
    assert!(
        r.errors.iter().any(|e| e.why.contains("changed since")),
        "{r:?}"
    );
    // the movie, unchanged, went
    assert!(
        data(&f, id, b"/sdcard/Download/movie.mkv").is_none(),
        "{r:?}"
    );
}

/// M2, directly: a source whose time or size is not what was copied is
/// kept by the removal, on the phone and (a push) on this computer.
#[test]
fn r2b_a_source_changed_since_its_copy_is_kept() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel");
    p.files = tree(&[
        (&b"/sdcard/a.txt"[..], &b"aaaa"[..]),
        (b"/sdcard/b.txt", b"bb"),
    ]);
    let id = f.add_phone("R2B", p);
    let d = device(&f, "R2B", id);
    let mtime = |path: &[u8]| match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { mtime, .. }) => *mtime as i64,
        _ => 0,
    };
    let (ma, mb) = (mtime(b"/sdcard/a.txt"), mtime(b"/sdcard/b.txt"));
    let mut rep = buddy_device::files::Report::default();
    let n = buddy_device::fileops::remove_sources(
        &d,
        &[
            buddy_device::fileops::Source {
                path: b"/sdcard/a.txt".to_vec(),
                size: 4,
                mtime: ma,
            },
            buddy_device::fileops::Source {
                path: b"/sdcard/b.txt".to_vec(),
                size: 2,
                mtime: mb - 10,
            },
        ],
        &[],
        &mut rep,
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(n, 1, "{rep:?}");
    assert!(data(&f, id, b"/sdcard/a.txt").is_none());
    assert!(data(&f, id, b"/sdcard/b.txt").is_some());
    assert_eq!(rep.failed(), 1, "{rep:?}");
}

/// R3 (L1): a cancel after the copy, before the removal (while the copies
/// are verified): every source kept - and the job says what it had done:
/// the copies it made are reported, not lost behind "cancelled".
#[test]
fn r3_a_cancel_between_copy_and_removal_tells_what_was_done() {
    let _g = buddy_fake::chaos::serial();
    let f = Arc::new(FakeServer::start());
    let id = f.add_phone("R3", music_phone());
    let d = device(&f, "R3", id);
    f.phone(id).lock().unwrap().shell_delay_ms = 50;
    let cancel = Cancel::new();
    let (c2, f2) = (cancel.clone(), f.clone());
    std::thread::spawn(move || {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(20) {
            if f2
                .phone(id)
                .lock()
                .unwrap()
                .commands
                .iter()
                .any(|c| c.contains("sha256sum"))
            {
                c2.cancel();
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let mut report = buddy_device::files::Report::default();
    let r = buddy_device::fileops::move_within_into(
        &d,
        &[b"/sdcard/Music/album".to_vec()],
        b"/data/local/tmp",
        Conflict::Skip,
        &cancel,
        &mut |_| {},
        &mut report,
    );
    let srcs = (0..40)
        .filter(|i| {
            data(
                &f,
                id,
                format!("/sdcard/Music/album/t{i:02}.mp3").as_bytes(),
            )
            .is_some()
        })
        .count();
    let dsts = (0..40)
        .filter(|i| {
            data(
                &f,
                id,
                format!("/data/local/tmp/album/t{i:02}.mp3").as_bytes(),
            )
            .is_some()
        })
        .count();
    eprintln!("R3: {r:?}; sources {srcs}/40, copies {dsts}/40; {report:?}");
    assert_eq!(srcs, 40, "a source went");
    assert!(matches!(r, Err(AdbError::Cancelled)));
    assert_eq!(dsts, 40);
    assert_eq!(report.files, 40, "the copies made are reported: {report:?}");
    assert_eq!(report.deleted, 0);
    let job = FileJob {
        srcs: Srcs::Phone(vec![b"/sdcard/Music/album".to_vec()]),
        dest: Dest::Phone(b"/data/local/tmp".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let note = fileops::partial_note(&job, &report).unwrap();
    assert!(
        note.contains("40 file(s) copied") && note.contains("no source removed"),
        "{note}"
    );
}

/// R4 (L2): the same paste twice (a double Ctrl+V, two windows' drags)
/// with Rename: both jobs pick the same free name, but a name is claimed
/// only while free (`mv -n`) - no copy overwrites the other and every copy
/// a report claims exists.
#[test]
fn r4_two_identical_copies_with_rename_never_claim_one_name_twice() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel");
    p.files = tree(&[(b"/sdcard/Download/a.txt", b"aaaa")]);
    let id = f.add_phone("R4", p);
    let d = device(&f, "R4", id);
    f.phone(id).lock().unwrap().sync_delay_us = 20_000;
    let mut hs = Vec::new();
    for _ in 0..2 {
        let d = d.clone();
        hs.push(std::thread::spawn(move || {
            buddy_device::fileops::copy_within(
                &d,
                &[b"/sdcard/Download/a.txt".to_vec()],
                b"/sdcard/Download",
                &Opts::manager(Conflict::Rename),
                &Cancel::new(),
                &mut |_| {},
            )
        }));
    }
    let rs: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    let copies = f
        .phone(id)
        .lock()
        .unwrap()
        .files
        .keys()
        .filter(|k| k.starts_with(b"/sdcard/Download/a ("))
        .count();
    let claimed: u64 = rs
        .iter()
        .map(|r| r.as_ref().map(|(r, _)| r.files).unwrap_or(0))
        .sum();
    eprintln!("R4: claimed {claimed} copies, {copies} exist: {rs:?}");
    assert_eq!(claimed as usize, copies, "{rs:?}");
    assert!(copies >= 1);
}

/// R5: big folders in a time budget, no thread or fd left: a folder of
/// 20k files sized, copied inside the phone, and moved across file
/// systems (copy + verify + remove).
#[test]
fn r5_big_folders_in_time() {
    let _g = buddy_fake::chaos::serial();
    let probe = Probe::now();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel");
    let n = 20_000;
    p.files = tree(&[
        (&b"/sdcard/copy/.keep"[..], &b""[..]),
        (&b"/data/local/tmp/.keep"[..], &b""[..]),
    ]);
    for i in 0..n {
        p.files.insert(
            format!("/sdcard/big/f{i:05}").into_bytes(),
            Node::file(b"x"),
        );
    }
    p.files.insert(b"/sdcard/big".to_vec(), Node::dir());
    let id = f.add_phone("R5", p);
    let d = device(&f, "R5", id);
    let t = Instant::now();
    let s = within(Duration::from_secs(60), {
        let d = d.clone();
        move || buddy_device::fileops::tree_size(&d, b"/sdcard/big", &Cancel::new())
    })
    .unwrap();
    eprintln!("R5: size of {n} in {:?}: {s:?}", t.elapsed());
    assert_eq!(s.files, n);
    let t = Instant::now();
    let r = within(Duration::from_secs(300), {
        let d = d.clone();
        move || {
            buddy_device::fileops::copy_within(
                &d,
                &[b"/sdcard/big".to_vec()],
                b"/sdcard/copy",
                &Opts::manager(Conflict::Skip),
                &Cancel::new(),
                &mut |_| {},
            )
        }
    })
    .unwrap();
    eprintln!("R5: copy of {n} in {:?}: {} files", t.elapsed(), r.0.files);
    assert_eq!(r.0.files, n);
    let t = Instant::now();
    let r = within(Duration::from_secs(300), {
        let d = d.clone();
        move || {
            buddy_device::fileops::move_within(
                &d,
                &[b"/sdcard/copy/big".to_vec()],
                b"/data/local/tmp",
                Conflict::Skip,
                &Cancel::new(),
                &mut |_| {},
            )
        }
    })
    .unwrap();
    eprintln!(
        "R5: move of {n} across in {:?}: {} files, {} hashed, {} deleted",
        t.elapsed(),
        r.files,
        r.hashed,
        r.deleted
    );
    assert_eq!(r.deleted, n);
    drop(d);
    drop(f);
    probe.settles(2, Duration::from_secs(5)).unwrap();
}

/// R6: closing with file jobs running (two phones: a move to this
/// computer, a move inside the phone across file systems): the runtime
/// joins within 2 s, every source intact, no thread left.
#[test]
fn r6_closing_with_moves_running_ends_within_2s_and_keeps_the_sources() {
    let _g = buddy_fake::chaos::serial();
    let probe = Probe::now();
    let f = FakeServer::start();
    let a = f.add_phone("R6A", music_phone());
    let b = f.add_phone("R6B", music_phone());
    for id in [a, b] {
        f.phone(id).lock().unwrap().sync_delay_us = 100_000;
        f.phone(id).lock().unwrap().shell_delay_ms = 200;
    }
    let (da, db) = (device(&f, "R6A", a), device(&f, "R6B", b));
    let me = identity::read(&da).unwrap();
    let dir = tmpdir("close");
    let rt = buddy_rt::Runtime::start(buddy_rt::Limits::default(), None).unwrap();
    let ctx = egui::Context::default();
    let (jobs, rx) = axross_android_buddy::jobs::Jobs::with_scheduler(&ctx, rt.scheduler());
    let key = |s: &str, id| axross_android_buddy::jobs::DeviceKey {
        serial: s.into(),
        transport_id: Some(id),
    };
    axross_android_buddy::ops::file_job(
        &jobs,
        key("R6A", a),
        Some(da.clone()),
        1,
        FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/Music/album".to_vec()]),
            dest: Dest::Pc(dir.clone()),
            moving: true,
            conflict: Conflict::Skip,
        },
        Some(me),
        Cancel::new(),
    );
    axross_android_buddy::ops::file_job(
        &jobs,
        key("R6B", b),
        Some(db.clone()),
        2,
        FileJob {
            srcs: Srcs::Phone(vec![b"/sdcard/Music/album".to_vec()]),
            dest: Dest::Phone(b"/data/local/tmp".to_vec()),
            moving: true,
            conflict: Conflict::Skip,
        },
        None,
        Cancel::new(),
    );
    // (let them get going)
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(700) {
        while rx.try_recv().is_ok() {}
        std::thread::sleep(Duration::from_millis(20));
    }
    let t = Instant::now();
    jobs.begin_shutdown();
    drop(jobs);
    let rep = rt.shutdown_and_join(Duration::from_secs(2));
    let took = t.elapsed();
    eprintln!("R6: joined in {took:?}: {rep:?}");
    while rx.try_recv().is_ok() {}
    drop(rx);
    for id in [a, b] {
        let mut kept = 0;
        for i in 0..40 {
            let want = format!("track {i} ").repeat(50).into_bytes();
            let src = data(
                &f,
                id,
                format!("/sdcard/Music/album/t{i:02}.mp3").as_bytes(),
            );
            let copy = if id == a {
                std::fs::read(dir.join(format!("album/t{i:02}.mp3"))).ok()
            } else {
                data(
                    &f,
                    id,
                    format!("/data/local/tmp/album/t{i:02}.mp3").as_bytes(),
                )
            };
            kept += src.is_some() as u32;
            assert!(
                src.as_ref() == Some(&want) || copy.as_ref() == Some(&want),
                "phone {id}: track {i} lost after a close mid-move"
            );
        }
        eprintln!("R6: phone {id}: {kept}/40 sources kept");
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(took < Duration::from_millis(2500), "closing took {took:?}");
    assert!(rep.clean(), "left: {:?}", rep.left);
    drop((da, db, f));
    probe.settles(2, Duration::from_secs(5)).unwrap();
}
