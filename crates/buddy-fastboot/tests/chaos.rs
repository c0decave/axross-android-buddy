//! fastboot when the cable goes or the link is slow: a flash that fails in
//! the middle (the phone unplugged) and a flash that takes longer than the
//! program's own deadline (which then kills fastboot in the middle of a
//! write). Scripted fastboot stand-ins (sh), no phone.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use buddy_fastboot::run::journal;
use buddy_fastboot::{Change, Error, Fastboot, Slot};

fn dir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-fbchaos-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A stand-in for fastboot: `body` as a sh script.
fn script(d: &Path, body: &str) -> Fastboot {
    use std::os::unix::fs::PermissionsExt;
    let p = d.join("fastboot");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    Fastboot { path: p }
}

fn image(d: &Path, len: u64) -> PathBuf {
    let p = d.join("boot.img");
    let f = std::fs::File::create(&p).unwrap();
    // (sparse: the size is what counts)
    f.set_len(len).unwrap();
    p
}

/// The cable is pulled while fastboot writes: fastboot's failure, its
/// status and its journal (with the end mark) are kept.
#[test]
fn an_unplug_mid_flash_is_journaled_with_its_failure() {
    let d = dir("unplug");
    let fb = script(
        &d,
        "echo \"Sending 'boot_a' (16384 KB)                       OKAY [  0.410s]\" >&2\n\
         echo \"Writing 'boot_a'                                   FAILED (Write to device failed (No such device))\" >&2\n\
         echo 'fastboot: error: Command failed' >&2\nexit 1",
    );
    let img = image(&d, 16 << 20);
    let change = Change::Flash {
        partition: "boot".into(),
        image: img,
        slot: Some(Slot::A),
    };
    let jd = d.join("journal");
    let r = fb.change("FB1", &change, &jd, &AtomicBool::new(false));
    match r {
        Err(Error::Failed { status, output }) => {
            assert_eq!(status, Some(1));
            assert!(output.contains("FAILED"), "{output}");
        }
        r => panic!("{r:?}"),
    }
    let j = journal::recent(&jd, 5);
    assert_eq!(j.len(), 1);
    assert_eq!(j[0].1, Some(1), "the journal's end mark");
    let _ = std::fs::remove_dir_all(&d);
}

/// BUG-11: after a flash that failed while writing (the cable pulled), the
/// program says only "fastboot ended with status 1: … FAILED (Write to
/// device failed …)". The partition may be half written - the one fact the
/// user needs before rebooting - is never said, and the error carries no
/// journal path (only a success names it).
#[test]
#[ignore = "BUG-11: a flash that failed mid-write does not say the partition may be half written"]
fn a_failed_write_says_the_partition_may_be_broken() {
    let d = dir("say");
    let fb = script(
        &d,
        "echo \"Writing 'boot_a'  FAILED (Write to device failed (No such device))\" >&2\nexit 1",
    );
    let change = Change::Flash {
        partition: "boot".into(),
        image: image(&d, 1 << 20),
        slot: Some(Slot::A),
    };
    let e = fb
        .change("FB1", &change, &d.join("journal"), &AtomicBool::new(false))
        .unwrap_err()
        .to_string();
    let _ = std::fs::remove_dir_all(&d);
    assert!(
        e.contains("may be") || e.contains("partly") || e.contains("half"),
        "{e}"
    );
}

/// The program's deadline kills fastboot (TERM to its group) - also in the
/// middle of a write: shown here with a short deadline on a stand-in that
/// "writes" for 3 s.
#[test]
fn the_deadline_kills_fastboot_in_the_middle() {
    let d = dir("kill");
    let marker = d.join("written");
    let fb = script(
        &d,
        &format!(
            "echo \"Writing 'boot_a'\" >&2\nsleep 3\necho done > '{}'\necho OKAY >&2",
            marker.display()
        ),
    );
    let t0 = Instant::now();
    let r = fb.run(
        &["-s".into(), "FB1".into(), "flash".into(), "boot".into()],
        Duration::from_millis(500),
        &AtomicBool::new(false),
    );
    assert!(matches!(r, Err(Error::Timeout)), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(3));
    std::thread::sleep(Duration::from_secs(3));
    assert!(!marker.exists(), "the write was cut short");
    let _ = std::fs::remove_dir_all(&d);
}

/// BUG-12: the flash deadline is 120 s + 1 s per MiB of the image (a floor
/// of 1 MiB/s) and the same for `--slot=all`, which writes the image twice.
/// A slow or flaky USB link (a hub, a full-speed port, retries) or a
/// both-slots flash of a big image runs past it - and the program's own
/// deadline then kills fastboot in the middle of the write
/// ([`the_deadline_kills_fastboot_in_the_middle`]).
#[test]
#[ignore = "BUG-12: the flash deadline ignores --slot=all and assumes >= 1 MiB/s; it then kills fastboot mid-write"]
fn the_flash_deadline_allows_both_slots_and_a_slow_link() {
    let d = dir("deadline");
    let img = image(&d, 4 << 30);
    let one = Change::Flash {
        partition: "system".into(),
        image: img.clone(),
        slot: Some(Slot::A),
    }
    .timeout();
    let both = Change::Flash {
        partition: "system".into(),
        image: img,
        slot: Some(Slot::All),
    }
    .timeout();
    let _ = std::fs::remove_dir_all(&d);
    assert!(both >= one * 2, "both slots: {both:?}, one: {one:?}");
    // 4 GiB at USB full speed (about 0.8 MiB/s): over 85 minutes
    assert!(one >= Duration::from_secs(85 * 60), "{one:?}");
}
