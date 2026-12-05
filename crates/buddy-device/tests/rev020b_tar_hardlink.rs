//! Confirmation review of the 0.2.0 fixes (security M2): tarcheck checks a
//! hard link's TARGET only for "under <package>/", not for passing through a
//! symbolic link an earlier member made. link(2) follows symbolic links in
//! every component but the last, so on the phone toybox's
//! `link("pkg/l/magisk.db", "pkg/h")` makes `pkg/h` a second name of
//! /data/adb/magisk.db; the restore's `chown -R <app uid>` and
//! `restorecon -R` then give that inode to the app (Magisk's su policy
//! database writable by the app: root for the app).
//! Goes into crates/buddy-device/tests/. Asserts the CORRECT behaviour.
//! Run: cargo test -p axross-buddy-device --test rev020b_tar_hardlink

use buddy_device::tarcheck::{build, check_app_tar};

const PKG: &str = "org.example.notes";

#[test]
fn a_hard_link_through_a_symlink_member_is_refused() {
    let tar = build(&[
        ("org.example.notes", b'5', "", b""),
        ("org.example.notes/l", b'2', "/data/adb", b""),
        (
            "org.example.notes/h",
            b'1',
            "org.example.notes/l/magisk.db",
            b"",
        ),
    ]);
    let r = check_app_tar(&mut &tar[..], PKG);
    assert!(
        r.is_err(),
        "a hard link whose target runs through the member symlink org.example.notes/l (-> /data/adb) was accepted: {r:?}"
    );
}

/// The same through a symlink to a folder of another app (the restored app
/// gets a second name of another app's file, and chown -R gives it away).
#[test]
fn a_hard_link_into_another_apps_data_through_a_symlink_is_refused() {
    let tar = build(&[
        ("org.example.notes", b'5', "", b""),
        (
            "org.example.notes/o",
            b'2',
            "/data/data/com.whatsapp/databases",
            b"",
        ),
        (
            "org.example.notes/m",
            b'1',
            "org.example.notes/o/msgstore.db",
            b"",
        ),
    ]);
    let r = check_app_tar(&mut &tar[..], PKG);
    assert!(r.is_err(), "accepted: {r:?}");
}

/// A hard link TO a symlink member is a second symlink (link(2) does not
/// follow the last component): `pkg/h` is not in the checker's set of
/// links, so `pkg/h/x` is written through it - as root, to
/// /data/adb/service.d/x.sh (Magisk runs it as root at every boot).
#[test]
fn a_hard_link_to_a_symlink_member_does_not_hide_the_link() {
    let tar = build(&[
        ("org.example.notes", b'5', "", b""),
        ("org.example.notes/l", b'2', "/data/adb/service.d", b""),
        ("org.example.notes/h", b'1', "org.example.notes/l", b""),
        (
            "org.example.notes/h/x.sh",
            b'0',
            "",
            b"#!/system/bin/sh\nid > /data/local/tmp/pwned\n",
        ),
    ]);
    let r = check_app_tar(&mut &tar[..], PKG);
    assert!(
        r.is_err(),
        "a member written through a hard link to a member symlink was accepted: {r:?}"
    );
}
