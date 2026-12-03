//! Leaving the terminal (src/detach.rs), with the real program under a
//! pseudo-terminal: an early error still reaches the terminal, the parent
//! comes back at once, the child outlives the terminal, and `--foreground`
//! stays.
//!
//! The display: none for the early error; for the others a "display" that
//! takes the X connection and never answers (127.0.0.1:6000+N), so the
//! program waits in its window's start for as long as the test wants.
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_axross-android-buddy");

/// A pseudo-terminal: (master, slave).
fn pty() -> (OwnedFd, File) {
    // SAFETY: the libc pty calls on a descriptor owned here; ptsname's
    // buffer is copied at once
    unsafe {
        let m = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
        assert!(m >= 0, "posix_openpt");
        assert_eq!(libc::grantpt(m), 0);
        assert_eq!(libc::unlockpt(m), 0);
        let mut name = [0 as libc::c_char; 128];
        assert_eq!(libc::ptsname_r(m, name.as_mut_ptr(), name.len()), 0);
        let path = std::ffi::CStr::from_ptr(name.as_ptr())
            .to_str()
            .unwrap()
            .to_string();
        let master = OwnedFd::from_raw_fd(m);
        let slave = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .expect("the pty's slave");
        (master, slave)
    }
}

/// A folder of the test's own.
fn folder(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("detach-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The program on a terminal of its own (the pty its controlling terminal,
/// as a shell's would be), standard error read by the test.
fn start(args: &[&str], display: Option<&str>, home: &std::path::Path) -> (Child, OwnedFd) {
    let (master, slave) = pty();
    let mut cmd = Command::new(BIN);
    cmd.args(args)
        .stdin(slave.try_clone().unwrap())
        .stdout(slave)
        .stderr(Stdio::piped())
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .env_remove("NEXTEST_RUN_ID")
        .env_remove("RUST_TEST_THREADS")
        .env_remove("BUDDY_FOREGROUND")
        .env_remove("BUDDY_DETACHED")
        .env_remove("BUDDY_LOG")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_RUNTIME_DIR", home)
        .env("XAUTHORITY", home.join("no-xauthority"))
        .env("BUDDY_LOG_DIR", home.join("log"));
    if let Some(d) = display {
        cmd.env("DISPLAY", d);
    }
    // SAFETY: setsid and ioctl only, between fork and exec
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    (cmd.spawn().expect("the program"), master)
}

/// Waits for the end, at most `limit`: its exit code and the time it took.
fn wait(child: &mut Child, limit: Duration) -> Option<(Option<i32>, Duration)> {
    let t = Instant::now();
    while t.elapsed() < limit {
        if let Some(s) = child.try_wait().unwrap() {
            return Some((s.code(), t.elapsed()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

fn stderr_of(child: &mut Child) -> String {
    let mut s = String::new();
    child.stderr.take().unwrap().read_to_string(&mut s).unwrap();
    s
}

/// An X "display" that takes connections and never answers.
fn silent_display() -> (TcpListener, String) {
    for n in 40..200u16 {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", 6000 + n)) {
            l.set_nonblocking(true).unwrap();
            return (l, format!("127.0.0.1:{n}"));
        }
    }
    panic!("no free X display port");
}

fn accept(l: &TcpListener, limit: Duration) -> Option<TcpStream> {
    let t = Instant::now();
    while t.elapsed() < limit {
        match l.accept() {
            Ok((s, _)) => return Some(s),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(e) => panic!("accept: {e}"),
        }
    }
    None
}

/// Whether the peer still holds the connection: reads until nothing came
/// for `quiet` (true) or the connection ended (false).
fn still_held(s: &mut TcpStream, quiet: Duration) -> bool {
    s.set_nonblocking(false).unwrap();
    s.set_read_timeout(Some(quiet)).unwrap();
    let mut buf = [0u8; 4096];
    loop {
        match s.read(&mut buf) {
            Ok(0) => return false,
            Ok(_) => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return true;
            }
            Err(_) => return false,
        }
    }
}

#[test]
fn an_early_error_reaches_the_terminal() {
    let home = folder("error");
    let (mut child, _master) = start(&[], None, &home);
    let (code, took) = wait(&mut child, Duration::from_secs(10)).expect("the parent ends");
    let err = stderr_of(&mut child);
    assert_eq!(code, Some(1), "stderr: {err}");
    // (the parent's own words: the child's failure came through the pipe)
    assert!(err.contains("could not start:"), "stderr: {err}");
    // (no display fails at once: well inside the parent's 1.5 s)
    assert!(took < Duration::from_millis(3000), "took {took:?}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_parent_returns_and_the_child_outlives_the_terminal() {
    let home = folder("detached");
    let (listener, display) = silent_display();
    let (mut child, master) = start(&[], Some(&display), &home);
    let (code, took) = wait(&mut child, Duration::from_secs(10)).expect("the parent ends");
    let err = stderr_of(&mut child);
    assert_eq!(code, Some(0), "stderr: {err}");
    assert!(err.is_empty(), "stderr: {err}");
    // (the parent waits for the child's word at most 1.5 s)
    assert!(took < Duration::from_millis(4000), "took {took:?}");
    // the detached child is the one at the display
    let mut x = accept(&listener, Duration::from_secs(10)).expect("the child connects");
    // the terminal closes (its session gets SIGHUP): the child stays
    drop(master);
    assert!(
        still_held(&mut x, Duration::from_millis(800)),
        "the child ended with the terminal"
    );
    // (the display goes: the child ends by itself)
    drop(x);
    drop(listener);
    std::thread::sleep(Duration::from_millis(300));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn foreground_stays() {
    let home = folder("foreground");
    let (listener, display) = silent_display();
    for args in [&["--foreground"][..], &["-f"]] {
        let (mut child, _master) = start(args, Some(&display), &home);
        let x = accept(&listener, Duration::from_secs(10));
        assert!(x.is_some(), "{args:?}: no connection to the display");
        // (well past the detach's wait: it is still running, itself)
        std::thread::sleep(Duration::from_millis(2000));
        let still = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(still, "{args:?}: ended: {}", stderr_of(&mut child));
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_help_and_version_stay_and_say_so() {
    let home = folder("help");
    let (mut child, _master) = start(&["--help"], None, &home);
    assert_eq!(
        wait(&mut child, Duration::from_secs(10)).unwrap().0,
        Some(0)
    );
    let (mut child, master) = start(&["--version"], None, &home);
    assert_eq!(
        wait(&mut child, Duration::from_secs(10)).unwrap().0,
        Some(0)
    );
    // (printed on the terminal: read from the pty's master)
    let mut out = String::new();
    let mut m = File::from(master);
    // SAFETY: fcntl on the descriptor m owns
    unsafe {
        let fl = libc::fcntl(m.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(m.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
    }
    let mut buf = [0u8; 1024];
    while let Ok(n) = m.read(&mut buf) {
        if n == 0 {
            break;
        }
        out.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    assert!(out.contains("axross-android-buddy "), "{out:?}");
    let _ = std::fs::remove_dir_all(&home);
}
