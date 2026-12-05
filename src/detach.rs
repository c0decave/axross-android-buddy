//! Leaving the terminal: started from a shell on Linux, the BSDs or macOS,
//! the program starts itself again detached from it and the shell's prompt
//! comes back at once.
//!
//! - The parent spawns the same program with the same arguments and the
//!   marker [`MARKER`] (the number of a pipe's write end) - the child never
//!   detaches again. The child calls `setsid()` (a session of its own: no
//!   controlling terminal, so no SIGHUP when the terminal closes), reads
//!   standard input from /dev/null and writes standard output and error to
//!   /dev/null (the program's log is its file, [`crate::logfile`]; raw
//!   standard error would go round its scrub).
//! - The parent waits at most [`WAIT`] on the pipe: "started" (the window
//!   is made) ends it with 0; "failed: why" (no display, no GPU ...) or the
//!   child's end before either is printed on the terminal and ends it with
//!   1. Nothing within the time: 0, the child goes on by itself.
//! - It stays in the terminal ([`decide`]) with `-f`/`--foreground`,
//!   `--log-stderr` or `--debug`, `--help`/`--version`, `BUDDY_FOREGROUND=1`,
//!   without a terminal (a desktop launcher, Finder), under a test harness,
//!   and on Windows: the release program is a GUI-subsystem program (no
//!   console, `windows_subsystem = "windows"`, checked by
//!   scripts/pe_subsystem.py), which cmd and PowerShell do not wait for.
//! - A spawn that fails: a warning, and the program runs in the terminal.

use std::time::Duration;

/// The marker of the detached child: the pipe's write end, by number.
pub const MARKER: &str = "BUDDY_DETACHED";

/// A child started without a console window of its own on Windows
/// (CREATE_NO_WINDOW): this program has none (the window subsystem), so a
/// console program it starts would open one, a black window flashing up.
/// Every process this program starts goes through here
/// (tests/no_console_window.rs); elsewhere it changes nothing.
// gui-worker: sets a flag on a command; its callers start it on workers
pub fn no_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}
/// `BUDDY_FOREGROUND=1`: stay in the terminal.
pub const FOREGROUND_ENV: &str = "BUDDY_FOREGROUND";
/// How long the parent waits for the child's word.
pub const WAIT: Duration = Duration::from_millis(1500);
/// The child's word once the window is made.
pub const STARTED: &str = "started";
/// The child's word for a start that failed (the reason follows).
pub const FAILED: &str = "failed: ";

/// Why the program stays in the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stay {
    /// `-f` / `--foreground`.
    Asked,
    /// `--log-stderr` or `--debug`: the output is wanted.
    Output,
    /// `--help`, `--version`: no window.
    Cli,
    /// `BUDDY_FOREGROUND=1`.
    Env,
    /// Neither standard input nor output is a terminal.
    NoTerminal,
    /// Under a test harness.
    Harness,
    /// This is the detached child already.
    Detached,
    /// Windows (and any other system without `setsid`).
    Platform,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Foreground(Stay),
    Detach,
}

/// What [`decide`] looks at besides the arguments.
#[derive(Clone, Debug, Default)]
pub struct Context {
    /// Standard input or output is a terminal.
    pub terminal: bool,
    /// `BUDDY_FOREGROUND`'s value.
    pub foreground_env: Option<String>,
    /// [`MARKER`] is set.
    pub marker: bool,
    /// A test harness runs the program (`NEXTEST_RUN_ID`, `RUST_TEST_THREADS`).
    pub harness: bool,
    /// The system can detach (unix).
    pub platform: bool,
}

impl Context {
    /// This process's.
    pub fn current() -> Context {
        Context {
            terminal: terminal(),
            foreground_env: std::env::var(FOREGROUND_ENV).ok(),
            marker: std::env::var_os(MARKER).is_some(),
            harness: std::env::var_os("NEXTEST_RUN_ID").is_some()
                || std::env::var_os("RUST_TEST_THREADS").is_some(),
            platform: cfg!(unix),
        }
    }
}

#[cfg(unix)]
fn terminal() -> bool {
    // SAFETY: isatty only looks at the descriptor
    unsafe { libc::isatty(0) == 1 || libc::isatty(1) == 1 }
}

#[cfg(not(unix))]
fn terminal() -> bool {
    false
}

/// An environment value that means yes: anything but empty, "0", "false", "no".
fn yes(v: &str) -> bool {
    !matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "false" | "no" | "off"
    )
}

/// Whether the program leaves the terminal, or why not.
pub fn decide(args: &[String], cx: &Context) -> Decision {
    use Decision::Foreground as F;
    if cx.marker {
        return F(Stay::Detached);
    }
    let mut asked = false;
    let mut output = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" | "--version" | "-V" => return F(Stay::Cli),
            "--foreground" | "-f" => asked = true,
            "--log-stderr" | "--debug" => output = true,
            // (its value is not a flag)
            "--log-level" => i += 1,
            _ => {}
        }
        i += 1;
    }
    if asked {
        F(Stay::Asked)
    } else if output {
        F(Stay::Output)
    } else if cx.foreground_env.as_deref().is_some_and(yes) {
        F(Stay::Env)
    } else if cx.harness {
        F(Stay::Harness)
    } else if !cx.platform {
        F(Stay::Platform)
    } else if !cx.terminal {
        F(Stay::NoTerminal)
    } else {
        Decision::Detach
    }
}

/// What the parent heard from the child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The window is made.
    Started,
    /// The start failed, and why.
    Failed(String),
    /// The child ended (its exit code; None: a signal) without a word.
    Ended(Option<i32>),
    /// No word within the time: the child goes on.
    Waiting,
}

/// The parent's message for an outcome that ends it with 1 (None: 0).
pub fn message(o: &Outcome) -> Option<String> {
    match o {
        Outcome::Started | Outcome::Waiting => None,
        Outcome::Failed(why) => Some(format!("could not start: {why}")),
        Outcome::Ended(code) => Some(format!(
            "could not start: it ended ({}) before its window opened; start it with --foreground to see why",
            code.map_or("by a signal".to_string(), |c| format!("exit code {c}"))
        )),
    }
}

/// The child's word read from the pipe (one line).
pub fn parse(line: &str) -> Outcome {
    let line = line.trim_end_matches(['\n', '\r']);
    if line == STARTED {
        Outcome::Started
    } else if let Some(why) = line.strip_prefix(FAILED) {
        Outcome::Failed(why.to_string())
    } else {
        Outcome::Failed(format!("an unknown word from the program: {line:?}"))
    }
}

/// One line for the pipe: no line breaks or other control characters in
/// it, at most 1000 bytes.
pub fn line(word: &str) -> String {
    let mut s: String = word
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if s.len() > 1000 {
        let mut cut = 1000;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s.push('\n');
    s
}

#[cfg(unix)]
pub use unix::{report_failed, report_started, spawn_and_wait, take_marker};

#[cfg(not(unix))]
pub fn take_marker() -> bool {
    false
}
#[cfg(not(unix))]
pub fn report_started() {}
#[cfg(not(unix))]
pub fn report_failed(_why: &str) {}

#[cfg(unix)]
mod unix {
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::{Duration, Instant};

    use super::{FAILED, MARKER, Outcome, STARTED, line, parse};

    /// The detached child's end of the pipe (-1: none, or used).
    static PIPE: AtomicI32 = AtomicI32::new(-1);

    fn last() -> io::Error {
        io::Error::last_os_error()
    }

    /// A descriptor above standard input, output and error, close-on-exec
    /// (a pipe made while one of them is closed would get its number, and
    /// the spawn's /dev/null would replace it).
    fn high(fd: OwnedFd) -> io::Result<OwnedFd> {
        // SAFETY: fcntl on a descriptor this function owns
        let n = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
        if n < 0 {
            return Err(last());
        }
        // SAFETY: n is a new descriptor, owned by nothing else
        Ok(unsafe { OwnedFd::from_raw_fd(n) })
    }

    // gui-worker: main() before the window - the parent's whole life
    /// The parent: spawns the detached child and waits at most `wait` for
    /// its word. An error: nothing was spawned (the program stays).
    pub fn spawn_and_wait(args: &[String], wait: Duration) -> io::Result<Outcome> {
        let exe = std::env::current_exe()?;
        let mut fds = [0 as RawFd; 2];
        // SAFETY: fds has room for the two descriptors
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(last());
        }
        // SAFETY: the two descriptors are new and owned here only
        let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (r, w) = (high(r)?, high(w)?);
        let wfd = w.as_raw_fd();
        // unix-only: (this module is cfg(unix))
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .env(MARKER, wfd.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: only async-signal-safe calls (setsid, fcntl) between fork
        // and exec
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                // (the write end stays open across the exec)
                let flags = libc::fcntl(wfd, libc::F_GETFD);
                if flags == -1 || libc::fcntl(wfd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        // (the child's end only in the child: its exit ends the read)
        drop(w);
        let deadline = Instant::now() + wait;
        let mut pipe = std::fs::File::from(r);
        let mut got = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(Outcome::Waiting);
            }
            let mut p = libc::pollfd {
                fd: pipe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = left.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            // SAFETY: one pollfd, valid for the call
            let n = unsafe { libc::poll(&mut p, 1, ms) };
            if n < 0 {
                let e = last();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                // (the child runs: it is not waited for any more)
                return Ok(Outcome::Waiting);
            }
            if n == 0 {
                continue;
            }
            let mut buf = [0u8; 512];
            match pipe.read(&mut buf) {
                Ok(0) => {
                    // the child ended (or closed its end) without a word
                    loop {
                        if let Ok(Some(status)) = child.try_wait() {
                            return Ok(Outcome::Ended(status.code()));
                        }
                        if Instant::now() >= deadline {
                            // (a closed pipe, the child still there: it goes on)
                            return Ok(Outcome::Waiting);
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                Ok(k) => {
                    got.extend_from_slice(&buf[..k]);
                    if let Some(end) = got.iter().position(|&b| b == b'\n') {
                        return Ok(parse(&String::from_utf8_lossy(&got[..end])));
                    }
                    if got.len() > 4096 {
                        return Ok(parse(&String::from_utf8_lossy(&got)));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Ok(Outcome::Waiting),
            }
        }
    }

    // gui-worker: main() before the window, one thread running
    /// The detached child: takes the pipe its parent waits on (from
    /// [`MARKER`]) - close-on-exec again, so nothing the program starts
    /// holds it, and non-blocking, so the word never waits. True: this is
    /// the detached child.
    ///
    /// [`MARKER`] leaves the environment here, whatever it held (review 9,
    /// L1): nothing the program starts - adb, `xdg-open`, the browser, a
    /// terminal from a file manager and a buddy from that - inherits it.
    /// Called before any thread is started (the environment is changed).
    pub fn take_marker() -> bool {
        let value = std::env::var(MARKER).ok();
        // SAFETY: main() calls this before it starts any thread, so no
        // other thread reads the environment meanwhile
        unsafe { std::env::remove_var(MARKER) };
        let Some(fd) = value
            .and_then(|v| v.parse::<RawFd>().ok())
            .filter(|&fd| fd > 2)
        else {
            return false;
        };
        // SAFETY: fstat and fcntl on a number: an unknown one fails, and
        // only a pipe is taken
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstat(fd, &mut st) != 0 || (st.st_mode & libc::S_IFMT) != libc::S_IFIFO {
                return false;
            }
            let fdf = libc::fcntl(fd, libc::F_GETFD);
            let fl = libc::fcntl(fd, libc::F_GETFL);
            if fdf == -1
                || fl == -1
                || libc::fcntl(fd, libc::F_SETFD, fdf | libc::FD_CLOEXEC) == -1
                || libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK) == -1
            {
                return false;
            }
        }
        PIPE.store(fd, Ordering::SeqCst);
        true
    }

    fn report(word: &str) {
        let fd = PIPE.swap(-1, Ordering::SeqCst);
        if fd < 0 {
            return;
        }
        // SAFETY: take_marker checked it is an open pipe; taken once (the
        // swap), closed by this File's drop
        let f = unsafe { std::fs::File::from_raw_fd(fd) }; // gui-ok: a pipe end already open, non-blocking; no open, no wait
        // (non-blocking, and a parent gone is EPIPE: never waits)
        let _ = (&f).write_all(line(word).as_bytes());
    }

    /// The window is made: the parent ends with 0. Once; later calls and
    /// a program in the terminal: nothing.
    pub fn report_started() {
        report(STARTED);
    }

    /// The start failed: the parent prints `why` and ends with 1.
    pub fn report_failed(why: &str) {
        report(&format!("{FAILED}{why}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn tty() -> Context {
        Context {
            terminal: true,
            platform: true,
            ..Context::default()
        }
    }

    #[test]
    fn a_terminal_start_detaches() {
        assert_eq!(decide(&a(&[]), &tty()), Decision::Detach);
        assert_eq!(
            decide(&a(&["--log-level", "warn", "--log-paths"]), &tty()),
            Decision::Detach
        );
    }

    #[test]
    fn no_terminal_stays() {
        let cx = Context {
            terminal: false,
            ..tty()
        };
        assert_eq!(decide(&a(&[]), &cx), Decision::Foreground(Stay::NoTerminal));
    }

    #[test]
    fn the_flags_keep_it_in_the_terminal() {
        let f = Decision::Foreground;
        assert_eq!(decide(&a(&["-f"]), &tty()), f(Stay::Asked));
        assert_eq!(decide(&a(&["--foreground"]), &tty()), f(Stay::Asked));
        assert_eq!(decide(&a(&["--log-stderr"]), &tty()), f(Stay::Output));
        assert_eq!(decide(&a(&["--debug"]), &tty()), f(Stay::Output));
        for cli in ["--help", "-h", "--version", "-V"] {
            assert_eq!(decide(&a(&[cli]), &tty()), f(Stay::Cli), "{cli}");
        }
        // (a level's value is not a flag)
        assert_eq!(decide(&a(&["--log-level", "-f"]), &tty()), Decision::Detach);
    }

    #[test]
    fn the_environment_keeps_it_in_the_terminal() {
        let f = Decision::Foreground;
        for v in ["1", "yes", "true"] {
            let cx = Context {
                foreground_env: Some(v.into()),
                ..tty()
            };
            assert_eq!(decide(&a(&[]), &cx), f(Stay::Env), "{v}");
        }
        for v in ["", "0", "no", "false"] {
            let cx = Context {
                foreground_env: Some(v.into()),
                ..tty()
            };
            assert_eq!(decide(&a(&[]), &cx), Decision::Detach, "{v:?}");
        }
        let cx = Context {
            harness: true,
            ..tty()
        };
        assert_eq!(decide(&a(&[]), &cx), f(Stay::Harness));
        let cx = Context {
            platform: false,
            ..tty()
        };
        assert_eq!(decide(&a(&[]), &cx), f(Stay::Platform));
    }

    #[test]
    fn the_child_never_detaches_again() {
        let cx = Context {
            marker: true,
            ..tty()
        };
        assert_eq!(decide(&a(&[]), &cx), Decision::Foreground(Stay::Detached));
    }

    #[test]
    fn the_childs_word_is_read() {
        assert_eq!(parse("started\n"), Outcome::Started);
        assert_eq!(
            parse("failed: no display"),
            Outcome::Failed("no display".into())
        );
        assert!(matches!(parse("what"), Outcome::Failed(_)));
        assert_eq!(line("failed: a\nb"), "failed: a b\n");
        assert!(line(&"x".repeat(5000)).len() <= 1001);
        assert_eq!(message(&Outcome::Started), None);
        assert_eq!(message(&Outcome::Waiting), None);
        assert!(message(&Outcome::Failed("x".into())).unwrap().contains('x'));
        assert!(
            message(&Outcome::Ended(Some(3)))
                .unwrap()
                .contains("exit code 3")
        );
    }
}
