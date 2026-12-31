//! The incremental media backup (src/backup.rs) against the fake phone:
//! runs that copy only what is new or changed (never deleting on this
//! computer), a run cut by an unplug and resumed, copies that do not
//! verify, a file of the same name already here, the layouts, sources
//! inside sources - and the phone never written to.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axross_android_buddy::backup::{self, Config, Kind, Manifest, PhoneId, SourceCfg};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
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

fn tmpdir(name: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-backup-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn file(data: &[u8], mtime: u32) -> Node {
    Node::File {
        data: data.to_vec(),
        mode: 0o660,
        mtime,
    }
}

/// A phone with a camera roll, screenshots and WhatsApp media (and the
/// hidden things a real one has: thumbnails, the trash).
fn media_phone() -> Phone {
    let mut p = Phone::new("Pixel_8");
    let mut add = |path: &str, data: &[u8], t: u32| {
        let path = path.as_bytes();
        let mut at = 1;
        while let Some(i) = path[at..].iter().position(|&c| c == b'/') {
            p.files
                .entry(path[..at + i].to_vec())
                .or_insert_with(Node::dir);
            at += i + 1;
        }
        p.files.insert(path.to_vec(), file(data, t));
    };
    add(
        "/sdcard/DCIM/Camera/IMG_0001.jpg",
        b"jpeg one",
        1_700_000_000,
    );
    add(
        "/sdcard/DCIM/Camera/IMG_0002.jpg",
        b"jpeg two!",
        1_700_100_000,
    );
    add(
        "/sdcard/DCIM/Camera/VID_0003.mp4",
        &[7u8; 70_000],
        1_710_000_000,
    );
    add("/sdcard/DCIM/.thumbnails/1.jpg", b"thumb", 1_700_000_000);
    add(
        "/sdcard/DCIM/Camera/.trashed-1-IMG_9.jpg",
        b"gone",
        1_700_000_000,
    );
    add(
        "/sdcard/Pictures/Screenshots/Screenshot_1.png",
        b"png",
        1_720_000_000,
    );
    add(
        "/sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/IMG-1-WA0001.jpg",
        b"wa",
        1_730_000_000,
    );
    // (the fake's IMG_0001.jpg in Camera is overwritten above)
    p
}

fn config(target: &Path) -> Config {
    Config {
        target: Some(target.to_path_buf()),
        ..Config::default()
    }
}

fn snapshot(f: &FakeServer, id: u64) -> BTreeMap<Vec<u8>, Node> {
    f.phone(id).lock().unwrap().files.clone()
}

/// Commands that write on the phone: none may run in a backup.
fn writes(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id)
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|c| {
            let w = c.split_whitespace().next().unwrap_or("");
            matches!(
                w,
                "mv" | "rm" | "rmdir" | "cp" | "mkdir" | "touch" | "chmod" | "ln" | "dd" | "tee"
            )
        })
        .cloned()
        .collect()
}

fn run(dev: &Device, id: &PhoneId, cfg: &Config) -> backup::Outcome {
    let plan = backup::plan(dev, id, cfg, &Cancel::new(), &mut |_| {}).unwrap();
    backup::run(dev, plan, 2, &Cancel::new(), &mut |_| {}).unwrap()
}

fn files_under(d: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![d.to_path_buf()];
    while let Some(x) = stack.pop() {
        for e in std::fs::read_dir(&x).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == ".buddy-backup") {
                    continue;
                }
                stack.push(p);
            } else {
                out.push(p.strip_prefix(d).unwrap().to_path_buf());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn incremental_runs_copy_only_what_is_new_or_changed_and_never_delete_here() {
    let f = FakeServer::start();
    let tid = f.add_phone("BK1", media_phone());
    let dev = device(&f, "BK1", tid);
    let target = tmpdir("incremental");
    let id = backup::phone_id(&dev).unwrap();
    let cfg = config(&target);
    let before = snapshot(&f, tid);

    // a dry run first: says what, writes nothing anywhere
    let plan = backup::plan(&dev, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(plan.count(Kind::New), 5, "{:?}", plan.items);
    assert_eq!(plan.hidden, 2, "thumbnails and the trash are left");
    assert!(
        std::fs::read_dir(&target).unwrap().next().is_none(),
        "a dry run writes nothing"
    );

    // run 1: everything, verified, in the manifest
    let o = run(&dev, &id, &cfg);
    assert_eq!((o.copied, o.not_verified, o.failed()), (5, 0, 0), "{o:?}");
    assert!(o.stopped.is_none());
    let phone_dir = target.join(id.folder());
    assert_eq!(
        std::fs::read(phone_dir.join("Camera/Camera/IMG_0002.jpg")).unwrap(),
        b"jpeg two!"
    );
    assert!(
        phone_dir
            .join("WhatsApp/WhatsApp Images/IMG-1-WA0001.jpg")
            .exists()
    );
    // (times kept)
    let m = std::fs::metadata(phone_dir.join("Camera/Camera/VID_0003.mp4")).unwrap();
    let secs = m
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(secs, 1_710_000_000);
    let man = Manifest::load(&phone_dir).unwrap();
    assert_eq!(man.entries.len(), 5);
    assert!(man.entries.values().all(|e| e.sha256.len() == 64));
    // the manifest and the folder are the user's alone
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(Manifest::path(&phone_dir))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");

    // run 2 at once: nothing to do
    let o = run(&dev, &id, &cfg);
    assert_eq!((o.copied, o.unchanged), (0, 5), "{o:?}");

    // the phone changes: one new, one changed, one deleted
    {
        let ph = f.phone(tid);
        let mut p = ph.lock().unwrap();
        p.files.insert(
            b"/sdcard/DCIM/Camera/IMG_0004.jpg".to_vec(),
            file(b"jpeg four", 1_740_000_000),
        );
        p.files.insert(
            b"/sdcard/DCIM/Camera/IMG_0002.jpg".to_vec(),
            file(b"jpeg two, edited", 1_740_000_100),
        );
        p.files
            .remove(b"/sdcard/DCIM/Camera/IMG_0001.jpg".as_slice());
    }
    let plan = backup::plan(&dev, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(
        (
            plan.count(Kind::New),
            plan.count(Kind::Changed),
            plan.unchanged
        ),
        (1, 1, 3)
    );
    let o = run(&dev, &id, &cfg);
    assert_eq!(o.copied, 2, "{o:?}");
    // deleted on the phone: still here; changed: the old copy kept, the new
    // one beside it
    assert_eq!(
        std::fs::read(phone_dir.join("Camera/Camera/IMG_0001.jpg")).unwrap(),
        b"jpeg one"
    );
    assert_eq!(
        std::fs::read(phone_dir.join("Camera/Camera/IMG_0002.jpg")).unwrap(),
        b"jpeg two!"
    );
    assert_eq!(
        std::fs::read(phone_dir.join("Camera/Camera/IMG_0002 (2).jpg")).unwrap(),
        b"jpeg two, edited"
    );
    let man = Manifest::load(&phone_dir).unwrap();
    assert_eq!(
        man.entries[&b"/sdcard/DCIM/Camera/IMG_0002.jpg".to_vec()].pc,
        PathBuf::from("Camera/Camera/IMG_0002 (2).jpg")
    );

    // a copy deleted here is copied again
    std::fs::remove_file(phone_dir.join("Screenshots/Screenshot_1.png")).unwrap();
    let plan = backup::plan(&dev, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(plan.count(Kind::Missing), 1);
    run(&dev, &id, &cfg);
    assert!(phone_dir.join("Screenshots/Screenshot_1.png").exists());

    // the phone was never written to: its files are as before (but the
    // test's own changes), and no command that writes ran
    let mut after = snapshot(&f, tid);
    after.remove(b"/sdcard/DCIM/Camera/IMG_0004.jpg".as_slice());
    after.remove(b"/sdcard/DCIM/Camera/IMG_0002.jpg".as_slice());
    let mut before2 = before.clone();
    before2.remove(b"/sdcard/DCIM/Camera/IMG_0001.jpg".as_slice());
    before2.remove(b"/sdcard/DCIM/Camera/IMG_0002.jpg".as_slice());
    assert_eq!(after, before2);
    assert_eq!(writes(&f, tid), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&target);
}

#[test]
fn a_run_cut_by_an_unplug_resumes_without_copying_twice() {
    let f = FakeServer::start();
    let mut p = media_phone();
    for k in 0..60 {
        p.files.insert(
            format!("/sdcard/DCIM/Camera/BULK_{k:03}.jpg").into_bytes(),
            file(&vec![k as u8; 20_000 + k], 1_750_000_000 + k as u32),
        );
    }
    // (slow enough that the unplug comes mid-run)
    p.sync_delay_us = 3_000;
    let tid = f.add_phone("BK2", p);
    let dev = device(&f, "BK2", tid);
    let target = tmpdir("unplug");
    let id = backup::phone_id(&dev).unwrap();
    let cfg = config(&target);
    let plan = backup::plan(&dev, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap();
    let total = plan.items.len();
    assert_eq!(total, 65);
    let phone = f.phone(tid);
    let unplugged = Arc::new(Mutex::new(false));
    let u2 = unplugged.clone();
    let f2 = Arc::new(f);
    let fu = f2.clone();
    let o = backup::run(&dev, plan, 2, &Cancel::new(), &mut move |pr| {
        let mut u = u2.lock().unwrap();
        if pr.files_done >= 40 && !*u {
            // the cable goes
            *u = true;
            fu.unplug(tid);
        }
    })
    .unwrap();
    assert!(*unplugged.lock().unwrap());
    assert!(o.stopped.is_some(), "the run says it stopped: {o:?}");
    assert!(o.copied < total as u64, "{o:?}");
    let phone_dir = target.join(id.folder());
    // no part file left behind
    assert!(
        files_under(&phone_dir)
            .iter()
            .all(|p| !p.to_string_lossy().contains(".buddy-part-")),
        "{:?}",
        files_under(&phone_dir)
    );
    // the phone is back (a new transport): the next run takes the rest
    let tid2 = f2.add("BK2", "device", phone);
    let dev2 = device(&f2, "BK2", tid2);
    let verified = Manifest::load(&phone_dir).unwrap().entries.len();
    assert!(verified >= 32, "the first batch was verified: {verified}");
    let plan = backup::plan(&dev2, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(
        plan.items.len(),
        total - verified,
        "the verified files are not planned again"
    );
    // (copies made but not verified when the cable went: checked, not
    // copied again)
    let adopt = plan.count(Kind::Adopt);
    let o2 = backup::run(&dev2, plan, 2, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(o2.stopped.is_none(), "{o2:?}");
    assert_eq!(o2.failed(), 0, "{o2:?}");
    assert_eq!(o2.adopted as usize, adopt, "{o2:?}");
    assert_eq!(o2.copied as usize + adopt + verified, total, "{o2:?}");
    let man = Manifest::load(&phone_dir).unwrap();
    assert_eq!(man.entries.len(), total);
    // every file once: no "(2)" twins of files copied before the unplug
    let all = files_under(&phone_dir);
    assert_eq!(all.len(), total, "{all:?}");
    assert!(all.iter().all(|p| !p.to_string_lossy().contains(" (2)")));
    let _ = std::fs::remove_dir_all(&target);
}

#[test]
fn a_copy_that_does_not_verify_is_removed_and_copied_next_run() {
    let f = FakeServer::start();
    let mut p = media_phone();
    p.sha_lies
        .insert(b"/sdcard/DCIM/Camera/IMG_0002.jpg".to_vec());
    let tid = f.add_phone("BK3", p);
    let dev = device(&f, "BK3", tid);
    let target = tmpdir("verify");
    let id = backup::phone_id(&dev).unwrap();
    let cfg = config(&target);
    let o = run(&dev, &id, &cfg);
    assert_eq!((o.copied, o.not_verified), (4, 1), "{o:?}");
    let phone_dir = target.join(id.folder());
    assert!(!phone_dir.join("Camera/Camera/IMG_0002.jpg").exists());
    assert!(
        !Manifest::load(&phone_dir)
            .unwrap()
            .entries
            .contains_key(b"/sdcard/DCIM/Camera/IMG_0002.jpg".as_slice())
    );
    f.phone(tid).lock().unwrap().sha_lies.clear();
    let o = run(&dev, &id, &cfg);
    assert_eq!((o.copied, o.not_verified), (1, 0), "{o:?}");
    assert_eq!(
        std::fs::read(phone_dir.join("Camera/Camera/IMG_0002.jpg")).unwrap(),
        b"jpeg two!"
    );
    let _ = std::fs::remove_dir_all(&target);
}

#[test]
fn a_file_of_the_same_name_here_is_kept_and_checked() {
    let f = FakeServer::start();
    let tid = f.add_phone("BK4", media_phone());
    let dev = device(&f, "BK4", tid);
    let target = tmpdir("adopt");
    let id = backup::phone_id(&dev).unwrap();
    let cfg = config(&target);
    let phone_dir = target.join(id.folder());
    let cam = phone_dir.join("Camera/Camera");
    std::fs::create_dir_all(&cam).unwrap();
    // the same file (an earlier copy): taken, not copied
    std::fs::write(cam.join("IMG_0001.jpg"), b"jpeg one").unwrap();
    // another file of the same name and size: left alone
    std::fs::write(cam.join("IMG_0002.jpg"), b"JPEG TWO?").unwrap();
    let plan = backup::plan(&dev, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(plan.count(Kind::Adopt), 2);
    let o = backup::run(&dev, plan, 2, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!((o.adopted, o.copied), (1, 4), "{o:?}");
    assert_eq!(
        std::fs::read(cam.join("IMG_0002.jpg")).unwrap(),
        b"JPEG TWO?"
    );
    assert_eq!(
        std::fs::read(cam.join("IMG_0002 (2).jpg")).unwrap(),
        b"jpeg two!"
    );
    let _ = std::fs::remove_dir_all(&target);
}

#[test]
fn by_date_and_nested_sources() {
    let f = FakeServer::start();
    let mut p = media_phone();
    p.files.insert(b"/sdcard/Movies".to_vec(), Node::dir());
    p.files
        .insert(b"/sdcard/Movies/Signal".to_vec(), Node::dir());
    p.files.insert(
        b"/sdcard/Movies/Signal/clip.mp4".to_vec(),
        file(b"clip", 1_700_000_000),
    );
    // two files of one name in two folders: one month's folder on this
    // computer - the second gets a number
    p.files.insert(b"/sdcard/DCIM/Other".to_vec(), Node::dir());
    p.files.insert(
        b"/sdcard/DCIM/Other/IMG_0001.jpg".to_vec(),
        file(b"another one", 1_700_000_500),
    );
    let tid = f.add_phone("BK5", p);
    let dev = device(&f, "BK5", tid);
    let target = tmpdir("bydate");
    let id = backup::phone_id(&dev).unwrap();
    let mut cfg = config(&target);
    cfg.by_date = true;
    let plan = backup::plan(&dev, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(
        plan.left
            .iter()
            .any(|(l, w)| l == "Signal videos" && w.contains("inside Movies")),
        "{:?}",
        plan.left
    );
    let o = backup::run(&dev, plan, 2, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(o.failed(), 0, "{o:?}");
    let phone_dir = target.join(id.folder());
    let nov = phone_dir.join("Camera/2023/2023-11");
    let mut names: Vec<String> = std::fs::read_dir(&nov)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["IMG_0001 (2).jpg", "IMG_0001.jpg", "IMG_0002.jpg"]);
    assert!(phone_dir.join("Movies/2023/2023-11/clip.mp4").exists());
    let _ = std::fs::remove_dir_all(&target);
}

#[test]
fn sources_outside_the_storage_are_refused_and_the_config_is_kept() {
    let f = FakeServer::start();
    let tid = f.add_phone("BK6", media_phone());
    let dev = device(&f, "BK6", tid);
    let target = tmpdir("guard");
    let id = backup::phone_id(&dev).unwrap();
    let mut cfg = config(&target);
    for s in &mut cfg.sources {
        s.on = false;
    }
    cfg.sources.push(SourceCfg {
        label: "Secrets".into(),
        path: "/data/local/tmp".into(),
        on: true,
        present: None,
        custom: true,
    });
    let e = backup::plan(&dev, &id, &cfg, &Cancel::new(), &mut |_| {}).unwrap_err();
    assert!(e.contains("shared storage"), "{e}");
    // detection marks what the phone has
    backup::detect(&dev, &mut cfg, &Cancel::new()).unwrap();
    let dcim = cfg
        .sources
        .iter()
        .find(|s| s.path == "/sdcard/DCIM")
        .unwrap();
    assert_eq!(dcim.present, Some(true));
    let tg = cfg.sources.iter().find(|s| s.label == "Telegram").unwrap();
    assert_eq!(tg.present, Some(false));
    // the state round-trips (written 0600)
    let state_dir = tmpdir("guard-state");
    // SAFETY: this test binary's tests do not read it concurrently
    unsafe { std::env::set_var("BUDDY_STATE_DIR", &state_dir) };
    let st = backup::PhoneState {
        config: cfg.clone(),
        interrupted: true,
        last: None,
    };
    backup::save_state(&id, &st).unwrap();
    assert_eq!(backup::load_state(&id), st);
    let _ = std::fs::remove_dir_all(&target);
    let _ = std::fs::remove_dir_all(&state_dir);
}
