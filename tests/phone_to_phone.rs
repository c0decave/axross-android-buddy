//! 0.2.0: files from one phone to another (buddy_device::between, run by
//! the file manager's jobs) against two and three fake phones - copies
//! and moves of files and folders, a large file through the bounded
//! buffer, the conflict rules on B, names that are one name on B's
//! storage, a cable pulled on A or on B in the middle of a file, a hiccup
//! of B's connection (sent again through the spool, which is removed), a
//! move onto an identical file, one phone on two connections, the hash's
//! fallbacks, a phone that changed before its files go, and a cancel.
//! Every safety rule of the 0.1.2 file manager holds: nothing is removed
//! from A unless its copy on B is whole and verified and both phones are
//! the ones asked about.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::fileops::{self, Dest, FileJob, OtherPhone, Srcs};
use axross_android_buddy::jobs::DeviceKey;
use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::between::{self, Spool};
use buddy_device::files::{Conflict, Opts, Report};
use buddy_device::identity::{self, Identity};
use buddy_device::{Device, fileops as dfo};
use buddy_fake::chaos::within;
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
    let d = base.join(format!("buddy-p2p-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Phone A: a folder of 12 songs, a photo, a nested folder.
fn phone_a() -> Phone {
    let mut p = Phone::new("Pixel");
    let mut files: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for i in 0..12 {
        files.push((
            format!("/sdcard/Music/album/t{i:02}.mp3").into_bytes(),
            format!("track {i} ").repeat(300).into_bytes(),
        ));
    }
    files.push((
        b"/sdcard/Music/album/cd2/bonus.mp3".to_vec(),
        b"bonus".to_vec(),
    ));
    files.push((
        b"/sdcard/DCIM/photo.jpg".to_vec(),
        b"\xff\xd8 a photo".to_vec(),
    ));
    let refs: Vec<(&[u8], &[u8])> = files
        .iter()
        .map(|(a, b)| (a.as_slice(), b.as_slice()))
        .collect();
    p.files.extend(tree(&refs));
    p
}

/// Phone B: an empty Download folder, case-blind storage.
fn phone_b() -> Phone {
    let mut p = Phone::new("Galaxy");
    p.casefold = true;
    p.files
        .insert(b"/sdcard/Download/from-a".to_vec(), Node::dir());
    p
}

#[derive(Clone)]
struct Two {
    f: Arc<FakeServer>,
    ida: u64,
    idb: u64,
    a: Device,
    b: Device,
}

fn two() -> Two {
    let f = Arc::new(FakeServer::start());
    let ida = f.add_phone("PHONEA", phone_a());
    let idb = f.add_phone("PHONEB", phone_b());
    let a = device(&f, "PHONEA", ida);
    let b = device(&f, "PHONEB", idb);
    Two { f, ida, idb, a, b }
}

fn other(b: &Device, id: Option<Identity>) -> Box<OtherPhone> {
    Box::new(OtherPhone {
        key: DeviceKey {
            serial: b.t.serial.clone(),
            transport_id: b.t.transport_id,
        },
        name: "Galaxy · #test".into(),
        dev: b.clone(),
        identity: id,
    })
}

fn data(ph: &Arc<std::sync::Mutex<Phone>>, path: &[u8]) -> Option<Vec<u8>> {
    match ph.lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

fn parts(ph: &Arc<std::sync::Mutex<Phone>>) -> Vec<String> {
    ph.lock()
        .unwrap()
        .files
        .keys()
        .filter(|k| k.windows(12).any(|w| w == b".buddy-part-"))
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect()
}

/// A phone-to-phone job from A (the job's own phone) to B (the other).
fn run(
    t: &Two,
    srcs: &[&[u8]],
    dest: &[u8],
    moving: bool,
    conflict: Conflict,
) -> Result<Report, AdbError> {
    let (ia, ib) = if moving {
        (
            Some(identity::read(&t.a).unwrap()),
            Some(identity::read(&t.b).unwrap()),
        )
    } else {
        (None, None)
    };
    let job = FileJob {
        srcs: Srcs::Phone(srcs.iter().map(|s| s.to_vec()).collect()),
        dest: Dest::Other(other(&t.b, ib), dest.to_vec()),
        moving,
        conflict,
    };
    assert!(job.crosses() && job.between_phones());
    fileops::run(Some(&t.a), &job, ia.as_ref(), &Cancel::new(), &mut |_| {})
}

#[test]
fn a_folder_and_a_file_are_copied_from_phone_to_phone_and_verified() {
    let t = two();
    let r = within(Duration::from_secs(30), {
        let t = t.clone();
        move || {
            run(
                &t,
                &[b"/sdcard/Music/album", b"/sdcard/DCIM/photo.jpg"],
                b"/sdcard/Download/from-a",
                false,
                Conflict::Skip,
            )
        }
    })
    .unwrap();
    assert_eq!(r.failed(), 0, "{:?}", r.errors);
    assert_eq!(r.files, 14);
    assert_eq!(r.hashed, 14, "every copy hashed on both phones");
    let (pa, pb) = (t.f.phone(t.ida), t.f.phone(t.idb));
    for i in 0..12 {
        let src = format!("/sdcard/Music/album/t{i:02}.mp3");
        let dst = format!("/sdcard/Download/from-a/album/t{i:02}.mp3");
        assert_eq!(
            data(&pb, dst.as_bytes()),
            data(&pa, src.as_bytes()),
            "{dst}"
        );
        assert!(
            data(&pa, src.as_bytes()).is_some(),
            "a copy keeps the source"
        );
    }
    assert_eq!(
        data(&pb, b"/sdcard/Download/from-a/album/cd2/bonus.mp3").as_deref(),
        Some(&b"bonus"[..])
    );
    assert!(data(&pb, b"/sdcard/Download/from-a/photo.jpg").is_some());
    assert!(parts(&pb).is_empty(), "no part file left: {:?}", parts(&pb));
    // (nothing of it on this computer: the stream went through, and the
    // phones' own sha256sum checked it)
    let cmds = pb.lock().unwrap().commands.clone();
    assert!(cmds.iter().any(|c| c.starts_with("sha256sum")), "{cmds:?}");
}

#[test]
fn a_move_removes_from_a_only_what_b_has_whole_and_verified() {
    let t = two();
    let r = run(
        &t,
        &[b"/sdcard/Music/album"],
        b"/sdcard/Download/from-a",
        true,
        Conflict::Skip,
    )
    .unwrap();
    assert_eq!(r.failed(), 0, "{:?}", r.errors);
    assert_eq!(r.files, 13);
    assert_eq!(r.deleted, 13);
    assert_eq!(r.hashed, 13);
    let (pa, pb) = (t.f.phone(t.ida), t.f.phone(t.idb));
    assert!(
        !pa.lock()
            .unwrap()
            .files
            .keys()
            .any(|k| k.starts_with(b"/sdcard/Music/album")),
        "the folder went from A"
    );
    for i in 0..12 {
        let dst = format!("/sdcard/Download/from-a/album/t{i:02}.mp3");
        assert_eq!(
            data(&pb, dst.as_bytes()),
            Some(format!("track {i} ").repeat(300).into_bytes())
        );
    }
}

#[test]
fn a_large_file_streams_through_the_bounded_buffer() {
    let t = two();
    // (3.2 MiB: fifty-odd 64 KiB blocks through a 16-block buffer; bytes
    // that are not the same everywhere, so a lost or doubled block shows)
    let big: Vec<u8> = (0..3_300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    t.f.phone(t.ida)
        .lock()
        .unwrap()
        .files
        .insert(b"/sdcard/DCIM/video.mp4".to_vec(), Node::file(&big));
    let r = run(
        &t,
        &[b"/sdcard/DCIM/video.mp4"],
        b"/sdcard/Download",
        true,
        Conflict::Skip,
    )
    .unwrap();
    assert_eq!(r.failed(), 0, "{:?}", r.errors);
    assert_eq!(r.bytes, big.len() as u64);
    assert_eq!(r.deleted, 1);
    assert_eq!(
        data(&t.f.phone(t.idb), b"/sdcard/Download/video.mp4"),
        Some(big)
    );
}

#[test]
fn above_the_hash_limit_only_sizes_and_numbered_names_are_checked() {
    let t = two();
    let r = dfo::with_hash_limit(1000, || {
        run(
            &t,
            &[b"/sdcard/Music/album"],
            b"/sdcard/Download/from-a",
            false,
            Conflict::Skip,
        )
    })
    .unwrap();
    assert_eq!(r.files, 13);
    assert_eq!(r.hashed, 0, "a job above the limit is checked by size");
}

#[test]
fn the_conflict_rules_hold_on_b() {
    for (conflict, want, renamed) in [
        (Conflict::Skip, &b"old on B"[..], false),
        (Conflict::Overwrite, &b"\xff\xd8 a photo"[..], false),
        (Conflict::Rename, &b"old on B"[..], true),
    ] {
        let t = two();
        let pb = t.f.phone(t.idb);
        pb.lock().unwrap().files.insert(
            b"/sdcard/Download/photo.jpg".to_vec(),
            Node::file(b"old on B"),
        );
        let r = run(
            &t,
            &[b"/sdcard/DCIM/photo.jpg"],
            b"/sdcard/Download",
            false,
            conflict,
        )
        .unwrap();
        assert_eq!(r.failed(), 0, "{conflict:?}: {:?}", r.errors);
        assert_eq!(
            data(&pb, b"/sdcard/Download/photo.jpg").as_deref(),
            Some(want),
            "{conflict:?}"
        );
        if renamed {
            assert_eq!(
                data(&pb, b"/sdcard/Download/photo (2).jpg").as_deref(),
                Some(&b"\xff\xd8 a photo"[..])
            );
        }
        if conflict == Conflict::Skip {
            assert_eq!(r.skipped, 1);
        }
    }
}

#[test]
fn names_that_are_one_name_on_b_get_a_number_and_are_hashed() {
    let t = two();
    {
        // (A's /data is case-exact: README and readme are two files there)
        let pa = t.f.phone(t.ida);
        let mut p = pa.lock().unwrap();
        p.files.extend(tree(&[
            (b"/data/local/tmp/pair/README", b"upper"),
            (b"/data/local/tmp/pair/readme", b"lower"),
        ]));
    }
    // a move above the hash limit: the numbered name is hashed all the same
    let r = dfo::with_hash_limit(1, || {
        run(
            &t,
            &[b"/data/local/tmp/pair"],
            b"/sdcard/Download",
            true,
            Conflict::Skip,
        )
    })
    .unwrap();
    assert_eq!(r.failed(), 0, "{:?}", r.errors);
    assert_eq!(r.files, 2);
    assert_eq!(r.renamed, 1);
    assert!(r.hashed >= 1, "the numbered one is hashed");
    let pb = t.f.phone(t.idb);
    let mut got: Vec<Vec<u8>> = ["README", "readme", "README (2)", "readme (2)"]
        .iter()
        .filter_map(|n| data(&pb, format!("/sdcard/Download/pair/{n}").as_bytes()))
        .collect();
    got.sort();
    got.dedup();
    assert_eq!(got, vec![b"lower".to_vec(), b"upper".to_vec()], "both kept");
}

#[test]
fn a_name_in_another_case_on_b_counts_as_there() {
    let t = two();
    let pb = t.f.phone(t.idb);
    pb.lock().unwrap().files.insert(
        b"/sdcard/Download/PHOTO.JPG".to_vec(),
        Node::file(b"B's own"),
    );
    let r = run(
        &t,
        &[b"/sdcard/DCIM/photo.jpg"],
        b"/sdcard/Download",
        true,
        Conflict::Skip,
    )
    .unwrap();
    assert_eq!(r.skipped, 1);
    assert_eq!(r.deleted, 0, "skipped: the source stays");
    assert_eq!(
        data(&pb, b"/sdcard/Download/PHOTO.JPG").as_deref(),
        Some(&b"B's own"[..])
    );
    assert!(data(&t.f.phone(t.ida), b"/sdcard/DCIM/photo.jpg").is_some());
}

#[test]
fn a_moves_cable_pulled_on_a_in_a_files_middle_loses_nothing() {
    let t = two();
    let (pa, pb) = (t.f.phone(t.ida), t.f.phone(t.idb));
    let before = pa.lock().unwrap().files.clone();
    let big: Vec<u8> = vec![7u8; 900_000];
    pa.lock()
        .unwrap()
        .files
        .insert(b"/sdcard/Music/album/zz.flac".to_vec(), Node::file(&big));
    // (A waits in the middle of the first file it sends: a window for the
    // cable)
    pa.lock().unwrap().stall_recv_at = Some((1, 500));
    // pulled while A waits in that file's middle
    let fired = {
        let (f, id) = (t.f.clone(), t.ida);
        let watch = pa.clone();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_secs(20) {
                if watch.lock().unwrap().stall_recv_at.is_none() {
                    std::thread::sleep(Duration::from_millis(50));
                    f.unplug(id);
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            false
        })
    };
    let r = run(
        &t,
        &[b"/sdcard/Music/album"],
        b"/sdcard/Download/from-a",
        true,
        Conflict::Skip,
    );
    assert!(fired.join().unwrap(), "the cable was pulled");
    assert!(r.is_err(), "{r:?}");
    // every one of A's files is still there, whole
    let now = pa.lock().unwrap().files.clone();
    for (k, n) in &before {
        assert_eq!(now.get(k), Some(n), "{}", String::from_utf8_lossy(k));
    }
    // B: whole files only under real names, no part left (B is there)
    assert!(parts(&pb).is_empty(), "{:?}", parts(&pb));
    for (k, n) in pb.lock().unwrap().files.iter() {
        if let Node::File { data, .. } = n
            && k.starts_with(b"/sdcard/Download/from-a/album/")
        {
            let src =
                String::from_utf8_lossy(k).replace("/sdcard/Download/from-a", "/sdcard/Music");
            assert_eq!(
                Some(data),
                match now.get(src.as_bytes()) {
                    Some(Node::File { data, .. }) => Some(data),
                    _ => None,
                },
                "{src}"
            );
        }
    }
}

#[test]
fn a_moves_cable_pulled_on_b_in_a_files_middle_keeps_every_source() {
    let t = two();
    let (pa, pb) = (t.f.phone(t.ida), t.f.phone(t.idb));
    let before = pa.lock().unwrap().files.clone();
    // (B waits in the middle of its first file: the cable goes then)
    pb.lock().unwrap().stall_send_at = Some((1, 600));
    let fired = {
        let (f, id, watch) = (t.f.clone(), t.idb, pb.clone());
        std::thread::spawn(move || {
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_secs(20) {
                if watch.lock().unwrap().stall_send_at.is_none() {
                    f.unplug(id);
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            false
        })
    };
    let r = run(
        &t,
        &[b"/sdcard/Music/album"],
        b"/sdcard/Download/from-a",
        true,
        Conflict::Skip,
    );
    assert!(fired.join().unwrap(), "the cable was pulled");
    assert!(r.is_err(), "{r:?}");
    assert_eq!(pa.lock().unwrap().files, before, "nothing of A's removed");
}

#[test]
fn a_hiccup_of_bs_connection_sends_the_file_again_through_the_spool() {
    let t = two();
    let (pa, pb) = (t.f.phone(t.ida), t.f.phone(t.idb));
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 253) as u8).collect();
    pa.lock()
        .unwrap()
        .files
        .insert(b"/sdcard/DCIM/clip.mp4".to_vec(), Node::file(&big));
    // B's connection drops once, 200 KB into the file
    pb.lock().unwrap().break_send_at = Some(200_000);
    let dir = tmpdir("spool-hiccup");
    let spool = Spool {
        dir: Some(dir.clone()),
        force: false,
    };
    let mut report = Report::default();
    let mut moved = Vec::new();
    between::copy_between_into(
        &t.a,
        &[b"/sdcard/DCIM/clip.mp4".to_vec()],
        &t.b,
        b"/sdcard/Download",
        &Opts::manager(Conflict::Skip),
        &spool,
        &Cancel::new(),
        &mut |_| {},
        &mut report,
        &mut moved,
    )
    .unwrap();
    assert_eq!(report.failed(), 0, "{:?}", report.errors);
    assert_eq!(
        pb.lock().unwrap().break_send_at,
        None,
        "the hiccup happened"
    );
    assert_eq!(data(&pb, b"/sdcard/Download/clip.mp4"), Some(big.clone()));
    assert_eq!(moved.len(), 1);
    let (hashed, bad) = between::verify(&t.a, &t.b, &moved, &Cancel::new()).unwrap();
    assert_eq!((hashed, bad.len()), (1, 0), "{bad:?}");
    assert!(parts(&pb).is_empty());
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "the spool file is removed"
    );
}

#[test]
fn without_a_spool_a_hiccup_fails_only_that_file() {
    let t = two();
    let pb = t.f.phone(t.idb);
    pb.lock().unwrap().break_send_at = Some(1);
    let mut report = Report::default();
    let r = between::copy_between_into(
        &t.a,
        &[b"/sdcard/DCIM/photo.jpg".to_vec()],
        &t.b,
        b"/sdcard/Download",
        &Opts::manager(Conflict::Skip),
        &Spool::default(),
        &Cancel::new(),
        &mut |_| {},
        &mut report,
        &mut Vec::new(),
    );
    // (the connection's end stops the job; nothing half-written under a name)
    assert!(r.is_err() || report.failed() == 1, "{r:?} {report:?}");
    assert!(data(&pb, b"/sdcard/Download/photo.jpg").is_none());
    assert!(parts(&pb).is_empty(), "{:?}", parts(&pb));
}

#[test]
fn every_file_through_the_spool_when_forced_and_the_spool_cleaned() {
    let t = two();
    let dir = tmpdir("spool-forced");
    let mut report = Report::default();
    let mut moved = Vec::new();
    between::copy_between_into(
        &t.a,
        &[b"/sdcard/Music/album".to_vec()],
        &t.b,
        b"/sdcard/Download",
        &Opts::manager(Conflict::Skip),
        &Spool {
            dir: Some(dir.clone()),
            force: true,
        },
        &Cancel::new(),
        &mut |_| {},
        &mut report,
        &mut moved,
    )
    .unwrap();
    assert_eq!(report.files, 13);
    let (hashed, bad) = between::verify(&t.a, &t.b, &moved, &Cancel::new()).unwrap();
    assert_eq!((hashed, bad.len()), (13, 0));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}

#[test]
fn a_move_onto_an_identical_file_on_b() {
    // skip: B has it already - A's stays (a skipped file is never removed)
    let t = two();
    let (pa, pb) = (t.f.phone(t.ida), t.f.phone(t.idb));
    pb.lock().unwrap().files.insert(
        b"/sdcard/Download/photo.jpg".to_vec(),
        Node::file(b"\xff\xd8 a photo"),
    );
    let r = run(
        &t,
        &[b"/sdcard/DCIM/photo.jpg"],
        b"/sdcard/Download",
        true,
        Conflict::Skip,
    )
    .unwrap();
    assert_eq!((r.skipped, r.deleted), (1, 0));
    assert!(data(&pa, b"/sdcard/DCIM/photo.jpg").is_some());
    // overwrite: copied again, verified, then removed from A
    let r = run(
        &t,
        &[b"/sdcard/DCIM/photo.jpg"],
        b"/sdcard/Download",
        true,
        Conflict::Overwrite,
    )
    .unwrap();
    assert_eq!(r.failed(), 0, "{:?}", r.errors);
    assert_eq!((r.files, r.deleted, r.hashed), (1, 1, 1));
    assert!(data(&pa, b"/sdcard/DCIM/photo.jpg").is_none());
    assert_eq!(
        data(&pb, b"/sdcard/Download/photo.jpg").as_deref(),
        Some(&b"\xff\xd8 a photo"[..])
    );
}

#[test]
fn one_phone_on_two_connections_is_never_copied_onto_itself() {
    // (USB and Wi-Fi: two serials, one phone - its "copy" would be the
    // file itself, and a move would remove the only one)
    let f = Arc::new(FakeServer::start());
    let ph = Arc::new(std::sync::Mutex::new(phone_a()));
    let id1 = f.add("USBSERIAL", "device", ph.clone());
    let id2 = f.add("192.168.1.5:5555", "device", ph.clone());
    let a = device(&f, "USBSERIAL", id1);
    let b = device(&f, "192.168.1.5:5555", id2);
    let before = ph.lock().unwrap().files.clone();
    for moving in [false, true] {
        for conflict in [Conflict::Skip, Conflict::Overwrite] {
            let (ia, ib) = (identity::read(&a).unwrap(), identity::read(&b).unwrap());
            let job = FileJob {
                srcs: Srcs::Phone(vec![b"/sdcard/DCIM/photo.jpg".to_vec()]),
                dest: Dest::Other(other(&b, moving.then_some(ib)), b"/sdcard/DCIM".to_vec()),
                moving,
                conflict,
            };
            let r = fileops::run(
                Some(&a),
                &job,
                moving.then_some(&ia),
                &Cancel::new(),
                &mut |_| {},
            );
            match r {
                Err(AdbError::Refused(m)) => assert!(m.contains("one phone"), "{m}"),
                other => panic!("{moving} {conflict:?}: {other:?}"),
            }
        }
    }
    assert_eq!(ph.lock().unwrap().files, before, "nothing changed");
}

#[test]
fn the_hash_falls_back_to_toybox_and_to_reading_the_file_back() {
    for (no_sha, no_toybox) in [(true, false), (true, true)] {
        let t = two();
        {
            let pb = t.f.phone(t.idb);
            let mut p = pb.lock().unwrap();
            p.no_sha256sum = no_sha;
            p.no_toybox = no_toybox;
        }
        let r = run(
            &t,
            &[b"/sdcard/DCIM/photo.jpg"],
            b"/sdcard/Download",
            true,
            Conflict::Skip,
        )
        .unwrap();
        assert_eq!(r.failed(), 0, "{no_sha} {no_toybox}: {:?}", r.errors);
        assert_eq!((r.hashed, r.deleted), (1, 1));
        let cmds = t.f.phone(t.idb).lock().unwrap().commands.clone();
        assert!(
            cmds.iter().any(|c| c.starts_with("toybox sha256sum")),
            "{cmds:?}"
        );
    }
}

#[test]
fn a_phone_that_changed_since_it_was_asked_about_loses_nothing() {
    let t = two();
    let ia = identity::read(&t.a).unwrap();
    let ib = identity::read(&t.b).unwrap();
    // B restarted after the question
    t.f.phone(t.idb).lock().unwrap().boot_id = "another-boot".into();
    let before = t.f.phone(t.ida).lock().unwrap().files.clone();
    let job = FileJob {
        srcs: Srcs::Phone(vec![b"/sdcard/DCIM/photo.jpg".to_vec()]),
        dest: Dest::Other(other(&t.b, Some(ib)), b"/sdcard/Download".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let r = fileops::run(Some(&t.a), &job, Some(&ia), &Cancel::new(), &mut |_| {});
    assert!(matches!(r, Err(AdbError::Refused(_))), "{r:?}");
    assert_eq!(t.f.phone(t.ida).lock().unwrap().files, before);
    // and a move without the question is refused
    let job = FileJob {
        srcs: Srcs::Phone(vec![b"/sdcard/DCIM/photo.jpg".to_vec()]),
        dest: Dest::Other(other(&t.b, None), b"/sdcard/Download".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let r = fileops::run(Some(&t.a), &job, Some(&ia), &Cancel::new(), &mut |_| {});
    assert!(matches!(r, Err(AdbError::Refused(_))), "{r:?}");
}

#[test]
fn a_cancel_in_the_middle_keeps_every_source_and_leaves_no_part() {
    let t = two();
    let (pa, pb) = (t.f.phone(t.ida), t.f.phone(t.idb));
    let before = pa.lock().unwrap().files.clone();
    pb.lock().unwrap().stall_send_at = Some((1, 300));
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let watch = pb.clone();
    std::thread::spawn(move || {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(20) {
            if watch.lock().unwrap().stall_send_at.is_none() {
                c2.cancel();
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let ia = identity::read(&t.a).unwrap();
    let ib = identity::read(&t.b).unwrap();
    let job = FileJob {
        srcs: Srcs::Phone(vec![b"/sdcard/Music/album".to_vec()]),
        dest: Dest::Other(other(&t.b, Some(ib)), b"/sdcard/Download".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let r = within(Duration::from_secs(20), {
        let a = t.a.clone();
        move || fileops::run(Some(&a), &job, Some(&ia), &cancel, &mut |_| {})
    });
    assert_eq!(r, Err(AdbError::Cancelled));
    assert_eq!(pa.lock().unwrap().files, before);
    assert!(parts(&pb).is_empty(), "{:?}", parts(&pb));
}

#[test]
fn three_phones_one_source_two_targets_at_once() {
    let f = Arc::new(FakeServer::start());
    let ida = f.add_phone("PHONEA", phone_a());
    let idb = f.add_phone("PHONEB", phone_b());
    let idc = f.add_phone("PHONEC", phone_b());
    let a = device(&f, "PHONEA", ida);
    let b = device(&f, "PHONEB", idb);
    let c = device(&f, "PHONEC", idc);
    let hs: Vec<_> = [b, c]
        .into_iter()
        .map(|to| {
            let a = a.clone();
            std::thread::spawn(move || {
                let job = FileJob {
                    srcs: Srcs::Phone(vec![b"/sdcard/Music/album".to_vec()]),
                    dest: Dest::Other(other(&to, None), b"/sdcard/Download".to_vec()),
                    moving: false,
                    conflict: Conflict::Skip,
                };
                fileops::run(Some(&a), &job, None, &Cancel::new(), &mut |_| {})
            })
        })
        .collect();
    for h in hs {
        let r = h.join().unwrap().unwrap();
        assert_eq!((r.files, r.failed(), r.hashed), (13, 0, 13));
    }
    for id in [idb, idc] {
        assert_eq!(
            data(&f.phone(id), b"/sdcard/Download/album/t07.mp3"),
            Some("track 7 ".repeat(300).into_bytes())
        );
    }
}

#[test]
fn the_other_phone_as_the_source_and_this_one_as_the_target() {
    // (the left pane's phone dragged onto this one's: Srcs::Other -> Phone)
    let t = two();
    let ia = identity::read(&t.a).unwrap();
    let ib = identity::read(&t.b).unwrap();
    t.f.phone(t.idb).lock().unwrap().files.insert(
        b"/sdcard/Download/from-a/b.txt".to_vec(),
        Node::file(b"from B"),
    );
    let job = FileJob {
        srcs: Srcs::Other(
            other(&t.b, Some(ib)),
            vec![b"/sdcard/Download/from-a/b.txt".to_vec()],
        ),
        dest: Dest::Phone(b"/sdcard/DCIM".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let r = fileops::run(Some(&t.a), &job, Some(&ia), &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!((r.files, r.deleted), (1, 1), "{:?}", r.errors);
    assert_eq!(
        data(&t.f.phone(t.ida), b"/sdcard/DCIM/b.txt").as_deref(),
        Some(&b"from B"[..])
    );
    assert!(data(&t.f.phone(t.idb), b"/sdcard/Download/from-a/b.txt").is_none());
    // (and a job that names the same phone on both ends runs inside it)
    let job = FileJob {
        srcs: Srcs::Phone(vec![b"/sdcard/DCIM/b.txt".to_vec()]),
        dest: Dest::Phone(b"/sdcard/Download".to_vec()),
        moving: false,
        conflict: Conflict::Skip,
    }
    .normalized(&DeviceKey {
        serial: "PHONEA".into(),
        transport_id: Some(t.ida),
    });
    assert!(!job.crosses());
}
