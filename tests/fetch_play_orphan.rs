//! A buddy that is killed (SIGKILL, a crash) must not leave apkeep running
//! with the token in its memory (review 1, M6): the tool dies with its
//! parent (`PR_SET_PDEATHSIG`). The test starts this very test binary as
//! "buddy", waits for its tool, kills it and watches the tool go.
#![cfg(target_os = "linux")]

mod play_support;

use std::time::{Duration, Instant};

use axross_android_buddy::fetchapk::{self, Request};
use axross_android_buddy::playacct::State;
use buddy_adb::Cancel;
use play_support::*;

/// Only does something when the parent test started it.
#[test]
fn orphan_child_helper() {
    let Ok(report) = std::env::var("BUDDY_ORPHAN_REPORT") else {
        return;
    };
    let t = T::new("orphan-child", "MODE=hang");
    t.ready();
    std::fs::write(&report, t.root.display().to_string()).unwrap();
    let mut r = Request::new(vec![PKG.into()], t.dest.clone());
    r.confirm_library_for_all();
    let mut st = State::load(&t.env.state_file);
    let _ = fetchapk::fetch_one(&t.env, &mut st, &r, PKG, &Cancel::new(), &mut |_| {});
}

#[test]
fn the_tool_dies_with_a_killed_buddy() {
    let report = buddy_fake::scratch::shared(format!("buddy-orphan-report-{}", std::process::id()));
    let _ = std::fs::remove_file(&report);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "orphan_child_helper",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("BUDDY_ORPHAN_REPORT", &report)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let self_file = loop {
        if let Ok(root) = std::fs::read_to_string(&report) {
            let f = std::path::Path::new(&root).join("tool-log.self");
            if f.exists()
                && !std::fs::read_to_string(&f)
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
            {
                break f;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the tool never started"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let tool: i32 = std::fs::read_to_string(&self_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(alive(tool));
    // buddy is killed, not asked to end
    child.kill().unwrap();
    let _ = child.wait();
    let t0 = Instant::now();
    while alive(tool) {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "the tool outlived buddy"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // (what the dead helper left behind: the tool's own sleeping child, and a temp folder)
    if let Ok(root) = std::fs::read_to_string(&report) {
        if let Ok(p) = std::fs::read_to_string(std::path::Path::new(&root).join("tool-log.child"))
            && let Ok(p) = p.trim().parse::<i32>()
        {
            // SAFETY: ends the sleeping child the stand-in left
            unsafe {
                libc::kill(p, libc::SIGKILL);
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }
    let _ = std::fs::remove_file(report);
}
