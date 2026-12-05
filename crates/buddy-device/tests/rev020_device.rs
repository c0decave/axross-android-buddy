//! Review 0.2.0: the reviewers' repros for crates/buddy-device as
//! regressions - phone to phone "Rename" with names that fold together
//! (correctness L2), parts a cut job left on B swept (robustness L5), and
//! the battery's units decided per source (correctness L1).

use std::time::Duration;

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::between::{self, Spool};
use buddy_device::files::{Conflict, Opts, Report};
use buddy_device::health::battery;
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

fn file(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

/// F-P2P-RENAME: two top-level sources whose names fold to one on B,
/// with "Rename" and B already holding that name. The plan gives the
/// first `Photo (2).jpg` (free_remote_name) and the second `photo (2).jpg`
/// (unique_bytes: the first's new name was never put in `top_taken`) -
/// one name on B's case-blind storage. The second file is not put in
/// place (mv -n), and the job reports an error instead of keeping both.
#[test]
fn p2p_rename_two_sources_that_fold_together_onto_an_existing_name_keep_both() {
    let f = FakeServer::start();
    let mut a = Phone::new("Pixel");
    a.files.extend(tree(&[
        (b"/data/local/tmp/x/Photo.jpg", b"first photo"),
        (b"/data/local/tmp/y/photo.jpg", b"second photo"),
    ]));
    let mut b = Phone::new("Galaxy");
    b.casefold = true;
    b.files
        .extend(tree(&[(b"/sdcard/Download/Photo.jpg", b"already on B")]));
    let ida = f.add_phone("PHONEA", a);
    let idb = f.add_phone("PHONEB", b);
    let da = device(&f, "PHONEA", ida);
    let db = device(&f, "PHONEB", idb);
    let mut report = Report::default();
    let mut moved = Vec::new();
    let r = between::copy_between_into(
        &da,
        &[
            b"/data/local/tmp/x/Photo.jpg".to_vec(),
            b"/data/local/tmp/y/photo.jpg".to_vec(),
        ],
        &db,
        b"/sdcard/Download",
        &Opts::manager(Conflict::Rename),
        &Spool::default(),
        &Cancel::new(),
        &mut |_| {},
        &mut report,
        &mut moved,
    );
    let names: Vec<String> = f
        .phone(idb)
        .lock()
        .unwrap()
        .files
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .filter(|k| k.starts_with("/sdcard/Download/"))
        .collect();
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(
        report.failed(),
        0,
        "Rename must keep both sources; errors: {:?}; B holds {names:?}",
        report.errors
    );
    assert_eq!(
        file(&f, idb, b"/sdcard/Download/Photo.jpg").as_deref(),
        Some(&b"already on B"[..])
    );
    let mut copies: Vec<Vec<u8>> = names
        .iter()
        // (the fake phone's own hello.txt aside)
        .filter(|n| !n.ends_with("/Photo.jpg") && n.to_ascii_lowercase().contains("photo"))
        .filter_map(|n| file(&f, idb, n.as_bytes()))
        .collect();
    copies.sort();
    assert_eq!(
        copies,
        vec![b"first photo".to_vec(), b"second photo".to_vec()],
        "B holds {names:?}"
    );
}

/// F-HEALTH-UNITS (current): Pixel sysfs `current_now` is in µA. A phone
/// on its charger at its charge limit (Adaptive charging / 80 % limit) or
/// full draws a few mA: 4 000 µA = 4 mA - read as 4 000 mA.
#[test]
fn health_small_microamp_current_is_not_read_as_milliamps() {
    let mut b = battery::Battery::default();
    battery::apply_sysfs(&mut b, &[("battery", "current_now", "4000\n")]);
    assert_eq!(b.current_now_ma, Some(4), "4000 uA is 4 mA");
}

/// F-HEALTH-UNITS (charge): `charge_counter` is in µAh. A 4 600 mAh
/// battery at 2 % holds 92 000 µAh = 92 mAh - read as 92 000 mAh.
#[test]
fn health_low_charge_counter_in_microamp_hours() {
    let b = battery::parse_dumpsys(
        "Current Battery Service state:\n  level: 2\n  scale: 100\n  Charge counter: 92000\n",
    );
    assert_eq!(b.charge_counter_mah, Some(92), "92000 uAh is 92 mAh");
}

/// L1 (per source): the health HAL speaks µA; Samsung's sysfs (known by
/// its battery_cycle file) and its dumpsys vendor line speak mA.
#[test]
fn health_units_are_decided_per_source() {
    let mut b = battery::Battery::default();
    battery::apply_hal(&mut b, "current now: 3000\ncharge counter: 92000\n");
    assert_eq!(b.current_now_ma, Some(3), "the HAL's 3000 uA");
    let mut b = battery::Battery::default();
    battery::apply_sysfs(
        &mut b,
        &[
            ("battery", "battery_cycle", "212\n"),
            ("battery", "current_now", "-450\n"),
        ],
    );
    assert_eq!(b.current_now_ma, Some(-450), "Samsung's sysfs mA");
    let b = battery::parse_dumpsys("  level: 64\n  scale: 100\n  current now: 4\n");
    assert_eq!(b.current_now_ma, Some(4), "Samsung's dumpsys mA");
    // a charge counter in mAh where uAh cannot be meant
    let b = battery::parse_dumpsys("  level: 78\n  scale: 100\n  Charge counter: 4123\n");
    assert_eq!(b.charge_counter_mah, Some(4123));
}

/// Robustness L5: B went away mid-copy and left `.buddy-part-` files; the
/// next copy into that folder removes the old ones - never a fresh one (a
/// live job's) or a file of another form.
#[test]
fn parts_a_cut_job_left_on_b_are_swept_at_the_next_copy() {
    let f = FakeServer::start();
    let mut a = Phone::new("Pixel");
    a.files
        .extend(tree(&[(b"/data/local/tmp/x/new.jpg", b"new photo")]));
    let mut b = Phone::new("Galaxy");
    b.files.extend(tree(&[
        (
            b"/sdcard/Download/.buddy-part-0123456789abcdef",
            b"old part",
        ),
        (
            b"/sdcard/Download/sub/.buddy-part-fedcba9876543210",
            b"old part 2",
        ),
        (
            b"/sdcard/Download/.buddy-part-notours",
            b"not this program's form",
        ),
        (b"/sdcard/Download/keep.txt", b"a file of the user's"),
    ]));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as u32;
    b.files.insert(
        b"/sdcard/Download/.buddy-part-00000000000000aa".to_vec(),
        Node::File {
            data: b"a live job's part".to_vec(),
            mode: 0o660,
            mtime: now,
        },
    );
    let ida = f.add_phone("PHONEA", a);
    let idb = f.add_phone("PHONEB", b);
    let da = device(&f, "PHONEA", ida);
    let db = device(&f, "PHONEB", idb);
    let mut report = Report::default();
    let mut moved = Vec::new();
    between::copy_between_into(
        &da,
        &[b"/data/local/tmp/x/new.jpg".to_vec()],
        &db,
        b"/sdcard/Download",
        &Opts::manager(Conflict::Rename),
        &Spool::default(),
        &Cancel::new(),
        &mut |_| {},
        &mut report,
        &mut moved,
    )
    .unwrap();
    assert_eq!(report.failed(), 0, "{:?}", report.errors);
    assert_eq!(
        file(&f, idb, b"/sdcard/Download/new.jpg").as_deref(),
        Some(&b"new photo"[..])
    );
    assert!(file(&f, idb, b"/sdcard/Download/.buddy-part-0123456789abcdef").is_none());
    assert!(file(&f, idb, b"/sdcard/Download/.buddy-part-00000000000000aa").is_some());
    assert!(file(&f, idb, b"/sdcard/Download/.buddy-part-notours").is_some());
    assert!(file(&f, idb, b"/sdcard/Download/keep.txt").is_some());
    // (a subfolder is swept when the job writes into it)
    let n = between::sweep_parts(
        &db,
        &[b"/sdcard/Download/sub".to_vec(), b"/no/such".to_vec()],
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(n, 1);
    assert!(
        file(
            &f,
            idb,
            b"/sdcard/Download/sub/.buddy-part-fedcba9876543210"
        )
        .is_none()
    );
    assert!(between::is_part_name(b".buddy-part-0123456789abcdef"));
    assert!(!between::is_part_name(b".buddy-part-0123456789abcdeg"));
    assert!(!between::is_part_name(b".buddy-part-0123"));
}
