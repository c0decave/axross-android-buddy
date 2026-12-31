//! The command line's signals (review 2, L-G): `kill` ends the command
//! while it waits at a prompt (a read that restarts after the signal must
//! not swallow it). The test starts this very test binary as the command.
#![cfg(unix)]

mod play_support;

use std::io::Read;
use std::time::{Duration, Instant};

use play_support::*;

/// Only does something when the parent test started it.
#[test]
fn prompt_child_helper() {
    if std::env::var_os("BUDDY_SIGNAL_CHILD").is_none() {
        return;
    }
    let t = T::new("signal-child", "MODE=ok");
    t.accept_terms();
    let code = axross_android_buddy::fetchcli::main_with(&["--install-tool".to_owned()], &t.env);
    std::process::exit(code);
}

#[test]
fn kill_ends_the_command_at_a_prompt() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "prompt_child_helper",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("BUDDY_SIGNAL_CHILD", "1")
        // (a pipe that stays open and says nothing: the read waits)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // (the signal ends the child past every clean-up: its folder is ours)
    buddy_fake::scratch::shared(format!("buddy-play-signal-child-{}", child.id()));
    let mut err = child.stderr.take().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let s2 = seen.clone();
    std::thread::spawn(move || {
        let mut b = [0u8; 512];
        while let Ok(n) = err.read(&mut b) {
            if n == 0 {
                break;
            }
            s2.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&b[..n]));
        }
    });
    let t = Instant::now();
    while !seen.lock().unwrap().contains("[y/N]") {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "no prompt: {}",
            seen.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // SAFETY: a signal to the child this test started
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let t = Instant::now();
    let ended = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if t.elapsed() > Duration::from_secs(5) {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if ended.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(ended.is_some(), "kill did nothing while the command waited");
}
