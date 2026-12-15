//! Starting the ADB server when none runs (0.3.1; docs/PHONES.md).
//!
//! Buddy speaks the server's host protocol itself and needs a server to
//! talk to. When nothing listens on the configured loopback address, the
//! `adb` program is found ([`buddy_fastboot::run::find_tool`]: the chosen
//! path, absolute `PATH` entries, the SDK, Homebrew and the usual folders -
//! never the current folder) and run as `adb start-server` - argv only,
//! never a shell, no text from outside but the port, stdio on null, a
//! deadline. adb daemonises itself.
//!
//! Another tool's server is never disturbed: a server that answers (any
//! version) or only listens is used as it is; `kill-server` is never run.
//! Everything here runs on a worker (the Hub's thread), never the GUI's.

use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, Ctl, Server};

/// `adb start-server` is stopped when it takes longer than this.
pub const DEADLINE: Duration = Duration::from_secs(10);
/// After a failure (or no adb found) the next try comes not before this.
pub const RETRY_AFTER: Duration = Duration::from_secs(30);
/// The protocol version of the platform-tools buddy was written against
/// (41 = 0x29); an older server is used all the same, with a hint.
pub const WANTED_VERSION: u32 = 0x29;

static OFF_FOR_RUN: AtomicBool = AtomicBool::new(false);

/// `--no-adb-autostart`: nothing is started in this run, whatever the
/// setting says.
pub fn turn_off_for_run() {
    OFF_FOR_RUN.store(true, Ordering::SeqCst);
}

pub fn off_for_run() -> bool {
    OFF_FOR_RUN.load(Ordering::SeqCst)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    /// The user's own adb (absolute), from the settings.
    pub path: Option<PathBuf>,
    /// Bumped by every change: a new path is tried at once.
    pub generation: u64,
}

/// The configuration the Hub and the settings page share.
#[derive(Clone, Debug, Default)]
pub struct Shared(Arc<Mutex<Config>>);

impl Shared {
    pub fn new(enabled: bool, path: Option<PathBuf>) -> Shared {
        Shared(Arc::new(Mutex::new(Config {
            enabled: enabled && !off_for_run(),
            path,
            generation: 0,
        })))
    }

    pub fn get(&self) -> Config {
        self.0.lock().map(|c| c.clone()).unwrap_or_default() // gui-ok: held for a copy only, by either side
    }

    /// Sets the settings' values (a change bumps the generation).
    pub fn set(&self, enabled: bool, path: Option<PathBuf>) {
        let enabled = enabled && !off_for_run();
        if let Ok(mut c) = self.0.lock() // gui-ok: held for a copy only, by either side
            && (c.enabled != enabled || c.path != path)
        {
            c.enabled = enabled;
            c.path = path;
            c.generation += 1;
        }
    }
}

/// What the window says about the server's start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// "Starting the ADB server…"
    Starting,
    /// A server answers (the status line clears).
    Running,
    /// Started by buddy.
    Started,
    /// An older server of another tool answers: used, not restarted.
    Older(u32),
    /// No adb program found.
    NotFound,
    /// The start did not work (the text says why).
    Failed(String),
}

/// How the address looks from here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Answers(u32),
    /// Something listens (or does not say no) but does not answer.
    Silent,
    /// Nothing listens.
    Nothing,
}

// gui-worker: only the Hub's thread (and tests) call it
pub fn probe(server: &Server, cancel: &Cancel) -> Probe {
    match TcpStream::connect_timeout(&server.addr, Duration::from_secs(3)) {
        Ok(c) => drop(c),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Probe::Silent,
        Err(_) => return Probe::Nothing,
    }
    let ctl = Ctl::timeout(Duration::from_secs(3)).with_cancel(cancel);
    match Adb::new(server.clone()).version(&ctl) {
        Ok(v) => Probe::Answers(v),
        Err(_) => Probe::Silent,
    }
}

/// The adb program, from the chosen path or the safe places.
pub fn locate(path: Option<&Path>) -> Option<PathBuf> {
    buddy_fastboot::run::find_tool("adb", "BUDDY_ADB", path)
}

/// Where `adb` is looked for, in words (the page says it when none is found).
pub fn looked_text() -> String {
    let mut v = vec![
        "the path chosen here (or BUDDY_ADB)".to_owned(),
        "the folders of PATH".to_owned(),
        "the Android SDK's platform-tools (ANDROID_HOME, ANDROID_SDK_ROOT)".to_owned(),
    ];
    if cfg!(target_os = "macos") {
        v.push("Homebrew's folders (/opt/homebrew/bin, /usr/local/bin)".to_owned());
    }
    v.push("~/Android/Sdk, ~/Library/Android/sdk, %LOCALAPPDATA%\\Android\\Sdk".to_owned());
    v.join("; ")
}

/// How to install adb here.
pub fn install_hints() -> &'static str {
    "Debian/Ubuntu: sudo apt install adb · Fedora: sudo dnf install android-tools · Arch: sudo pacman -S android-tools · macOS: brew install android-platform-tools · Windows: winget install Google.PlatformTools"
}

/// The text for "no adb found".
pub fn not_found_text() -> String {
    format!(
        "No adb program found. Looked in: {}. Install it ({}) or choose its path below. Nothing is downloaded by itself.",
        looked_text(),
        install_hints()
    )
}

/// What [`ensure`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A server answers (version): nothing started.
    Running(u32),
    /// Something listens but does not answer: left alone.
    Busy,
    Disabled,
    NotFound,
    Started(u32),
    Failed(String),
    Cancelled,
}

/// Starts a server when nothing listens, within `deadline`.
pub fn ensure(server: &Server, cfg: &Config, cancel: &Cancel, deadline: Duration) -> Outcome {
    match probe(server, cancel) {
        Probe::Answers(v) => return Outcome::Running(v),
        Probe::Silent => return Outcome::Busy,
        Probe::Nothing => {}
    }
    if !cfg.enabled {
        return Outcome::Disabled;
    }
    let Some(adb) = locate(cfg.path.as_deref()) else {
        return Outcome::NotFound;
    };
    run_start(&adb, server, cancel, deadline)
}

// gui-worker: only the Hub's thread (and tests) call it
fn command(program: &Path, port: u16) -> Command {
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        c.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // (its own group: ^C in the terminal buddy came from is not its)
        c.process_group(0);
    }
    // (the one argument, and the port as the server is named - nothing
    // else is passed on)
    c.arg("start-server")
        .env("ANDROID_ADB_SERVER_PORT", port.to_string())
        .env_remove("ADB_SERVER_SOCKET")
        // (no pipe of ours: the server it starts must not hold buddy's
        // handles, nor write into its terminal)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

// gui-worker: only the Hub's thread (and tests) call it
fn run_start(adb: &Path, server: &Server, cancel: &Cancel, deadline: Duration) -> Outcome {
    let start = Instant::now();
    let mut child = match command(adb, server.addr.port()).spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(format!("{}: {e}", adb.display())),
    };
    log::info!("adb server: running {} start-server", adb.display());
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Outcome::Failed(e.to_string());
            }
        }
        if cancel.is_cancelled() || start.elapsed() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return if cancel.is_cancelled() {
                Outcome::Cancelled
            } else {
                Outcome::Failed(format!(
                    "adb start-server did not finish within {} s",
                    deadline.as_secs()
                ))
            };
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if !code.success() {
        return Outcome::Failed(match code.code() {
            Some(c) => format!("adb start-server ended with code {c}"),
            None => "adb start-server was stopped by a signal".to_owned(),
        });
    }
    // (adb returns once its server is up; a moment's grace for the rest)
    let until = start + deadline.max(Duration::from_secs(2));
    loop {
        match probe(server, cancel) {
            Probe::Answers(v) => return Outcome::Started(v),
            _ if cancel.is_cancelled() => return Outcome::Cancelled,
            _ if Instant::now() >= until => {
                return Outcome::Failed(format!(
                    "adb start-server ended, but nothing answers on {}",
                    server.addr
                ));
            }
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// The Hub's side: when to try, what to say, and each thing said once.
pub struct Starter {
    shared: Shared,
    server: Server,
    generation: u64,
    quiet_until: Option<Instant>,
    last: Option<Note>,
}

impl Starter {
    pub fn new(shared: Shared, server: Server) -> Starter {
        Starter {
            generation: shared.get().generation,
            shared,
            server,
            quiet_until: None,
            last: None,
        }
    }

    fn say(&mut self, n: Note, say: &mut dyn FnMut(Note)) {
        if self.last.as_ref() != Some(&n) {
            self.last = Some(n.clone());
            say(n);
        }
    }

    /// A server answered with `version`.
    pub fn running(&mut self, version: u32, say: &mut dyn FnMut(Note)) {
        self.quiet_until = None;
        if version < WANTED_VERSION {
            log::info!(
                "adb server: another tool's server (protocol {version}, older than {WANTED_VERSION}) is used as it is, never restarted"
            );
            self.say(Note::Older(version), say);
        } else {
            self.say(Note::Running, say);
        }
    }

    /// The server does not answer: start one when allowed and nothing
    /// listens. Blocks up to [`DEADLINE`] - a worker's call.
    pub fn step(&mut self, cancel: &Cancel, say: &mut dyn FnMut(Note)) {
        let cfg = self.shared.get();
        if cfg.generation != self.generation {
            self.generation = cfg.generation;
            self.quiet_until = None;
        }
        if !cfg.enabled || self.quiet_until.is_some_and(|t| Instant::now() < t) {
            return;
        }
        // (the page's line first: the probe and the start take a moment)
        if probe(&self.server, cancel) == Probe::Nothing && locate(cfg.path.as_deref()).is_some() {
            self.say(Note::Starting, say);
        }
        match ensure(&self.server, &cfg, cancel, DEADLINE) {
            Outcome::Running(v) => self.running(v, say),
            Outcome::Started(v) => {
                log::info!("adb server: started by this program (protocol {v})");
                self.quiet_until = None;
                self.say(Note::Started, say);
            }
            Outcome::Busy | Outcome::Disabled | Outcome::Cancelled => {}
            Outcome::NotFound => {
                if self.last != Some(Note::NotFound) {
                    log::warn!("adb server: not running, and no adb program found");
                }
                self.quiet_until = Some(Instant::now() + RETRY_AFTER);
                self.say(Note::NotFound, say);
            }
            Outcome::Failed(why) => {
                if self.last != Some(Note::Failed(why.clone())) {
                    log::warn!("adb server: could not be started: {why}");
                }
                self.quiet_until = Some(Instant::now() + RETRY_AFTER);
                self.say(Note::Failed(why), say);
            }
        }
    }
}

/// The server's address is the one this run is configured for (the
/// environment's, or the default): only then is one started - a window a
/// test builds on a fake server's port never starts a real adb.
pub fn is_configured(server: &Server) -> bool {
    Server::from_env().is_ok_and(|s| s == *server)
}
