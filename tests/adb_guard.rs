//! Review net-11 R11-1: a test never runs a real adb (or fastboot). In a
//! test binary only a program under the temporary folder is found or run;
//! a run of any other is a panic, is counted, and fails the binary at its
//! end; a child adb that outlives the binary fails it too.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use axross_android_buddy::adbstart;
use buddy_adb::Server;
use buddy_fastboot::run;

fn exe_file(dir: &Path, rel: &str, body: &str) -> PathBuf {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// A folder that is not the temporary one (a real adb lives in none of it).
fn outside() -> Option<PathBuf> {
    let d =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("adbguard-{}", std::process::id()));
    let t = std::env::temp_dir();
    if d.starts_with(&t) {
        return None;
    }
    std::fs::create_dir_all(&d).unwrap();
    Some(d)
}

#[test]
fn test_binaries_are_told_from_the_shipped_program() {
    for t in [
        "/x/target/debug/deps/doctor_gui-0123456789abcdef",
        "/x/target/debug/build/pkg/0123456789abcdef/out/doctor_gui-0123456789abcdef",
        "/x/deps/anything",
    ] {
        assert!(run::is_cargo_test_binary(Path::new(t)), "{t}");
    }
    for t in [
        "/x/target/debug/axross-android-buddy",
        "/usr/bin/axross-android-buddy",
        "/opt/buddy/buddy-0123",
        "/x/axross-android-buddy-0.4.1",
    ] {
        assert!(!run::is_cargo_test_binary(Path::new(t)), "{t}");
    }
    assert!(run::real_tools_forbidden(), "this binary is a test binary");
}

/// The tools of this machine - by the chosen path, BUDDY_ADB, PATH and the
/// SDK folders - are not found; the fake one under the temporary folder is.
#[test]
fn a_real_adb_is_not_found_and_a_fake_one_is() {
    let Some(out) = outside() else {
        eprintln!("skipped: the target's tmp lies under the temporary folder");
        return;
    };
    let real = exe_file(&out, "sdk/platform-tools/adb", "#!/bin/sh\nexit 0\n");
    let tmp = buddy_fake::scratch::shared(format!("adbguard-fake-{}", std::process::id()));
    let fake = exe_file(&tmp, "adb", "#!/bin/sh\nexit 0\n");
    // SAFETY: this is the one test of the binary that reads or sets the
    // environment (the others hold paths only)
    unsafe {
        std::env::set_var("ANDROID_HOME", out.join("sdk"));
        std::env::set_var("ANDROID_SDK_ROOT", out.join("sdk"));
        std::env::set_var("PATH", out.join("sdk/platform-tools"));
        std::env::set_var("BUDDY_ADB", &real);
    }
    assert_eq!(
        adbstart::locate(None),
        None,
        "ANDROID_HOME, PATH and BUDDY_ADB"
    );
    assert_eq!(adbstart::locate(Some(&real)), None, "the chosen path");
    assert!(buddy_fastboot::run::Fastboot::find(Some(&real)).is_none());
    // SAFETY: as above
    unsafe { std::env::set_var("BUDDY_ADB", &fake) };
    assert_eq!(adbstart::locate(None), Some(fake.clone()));
    assert_eq!(adbstart::locate(Some(&fake)), Some(fake));
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn running_a_real_program_panics_and_is_counted() {
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let before = run::violations();
    let r = std::thread::spawn(move || {
        adbstart::restart_with_env(
            Path::new("/bin/true"),
            &Server::new(dead).unwrap(),
            &buddy_adb::Cancel::new(),
            Duration::from_secs(5),
            &[],
        )
    })
    .join();
    assert!(r.is_err(), "the run of /bin/true went ahead");
    assert_eq!(run::violations(), before + 1);
    assert!(run::check_spawn(Path::new("/usr/bin/adb")).is_err());
    assert!(run::check_spawn(&buddy_fake::scratch::shared("adb")).is_ok());
    // (the workspace's own fakes, built beside the tests)
    assert!(run::check_spawn(Path::new("/x/target/debug/fake-fastboot")).is_ok());
    assert!(run::check_spawn(Path::new("/x/target/debug/not-fake-fastboot")).is_err());
    // (taken back: this test asked on purpose)
    assert_eq!(run::take_violations(), before + 3);
}

/// The backstops at the end of a binary, seen from outside: the binary
/// runs itself in a mode, and its exit code says what the guard did.
fn probe(mode: &str) -> i32 {
    let exe = std::env::current_exe().unwrap();
    Command::new(exe)
        .args(["--exact", "probe_child", "--nocapture", "--test-threads=1"])
        .env("ADB_GUARD_PROBE", mode)
        .env(
            "ADB_GUARD_DIR",
            buddy_fake::scratch::shared(format!("adbguard-leak-{}", std::process::id())),
        )
        .status()
        .unwrap()
        .code()
        .unwrap_or(-1)
}

#[test]
fn a_binary_that_asked_for_a_real_adb_fails_at_its_end() {
    assert_eq!(probe("clean"), 0);
    assert_eq!(probe("violation"), 86);
}

#[test]
fn a_child_adb_that_outlives_the_binary_fails_it() {
    assert_eq!(probe("leak"), 86);
}

/// Only the probe's other half: does what ADB_GUARD_PROBE says.
#[test]
fn probe_child() {
    let Ok(mode) = std::env::var("ADB_GUARD_PROBE") else {
        return;
    };
    match mode.as_str() {
        "sleep" => std::thread::sleep(Duration::from_secs(30)),
        "violation" => {
            // (a worker thread swallows the panic: the count remains)
            let _ = std::thread::spawn(|| {
                let _ = run::check_spawn(Path::new("/usr/bin/adb"));
            })
            .join();
        }
        "leak" => {
            // (the parent's folder: this process ends past every clean-up)
            let dir = std::path::PathBuf::from(std::env::var_os("ADB_GUARD_DIR").unwrap());
            // (a copy of this binary, not of /bin/sleep: macOS kills a
            // copied system program at its start)
            let sleeper = exe_file(&dir, "adb", "");
            std::fs::copy(std::env::current_exe().unwrap(), &sleeper).unwrap();
            assert!(run::real_tools_forbidden());
            let child = Command::new(&sleeper)
                .args(["--exact", "probe_child", "--test-threads=1"])
                .env("ADB_GUARD_PROBE", "sleep")
                .spawn()
                .unwrap();
            std::mem::forget(child);
        }
        _ => {}
    }
}
