//! Review 012 (robustness M3, correctness F2, F9): names that are one name
//! on the target. The phone's shared storage ignores case, and so do
//! Windows and macOS: `README` and `readme`, or two of a job's sources
//! that meet in one folder, never overwrite each other - one gets a
//! number - and a move hashes them whatever the job's size.

use std::path::PathBuf;
use std::time::Duration;

use axross_android_buddy::fileops::{self, Dest, FileJob, Srcs};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::files::{self, Conflict};
use buddy_device::identity;
use buddy_device::transfer::{Fold, phone_case_blind, phone_fold, unique_bytes, unique_name};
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
    let d = base.join(format!("buddy-fmc-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn phone_files(f: &FakeServer, id: u64, under: &[u8]) -> Vec<(String, Vec<u8>)> {
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .iter()
        .filter(|(k, _)| k.starts_with(under))
        .filter_map(|(k, n)| match n {
            Node::File { data, .. } => {
                Some((String::from_utf8_lossy(k).into_owned(), data.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Whether this computer's folder `dir` takes names in another case as
/// one name (Windows' NTFS, macOS's APFS as installed): there `README` and
/// `readme` can't both be made in one folder - a test makes its pairs
/// across two folders instead (CI on Windows, 0.1.2).
fn case_blind_here(dir: &std::path::Path) -> bool {
    let p = dir.join("case-probe");
    std::fs::write(&p, b"x").unwrap();
    let blind = dir.join("CASE-PROBE").exists();
    std::fs::remove_file(&p).unwrap();
    // (BUDDY_TEST_CASE_BLIND=1: the Windows and macOS way, on Linux)
    blind || std::env::var_os("BUDDY_TEST_CASE_BLIND").is_some()
}

#[test]
fn which_phone_folders_ignore_case() {
    assert!(phone_case_blind(b"/sdcard/Download"));
    assert!(phone_case_blind(b"/storage/emulated/0"));
    assert!(phone_case_blind(b"/mnt/user/0/emulated/0/x"));
    assert!(phone_case_blind(b"/data/media/0/DCIM"));
    assert!(!phone_case_blind(b"/data/local/tmp"));
    assert!(!phone_case_blind(b"/data"));
    let mut taken = Default::default();
    assert_eq!(
        unique_bytes(&mut taken, b"README", true),
        (b"README".to_vec(), false)
    );
    assert_eq!(
        unique_bytes(&mut taken, b"readme", true),
        (b"readme (2)".to_vec(), true)
    );
    let mut taken = Default::default();
    assert!(!unique_bytes(&mut taken, b"a.TXT", false).1);
    assert!(!unique_bytes(&mut taken, b"a.txt", false).1);
    // (what a pull to Windows or macOS does with the same two)
    let mut taken = Default::default();
    assert!(!unique_name(&mut taken, "A.txt".into(), true).1);
    assert_eq!(
        unique_name(&mut taken, "a.txt".into(), true),
        ("a (2).txt".into(), true)
    );
    assert!(files::case_only(b"photo.JPG", b"photo.jpg"));
    assert!(!files::case_only(b"photo.jpg", b"photo.jpg"));
    assert!(!files::case_only(b"photo.jpg", b"photo.png"));
    assert!(files::case_only("Straße".as_bytes(), b"STRASSE"));
    assert!(files::case_only(
        "café".as_bytes(),
        "cafe\u{301}".as_bytes()
    ));
}

/// A Linux folder with README and readme, pushed to the phone's storage
/// with "skip": both arrive (one as "readme (2)"); into /data/local/tmp
/// (case-sensitive) both keep their names. (Where this computer can't hold
/// both in one folder - Windows, macOS - the folder has README only, and
/// the pair across two sources is the case tested.)
#[test]
fn case_pairs_pushed_to_the_storage_both_arrive() {
    let f = FakeServer::start();
    let id = f.add_phone("CASE1", Phone::default());
    let dev = device(&f, "CASE1", id);
    let dir = tmpdir("push");
    let pair_here = !case_blind_here(&dir);
    let src = dir.join("kernel");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("README"), b"upper").unwrap();
    if pair_here {
        std::fs::write(src.join("readme"), b"lower").unwrap();
    }
    // two of the job's sources that meet in one folder
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("a/Notes.txt"), b"from a").unwrap();
    std::fs::write(dir.join("b/notes.txt"), b"from b").unwrap();
    let job = FileJob {
        srcs: Srcs::Pc(vec![
            src.clone(),
            dir.join("a/Notes.txt"),
            dir.join("b/notes.txt"),
        ]),
        dest: Dest::Phone(b"/sdcard/Download".to_vec()),
        moving: false,
        conflict: Conflict::Skip,
    };
    let r = fileops::run(Some(&dev), &job, None, &Cancel::new(), &mut |_| {}).unwrap();
    let in_folder = 1 + pair_here as u64;
    assert_eq!(r.files, in_folder + 2, "{r:?}");
    assert!(r.renamed >= in_folder, "{r:?}");
    let got = phone_files(&f, id, b"/sdcard/Download/");
    let bodies: Vec<&[u8]> = got.iter().map(|(_, d)| d.as_slice()).collect();
    for want in [&b"upper"[..], b"lower", b"from a", b"from b"] {
        if want == b"lower" && !pair_here {
            continue;
        }
        assert!(bodies.contains(&want), "{want:?} lost: {got:?}");
    }
    // no two names on the phone that are one name there
    let mut folded: Vec<String> = got.iter().map(|(n, _)| n.to_lowercase()).collect();
    folded.sort();
    let n = folded.len();
    folded.dedup();
    assert_eq!(folded.len(), n, "{got:?}");
    // /data is case-sensitive: the names stay
    let job = FileJob {
        srcs: Srcs::Pc(vec![src.clone()]),
        dest: Dest::Phone(b"/data/local/tmp".to_vec()),
        moving: false,
        conflict: Conflict::Skip,
    };
    let r = fileops::run(Some(&dev), &job, None, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!((r.files, r.renamed), (in_folder, 0), "{r:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A move of case pairs to the storage above the hash limit: the files
/// whose names collided are hashed anyway, and every source's content is
/// somewhere when the job ends. (A folder with Makefile and makefile where
/// this computer can hold both; else the pair comes from two folders, as
/// two of the job's sources.)
#[test]
fn a_big_move_of_case_pairs_hashes_them_and_loses_nothing() {
    let f = FakeServer::start();
    let id = f.add_phone("CASE2", Phone::default());
    let dev = device(&f, "CASE2", id);
    let me = identity::read(&dev).unwrap();
    let dir = tmpdir("move");
    let pair_here = !case_blind_here(&dir);
    let src = dir.join("tree");
    let (srcs, landed): (Vec<PathBuf>, &[u8]) = if pair_here {
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("Makefile"), vec![b'M'; 3000]).unwrap();
        std::fs::write(src.join("makefile"), vec![b'm'; 3000]).unwrap();
        std::fs::write(src.join("other"), vec![b'o'; 3000]).unwrap();
        (vec![src.clone()], b"/sdcard/Download/tree/")
    } else {
        for (d, n, b) in [
            ("a", "Makefile", b'M'),
            ("b", "makefile", b'm'),
            ("a", "other", b'o'),
        ] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
            std::fs::write(dir.join(d).join(n), vec![b; 3000]).unwrap();
        }
        (
            vec![
                dir.join("a/Makefile"),
                dir.join("b/makefile"),
                dir.join("a/other"),
            ],
            b"/sdcard/Download/",
        )
    };
    let job = FileJob {
        srcs: Srcs::Pc(srcs),
        dest: Dest::Phone(b"/sdcard/Download".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let r = buddy_device::fileops::with_hash_limit(1024, || {
        fileops::run(Some(&dev), &job, Some(&me), &Cancel::new(), &mut |_| {})
    })
    .unwrap();
    assert_eq!(r.failed(), 0, "{r:?}");
    assert_eq!(r.hashed, 1, "only the renumbered one: {r:?}");
    assert_eq!(r.deleted, 3, "{r:?}");
    let got = phone_files(&f, id, landed);
    for b in *b"Mmo" {
        assert!(
            got.iter().any(|(_, d)| d == &vec![b; 3000]),
            "{} lost: {got:?}",
            b as char
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Inside the phone: /data/local/tmp's A and a copied to the storage, and
/// pulled together to this computer (on a case-blind one: a number).
#[test]
fn case_pairs_copied_inside_the_phone_and_pulled_both_arrive() {
    let f = FakeServer::start();
    let mut p = Phone::default();
    p.files.extend(tree(&[
        (b"/data/local/tmp/pair/A.txt", b"big a"),
        (b"/data/local/tmp/pair/a.txt", b"small a"),
    ]));
    let id = f.add_phone("CASE3", p);
    let dev = device(&f, "CASE3", id);
    let (r, _) = buddy_device::fileops::copy_within(
        &dev,
        &[b"/data/local/tmp/pair".to_vec()],
        b"/sdcard",
        &files::Opts::manager(Conflict::Skip),
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((r.files, r.failed()), (2, 0), "{r:?}");
    assert_eq!(r.renamed, 1, "{r:?}");
    let got = phone_files(&f, id, b"/sdcard/pair/");
    assert_eq!(got.len(), 2, "{got:?}");
    // pulled together: both arrive here, whatever this file system is
    let dir = tmpdir("pull");
    let job = FileJob {
        srcs: Srcs::Phone(vec![
            b"/data/local/tmp/pair/A.txt".to_vec(),
            b"/data/local/tmp/pair/a.txt".to_vec(),
        ]),
        dest: Dest::Pc(dir.clone()),
        moving: false,
        conflict: Conflict::Overwrite,
    };
    let r = fileops::run(Some(&dev), &job, None, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(r.files, 2, "{r:?}");
    let mut bodies: Vec<Vec<u8>> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| std::fs::read(e.path()).unwrap())
        .collect();
    bodies.sort();
    assert_eq!(bodies, vec![b"big a".to_vec(), b"small a".to_vec()]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Confirmation review 0.1.2, its repro c2 (N1): the phone's storage
/// (casefolded ext4/f2fs: NFD plus full case folding) and macOS (APFS:
/// normalisation-blind) take these pairs as one name - so does the fold.
#[test]
fn names_one_name_under_full_folding_or_normalisation() {
    let pairs: [(&str, &str); 3] = [
        ("Straße.txt", "STRASSE.txt"),   // full case folding: ß -> ss
        ("café.txt", "cafe\u{301}.txt"), // NFC vs NFD
        ("ﬁle.txt", "FILE.txt"),         // U+FB01 ligature folds to "fi"
    ];
    let mut missed = Vec::new();
    for (a, b) in pairs {
        let mut taken = std::collections::HashSet::new();
        let _ = unique_bytes(&mut taken, a.as_bytes(), true);
        let (_, renumbered) = unique_bytes(&mut taken, b.as_bytes(), true);
        if !renumbered {
            missed.push(format!("{a} / {b}"));
        }
        // (and for a pull to macOS)
        let mut taken = std::collections::HashSet::new();
        let _ = unique_name(&mut taken, a.into(), Fold::Mac);
        assert!(unique_name(&mut taken, b.into(), Fold::Mac).1, "{a} / {b}");
        // NTFS compares them as two names: both keep theirs
        let mut taken = std::collections::HashSet::new();
        let _ = unique_name(&mut taken, a.into(), Fold::Windows);
        assert!(
            !unique_name(&mut taken, b.into(), Fold::Windows).1,
            "{a} / {b}"
        );
    }
    assert!(missed.is_empty(), "not folded together: {missed:?}");
    assert_eq!(phone_fold(b"/sdcard/Download"), Fold::Phone);
    assert_eq!(phone_fold(b"/data/local/tmp"), Fold::Exact);
}

/// N1 end to end, on every computer: such pairs as two of a job's sources
/// (from two folders - one folder can't hold both on macOS) moved to the
/// storage above the hash limit: both arrive, one with a number, and are
/// hashed - every content is somewhere at the end.
#[test]
fn unicode_pairs_from_two_folders_moved_to_the_storage_both_arrive() {
    let f = FakeServer::start();
    let id = f.add_phone("CASEV", Phone::default());
    let dev = device(&f, "CASEV", id);
    let me = identity::read(&dev).unwrap();
    let dir = tmpdir("unicode2");
    let files: [(&str, &str, u8); 6] = [
        ("a", "Straße.txt", b'1'),
        ("b", "STRASSE.txt", b'2'),
        ("a", "café.txt", b'3'),
        ("b", "cafe\u{301}.txt", b'4'),
        ("a", "ﬁle.txt", b'5'),
        ("b", "FILE.txt", b'6'),
    ];
    let mut srcs = Vec::new();
    for (d, n, b) in files {
        std::fs::create_dir_all(dir.join(d)).unwrap();
        std::fs::write(dir.join(d).join(n), vec![b; 3000]).unwrap();
        srcs.push(dir.join(d).join(n));
    }
    let job = FileJob {
        srcs: Srcs::Pc(srcs),
        dest: Dest::Phone(b"/sdcard/Download".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let r = buddy_device::fileops::with_hash_limit(1024, || {
        fileops::run(Some(&dev), &job, Some(&me), &Cancel::new(), &mut |_| {})
    })
    .unwrap();
    assert_eq!((r.files, r.failed(), r.renamed), (6, 0, 3), "{r:?}");
    assert_eq!((r.hashed, r.deleted), (3, 6), "{r:?}");
    let got = phone_files(&f, id, b"/sdcard/Download/");
    for (_, _, b) in files {
        assert!(
            got.iter().any(|(_, d)| d == &vec![b; 3000]),
            "{} lost: {got:?}",
            b as char
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// N1 end to end where one folder holds every such pair (Linux's file
/// systems compare bytes): pushed to the storage, both arrive (one with a
/// number); a big move hashes them, and a name that is not UTF-8 too (the
/// fold can't be sure of it) - every content is somewhere at the end.
#[cfg(target_os = "linux")]
#[test]
fn unicode_pairs_pushed_to_the_storage_both_arrive_and_a_move_hashes_them() {
    use std::os::unix::ffi::OsStrExt;
    let f = FakeServer::start();
    let id = f.add_phone("CASEU", Phone::default());
    let dev = device(&f, "CASEU", id);
    let me = identity::read(&dev).unwrap();
    let dir = tmpdir("unicode");
    let src = dir.join("names");
    std::fs::create_dir_all(&src).unwrap();
    let files: [(&[u8], u8); 7] = [
        ("Straße.txt".as_bytes(), b'1'),
        (b"STRASSE.txt", b'2'),
        ("café.txt".as_bytes(), b'3'),
        ("cafe\u{301}.txt".as_bytes(), b'4'),
        ("ﬁle.txt".as_bytes(), b'5'),
        (b"FILE.txt", b'6'),
        (b"odd\xff.bin", b'7'),
    ];
    for (n, b) in files {
        std::fs::write(src.join(std::ffi::OsStr::from_bytes(n)), vec![b; 3000]).unwrap();
    }
    let job = FileJob {
        srcs: Srcs::Pc(vec![src.clone()]),
        dest: Dest::Phone(b"/sdcard/Download".to_vec()),
        moving: true,
        conflict: Conflict::Skip,
    };
    let r = buddy_device::fileops::with_hash_limit(1024, || {
        fileops::run(Some(&dev), &job, Some(&me), &Cancel::new(), &mut |_| {})
    })
    .unwrap();
    assert_eq!((r.files, r.failed(), r.renamed), (7, 0, 3), "{r:?}");
    // the three renumbered and the one the fold can't be sure of
    assert_eq!(r.hashed, 4, "{r:?}");
    assert_eq!(r.deleted, 7, "{r:?}");
    let got = phone_files(&f, id, b"/sdcard/Download/names/");
    for (_, b) in files {
        assert!(
            got.iter().any(|(_, d)| d == &vec![b; 3000]),
            "{} lost: {got:?}",
            b as char
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
