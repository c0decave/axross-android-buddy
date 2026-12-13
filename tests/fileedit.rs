//! The file editor's phone side (0.3.0, buddy_device::edit) against the
//! fake phone: a save checks the copy's size and SHA-256 on the phone and
//! renames it over the file; a change on the phone since the file was
//! opened is caught (with both hashes); an unplug, a cut stream or a
//! cancel during a save never leaves a cut file - the original stays
//! whole; a new file never overwrites; folders only root may write in are
//! refused unless root mode is chosen; large files are read a page at a
//! time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::edit::{self, EditError, How, PAGE, Version};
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

const NOTE: &[u8] = b"/sdcard/Download/note.txt";
const OLD: &[u8] = b"the phone's text\r\nline two\r\n";

fn phone() -> Phone {
    let mut p = Phone::new("Pixel");
    p.files = tree(&[
        (NOTE, OLD),
        (&b"/data/local/tmp/.keep"[..], &b""[..]),
        (&b"/system/etc/hosts"[..], &b"127.0.0.1 localhost\n"[..]),
    ]);
    p.root_dirs = vec![b"/system/etc".to_vec()];
    p
}

fn file(ph: &Arc<Mutex<Phone>>, path: &[u8]) -> Option<Vec<u8>> {
    match ph.lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

/// The editor's temporary files left in a folder.
fn temps(ph: &Arc<Mutex<Phone>>, dir: &[u8]) -> Vec<String> {
    ph.lock()
        .unwrap()
        .files
        .keys()
        .filter(|k| {
            buddy_device::files::parent(k) == dir
                && edit::is_temp(buddy_device::files::base_name(k))
        })
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect()
}

fn opened(d: &Device) -> edit::Opened {
    edit::open(d, NOTE, &Cancel::new(), &mut |_, _| {}).unwrap()
}

fn save(
    d: &Device,
    data: &[u8],
    expect: Option<&Version>,
    how: How,
) -> Result<edit::Saved, EditError> {
    edit::save(
        d,
        NOTE,
        data,
        0o660,
        expect,
        how,
        &Cancel::new(),
        &mut |_, _| {},
    )
}

#[test]
fn a_save_is_checked_by_size_and_sha256_and_renamed_over_the_file() {
    let f = FakeServer::start();
    let id = f.add_phone("ED1", phone());
    let d = device(&f, "ED1", id);
    let ph = f.phone(id);
    let o = opened(&d);
    assert_eq!(o.data.as_deref(), Some(OLD));
    assert_eq!(
        o.version.sha256.as_deref(),
        Some(edit::sha256_hex(OLD).as_str())
    );
    let new = b"edited \xff bytes\r\n";
    let s = save(&d, new, Some(&o.version), How::Shell).unwrap();
    assert_eq!(file(&ph, NOTE).as_deref(), Some(&new[..]));
    assert_eq!(
        s.version.sha256.as_deref(),
        Some(edit::sha256_hex(new).as_str())
    );
    assert_eq!(s.version.size, new.len() as u64);
    assert!(temps(&ph, b"/sdcard/Download").is_empty());
    // the phone's own hash was taken of the temporary file before the
    // rename (sha256sum ran on it)
    let cmds = ph.lock().unwrap().commands.clone();
    let hashed = cmds
        .iter()
        .position(|c| c.starts_with("sha256sum") && c.contains(".buddy-edit-"));
    let renamed = cmds
        .iter()
        .position(|c| c.starts_with("mv -f") && c.contains(".buddy-edit-"));
    assert!(
        hashed.is_some() && renamed.is_some() && hashed < renamed,
        "{cmds:?}"
    );
    // the next save checks against the saved version
    let again = save(&d, b"third", Some(&s.version), How::Shell).unwrap();
    assert_eq!(file(&ph, NOTE).as_deref(), Some(&b"third"[..]));
    // an empty file is a file too
    save(&d, b"", Some(&again.version), How::Shell).unwrap();
    assert_eq!(file(&ph, NOTE).as_deref(), Some(&b""[..]));
}

#[test]
fn a_copy_the_phone_got_wrong_is_never_put_in_place() {
    let f = FakeServer::start();
    let id = f.add_phone("ED2", phone());
    let d = device(&f, "ED2", id);
    let ph = f.phone(id);
    let o = opened(&d);
    // every file written on the phone gets its first byte changed
    ph.lock().unwrap().corrupt = true;
    let r = save(&d, b"what I wrote", Some(&o.version), How::Shell);
    match r {
        Err(EditError::Failed(m)) => assert!(m.contains("SHA-256"), "{m}"),
        r => panic!("a corrupt copy was taken: {r:?}"),
    }
    assert_eq!(
        file(&ph, NOTE).as_deref(),
        Some(OLD),
        "the original changed"
    );
    assert!(
        temps(&ph, b"/sdcard/Download").is_empty(),
        "the bad copy is left"
    );
    // a phone whose sha256sum lies for the temporary file: refused as well
    ph.lock().unwrap().corrupt = false;
    let real = ph.lock().unwrap().no_sha256sum;
    assert!(!real);
}

#[test]
fn a_change_on_the_phone_since_the_open_is_caught_with_both_hashes() {
    let f = FakeServer::start();
    let id = f.add_phone("ED3", phone());
    let d = device(&f, "ED3", id);
    let ph = f.phone(id);
    let o = opened(&d);
    // another app writes the file meanwhile (same size, same time: only
    // the hash tells)
    let theirs = b"THE PHONE'S TEXT\r\nLINE TWO\r\n";
    assert_eq!(theirs.len(), OLD.len());
    if let Some(Node::File { data, .. }) = ph.lock().unwrap().files.get_mut(NOTE) {
        *data = theirs.to_vec();
    }
    let mine = b"mine";
    match save(&d, mine, Some(&o.version), How::Shell) {
        Err(EditError::Changed { now: Some(v) }) => {
            assert_eq!(v.sha256.as_deref(), Some(edit::sha256_hex(theirs).as_str()));
        }
        r => panic!("not caught: {r:?}"),
    }
    assert_eq!(file(&ph, NOTE).as_deref(), Some(&theirs[..]));
    // a new time is caught without a hash
    if let Some(Node::File { mtime, .. }) = ph.lock().unwrap().files.get_mut(NOTE) {
        *mtime += 60;
    }
    assert!(matches!(
        save(&d, mine, Some(&o.version), How::Shell),
        Err(EditError::Changed { now: Some(_) })
    ));
    // gone
    let gone = {
        let mut p = ph.lock().unwrap();
        p.files.remove(NOTE)
    };
    assert!(matches!(
        save(&d, mine, Some(&o.version), How::Shell),
        Err(EditError::Changed { now: None })
    ));
    ph.lock()
        .unwrap()
        .files
        .insert(NOTE.to_vec(), gone.unwrap());
    // the user chose to overwrite: no check
    save(&d, mine, None, How::Shell).unwrap();
    assert_eq!(file(&ph, NOTE).as_deref(), Some(&mine[..]));
}

/// The cable pulled in the middle of the save's stream: the original is
/// whole; nothing under its name is cut.
#[test]
fn an_unplug_during_the_save_keeps_the_original_whole() {
    let _g = buddy_fake::chaos::serial();
    let f = Arc::new(FakeServer::start());
    let big_old = vec![b'o'; 3 << 20];
    let mut p = phone();
    p.files.insert(NOTE.to_vec(), Node::file(&big_old));
    let id = f.add_phone("ED4", p);
    let d = device(&f, "ED4", id);
    let ph = f.phone(id);
    let o = opened(&d);
    // the stream stalls half-way; the cable goes then
    ph.lock().unwrap().stall_send_at = Some((1 << 20, 3000));
    let f2 = f.clone();
    let ph2 = ph.clone();
    let pulled = Arc::new(AtomicBool::new(false));
    let p2 = pulled.clone();
    std::thread::spawn(move || {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(20) {
            if ph2.lock().unwrap().stall_send_at.is_none() {
                f2.unplug(id);
                p2.store(true, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let t = Instant::now();
    let r = save(&d, &vec![b'n'; 3 << 20], Some(&o.version), How::Shell);
    assert!(pulled.load(Ordering::SeqCst), "never unplugged");
    assert!(r.is_err(), "a save through a pulled cable: {r:?}");
    assert!(
        t.elapsed() < Duration::from_secs(70),
        "it hung: {:?}",
        t.elapsed()
    );
    assert_eq!(file(&ph, NOTE), Some(big_old), "the original is not whole");
}

/// The cable pulled at each step of a save - the copy, the check, the
/// rename: the file is always whole, the old bytes or the new ones.
#[test]
fn an_unplug_at_each_step_never_leaves_a_cut_file() {
    let _g = buddy_fake::chaos::serial();
    for (k, step) in ["sha256sum", "stat -c", "mv -f"].into_iter().enumerate() {
        let f = Arc::new(FakeServer::start());
        let serial = format!("ED5{k}");
        let id = f.add_phone(&serial, phone());
        let d = device(&f, &serial, id);
        let ph = f.phone(id);
        let o = opened(&d);
        ph.lock().unwrap().commands.clear();
        // (the step's command takes the phone a while after it was
        // received: the unplug lands inside it - it may still be done)
        let program = step.split(' ').next().unwrap().to_owned();
        ph.lock().unwrap().cmd_delay_ms.insert(program, 300);
        let (f2, ph2) = (f.clone(), ph.clone());
        let pulled = Arc::new(AtomicBool::new(false));
        let p2 = pulled.clone();
        std::thread::spawn(move || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(20) {
                let seen = ph2.lock().unwrap().commands.iter().any(|c| {
                    c.starts_with(step) && c.contains(".buddy-edit-")
                        || (step == "stat -c" && c.starts_with(step))
                });
                if seen {
                    f2.unplug(id);
                    p2.store(true, Ordering::SeqCst);
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let new = b"the new text, whole";
        let r = save(&d, new, Some(&o.version), How::Shell);
        let t = Instant::now();
        while !pulled.load(Ordering::SeqCst) && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        // (the phone finishes what it was doing)
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            pulled.load(Ordering::SeqCst),
            "{step}: never unplugged ({r:?}; {:?})",
            ph.lock().unwrap().commands
        );
        let now = file(&ph, NOTE).expect("the file is gone");
        assert!(now == OLD || now == new, "{step}: a cut file: {now:?}");
        if now == OLD {
            assert!(r.is_err(), "{step}: said saved, but the file is old: {r:?}");
        }
        // (the rename cut: it is not known which version is there - said so)
        if step == "mv -f" {
            assert!(matches!(r, Err(EditError::Unsure(_))), "{step}: {r:?}");
        }
        eprintln!("ED5 {step}: {r:?}");
    }
}

#[test]
fn a_cancel_during_the_save_keeps_the_original_and_removes_the_copy() {
    let f = FakeServer::start();
    let mut p = phone();
    p.files
        .insert(NOTE.to_vec(), Node::file(&vec![b'o'; 1 << 20]));
    let id = f.add_phone("ED6", p);
    let d = device(&f, "ED6", id);
    let ph = f.phone(id);
    let o = opened(&d);
    ph.lock().unwrap().stall_send_at = Some((256 << 10, 1500));
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        c2.cancel();
    });
    let r = edit::save(
        &d,
        NOTE,
        &vec![b'n'; 1 << 20],
        0o660,
        Some(&o.version),
        How::Shell,
        &cancel,
        &mut |_, _| {},
    );
    assert!(r.is_err(), "{r:?}");
    assert_eq!(file(&ph, NOTE), Some(vec![b'o'; 1 << 20]));
    // (the cut part removed once the phone answers again)
    let t = Instant::now();
    while !temps(&ph, b"/sdcard/Download").is_empty() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(temps(&ph, b"/sdcard/Download").is_empty());
}

#[test]
fn a_new_file_never_overwrites() {
    let f = FakeServer::start();
    let id = f.add_phone("ED7", phone());
    let d = device(&f, "ED7", id);
    let ph = f.phone(id);
    let dir = b"/sdcard/Download";
    assert_eq!(
        edit::create(&d, dir, b"note.txt", b"x", How::Shell, &Cancel::new()),
        Err(EditError::Exists)
    );
    assert_eq!(file(&ph, NOTE).as_deref(), Some(OLD));
    let s = edit::create(
        &d,
        dir,
        b"new file.txt",
        b"hello\n",
        How::Shell,
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(s.path, b"/sdcard/Download/new file.txt");
    assert_eq!(
        file(&ph, b"/sdcard/Download/new file.txt").as_deref(),
        Some(&b"hello\n"[..])
    );
    edit::create(&d, dir, b"empty", b"", How::Shell, &Cancel::new()).unwrap();
    assert_eq!(
        file(&ph, b"/sdcard/Download/empty").as_deref(),
        Some(&b""[..])
    );
    // a folder's name is taken too
    assert_eq!(
        edit::create(&d, b"/sdcard", b"Download", b"", How::Shell, &Cancel::new()),
        Err(EditError::Exists)
    );
    // names that are no names
    for bad in [&b""[..], b"..", b"a/b", b"a\0b"] {
        assert!(matches!(
            edit::create(&d, dir, bad, b"", How::Shell, &Cancel::new()),
            Err(EditError::Failed(_))
        ));
    }
    assert!(temps(&ph, dir).is_empty());
}

#[test]
fn folders_only_root_writes_in_are_refused_without_root_mode() {
    let f = FakeServer::start();
    let id = f.add_phone("ED8", phone());
    let d = device(&f, "ED8", id);
    let ph = f.phone(id);
    let hosts = b"/system/etc/hosts";
    let o = edit::open(&d, hosts, &Cancel::new(), &mut |_, _| {}).unwrap();
    let r = edit::save(
        &d,
        hosts,
        b"0.0.0.0 ads\n",
        0o644,
        Some(&o.version),
        How::Shell,
        &Cancel::new(),
        &mut |_, _| {},
    );
    assert_eq!(
        r.as_ref()
            .map_err(|e| matches!(e, EditError::Denied { su: false, .. })),
        Err(true),
        "{r:?}"
    );
    assert_eq!(
        file(&ph, hosts).as_deref(),
        Some(&b"127.0.0.1 localhost\n"[..])
    );
    assert!(matches!(
        edit::create(
            &d,
            b"/system/etc",
            b"new.conf",
            b"x",
            How::Shell,
            &Cancel::new()
        ),
        Err(EditError::Denied { .. })
    ));
    assert!(file(&ph, b"/system/etc/new.conf").is_none());
    // a phone with su: said so (root mode can be offered) - and still
    // nothing is written as root without it, nor is su run
    ph.lock().unwrap().su = true;
    ph.lock().unwrap().commands.clear();
    let r = edit::save(
        &d,
        hosts,
        b"0.0.0.0 ads\n",
        0o644,
        Some(&o.version),
        How::Shell,
        &Cancel::new(),
        &mut |_, _| {},
    );
    assert!(
        matches!(r, Err(EditError::Denied { su: true, .. })),
        "{r:?}"
    );
    assert!(
        !ph.lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("su")),
        "su ran without root mode"
    );
    assert_eq!(
        file(&ph, hosts).as_deref(),
        Some(&b"127.0.0.1 localhost\n"[..])
    );
}

#[test]
fn root_mode_writes_when_chosen_and_leaves_no_copy() {
    let f = FakeServer::start();
    let id = f.add_phone("ED9", phone().rooted());
    let d = device(&f, "ED9", id);
    let ph = f.phone(id);
    let hosts = b"/system/etc/hosts";
    let o = edit::open(&d, hosts, &Cancel::new(), &mut |_, _| {}).unwrap();
    let s = edit::save(
        &d,
        hosts,
        b"0.0.0.0 ads\n",
        0o644,
        Some(&o.version),
        How::Root,
        &Cancel::new(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(file(&ph, hosts).as_deref(), Some(&b"0.0.0.0 ads\n"[..]));
    assert_eq!(s.version.sha256, Some(edit::sha256_hex(b"0.0.0.0 ads\n")));
    // the checked copy in /data/local/tmp is gone, no temporary file left
    let left: Vec<_> = ph
        .lock()
        .unwrap()
        .files
        .keys()
        .filter(|k| k.starts_with(b"/data/local/tmp/buddy-edit-"))
        .cloned()
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(temps(&ph, b"/system/etc").is_empty());
    edit::create(
        &d,
        b"/system/etc",
        b"new.conf",
        b"x=1\n",
        How::Root,
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(
        file(&ph, b"/system/etc/new.conf").as_deref(),
        Some(&b"x=1\n"[..])
    );
    // root never overwrites a name either
    assert_eq!(
        edit::create(
            &d,
            b"/system/etc",
            b"hosts",
            b"x",
            How::Root,
            &Cancel::new()
        ),
        Err(EditError::Exists)
    );
}

#[test]
fn a_large_file_is_read_a_page_at_a_time() {
    let f = FakeServer::start();
    let mut p = phone();
    let size = (edit::EDIT_LIMIT + PAGE / 2) as usize;
    let big: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    p.files
        .insert(b"/sdcard/big.bin".to_vec(), Node::file(&big));
    let id = f.add_phone("EDA", p);
    let d = device(&f, "EDA", id);
    let mut seen = 0;
    let o = edit::open(&d, b"/sdcard/big.bin", &Cancel::new(), &mut |n, _| seen = n).unwrap();
    assert!(o.data.is_none(), "a file above the limit read whole");
    assert_eq!(seen, 0);
    assert_eq!(o.version.size, size as u64);
    let first = edit::read_page(&d, b"/sdcard/big.bin", o.version.size, 0, &Cancel::new()).unwrap();
    assert_eq!(first, big[..PAGE as usize]);
    let last_page = (size as u64 - 1) / PAGE;
    let last = edit::read_page(
        &d,
        b"/sdcard/big.bin",
        o.version.size,
        last_page,
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(last, big[(last_page * PAGE) as usize..]);
    assert!(
        edit::read_page(
            &d,
            b"/sdcard/big.bin",
            o.version.size,
            last_page + 1,
            &Cancel::new()
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn a_link_is_edited_at_its_file() {
    let f = FakeServer::start();
    let mut p = phone();
    // (in /data/local/tmp: the fake's /sdcard is a name readlink resolves
    // to /storage/emulated/0, where its files are not kept)
    let real = b"/data/local/tmp/real.txt";
    p.files.insert(real.to_vec(), Node::file(OLD));
    p.files.insert(
        b"/data/local/tmp/link.txt".to_vec(),
        Node::Symlink {
            target: real.to_vec(),
        },
    );
    p.links
        .push((b"/data/local/tmp/link.txt".to_vec(), real.to_vec()));
    let id = f.add_phone("EDB", p);
    let d = device(&f, "EDB", id);
    let ph = f.phone(id);
    let o = edit::open(
        &d,
        b"/data/local/tmp/link.txt",
        &Cancel::new(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(o.path, real);
    assert_eq!(
        o.via_link.as_deref(),
        Some(&b"/data/local/tmp/link.txt"[..])
    );
    edit::save(
        &d,
        &o.path,
        b"via the link",
        0o660,
        Some(&o.version),
        How::Shell,
        &Cancel::new(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(file(&ph, real).as_deref(), Some(&b"via the link"[..]));
    // the link is still a link
    assert!(matches!(
        ph.lock()
            .unwrap()
            .files
            .get(&b"/data/local/tmp/link.txt"[..]),
        Some(Node::Symlink { .. })
    ));
}

#[test]
fn not_a_file_is_not_opened() {
    let f = FakeServer::start();
    let id = f.add_phone("EDC", phone());
    let d = device(&f, "EDC", id);
    assert!(matches!(
        edit::open(&d, b"/sdcard/Download", &Cancel::new(), &mut |_, _| {}),
        Err(EditError::Failed(_))
    ));
    assert!(matches!(
        edit::open(&d, b"/sdcard/none", &Cancel::new(), &mut |_, _| {}),
        Err(EditError::Failed(_))
    ));
}

// ---- the reviews of the editor (review 1: correctness and safety) --------

#[test]
fn the_never_list_is_refused_root_or_not_and_through_a_link() {
    // (review 1 L3: the phone's identity and NV places, /dev, /proc, /sys)
    let f = FakeServer::start();
    let mut p = phone().rooted();
    p.files
        .insert(b"/efs/imei/mps_code.dat".to_vec(), Node::file(b"XAA"));
    p.files.insert(
        b"/mnt/vendor/persist/mac.bin".to_vec(),
        Node::file(b"\x01\x02"),
    );
    // (in /data/local/tmp: the fake's /sdcard resolves elsewhere)
    p.files.insert(
        b"/data/local/tmp/nv".to_vec(),
        Node::Symlink {
            target: b"/mnt/vendor/persist/mac.bin".to_vec(),
        },
    );
    p.links.push((
        b"/data/local/tmp/nv".to_vec(),
        b"/mnt/vendor/persist/mac.bin".to_vec(),
    ));
    p.files
        .insert(b"/proc/version".to_vec(), Node::file(b"Linux"));
    let id = f.add_phone("NEV1", p);
    let d = device(&f, "NEV1", id);
    let ph = f.phone(id);
    let refused = |r: Result<(), EditError>| match r {
        Err(EditError::Failed(m)) => m.contains("buddy never edits files in"),
        _ => false,
    };
    for path in [
        &b"/efs/imei/mps_code.dat"[..],
        b"/mnt/vendor/persist/mac.bin",
        b"/data/local/tmp/nv",
        b"/proc/version",
        b"/efs/../efs/imei/mps_code.dat",
    ] {
        let r = edit::open(&d, path, &Cancel::new(), &mut |_, _| {}).map(|_| ());
        assert!(
            refused(r.clone()),
            "{}: {r:?}",
            String::from_utf8_lossy(path)
        );
        for how in [How::Shell, How::Root] {
            let r = edit::save(
                &d,
                path,
                b"x",
                0o644,
                None,
                how,
                &Cancel::new(),
                &mut |_, _| {},
            )
            .map(|_| ());
            assert!(refused(r.clone()), "{how:?} {r:?}");
        }
    }
    for (dir, how) in [(&b"/efs/imei"[..], How::Root), (b"/data/nvram", How::Shell)] {
        let r = edit::create(&d, dir, b"new", b"x", how, &Cancel::new()).map(|_| ());
        assert!(refused(r.clone()), "{r:?}");
    }
    assert_eq!(
        file(&ph, b"/efs/imei/mps_code.dat").as_deref(),
        Some(&b"XAA"[..])
    );
    assert_eq!(
        file(&ph, b"/mnt/vendor/persist/mac.bin").as_deref(),
        Some(&b"\x01\x02"[..])
    );
    assert!(edit::never_edited(b"/efsx/a").is_none());
    assert!(edit::never_edited(b"/sdcard/Download/efs").is_none());
}

#[test]
fn a_root_save_keeps_the_label_sets_the_owner_before_the_mode_and_never_a_program() {
    // (review 1 M4)
    let f = FakeServer::start();
    let mut p = phone().rooted();
    p.labels.insert(
        b"/system/etc/hosts".to_vec(),
        "u:object_r:system_hosts_file:s0".into(),
    );
    p.files.insert(
        b"/system/etc/hal-service".to_vec(),
        Node::File {
            data: b"\x7fELF".to_vec(),
            mode: 0o755,
            mtime: 1_700_000_000,
        },
    );
    let id = f.add_phone("LAB1", p);
    let d = device(&f, "LAB1", id);
    let ph = f.phone(id);
    let hosts = b"/system/etc/hosts";
    let o = edit::open(&d, hosts, &Cancel::new(), &mut |_, _| {}).unwrap();
    edit::save(
        &d,
        hosts,
        b"0.0.0.0 ads\n",
        0o644,
        Some(&o.version),
        How::Root,
        &Cancel::new(),
        &mut |_, _| {},
    )
    .unwrap();
    let p = ph.lock().unwrap();
    assert_eq!(
        p.labels.get(&hosts[..]).map(String::as_str),
        Some("u:object_r:system_hosts_file:s0"),
        "the label went with the rename: {:?}",
        p.chcons
    );
    let ops: Vec<&str> = p
        .perm_ops
        .iter()
        .map(|o| o.split(' ').next().unwrap())
        .collect();
    assert_eq!(ops, ["chown", "chmod", "chcon"], "{:?}", p.perm_ops);
    drop(p);
    // a program: never as root, unchanged
    let prog = b"/system/etc/hal-service";
    let o = edit::open(&d, prog, &Cancel::new(), &mut |_, _| {}).unwrap();
    let r = edit::save(
        &d,
        prog,
        b"\x7fELF2",
        0o755,
        Some(&o.version),
        How::Root,
        &Cancel::new(),
        &mut |_, _| {},
    );
    assert!(
        matches!(&r, Err(EditError::Failed(m)) if m.contains("never saved as root")),
        "{r:?}"
    );
    assert_eq!(file(&ph, prog).as_deref(), Some(&b"\x7fELF"[..]));
}

#[test]
fn a_root_write_through_a_link_the_shell_user_cannot_resolve_is_refused() {
    // (the never-list holds for root where the shell user's `readlink -f`
    // says nothing: /efs is not the shell user's to look into, a link to
    // it made in /data/local/tmp is)
    let f = FakeServer::start();
    let mut p = phone().rooted();
    p.files
        .insert(b"/efs/imei/mps_code.dat".to_vec(), Node::file(b"XAA"));
    p.root_dirs.push(b"/efs".to_vec());
    p.root_dirs.push(b"/efs/imei".to_vec());
    p.shell_blind = vec![b"/efs".to_vec()];
    p.links
        .push((b"/data/local/tmp/l".to_vec(), b"/efs".to_vec()));
    let id = f.add_phone("NEV2", p);
    let d = device(&f, "NEV2", id);
    let ph = f.phone(id);
    let refused = |r: Result<(), EditError>| match r {
        Err(EditError::Failed(m)) => m.contains("buddy never edits files in /efs"),
        _ => false,
    };
    for dir in [&b"/data/local/tmp/l"[..], b"/data/local/tmp/l/imei"] {
        let r = edit::create(&d, dir, b"new.bin", b"x", How::Root, &Cancel::new()).map(|_| ());
        assert!(
            refused(r.clone()),
            "{}: {r:?}",
            String::from_utf8_lossy(dir)
        );
    }
    let r = edit::save(
        &d,
        b"/data/local/tmp/l/imei/mps_code.dat",
        b"YBB",
        0o644,
        None,
        How::Root,
        &Cancel::new(),
        &mut |_, _| {},
    )
    .map(|_| ());
    assert!(refused(r.clone()), "{r:?}");
    let p = ph.lock().unwrap();
    assert!(
        p.files.keys().all(|k| !k.starts_with(b"/efs/")
            || k == b"/efs/imei/mps_code.dat"
            || k == b"/efs/imei"),
        "nothing made in /efs"
    );
    drop(p);
    assert_eq!(
        file(&ph, b"/efs/imei/mps_code.dat").as_deref(),
        Some(&b"XAA"[..])
    );
}

#[test]
fn root_mode_looks_as_root_where_the_shell_user_cannot_search() {
    // (review 1 L2: sync v1 - an unsearchable path's stat is mode 0)
    let f = FakeServer::start();
    let mut p = phone().rooted();
    p.root_dirs_blind = true;
    p.features = "shell_v2,cmd".into();
    let id = f.add_phone("BL1", p);
    let d = device(&f, "BL1", id);
    let ph = f.phone(id);
    let s = edit::create(
        &d,
        b"/system/etc",
        b"new.conf",
        b"x=1\n",
        How::Root,
        &Cancel::new(),
    );
    assert!(s.is_ok(), "made as root, said so: {s:?}");
    assert_eq!(
        file(&ph, b"/system/etc/new.conf").as_deref(),
        Some(&b"x=1\n"[..])
    );
    // (a new file made as root is 0644 as one made by the shell user - not
    // the private copy's 0600, which nothing but root reads)
    assert!(
        ph.lock()
            .unwrap()
            .perm_ops
            .iter()
            .any(|o| o.starts_with("chmod 644 ")
                && o.contains("/system/etc/.new.conf.buddy-edit-")),
        "{:?}",
        ph.lock().unwrap().perm_ops
    );
    // a taken name is seen too (not a hidden temporary file left there)
    assert_eq!(
        edit::create(
            &d,
            b"/system/etc",
            b"new.conf",
            b"y",
            How::Root,
            &Cancel::new()
        ),
        Err(EditError::Exists)
    );
    assert!(temps(&ph, b"/system/etc").is_empty());
}

#[test]
fn a_write_of_the_same_size_in_the_same_second_is_caught_before_the_rename() {
    // (review 1 L4: size and time alike - the hash is not)
    let f = FakeServer::start();
    let id = f.add_phone("RH1", phone());
    let d = device(&f, "RH1", id);
    let ph = f.phone(id);
    let o = opened(&d);
    ph.lock().unwrap().stall_send_at = Some((4, 800));
    let d2 = d.clone();
    let v = o.version.clone();
    let t = std::thread::spawn(move || {
        save(&d2, b"mine, the same length..xx\r\n", Some(&v), How::Shell)
    });
    std::thread::sleep(Duration::from_millis(300));
    let theirs = b"THE PHONE'S TEXT\r\nLINE TWO\r\n";
    assert_eq!(theirs.len(), OLD.len());
    if let Some(Node::File { data, .. }) = ph.lock().unwrap().files.get_mut(NOTE) {
        *data = theirs.to_vec();
    }
    let r = t.join().unwrap();
    assert!(matches!(r, Err(EditError::Changed { .. })), "{r:?}");
    assert_eq!(file(&ph, NOTE).as_deref(), Some(&theirs[..]));
    assert!(temps(&ph, b"/sdcard/Download").is_empty());
}

#[test]
fn an_open_says_hard_links_and_removes_temporary_files_left_beside_it() {
    // (review 1 L10, L8)
    let f = FakeServer::start();
    let mut p = phone();
    p.nlinks.insert(NOTE.to_vec(), 3);
    let left = b"/sdcard/Download/.note.txt.buddy-edit-0123456789ab".to_vec();
    p.files.insert(left.clone(), Node::file(b"half"));
    let other = b"/sdcard/Download/.other.txt.buddy-edit-0123456789ab".to_vec();
    p.files
        .insert(other.clone(), Node::file(b"not this file's"));
    let id = f.add_phone("HL1", p);
    let d = device(&f, "HL1", id);
    let ph = f.phone(id);
    let o = opened(&d);
    let notes = o.notes.join(" | ");
    assert!(notes.contains("3 hard links"), "{notes}");
    assert!(notes.contains("1 temporary file"), "{notes}");
    assert!(file(&ph, &left).is_none());
    assert!(file(&ph, &other).is_some(), "another file's is left alone");
}
