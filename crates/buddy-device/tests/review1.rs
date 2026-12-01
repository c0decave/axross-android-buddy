//! Buddy review 1: H4 (batched commands by bytes), L11 (old adbd's 4 KiB),
//! M6 (transport ids after a server restart), L5 (local names), L6
//! (aliases of storage roots), L3 (a transfer's item cap).

use std::time::Duration;

use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::files::{self, Conflict};
use buddy_fake::{FakeServer, Phone};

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
    let d = base.join(format!("buddy-rev1-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn album(dir: &std::path::Path, n: usize) {
    std::fs::create_dir_all(dir).unwrap();
    for i in 0..n {
        let name = format!(
            "{i:04} - The Rather Long Title Of A Song Featuring Several Artists (Remastered 2024 Deluxe Edition).flac"
        );
        std::fs::write(dir.join(name), b"x").unwrap();
    }
}

fn longest_service(f: &FakeServer) -> usize {
    f.services().iter().map(|s| s.len()).max().unwrap_or(0)
}

/// H4: 1000 files with long names into a folder with a long name: every
/// command within the limit, every file in place.
#[test]
fn a_thousand_long_names_upload() {
    let f = FakeServer::start();
    let id = f.add_phone("H4", Phone::default());
    let d = device(&f, "H4", id);
    let base = tmpdir("h4");
    let src = base.join("Album With A Fairly Long Folder Name - Collector's Edition (2024)");
    album(&src, 1000);
    let r = files::push(
        &d,
        &src,
        b"/sdcard/Music/Some Artist Name With A Long Name",
        Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 1000);
    let l = files::list(
        &d,
        b"/sdcard/Music/Some Artist Name With A Long Name/Album With A Fairly Long Folder Name - Collector's Edition (2024)",
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(l.len(), 1000);
    assert!(
        l.iter().all(|e| !e.name.windows(5).any(|w| w == b"part-")),
        "part files left"
    );
    let longest = longest_service(&f);
    assert!(longest <= buddy_device::MAX_CMD, "{longest}");
    let _ = std::fs::remove_dir_all(&base);
}

/// L11: an adbd before Android 7 (no shell_v2) never gets a command over
/// 4 KiB: the batches are cut smaller, and a single longer one is refused
/// here, not sent.
#[test]
fn an_old_adbd_gets_short_commands() {
    let f = FakeServer::start();
    let p = Phone {
        shell_v2: false,
        features: "cmd,stat_v2,ls_v2".into(),
        ..Phone::default()
    };
    let id = f.add_phone("OLD", p);
    let d = device(&f, "OLD", id);
    assert!(!d.features.shell_v2);
    let base = tmpdir("l11");
    let src = base.join("Album");
    album(&src, 200);
    let r = files::push(
        &d,
        &src,
        b"/sdcard/Music",
        Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.files, 200);
    let longest = longest_service(&f);
    assert!(longest <= 4096, "{longest}");
    // one command longer than 4 KiB: refused before it is sent
    let long = vec![b'a'; 1000];
    let mut c = buddy_device::Cmd::new("ls");
    for _ in 0..5 {
        c = c.path(&[b"/sdcard/".as_slice(), &long].concat()).unwrap();
    }
    let before = f.services().len();
    let e = d
        .run(&c, &Ctl::timeout(Duration::from_secs(5)))
        .unwrap_err();
    assert!(matches!(e, AdbError::Refused(_)), "{e}");
    assert_eq!(f.services().len(), before, "it went out");
    let _ = std::fs::remove_dir_all(&base);
}

/// M6: the adb server restarts and the transport ids now lead to the other
/// phone: work on the first phone stops, nothing reaches the second.
#[test]
fn a_reused_transport_id_never_reaches_another_phone() {
    let f = FakeServer::start();
    let mut pa = Phone::default();
    let mut pb = Phone::default();
    for p in [&mut pa, &mut pb] {
        for i in 0..5 {
            p.files.insert(
                format!("/sdcard/Download/f{i}").into_bytes(),
                buddy_fake::Node::file(b"x"),
            );
        }
    }
    let a = f.add_phone("PHONE_A", pa);
    let b = f.add_phone("PHONE_B", pb);
    let da = device(&f, "PHONE_A", a);
    // (phone B's handle before the swap: after it, f.phone(b) is phone A -
    // review 2's note on this test)
    let phone_b = f.phone(b);
    // the server restarts: ids swapped
    f.swap_ids(a, b);
    let paths: Vec<Vec<u8>> = (0..5)
        .map(|i| format!("/sdcard/Download/f{i}").into_bytes())
        .collect();
    let e = files::delete(&da, &paths, &Cancel::new()).unwrap_err();
    assert!(e.to_string().contains("changed"), "{e}");
    // phone B (now on A's old id) lost nothing, and ran no rm
    let pb = phone_b.lock().unwrap();
    assert!(pb.files.contains_key(&b"/sdcard/Download/f0"[..]));
    assert!(
        !pb.commands.iter().any(|c| c.starts_with("rm ")),
        "{:?}",
        pb.commands
    );
}

/// L6: a storage root reached by an alias is never deleted.
#[test]
fn storage_roots_by_any_name_are_never_deleted() {
    for p in [
        &b"/storage/self/primary"[..],
        b"/mnt/sdcard",
        b"/storage/1234-ABCD",
        b"/storage/emulated/10",
        b"/data/media/0",
        b"/mnt/user/0/primary",
        b"/mnt/media_rw/1234-ABCD",
    ] {
        assert!(!files::may_delete(p), "{}", String::from_utf8_lossy(p));
    }
    assert!(files::may_delete(b"/storage/1234-ABCD/DCIM"));
    assert!(files::may_delete(b"/sdcard/Download/x"));
    // a path that only the phone knows is a root: resolved there first
    let f = FakeServer::start();
    let mut p = Phone::default();
    p.links
        .push((b"/sdcard/mine".to_vec(), b"/storage/emulated/0".to_vec()));
    let id = f.add_phone("L6", p);
    let d = device(&f, "L6", id);
    let e = files::delete(&d, &[b"/sdcard/mine".to_vec()], &Cancel::new()).unwrap_err();
    assert!(e.to_string().contains("never deleted"), "{e}");
    let ph = f.phone(id);
    assert!(
        !ph.lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("rm "))
    );
    // and an ordinary file goes, all in one command
    drop(ph);
    files::delete(
        &d,
        &[
            b"/sdcard/Download/hello.txt".to_vec(),
            b"/sdcard/DCIM/Camera/IMG_0001.jpg".to_vec(),
        ],
        &Cancel::new(),
    )
    .unwrap();
    let ph = f.phone(id);
    let ph = ph.lock().unwrap();
    assert!(!ph.files.contains_key(&b"/sdcard/Download/hello.txt"[..]));
    assert_eq!(
        ph.commands.iter().filter(|c| c.starts_with("rm ")).count(),
        1
    );
}

/// L5: Windows device names are mapped; names that would be one name on
/// this computer get a number, never one file over the other.
#[test]
fn local_names_never_collide() {
    use buddy_device::files::windows_name;
    for (n, want) in [
        ("CON", "_CON"),
        ("nul", "_nul"),
        ("aux.txt", "_aux.txt"),
        ("COM1", "_COM1"),
        ("lpt9.log", "_lpt9.log"),
        ("COM¹", "_COM¹"),
        ("CON .txt", "_CON .txt"),
        ("console", "console"),
        ("a?b", "a_b"),
        ("trail. ", "trail"),
    ] {
        assert_eq!(windows_name(n.as_bytes()).0, want, "{n}");
    }
    // two names that are one name on a case-blind system: numbered
    use buddy_device::transfer::unique_name;
    let mut taken = std::collections::HashSet::new();
    let a = unique_name(&mut taken, "Photo.jpg".into(), true);
    let b = unique_name(&mut taken, "photo.jpg".into(), true);
    let c = unique_name(&mut taken, "PHOTO.JPG".into(), true);
    assert_eq!(a, ("Photo.jpg".into(), false));
    assert_eq!(b, ("photo (2).jpg".into(), true));
    assert_eq!(c, ("PHOTO (3).JPG".into(), true));
    let mut taken = std::collections::HashSet::new();
    assert!(!unique_name(&mut taken, "a".into(), false).1);
    assert!(!unique_name(&mut taken, "A".into(), false).1);
    // through a pull: two phone files that are one name here
    let f = FakeServer::start();
    let mut p = Phone::default();
    let names: &[&[u8]] = if cfg!(any(windows, target_os = "macos")) {
        &[b"/sdcard/Pics/Photo.jpg", b"/sdcard/Pics/photo.jpg"]
    } else {
        // (here a name is bytes: two different names stay two)
        &[b"/sdcard/Pics/a.jpg", b"/sdcard/Pics/b.jpg"]
    };
    p.files
        .insert(b"/sdcard/Pics".to_vec(), buddy_fake::Node::dir());
    for (i, n) in names.iter().enumerate() {
        p.files
            .insert(n.to_vec(), buddy_fake::Node::file(&[i as u8 + 1]));
    }
    let id = f.add_phone("L5", p);
    let d = device(&f, "L5", id);
    let out = tmpdir("l5");
    files::pull(
        &d,
        b"/sdcard/Pics",
        &out,
        Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    let got: Vec<_> = std::fs::read_dir(out.join("Pics"))
        .unwrap()
        .map(|e| std::fs::read(e.unwrap().path()).unwrap())
        .collect();
    assert_eq!(got.len(), 2, "one file over the other");
    let _ = std::fs::remove_dir_all(&out);
}
