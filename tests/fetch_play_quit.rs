//! Quitting stops the download (review 1, M6): `abort_all` (what the
//! window's exit and the command line's SIGTERM/SIGHUP/SIGINT call) kills
//! the tool's process group and removes the staging folder at once. This
//! file holds the one test that does it, because `abort_all` ends every
//! download of the process.
#![cfg(unix)]

mod play_support;

use std::time::{Duration, Instant};

use axross_android_buddy::fetchapk::{self, Failure, Request};
use axross_android_buddy::playacct::State;
use buddy_adb::Cancel;
use play_support::*;

#[test]
fn quitting_kills_the_tool_and_removes_the_staging_folder() {
    let t = T::new("quit", "MODE=hang");
    t.ready();
    let env = t.env.clone();
    let mut r = Request::new(vec![PKG.into()], t.dest.clone());
    r.confirm_library_for_all();
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let h = std::thread::spawn(move || {
        let mut st = State::load(&env.state_file);
        fetchapk::fetch_one(&env, &mut st, &r, PKG, &c2, &mut |_| {})
    });
    let started = Instant::now();
    let pid = loop {
        if let Some(p) = t.child_pid() {
            break p;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the tool never started"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let staging = std::fs::read_dir(t.dest.join("google-play"))
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with(".fetch-"));
    assert!(staging, "there is a staging folder while it runs");
    assert!(alive(pid));
    fetchapk::abort_all();
    // (the job ends by itself, as cancelled or failed; the tool is gone)
    let t0 = Instant::now();
    while !h.is_finished() {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "the job did not end"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let r = h.join().unwrap();
    assert!(r.is_err(), "{r:?}");
    let _ = matches!(r, Err(Failure::Cancelled));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(pid), "the tool's process group was killed");
    let left: Vec<_> = std::fs::read_dir(t.dest.join("google-play"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.is_empty(), "the staging folder is gone: {left:?}");
}
