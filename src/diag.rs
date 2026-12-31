//! Logs, crash reports and hang dumps for the axross Rust tools: the log
//! file, `crash.log` (every panic and dump, the start's header first), a dump of every
//! thread on `kill -USR1 <pid>` (Linux, macOS; a named event on Windows), and
//! a watchdog that writes one dump when the GUI thread stops answering.
//!
//! Canonical copy: axross-shared `diag/diag.rs`. Consumers carry it
//! byte-identical (kit.lock); change it there. The design, and why each
//! platform dumps the way it does: axross-shared `docs/diag.md`.
//!
//! ```ignore
//! let mut cfg = diag::Config::new("axross-amp", env!("CARGO_PKG_VERSION"));
//! cfg.debug = args.iter().any(|a| a == "--debug");
//! diag::init(cfg);
//! // eframe: diag::set_waker(move || ctx.request_repaint()); and in
//! // App::logic and App::ui: let _frame = diag::heartbeat();
//! let _g = diag::phase("layout file list");
//! ```

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// One log file's size limit, and how many files are kept.
pub const LOG_FILE_MAX: u64 = 5 * 1024 * 1024;
pub const LOG_FILES: usize = 5;
/// crash.log moves to crash.log.1 once it passes this.
pub const CRASH_FILE: &str = "crash.log";
pub const CRASH_FILE_MAX: u64 = 1024 * 1024;
/// The watchdog's default limit.
pub const STALL_AFTER: Duration = Duration::from_secs(5);
/// Overrides the watchdog's limit (seconds; 0 turns it off).
pub const STALL_ENV: &str = "AXROSS_DIAG_STALL_SECS";
/// At most one watchdog dump in this time.
const STALL_DUMP_EVERY: Duration = Duration::from_secs(600);
/// An idle window is asked for a frame less and less often, down to this
/// (never less often than the limit itself, when that is longer).
const IDLE_PING_MAX: Duration = Duration::from_secs(60);
/// Up to this many frames begun since the last request are the request's
/// own (egui draws two for one request, each begun twice where a tool
/// marks `logic` and `ui`) or a rare one of the window's: no sign of use.
/// More - input, an animation - and the window is in use again.
const OWN_FRAMES: u64 = 8;
/// This many ticks in a row outside its wait for events before an idle GUI
/// thread is asked for a frame ahead of time.
const BUSY_TICKS: u32 = 2;
/// How often the resident memory is written to the log.
const HEARTBEAT: Duration = Duration::from_secs(60);
/// How often the diag thread looks at the GUI thread.
const TICK_MS: u64 = 250;
/// Frames kept of one thread.
const MAX_FRAMES: usize = 64;
/// Lines waiting for the log writer; more are dropped (and counted).
const QUEUE: usize = 4096;
/// A log line's longest length, and a panic message's.
const LINE_MAX: usize = 4000;
const PANIC_TEXT_MAX: usize = 1000;
/// Breadcrumbs kept per thread (deeper ones are counted).
const CRUMBS: usize = 16;

/// What [`init`] sets up.
#[derive(Clone, Debug)]
pub struct Config {
    /// The tool's name: the folder's, the log file's and the header's.
    pub tool: &'static str,
    pub version: &'static str,
    /// `--debug`: the tool's own lines at debug, the others' at info (and
    /// the log echoed to standard error).
    pub debug: bool,
    /// Echo the log to standard error.
    pub stderr: bool,
    /// The folder (None: the platform's, see [`default_dir`]).
    pub dir: Option<PathBuf>,
    /// Install the `log` logger (false: the tool has its own).
    pub logger: bool,
    /// The tool's own crate names (`axross_amp`): their lines at info
    /// (debug with `debug`), other crates' at warn (info). Empty: every
    /// line is the tool's own.
    pub targets: Vec<&'static str>,
    /// The watchdog's limit; None turns it off ([`STALL_ENV`] overrides).
    pub stall_after: Option<Duration>,
    /// A panic's message in crash.log (false: only the payload's kind - for
    /// a tool whose panics could carry message text).
    pub panic_text: bool,
}

impl Config {
    pub fn new(tool: &'static str, version: &'static str) -> Config {
        Config {
            tool,
            version,
            debug: false,
            stderr: false,
            dir: None,
            logger: true,
            targets: Vec::new(),
            stall_after: Some(STALL_AFTER),
            panic_text: true,
        }
    }
}

struct State {
    tool: &'static str,
    version: &'static str,
    dir: PathBuf,
    crash: PathBuf,
    panic_text: bool,
    home: Option<String>,
    log: Option<SyncSender<Msg>>,
    wake: Option<SyncSender<()>>,
    /// Unix: the self-pipe's write end. Windows: the dump event.
    trigger: usize,
}

static STATE: OnceLock<State> = OnceLock::new();
static CRASH_LOCK: Mutex<()> = Mutex::new(());
/// The start's header: written with the first thing that goes into crash.log
/// (a run that crashes nothing leaves the file alone). It is kept, not taken:
/// it goes in again after a rotation (a later entry of the run is never
/// without it) and is only counted as written once a write succeeded.
static CRASH_HEADER: Mutex<Option<String>> = Mutex::new(None);
/// The header is in crash.log (written by an entry or by the fatal-signal
/// handler, which reads this flag).
static HEADER_DONE: AtomicBool = AtomicBool::new(false);
static REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
type Waker = Arc<dyn Fn() + Send + Sync>;
static WAKER: Mutex<Option<Waker>> = Mutex::new(None);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// The tool's own chore for the diag thread, every [`HOUSEKEEPING`].
static HOUSEKEEPER: Mutex<Option<fn()>> = Mutex::new(None);
/// How often the housekeeper runs.
const HOUSEKEEPING: Duration = Duration::from_secs(10);

/// A small job of the tool's own for the diag thread, every ten seconds
/// (for example to keep a log file the tool owns from growing without a
/// bound while the window runs). It must not block.
pub fn set_housekeeper(f: fn()) {
    *lock(&HOUSEKEEPER) = Some(f);
}

/// Blocks `SIGUSR1` in the calling thread (Unix), so that every thread
/// started from it - the tool's and its libraries' - never takes it: only
/// the diag thread does, and a `kill -USR1` never interrupts a library's
/// system call. Call it first thing in `main`, before any thread exists
/// (`init` calls it too, for a tool that calls `init` that early). A
/// `SIGUSR1` before `init` waits, pending, for the diag thread.
pub fn early() {
    platform::block_usr1();
}

/// Sets everything up, once per process: the log folder and file, crash.log
/// and its header, the panic hook, the dump trigger and the diag thread.
/// Returns the folder, or None (already set up, or no folder could be made:
/// a start never fails over its diagnostics). Run it from `main` before
/// other threads start (see [`early`]).
pub fn init(cfg: Config) -> Option<PathBuf> {
    if STATE.get().is_some() {
        return None;
    }
    early();
    let _ = EPOCH.get_or_init(Instant::now);
    let dir = cfg.dir.clone().or_else(|| default_dir(cfg.tool))?;
    make_private_dir(&dir).ok()?;
    let crash = dir.join(CRASH_FILE);
    let home = home_dir();
    let env_stall = std::env::var(STALL_ENV).ok();
    let (stall_after, stall_bad) = stall_limit(cfg.stall_after, env_stall.as_deref());

    let log = if cfg.logger {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let file = RotatingFile::new(
            dir.join(format!("{}.log", cfg.tool)),
            LOG_FILE_MAX,
            LOG_FILES,
        );
        let echo = cfg.stderr || cfg.debug;
        let spawned = std::thread::Builder::new()
            .name("diag-log".into())
            .spawn(move || write_log(rx, file, echo, home_dir()));
        match spawned {
            Ok(_) => Some(tx),
            Err(_) => None,
        }
    } else {
        None
    };
    let (wake_tx, wake_rx) = mpsc::sync_channel::<()>(1);
    let wake = std::thread::Builder::new()
        .name("diag-wake".into())
        .spawn(move || {
            for () in wake_rx {
                let waker = lock(&WAKER).clone();
                if let Some(w) = waker {
                    w();
                }
            }
        })
        .ok()
        .map(|_| wake_tx);

    let trigger = platform::trigger(cfg.tool);
    let state = State {
        tool: cfg.tool,
        version: cfg.version,
        dir: dir.clone(),
        crash,
        panic_text: cfg.panic_text,
        home,
        log: log.clone(),
        wake,
        trigger: trigger.unwrap_or(usize::MAX),
    };
    if STATE.set(state).is_err() {
        return None;
    }
    if let Some(tx) = log {
        let logger = Logger {
            tx,
            own: cfg.targets.clone(),
            debug: cfg.debug,
        };
        // (a leaked box: set_boxed_logger needs log's "std" feature)
        if log::set_logger(Box::leak(Box::new(logger))).is_ok() {
            log::set_max_level(if cfg.debug {
                log::LevelFilter::Debug
            } else {
                log::LevelFilter::Info
            });
        }
    }
    write_header(trigger.is_some());
    install_panic_hook();
    if let Some(st) = STATE.get() {
        // (after std's own handlers and the panic hook: chained to)
        fatal::install(st.tool, st.version, &st.crash, st.home.as_deref());
        exit::start(st);
    }
    let on_demand = trigger.is_some();
    let _ = std::thread::Builder::new()
        .name("diag".into())
        .spawn(move || diag_thread(stall_after));
    log::info!(
        target: "diag",
        "{} {} started, pid {}; log folder {}; stall watchdog {}",
        cfg.tool,
        cfg.version,
        std::process::id(),
        scrub(&dir.display().to_string()),
        match stall_after {
            Some(d) => format!("{} s", d.as_secs_f32()),
            None => "off".into(),
        }
    );
    if !on_demand {
        log::warn!(target: "diag", "no on-demand thread dump: its signal or event is taken");
    }
    if stall_bad {
        log::warn!(
            target: "diag",
            "{STALL_ENV}: not a number of seconds from 0.5 to 86400 (0: off); the default is used"
        );
    }
    Some(dir)
}

/// The watchdog's limit: the config's, unless the environment says otherwise
/// (`0`: off; 0.5 s to a day; anything else is ignored and reported: true).
fn stall_limit(cfg: Option<Duration>, env: Option<&str>) -> (Option<Duration>, bool) {
    let Some(v) = env.map(str::trim).filter(|v| !v.is_empty()) else {
        return (cfg, false);
    };
    match v.parse::<f64>() {
        Ok(s) if (0.5..=86_400.0).contains(&s) => (Duration::try_from_secs_f64(s).ok(), false),
        Ok(s) if s.abs() < f64::EPSILON => (None, false),
        _ => (cfg, true),
    }
}

/// The folder in use (after [`init`]).
pub fn dir() -> Option<&'static Path> {
    STATE.get().map(|s| s.dir.as_path())
}

/// crash.log's path (after [`init`]).
pub fn crash_log() -> Option<&'static Path> {
    STATE.get().map(|s| s.crash.as_path())
}

/// Dumps asked for and not yet written, at most.
const MAX_REQUESTS: usize = 4;

/// Queues a dump's reason - at most a few waiting: a caller faster than
/// dumps never starves `kill -USR1` or the watchdog. False: dropped.
fn queue_request(q: &mut Vec<String>, reason: &str) -> bool {
    if q.len() >= MAX_REQUESTS {
        return false;
    }
    q.push(reason.chars().take(200).collect());
    true
}

/// Asks the diag thread for a dump of every thread (a menu entry's "Write
/// diagnostics"). Returns at once.
pub fn write_dump(reason: &str) {
    let Some(st) = STATE.get() else { return };
    if queue_request(&mut lock(&REQUESTS), reason) {
        platform::poke(st.trigger);
    }
}

/// Has the watchdog ask the window for a frame this way (eframe:
/// `move || ctx.request_repaint()`). Without one, only a frame that runs
/// too long is seen.
pub fn set_waker(f: impl Fn() + Send + Sync + 'static) {
    *lock(&WAKER) = Some(Arc::new(f));
}

/// Waits (at most a second) until the log writer has written every line
/// handed to it so far.
pub fn flush() {
    let Some(tx) = STATE.get().and_then(|s| s.log.as_ref()) else {
        return;
    };
    let (ack, done) = mpsc::sync_channel(1);
    if tx.send(Msg::Flush(ack)).is_ok() {
        let _ = done.recv_timeout(Duration::from_secs(1)); // gui-ok: at most a second, at the end
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner()) // gui-ok: held for a push or a copy only
}

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

// ---------------------------------------------------------------- folders

/// The platform's log folder for `tool`: Linux and the BSDs
/// `$XDG_STATE_HOME/<tool>/logs` (`~/.local/state/<tool>/logs`), macOS
/// `~/Library/Logs/<tool>`, Windows `%LOCALAPPDATA%\<tool>\logs`.
pub fn default_dir(tool: &str) -> Option<PathBuf> {
    dir_for(tool, std::env::consts::OS, |k| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
}

fn dir_for(tool: &str, os: &str, env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    match os {
        "macos" => env("HOME").map(|h| h.join("Library").join("Logs").join(tool)),
        "windows" => env("LOCALAPPDATA")
            .or_else(|| env("USERPROFILE").map(|p| p.join("AppData").join("Local")))
            .map(|b| b.join(tool).join("logs")),
        _ => env("XDG_STATE_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| env("HOME").map(|h| h.join(".local").join("state")))
            .map(|b| b.join(tool).join("logs")),
    }
}

fn home_dir() -> Option<String> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(key).ok().filter(|h| h.len() > 1)
}

/// `text` with the home folder replaced by `~`.
fn scrub(text: &str) -> String {
    scrub_with(text, STATE.get().and_then(|s| s.home.as_deref()))
}

fn scrub_with(text: &str, home: Option<&str>) -> String {
    let Some(home) = home
        .map(|h| h.trim_end_matches(['/', '\\']))
        .filter(|h| h.len() > 1)
    else {
        return text.to_string();
    };
    let out = text.replace(home, "~");
    if home.contains('\\') {
        out.replace(&home.replace('\\', "/"), "~")
    } else {
        out
    }
}

fn refused(why: &str) -> std::io::Error {
    std::io::Error::other(why.to_string())
}

/// Makes the log folder (0700), or checks the one there: never a link, ours
/// (Unix), narrowed to 0700 when it is wider.
// gui-worker: init's (before the window) and the tests'
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)?;
    let m = fs::symlink_metadata(dir)?;
    if m.file_type().is_symlink() || !m.is_dir() {
        return Err(refused("the log folder is a link or no folder"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: no arguments.
        if m.uid() != unsafe { libc::geteuid() } {
            return Err(refused("the log folder is another user's"));
        }
        if m.mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(refused("the log folder is a reparse point"));
        }
    }
    Ok(())
}

/// Opens `path` to append: created 0600 (Unix), never through a link (a
/// link is refused, not followed), only a plain file of ours with one name;
/// narrowed to 0600 when it was wider.
// gui-worker: the log writer's, the diag thread's, a panic's and init's (before the window)
pub(crate) fn open_private(path: &Path) -> std::io::Result<File> {
    open_private_as(path, false)
}

/// [`open_private`], also for reading when `read`: a lock file's handle -
/// Windows locks (LockFileEx) only a handle with read or write access, and
/// an append-only one has neither (its lock is "Access is denied").
// gui-worker: as open_private
fn open_private_as(path: &Path, read: bool) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).append(true).read(read);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // (O_NONBLOCK: a FIFO put at the path never blocks the open - it
        // fails, or is refused below as no plain file; cleared again after)
        o.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link is opened as itself
        o.custom_flags(0x0020_0000);
    }
    let f = o.open(path)?;
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(refused("not a plain file"));
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: our own descriptor's flags.
        unsafe {
            let fl = libc::fcntl(f.as_raw_fd(), libc::F_GETFL);
            if fl >= 0 {
                libc::fcntl(f.as_raw_fd(), libc::F_SETFL, fl & !libc::O_NONBLOCK);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: no arguments.
        if m.uid() != unsafe { libc::geteuid() } || m.nlink() != 1 {
            return Err(refused("another user's file, or one with more names"));
        }
        if m.mode() & 0o777 != 0o600 {
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(refused("a reparse point"));
        }
    }
    Ok(f)
}

/// The identity of a file: (device, inode) on Unix, the creation time on
/// Windows - what tells "the file at the path" from "a file we hold open".
fn identity(m: &fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (m.dev(), m.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (m.creation_time(), 0)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = m;
        (0, 0)
    }
}

/// How long a lock between processes is waited for at most (on the GUI
/// thread - a panic there - it is only tried, never waited for).
const LOCK_WAIT: Duration = Duration::from_millis(1500);
static LOCK_NOTED: AtomicBool = AtomicBool::new(false);

/// An exclusive lock between processes on `<path>.lock`, held while the
/// guard lives. Never waited for without bound: tried for at most
/// [`LOCK_WAIT`], then None - the caller goes on without it (the lock only
/// guards rotation), and the log says so once.
// gui-worker: the log writer's, the diag thread's, a panic's and init's (before the window)
fn lock_file(path: &Path) -> Option<File> {
    let mut s = path.as_os_str().to_os_string();
    s.push(".lock");
    let f = open_private_as(Path::new(&s), true).ok()?;
    let gui = GUI_TID.load(Ordering::Relaxed);
    let wait = if gui != 0 && gui == os_tid() {
        Duration::ZERO
    } else {
        LOCK_WAIT
    };
    let started = Instant::now();
    loop {
        match f.try_lock() {
            Ok(()) => return Some(f),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                if !LOCK_NOTED.swap(true, Ordering::Relaxed) {
                    log::warn!(
                        target: "diag",
                        "the log folder's lock could not be had ({e}): written without it (rotation may race)"
                    );
                }
                return None;
            }
        }
    }
}

/// `path` -> `path.1` -> ... -> `path.<keep-1>` (the oldest is overwritten;
/// a name that is a link is left alone).
// gui-worker: the log writer's and init's
pub(crate) fn rotate(path: &Path, keep: usize) {
    let name = |i: usize| -> PathBuf {
        if i == 0 {
            path.to_path_buf()
        } else {
            let mut s = path.as_os_str().to_os_string();
            s.push(format!(".{i}"));
            PathBuf::from(s)
        }
    };
    let plain = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_file());
    if keep <= 1 {
        if plain(path) {
            let _ = fs::remove_file(path);
        }
        return;
    }
    for i in (1..keep).rev() {
        let from = name(i - 1);
        if plain(&from) {
            let _ = fs::rename(&from, name(i));
        }
    }
}

// ---------------------------------------------------------------- time

/// `2026-12-10 09:16:26 +0100` (with `.123` milliseconds when asked).
fn timestamp(t: SystemTime, millis: bool) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let off = utc_offset(secs);
    let (y, mo, da, h, mi, s) = civil(secs + off);
    let sign = if off < 0 { '-' } else { '+' };
    let a = off.unsigned_abs();
    let ms = if millis {
        format!(".{:03}", d.subsec_millis())
    } else {
        String::new()
    };
    format!(
        "{y:04}-{mo:02}-{da:02} {h:02}:{mi:02}:{s:02}{ms} {sign}{:02}{:02}",
        a / 3600,
        a % 3600 / 60
    )
}

/// Seconds since 1970 -> (year, month, day, hour, minute, second), UTC.
fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

#[cfg(unix)]
fn utc_offset(secs: i64) -> i64 {
    let t = secs as libc::time_t;
    // SAFETY: localtime_r writes only into `tm`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff as i64
        }
    }
}

#[cfg(windows)]
fn utc_offset(_secs: i64) -> i64 {
    platform::utc_offset()
}

#[cfg(not(any(unix, windows)))]
fn utc_offset(_secs: i64) -> i64 {
    0
}

fn uptime(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

// ---------------------------------------------------------------- the log

enum Msg {
    Line(SystemTime, String),
    Flush(SyncSender<()>),
}

struct Logger {
    tx: SyncSender<Msg>,
    own: Vec<&'static str>,
    debug: bool,
}

fn level_allowed(level: log::Level, target: &str, own: &[&str], debug: bool) -> bool {
    let mine = target == "diag"
        || own.is_empty()
        || own.iter().any(|o| {
            target == *o || (target.starts_with(o) && target[o.len()..].starts_with("::"))
        });
    let limit = match (mine, debug) {
        (true, true) => log::Level::Debug,
        (true, false) | (false, true) => log::Level::Info,
        (false, false) => log::Level::Warn,
    };
    level <= limit
}

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        level_allowed(m.level(), m.target(), &self.own, self.debug)
    }

    fn log(&self, r: &log::Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let mut line = String::with_capacity(96);
        let _ = write!(line, "{:<5} {}: {}", r.level(), r.target(), r.args());
        cut(&mut line, LINE_MAX);
        line.push('\n');
        if self
            .tx
            .try_send(Msg::Line(SystemTime::now(), line))
            .is_err()
        {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn flush(&self) {
        flush();
    }
}

/// Cuts `s` to at most `max` bytes, on a character boundary.
fn cut(s: &mut String, max: usize) {
    if s.len() > max {
        let mut i = max;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
    }
}

// gui-worker: the log writer thread
fn write_log(rx: Receiver<Msg>, mut file: RotatingFile, mut echo: bool, home: Option<String>) {
    for msg in rx {
        // (a panic here never ends the writer: the next line is written)
        let step = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match msg {
            Msg::Line(t, line) => {
                let stamp = timestamp(t, true);
                let dropped = DROPPED.swap(0, Ordering::Relaxed);
                if dropped > 0 {
                    file.write(&format!(
                        "{stamp} WARN  diag: {dropped} log lines dropped (the queue was full)\n"
                    ));
                }
                // (the home folder as `~`, in every crate's lines)
                let full = scrub_with(&format!("{stamp} {line}"), home.as_deref());
                file.write(&full);
                // (a closed terminal or pipe - `--debug | head` - ends the
                // echo, never the log)
                if echo && std::io::stderr().lock().write_all(full.as_bytes()).is_err() {
                    echo = false;
                }
            }
            Msg::Flush(ack) => {
                file.flush();
                let _ = ack.send(());
            }
        }));
        let _ = step;
    }
}

/// A file that moves to `.1` ... once it passes its size.
struct RotatingFile {
    path: PathBuf,
    max: u64,
    keep: usize,
    file: Option<File>,
}

impl RotatingFile {
    fn new(path: PathBuf, max: u64, keep: usize) -> RotatingFile {
        let mut r = RotatingFile {
            path,
            max,
            keep,
            file: None,
        };
        r.open();
        r
    }

    fn open(&mut self) {
        self.file = open_private(&self.path).ok();
    }

    /// Whether the file held open is still the one at the path (another
    /// instance of the tool may have rotated it away).
    // gui-worker: the log writer's
    fn current(&self) -> bool {
        let Some(f) = &self.file else { return false };
        match (fs::symlink_metadata(&self.path), f.metadata()) {
            (Ok(a), Ok(b)) => identity(&a) == identity(&b),
            _ => false,
        }
    }

    fn size(&self) -> u64 {
        self.file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.len())
    }

    /// Appends `text`; rotates first when the file at the path (whoever
    /// wrote it) would pass its size - under a lock between processes, the
    /// size looked at again once the lock is held.
    fn write(&mut self, text: &str) {
        let len = text.len() as u64;
        if !self.current() {
            self.open();
        }
        if self.file.is_some() && self.size() > 0 && self.size() + len > self.max {
            let lock = lock_file(&self.path);
            if !self.current() {
                self.open();
            }
            if self.size() > 0 && self.size() + len > self.max {
                self.file = None;
                rotate(&self.path, self.keep);
                self.open();
            }
            drop(lock);
        }
        if let Some(f) = &mut self.file {
            let _ = f.write_all(text.as_bytes());
        }
    }

    fn flush(&mut self) {
        if let Some(f) = &mut self.file {
            let _ = f.flush();
        }
    }
}

// ---------------------------------------------------------------- crash.log

/// Appends `text` to `path`, first moving it to `path.1` once it passes
/// `max` - under the lock between processes, so two instances never rotate
/// one after the other over a full `.1`.
// gui-worker: the diag thread's, a panic's and init's (before the window)
#[cfg(test)]
fn append_capped(path: &Path, text: &str, max: u64) {
    append_capped_with(path, text, max, None);
}

/// [`append_capped`] with a header: `Some((header, written))` puts `header`
/// in front of `text` when it was not written yet, and again when this very
/// call rotated the file (the new file starts with the header of the run,
/// not with an entry without it). Returns (the write worked, the header went
/// in with it).
// gui-worker: as append_capped
fn append_capped_with(
    path: &Path,
    text: &str,
    max: u64,
    header: Option<(&str, bool)>,
) -> (bool, bool) {
    let lock = lock_file(path);
    let mut due = header.is_some_and(|(_, written)| !written);
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() > max) {
        rotate(path, 2);
        due = header.is_some();
    }
    let mut ok = false;
    if let Ok(mut f) = open_private(path) {
        ok = match header {
            Some((h, _)) if due => f.write_all(format!("{h}{text}").as_bytes()).is_ok(),
            _ => f.write_all(text.as_bytes()).is_ok(),
        };
    }
    drop(lock);
    (ok, ok && due)
}

/// Appends to crash.log (moved to crash.log.1 once it passes its size).
// gui-worker: the diag thread's, a panic's and init's (before the window)
fn append_crash(text: &str) {
    let Some(st) = STATE.get() else { return };
    // (a panic in the middle of a dump: waits for it, a while)
    let started = Instant::now();
    let _guard = loop {
        match CRASH_LOCK.try_lock() {
            Ok(g) => break Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => break Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                if started.elapsed() > Duration::from_secs(2) {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };
    let header = lock(&CRASH_HEADER).clone();
    let written = HEADER_DONE.load(Ordering::Acquire);
    let (_, with_header) = append_capped_with(
        &st.crash,
        text,
        CRASH_FILE_MAX,
        header.as_deref().map(|h| (h, written)),
    );
    if with_header {
        HEADER_DONE.store(true, Ordering::Release);
    }
}

fn platform_name() -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    match platform::release() {
        Some(r) => format!("{os} {arch} ({r})"),
        None => format!("{os} {arch}"),
    }
}

fn write_header(on_demand: bool) {
    let Some(st) = STATE.get() else { return };
    let pid = std::process::id();
    let mut out = format!(
        "--- {} {}, pid {pid}, started {}, {} ---\n",
        st.tool,
        st.version,
        timestamp(SystemTime::now(), false),
        platform_name()
    );
    if on_demand {
        out.push_str(&platform::hint(st.tool, pid));
        out.push('\n');
    }
    fatal::set_header(&out);
    *lock(&CRASH_HEADER) = Some(out);
}

fn install_panic_hook() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write_panic(info);
        before(info);
    }));
}

fn payload_text(p: &(dyn std::any::Any + Send), full: bool, home: Option<&str>) -> String {
    let text = p
        .downcast_ref::<&str>()
        .map(|s| ("a &str", s.to_string()))
        .or_else(|| p.downcast_ref::<String>().map(|s| ("a String", s.clone())));
    match (text, full) {
        (Some((_, t)), true) => {
            let mut t = scrub_with(&t, home);
            cut(&mut t, PANIC_TEXT_MAX);
            t
        }
        (Some((kind, _)), false) => format!("({kind} payload; its text is not written)"),
        (None, _) => "(a payload that is no text)".into(),
    }
}

fn write_panic(info: &std::panic::PanicHookInfo<'_>) {
    let Some(st) = STATE.get() else { return };
    exit::PANICKED.store(true, Ordering::Release);
    let t = std::thread::current();
    let name = t.name().unwrap_or("unnamed").to_string();
    let tid = os_tid();
    let mut out = format!(
        "=== {} {}: panic in thread \"{name}\" ({tid}), pid {}, {} ===\n",
        st.tool,
        st.version,
        std::process::id(),
        timestamp(SystemTime::now(), false)
    );
    let place = info
        .location()
        .map(|l| format!("{}:{}:{}", scrub(l.file()), l.line(), l.column()))
        .unwrap_or_else(|| "unknown".into());
    let _ = writeln!(out, "at {place}");
    let _ = writeln!(
        out,
        "message: {}",
        payload_text(info.payload(), st.panic_text, st.home.as_deref())
    );
    if let Some(line) = mine().and_then(|c| phases_line(&c.snapshot(), now_ms())) {
        let _ = writeln!(out, "{line}");
    }
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    let raw = if bt.lines().any(|l| l.contains("::")) {
        Vec::new()
    } else {
        platform::capture_here()
    };
    out.push_str("backtrace:\n");
    out.push_str(&scrub(&bt));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !raw.is_empty() {
        out.push_str("frames (module+offset):\n");
        let mods = platform::modules();
        write_frames(&mut out, &raw, &mods);
    }
    out.push_str("=== end of panic ===\n");
    append_crash(&out);
    log::error!(target: "diag", "panic in thread \"{name}\" at {place}; written to crash.log");
}

// ---------------------------------------------------------------- breadcrumbs

/// One thread's breadcrumbs: written by the thread, read by the diag thread
/// under a sequence lock (no stop, no lock of the thread's).
struct Crumbs {
    tid: u64,
    name: String,
    seq: AtomicUsize,
    depth: AtomicUsize,
    ptr: [AtomicUsize; CRUMBS],
    len: [AtomicUsize; CRUMBS],
    since: [AtomicU64; CRUMBS],
    /// One of ours: a dump may interrupt it for its stack (Linux; the
    /// other platforms do not read these three).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ours: AtomicBool,
    /// A `kill -USR1` dump may interrupt it (SIGUSR2) for its stack: the
    /// GUI thread, and threads registered with
    /// [`register_thread_interruptible`] - their blocking calls must take
    /// EINTR.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    interruptible: AtomicBool,
    /// Its stack (Linux): the most a dump copies.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    stack_lo: AtomicUsize,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    stack_hi: AtomicUsize,
    /// When the thread started (Linux: /proc's start time), so that a tid
    /// used again by another thread is never taken for this one.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    started: AtomicU64,
}

struct Snapshot {
    phases: Vec<(&'static str, u64)>,
    deeper: usize,
}

impl Crumbs {
    fn new() -> Crumbs {
        Crumbs {
            tid: os_tid(),
            name: std::thread::current().name().unwrap_or("").to_string(),
            seq: AtomicUsize::new(0),
            depth: AtomicUsize::new(0),
            ptr: std::array::from_fn(|_| AtomicUsize::new(0)),
            len: std::array::from_fn(|_| AtomicUsize::new(0)),
            since: std::array::from_fn(|_| AtomicU64::new(0)),
            ours: AtomicBool::new(false),
            interruptible: AtomicBool::new(false),
            stack_lo: AtomicUsize::new(0),
            stack_hi: AtomicUsize::new(0),
            started: AtomicU64::new(0),
        }
    }

    fn mark_ours(&self) {
        if !self.ours.load(Ordering::Relaxed) {
            let (lo, hi) = platform::stack_bounds();
            self.stack_lo.store(lo, Ordering::Relaxed);
            self.stack_hi.store(hi, Ordering::Relaxed);
            self.started
                .store(platform::thread_start(self.tid), Ordering::Relaxed);
            self.ours.store(true, Ordering::Release);
        }
    }

    fn write(&self, f: impl FnOnce()) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        f();
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    fn push(&self, name: &'static str) {
        let d = self.depth.load(Ordering::Relaxed);
        self.write(|| {
            if d < CRUMBS {
                self.ptr[d].store(name.as_ptr() as usize, Ordering::Relaxed);
                self.len[d].store(name.len(), Ordering::Relaxed);
                self.since[d].store(now_ms(), Ordering::Relaxed);
            }
            self.depth.store(d + 1, Ordering::Relaxed);
        });
    }

    fn pop(&self) {
        let d = self.depth.load(Ordering::Relaxed);
        self.write(|| self.depth.store(d.saturating_sub(1), Ordering::Relaxed));
    }

    fn snapshot(&self) -> Snapshot {
        for _ in 0..1000 {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let depth = self.depth.load(Ordering::Relaxed);
            let n = depth.min(CRUMBS);
            let mut raw = [(0usize, 0usize, 0u64); CRUMBS];
            for (i, r) in raw.iter_mut().enumerate().take(n) {
                *r = (
                    self.ptr[i].load(Ordering::Relaxed),
                    self.len[i].load(Ordering::Relaxed),
                    self.since[i].load(Ordering::Relaxed),
                );
            }
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) != s1 {
                continue;
            }
            let phases = raw[..n]
                .iter()
                .map(|&(p, l, t)| {
                    // SAFETY: a consistent snapshot (the sequence did not move)
                    // of a pointer and length taken from a &'static str.
                    let s = unsafe {
                        std::str::from_utf8_unchecked(std::slice::from_raw_parts(p as *const u8, l))
                    };
                    (s, t)
                })
                .collect();
            return Snapshot {
                phases,
                deeper: depth - n,
            };
        }
        Snapshot {
            phases: Vec::new(),
            deeper: 0,
        }
    }
}

static REGISTRY: Mutex<Vec<Weak<Crumbs>>> = Mutex::new(Vec::new());

/// The calling thread's breadcrumbs; when the thread ends, it stops being
/// one of ours at once (a dump that still holds its record never signals
/// its tid, which another thread may get).
struct Mine(Arc<Crumbs>);

impl Drop for Mine {
    fn drop(&mut self) {
        self.0.ours.store(false, Ordering::Release);
    }
}

thread_local! {
    static MINE: Mine = {
        let c = Arc::new(Crumbs::new());
        let mut r = lock(&REGISTRY);
        r.retain(|w| w.strong_count() > 0);
        r.push(Arc::downgrade(&c));
        Mine(c)
    };
}

fn mine() -> Option<Arc<Crumbs>> {
    MINE.try_with(|m| Arc::clone(&m.0)).ok()
}

fn registry() -> HashMap<u64, Arc<Crumbs>> {
    lock(&REGISTRY)
        .iter()
        .filter_map(Weak::upgrade)
        .map(|c| (c.tid, c))
        .collect()
}

/// A breadcrumb, shown in every dump while it lives.
#[must_use = "the phase lasts as long as the guard"]
pub struct Phase {
    _not_send: PhantomData<*const ()>,
}

/// Marks what the calling thread does now ("layout file list") until the
/// guard drops: every dump shows it. A few atomic stores.
pub fn phase(name: &'static str) -> Phase {
    let _ = MINE.try_with(|c| c.0.push(name));
    Phase {
        _not_send: PhantomData,
    }
}

/// [`phase`] without a guard (a library's own guard calls the pair).
pub fn phase_enter(name: &'static str) {
    let _ = MINE.try_with(|c| c.0.push(name));
}

/// Ends the newest [`phase_enter`].
pub fn phase_leave() {
    let _ = MINE.try_with(|c| c.0.pop());
}

impl Drop for Phase {
    fn drop(&mut self) {
        let _ = MINE.try_with(|c| c.0.pop());
    }
}

fn phases_line(s: &Snapshot, now: u64) -> Option<String> {
    let (_, since) = s.phases.last()?;
    let names: Vec<&str> = s.phases.iter().map(|(n, _)| *n).collect();
    let deeper = if s.deeper > 0 {
        format!(" (+{} deeper)", s.deeper)
    } else {
        String::new()
    };
    Some(format!(
        "    phases: {}{deeper} ({:.1} s)",
        names.join(" > "),
        now.saturating_sub(*since) as f64 / 1000.0
    ))
}

// ---------------------------------------------------------------- frames, watchdog

static GUI_TID: AtomicU64 = AtomicU64::new(0);
static FRAME_DEPTH: AtomicUsize = AtomicUsize::new(0);
static FRAMES_BEGUN: AtomicU64 = AtomicU64::new(0);
static FRAMES_ENDED: AtomicU64 = AtomicU64::new(0);
static LAST_BEGIN: AtomicU64 = AtomicU64::new(0);
static LAST_END: AtomicU64 = AtomicU64::new(0);

/// A frame of the GUI thread, until the guard drops.
#[must_use = "the frame lasts as long as the guard"]
pub struct Frame {
    _phase: Phase,
}

/// Called by the GUI thread at the start of every frame (eframe 0.37:
/// `App::logic` and `App::ui`); the frame lasts until the guard drops. The
/// first caller is the GUI thread. The watchdog watches these.
pub fn heartbeat() -> Frame {
    let tid = MINE
        .try_with(|c| {
            c.0.mark_ours();
            c.0.interruptible.store(true, Ordering::Relaxed);
            c.0.tid
        })
        .unwrap_or(0);
    let _ = GUI_TID.compare_exchange(0, tid, Ordering::Relaxed, Ordering::Relaxed);
    // (the begin's time first, then the depth with Release: a watchdog that
    // sees the depth (Acquire) sees this begin, never the one before)
    LAST_BEGIN.store(now_ms(), Ordering::Relaxed);
    FRAME_DEPTH.fetch_add(1, Ordering::Release);
    FRAMES_BEGUN.fetch_add(1, Ordering::Release);
    Frame {
        _phase: phase("frame"),
    }
}

/// Marks the calling thread as one of the tool's own: a dump lists it with
/// its phases and the kernel's view, under its full name - it is never
/// interrupted (its blocking calls need not take EINTR). Threads of
/// libraries are only listed; the GUI thread is marked by [`heartbeat`].
pub fn register_thread() {
    fatal::ensure_altstack();
    let _ = MINE.try_with(|c| c.0.mark_ours());
}

/// As [`register_thread`], and a `kill -USR1` dump (Linux) also interrupts
/// it with SIGUSR2 for its stack. Only for a thread whose every blocking
/// call retries on EINTR: std's and crossbeam's waits, file reads and
/// sleeps do; raw `poll`/`epoll_wait`, `select`, and socket reads with a
/// timeout (`SO_RCVTIMEO`) return EINTR to the caller (signal(7)).
pub fn register_thread_interruptible() {
    fatal::ensure_altstack();
    let _ = MINE.try_with(|c| {
        c.0.mark_ours();
        c.0.interruptible.store(true, Ordering::Release);
    });
}

static GUI_CLOSED: AtomicBool = AtomicBool::new(false);

/// The window has closed (eframe: `App::on_exit`, and after `run_native`
/// returns): the watchdog stops watching - a slow exit is no stall.
pub fn gui_closed() {
    GUI_CLOSED.store(true, Ordering::Release);
}

/// Frames begun so far: for a tool's test that its window calls
/// [`heartbeat`].
pub fn frames() -> u64 {
    FRAMES_BEGUN.load(Ordering::Acquire)
}

impl Drop for Frame {
    fn drop(&mut self) {
        LAST_END.store(now_ms(), Ordering::Relaxed);
        FRAMES_ENDED.fetch_add(1, Ordering::Release);
        FRAME_DEPTH.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug)]
struct Gui {
    now: u64,
    seen: bool,
    /// The window has closed: nothing is watched any more.
    closed: bool,
    depth: usize,
    begun: u64,
    ended: u64,
    last_begin: u64,
    last_end: u64,
    waker: bool,
    /// The GUI thread waits for events in its event loop (the system's
    /// view, asked only while the requests are spaced out): `Some(false)`
    /// is a thread that runs or blocks somewhere else, `None` unknown.
    parked: Option<bool>,
}

impl Gui {
    fn read(waker: bool, probe: bool) -> Gui {
        // (the counters with Acquire before the times they publish)
        let depth = FRAME_DEPTH.load(Ordering::Acquire);
        let begun = FRAMES_BEGUN.load(Ordering::Acquire);
        let ended = FRAMES_ENDED.load(Ordering::Acquire);
        Gui {
            now: now_ms(),
            seen: GUI_TID.load(Ordering::Relaxed) != 0,
            closed: GUI_CLOSED.load(Ordering::Acquire),
            depth,
            begun,
            ended,
            last_begin: LAST_BEGIN.load(Ordering::Relaxed),
            last_end: LAST_END.load(Ordering::Relaxed),
            waker,
            parked: if probe {
                platform::waits_for_events(GUI_TID.load(Ordering::Relaxed))
            } else {
                None
            },
        }
    }
}

#[derive(Debug, PartialEq)]
enum Act {
    Nothing,
    /// Ask the window for a frame.
    Poke,
    /// A stall: write a dump (false: only a warning, a dump was written a
    /// short while ago).
    Stall(String, bool),
    /// Frames again after a stall of this many ms.
    Recovered(u64),
}

struct Watch {
    limit: u64,
    ping: Option<(u64, u64)>,
    /// A window at rest is asked for a frame this long after its last one:
    /// the limit while it is in use, doubled by every answered request,
    /// up to IDLE_PING_MAX.
    every: u64,
    /// The frames begun when the window was last asked for one (more than
    /// OWN_FRAMES since: it is in use).
    asked: Option<u64>,
    /// Ticks in a row that found the idle GUI thread outside its wait.
    busy: u32,
    /// The last request came ahead of its time (the thread was outside
    /// its wait): for the log.
    ahead: bool,
    stalled: Option<(u64, u64)>,
    last_dump: Option<u64>,
    /// The whole process was stopped (Ctrl+Z, a debugger, a paused VM) until
    /// this time: nothing before it counts as waiting.
    resumed_at: u64,
}

impl Watch {
    fn new(limit: Duration) -> Watch {
        Watch {
            limit: limit.as_millis() as u64,
            ping: None,
            every: limit.as_millis() as u64,
            asked: None,
            busy: 0,
            ahead: false,
            stalled: None,
            last_dump: None,
            resumed_at: 0,
        }
    }

    /// The requests are spaced out: the tick wants the system's view of
    /// the GUI thread ([`Gui::parked`]).
    fn probing(&self) -> bool {
        self.every > self.limit && self.ping.is_none() && self.stalled.is_none()
    }

    /// The process was frozen: the clock went on, the GUI thread did not
    /// get to run - that is no stall.
    fn resumed(&mut self, now: u64) {
        self.resumed_at = now;
        self.ping = None;
    }

    fn tick(&mut self, g: Gui) -> Act {
        if g.closed {
            self.stalled = None;
            self.ping = None;
            return Act::Nothing;
        }
        if !g.seen {
            return Act::Nothing;
        }
        if let Some((since, ended)) = self.stalled {
            if g.ended > ended {
                self.stalled = None;
                self.ping = None;
                return Act::Recovered(g.now.saturating_sub(since));
            }
            return Act::Nothing;
        }
        let begin = g.last_begin.max(self.resumed_at);
        let end = g.last_end.max(self.resumed_at);
        // (a request answered: the next one comes later)
        if let Some((_, begun)) = self.ping
            && g.begun > begun
        {
            self.ping = None;
            self.busy = 0;
            let most = (IDLE_PING_MAX.as_millis() as u64).max(self.limit);
            self.every = self.every.saturating_mul(2).min(most);
        }
        // (more frames since the last request than a request brings -
        // input, an animation: in use again)
        if self
            .asked
            .is_none_or(|a| g.begun.saturating_sub(a) > OWN_FRAMES)
        {
            self.every = self.limit;
        }
        if g.depth > 0 {
            self.ping = None;
            self.busy = 0;
            let open = g.now.saturating_sub(begin);
            if open >= self.limit {
                return self.stall(
                    g,
                    begin,
                    format!("a frame has been running for {:.1} s", open as f64 / 1000.0),
                );
            }
            return Act::Nothing;
        }
        // (between frames: a frame is asked for after the limit - not
        // sooner: an idle window's extra frame costs - and one that has not
        // come a limit later is a stall)
        if let Some((at, _)) = self.ping {
            let quiet = g.now.saturating_sub(end);
            if g.now.saturating_sub(at) >= self.limit {
                return self.stall(
                    g,
                    end,
                    format!(
                        "no frame for {:.1} s, one asked for was not drawn",
                        quiet as f64 / 1000.0
                    ),
                );
            }
            return Act::Nothing;
        }
        if !g.waker {
            return Act::Nothing;
        }
        let quiet = g.now.saturating_sub(end);
        // (a window at rest is asked less often; a GUI thread that is not
        // in its wait for events all the same - it runs, or blocks in
        // something else - is asked at once: a hang between frames is
        // found as soon as in a window in use)
        if g.parked == Some(false) && quiet >= self.limit {
            self.busy += 1;
        } else {
            self.busy = 0;
        }
        if quiet >= self.every || self.busy >= BUSY_TICKS {
            self.ahead = quiet < self.every;
            self.busy = 0;
            self.ping = Some((g.now, g.begun));
            self.asked = Some(g.begun);
            return Act::Poke;
        }
        Act::Nothing
    }

    fn stall(&mut self, g: Gui, since: u64, why: String) -> Act {
        self.stalled = Some((since, g.ended));
        self.ping = None;
        let every = STALL_DUMP_EVERY.as_millis() as u64;
        let dump = self
            .last_dump
            .is_none_or(|t| g.now.saturating_sub(t) >= every);
        if dump {
            self.last_dump = Some(g.now);
        }
        Act::Stall(why, dump)
    }
}

/// A gap between two of the diag thread's ticks this long means the whole
/// process was stopped.
const FROZEN_MS: u128 = 2_000;
/// `kill -USR1` more often than this gives one dump.
const USR1_EVERY: Duration = Duration::from_secs(1);

/// Runs `f`, and survives its panic (written by the panic hook): the diag
/// thread never ends.
fn guarded(f: impl FnOnce()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
}

fn diag_thread(stall: Option<Duration>) {
    platform::diag_thread_start();
    let mut watch = stall.map(Watch::new);
    let mut last_usr1: Option<Instant> = None;
    // (a kill -USR1 within a second of the last dump: written when the
    // second is over, not dropped)
    let mut usr1_pending = false;
    let mut tick = Instant::now();
    let mut missed = 0u128;
    let mut beat = exit::Beat::new(HEARTBEAT);
    let mut chore = Instant::now();
    loop {
        usr1_pending |= platform::wait(TICK_MS);
        guarded(|| beat.tick());
        if chore.elapsed() >= HOUSEKEEPING {
            chore = Instant::now();
            let f = *lock(&HOUSEKEEPER);
            if let Some(f) = f {
                guarded(f);
            }
        }
        let mut gap = tick.elapsed().as_millis().max(std::mem::take(&mut missed));
        let dumps = Instant::now();
        if usr1_pending && last_usr1.is_none_or(|t| t.elapsed() >= USR1_EVERY) {
            usr1_pending = false;
            last_usr1 = Some(Instant::now());
            guarded(|| dump(platform::TRIGGER_NAME, Scope::All));
        }
        let asked = std::mem::take(&mut *lock(&REQUESTS));
        for reason in asked {
            guarded(|| dump(&reason, Scope::All));
        }
        // (a stop during a long dump is a gap too)
        let took = dumps.elapsed().as_millis();
        if took > FROZEN_MS {
            gap = gap.max(took);
        }
        if let Some(w) = watch.as_mut() {
            if gap > FROZEN_MS {
                w.resumed(now_ms());
                log::info!(
                    target: "diag",
                    "the process was stopped for {:.1} s (no stall)",
                    gap as f64 / 1000.0
                );
            }
            let looked = Instant::now();
            let mut dumped = true;
            guarded(|| dumped = watch_tick(w));
            // (a stop that fell into the look itself: said at the next
            // tick - a busy machine leaves this thread anywhere)
            let took = looked.elapsed().as_millis();
            if !dumped && took > FROZEN_MS {
                missed = took;
            }
        }
        // (a gap is measured over the wait and the look, never over a dump)
        tick = Instant::now();
    }
}

/// Whether it wrote a dump (which may take long by itself).
fn watch_tick(w: &mut Watch) -> bool {
    #[cfg(test)]
    std::thread::sleep(Duration::from_millis(
        tests::LOOK_PAUSE_MS.swap(0, Ordering::Relaxed),
    ));
    let waker = lock(&WAKER).is_some();
    match w.tick(Gui::read(waker, w.probing())) {
        Act::Nothing => {}
        Act::Poke => {
            log::debug!(
                target: "diag",
                "asked the window for a frame ({}; at rest the next one {} s after its last)",
                if w.ahead {
                    "its thread is not waiting for events"
                } else {
                    "nothing drawn for a while"
                },
                w.every / 1000
            );
            if let Some(tx) = STATE.get().and_then(|s| s.wake.as_ref()) {
                let _ = tx.try_send(());
            }
        }
        Act::Stall(why, true) => {
            log::warn!(target: "diag", "the GUI thread is stalled ({why}); thread dump written to crash.log");
            let gui = GUI_TID.load(Ordering::Relaxed);
            dump(&format!("GUI stall: {why}"), Scope::Gui(gui));
            return true;
        }
        Act::Stall(why, false) => {
            log::warn!(target: "diag", "the GUI thread is stalled ({why}); no dump, one was written less than 10 minutes ago");
        }
        Act::Recovered(ms) => {
            log::info!(target: "diag", "the GUI thread answers again, after {:.1} s", ms as f64 / 1000.0);
        }
    }
    false
}

// ---------------------------------------------------------------- the dump

/// Which threads a dump may interrupt for their stacks (Linux).
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Scope {
    /// Every thread of ours.
    All,
    /// Only this one (the watchdog's: the stalled GUI thread).
    Gui(u64),
}

/// One thread in a dump.
struct ThreadDump {
    id: u64,
    name: String,
    state: String,
    frames: Result<Vec<usize>, &'static str>,
}

fn gui_summary(now: u64) -> String {
    let tid = GUI_TID.load(Ordering::Relaxed);
    if tid == 0 {
        return "GUI thread: no frame yet".into();
    }
    let begun = FRAMES_BEGUN.load(Ordering::Acquire);
    let secs = |t: u64| now.saturating_sub(t) as f64 / 1000.0;
    if FRAME_DEPTH.load(Ordering::Relaxed) > 0 {
        format!(
            "GUI thread {tid}: inside a frame for {:.1} s (frames {begun})",
            secs(LAST_BEGIN.load(Ordering::Relaxed))
        )
    } else {
        format!(
            "GUI thread {tid}: between frames, the last one ended {:.1} s ago (frames {begun})",
            secs(LAST_END.load(Ordering::Relaxed))
        )
    }
}

fn dump(reason: &str, scope: Scope) {
    let Some(st) = STATE.get() else { return };
    // (the tests' way to make a dump panic: the diag thread must go on)
    #[cfg(test)]
    if reason == tests::PANIC_REASON {
        panic!("a test's panic inside a dump");
    }
    let crumbs = registry();
    let gui = GUI_TID.load(Ordering::Relaxed);
    // (one list of the loaded objects for the whole dump: the walk and the
    // names are made from the same one)
    let mods = platform::modules();
    let mut threads = platform::threads(scope, &crumbs, &mods);
    if threads.is_empty() {
        // (no list of the system's: the threads that left breadcrumbs)
        threads = crumbs
            .values()
            .map(|c| ThreadDump {
                id: c.tid,
                name: c.name.clone(),
                state: String::new(),
                frames: Err("no stacks on this platform"),
            })
            .collect();
    }
    threads.sort_by_key(|t| (gui == 0 || t.id != gui, t.id));
    let now = now_ms();
    let mut out = String::with_capacity(4096 + threads.len() * 512);
    let _ = writeln!(
        out,
        "=== {} {}: thread dump ({reason}), pid {}, {}, up {} ===",
        st.tool,
        st.version,
        std::process::id(),
        timestamp(SystemTime::now(), false),
        uptime(now)
    );
    let _ = writeln!(out, "{}", gui_summary(now));
    let _ = writeln!(out, "{} threads", threads.len());
    for t in &threads {
        let c = crumbs.get(&t.id);
        let name = match c {
            Some(c) if !c.name.is_empty() => c.name.as_str(),
            _ => t.name.as_str(),
        };
        let mark = if gui != 0 && t.id == gui {
            " [GUI]"
        } else {
            ""
        };
        let state = if t.state.is_empty() {
            String::new()
        } else {
            format!(" {}", t.state)
        };
        let _ = writeln!(out, "--- thread {} \"{name}\"{mark}{state}", t.id);
        if let Some(line) = c.and_then(|c| phases_line(&c.snapshot(), now)) {
            let _ = writeln!(out, "{line}");
        }
        match &t.frames {
            Ok(f) if f.is_empty() => out.push_str("    (no frames)\n"),
            Ok(f) => write_frames(&mut out, f, &mods),
            Err(why) => {
                let _ = writeln!(out, "    ({why})");
            }
        }
    }
    out.push_str("=== end of thread dump ===\n");
    append_crash(&out);
    log::info!(target: "diag", "thread dump ({reason}) written to crash.log");
}

fn write_frames(out: &mut String, frames: &[usize], mods: &platform::Mods) {
    for (i, ip) in frames.iter().enumerate() {
        let _ = writeln!(
            out,
            "    #{i:<2} {ip:#018x} {}",
            platform::describe(mods, *ip, i > 0)
        );
    }
}

/// The calling thread's id as the system shows it (Linux: the tid of
/// /proc; macOS: the thread id of `THREAD_IDENTIFIER_INFO`; Windows: the
/// thread id).
fn os_tid() -> u64 {
    platform::tid()
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

// ---------------------------------------------------------------- exit

/// How a run ends: an "exited normally" line (so that a log without one
/// means killed - the OOM killer, `kill -9` - or crashed), a `running.<pid>`
/// marker file that a clean exit removes (the next start reports a stale
/// one), and a heartbeat of the resident memory.
mod exit {
    use super::*;

    static EXIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    static NORMAL: AtomicBool = AtomicBool::new(false);
    static FINISHED: AtomicBool = AtomicBool::new(false);
    /// A panic was written (its entry is the account of how the run ended).
    pub static PANICKED: AtomicBool = AtomicBool::new(false);
    static MARKER: Mutex<Option<PathBuf>> = Mutex::new(None);
    /// The process that started diag (a forked child that exits is not its end).
    static START_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    /// The marker's path for a signal handler (NUL-terminated).
    #[cfg(unix)]
    static MARKER_RAW: std::sync::atomic::AtomicPtr<libc::c_char> =
        std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

    pub const MARKER_PREFIX: &str = "running.";

    /// When the process started, in the system's clock ticks since boot
    /// (Linux: field 22 of /proc/<pid>/stat); 0 where it cannot be read.
    pub fn start_ticks(pid: u32) -> u64 {
        #[cfg(target_os = "linux")]
        {
            fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|s| {
                    let (_, rest) = s.rsplit_once(')')?;
                    rest.split_whitespace().nth(19)?.parse().ok()
                })
                .unwrap_or(0)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            0
        }
    }

    fn alive(pid: u32) -> bool {
        #[cfg(unix)]
        {
            if pid == 0 || pid > i32::MAX as u32 {
                return false;
            }
            // SAFETY: signal 0 only tests.
            let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
            r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            true
        }
    }

    /// At start: reports the runs before that never ended cleanly, writes
    /// this run's marker, registers the exit hook.
    pub fn start(st: &State) {
        let pid = std::process::id();
        START_PID.store(pid, Ordering::Release);
        let mut stale = Vec::new();
        if let Ok(rd) = fs::read_dir(&st.dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let Some(old) = name
                    .strip_prefix(MARKER_PREFIX)
                    .and_then(|n| n.parse::<u32>().ok())
                else {
                    continue;
                };
                if old == pid || stale.len() >= 8 {
                    continue;
                }
                let path = e.path();
                if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                    continue;
                }
                let text = fs::read_to_string(&path).unwrap_or_default();
                let (mut ticks, mut started, mut version) = (0u64, String::new(), String::new());
                for l in text.lines() {
                    if let Some(v) = l.strip_prefix("ticks ") {
                        ticks = v.trim().parse().unwrap_or(0);
                    } else if let Some(v) = l.strip_prefix("started ") {
                        started = v.trim().to_string();
                    } else if let Some(v) = l.strip_prefix("version ") {
                        version = v.trim().to_string();
                    }
                }
                // still running (another instance), unless the pid is a
                // newer process's
                if alive(old) && (ticks == 0 || start_ticks(old) == ticks) {
                    continue;
                }
                let _ = fs::remove_file(&path);
                stale.push((old, version, started));
            }
        }
        for (old, version, started) in &stale {
            let started = if started.is_empty() {
                "at an unknown time"
            } else {
                started
            };
            let text = format!(
                "=== {} {}: the previous run (pid {old}, {version}, started {started}) ended without a clean exit (killed or crashed) ===\n\
                 No \"exited normally\" line and no marker removal: the process was killed (the out-of-memory killer, kill -9, a power loss) or died in a way no handler saw.\n\
                 A fatal signal in this process leaves its own entry above when it could be written. The kernel's view:\n\
                 \x20   journalctl -k -b | grep -iE 'axross|segfault|traps:|out of memory|oom|Killed process'   (or: sudo dmesg | grep -iE ...)\n\
                 === end ===\n",
                st.tool, st.version
            );
            append_crash(&text);
            log::warn!(
                target: "diag",
                "the previous run (pid {old}, {version}, started {started}) ended without a clean exit (killed or crashed); see crash.log"
            );
        }
        // this run's marker
        let path = st.dir.join(format!("{MARKER_PREFIX}{pid}"));
        let body = format!(
            "version {}\nticks {}\nstarted {}\n",
            st.version,
            start_ticks(pid),
            timestamp(SystemTime::now(), false)
        );
        let mut made = false;
        for _ in 0..2 {
            let mut o = OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
            }
            match o.open(&path) {
                Ok(mut f) => {
                    made = f.write_all(body.as_bytes()).is_ok();
                    break;
                }
                // (a left-over of an earlier process with this pid)
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let _ = fs::remove_file(&path);
                }
                Err(_) => break,
            }
        }
        if made {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let mut c = path.as_os_str().as_bytes().to_vec();
                if !c.contains(&0) {
                    c.push(0);
                    let raw = Box::leak(c.into_boxed_slice()).as_mut_ptr() as *mut libc::c_char;
                    MARKER_RAW.store(raw, Ordering::Release);
                }
            }
            *lock(&MARKER) = Some(path);
        }
        #[cfg(unix)]
        // SAFETY: registers a plain function; it runs at the process's exit.
        unsafe {
            libc::atexit(on_exit);
        }
    }

    /// Removes the marker with `unlink` only: for a signal handler that ends
    /// the process (the second Ctrl+C of the window) - a deliberate end.
    pub fn forget_marker_signal_safe() {
        #[cfg(unix)]
        {
            let raw = MARKER_RAW.load(Ordering::Acquire);
            if !raw.is_null() {
                // SAFETY: a leaked NUL-terminated path; unlink is async-signal-safe.
                unsafe { libc::unlink(raw) };
            }
        }
    }

    #[cfg(unix)]
    extern "C" fn on_exit() {
        let _ = std::panic::catch_unwind(finish);
    }

    pub fn mark(code: i32) {
        EXIT_CODE.store(code, Ordering::Relaxed);
        NORMAL.store(true, Ordering::Release);
        let _ = std::panic::catch_unwind(finish);
    }

    /// The name of the calling thread. At `exit()` (the atexit handler) the main thread's Rust
    /// thread-local data may be destroyed already (macOS runs those destructors first), and
    /// `std::thread::current()` then aborts the process ("use of std::thread::current() is not
    /// possible after the thread's local data has been destroyed"; a `catch_unwind` cannot stop
    /// it). So on Unix the name comes from the OS (`pthread_getname_np`), and nothing here
    /// touches `std::thread`.
    pub(crate) fn calling_thread_name() -> String {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let mut buf = [0 as libc::c_char; 64];
            // SAFETY: pthread_getname_np writes at most `buf.len()` bytes, NUL-terminated, for the
            // calling thread (pthread_self); the buffer outlives the call.
            let rc = unsafe {
                libc::pthread_getname_np(libc::pthread_self(), buf.as_mut_ptr(), buf.len())
            };
            if rc == 0 {
                // SAFETY: the call above NUL-terminated `buf`.
                let s = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
                if !s.is_empty() {
                    return s.into_owned();
                }
            }
            "unnamed".to_string()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            // (Windows ends through mark(), never from an atexit handler: the thread's data is there)
            std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string()
        }
    }

    /// The end, once: the line, the flush, the marker's removal.
    pub fn finish() {
        if STATE.get().is_none() {
            return;
        }
        if START_PID.load(Ordering::Acquire) != std::process::id() {
            return;
        }
        if FINISHED.swap(true, Ordering::AcqRel) {
            return;
        }
        if NORMAL.load(Ordering::Acquire) {
            log::info!(
                target: "diag",
                "exited normally (code {}), pid {}, uptime {}",
                EXIT_CODE.load(Ordering::Relaxed),
                std::process::id(),
                uptime(now_ms())
            );
        } else if PANICKED.load(Ordering::Acquire) {
            log::warn!(target: "diag", "the process ends after a panic (see crash.log)");
        } else {
            // exit() from a library, or a tool that never calls mark_exit:
            // a line in the log (this thread, its code addresses), not an
            // entry in crash.log - a tool that does not call mark_exit would
            // fill the file at every normal end
            let name = calling_thread_name();
            let raw = platform::capture_here();
            let mods = platform::modules();
            let mut at = String::new();
            for ip in raw.iter().take(8) {
                if !at.is_empty() {
                    at.push_str(" < ");
                }
                at.push_str(&platform::describe(&mods, *ip, !at.is_empty()));
            }
            log::warn!(
                target: "diag",
                "the process ended through exit() without diag::mark_exit (a library's exit(), or a tool that does not call it); thread \"{name}\", pid {}: {}",
                std::process::id(),
                scrub(&at)
            );
        }
        flush();
        if let Some(p) = lock(&MARKER).take() {
            let _ = fs::remove_file(p);
        }
    }

    // ------------------------------------------------------ memory heartbeat

    /// (VmRSS, VmHWM) in kB from /proc/self/status.
    pub fn rss_kb() -> Option<(u64, u64)> {
        #[cfg(target_os = "linux")]
        {
            let s = fs::read_to_string("/proc/self/status").ok()?;
            let get = |k: &str| -> Option<u64> {
                s.lines()
                    .find_map(|l| l.strip_prefix(k))?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            };
            Some((get("VmRSS:")?, get("VmHWM:").unwrap_or(0)))
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// Whether `now` is more than 25% above `base` (kB).
    pub fn grew(base: u64, now: u64) -> bool {
        base > 0 && now > base + base / 4
    }

    pub struct Beat {
        every: Duration,
        last: Instant,
        base: u64,
    }

    impl Beat {
        pub fn new(every: Duration) -> Beat {
            Beat {
                every,
                last: Instant::now(),
                base: 0,
            }
        }

        /// Once per period: the line at debug level, at info when the
        /// resident memory grew by more than 25% since the last info line.
        pub fn tick(&mut self) {
            if self.last.elapsed() < self.every {
                return;
            }
            self.last = Instant::now();
            let Some((rss, hwm)) = rss_kb() else { return };
            if self.base == 0 {
                self.base = rss;
            }
            if grew(self.base, rss) {
                log::info!(
                    target: "diag",
                    "memory grew: VmRSS {} MB (was {} MB), VmHWM {} MB",
                    rss / 1024,
                    self.base / 1024,
                    hwm / 1024
                );
                self.base = rss;
            } else {
                log::debug!(target: "diag", "heartbeat: VmRSS {} MB, VmHWM {} MB", rss / 1024, hwm / 1024);
            }
        }
    }
}

/// Ends the run in the log: "exited normally (code N)", the log flushed, the
/// `running.<pid>` marker removed. Call it with the process's exit code just
/// before `ExitCode::from` / `_exit`. Without it, an `exit()` is reported in
/// crash.log (a library's), and a kill leaves the marker for the next start
/// to report.
pub fn mark_exit(code: i32) {
    exit::mark(code);
}

/// [`mark_exit`] for a signal handler that ends the process: only removes
/// the marker (`unlink`), nothing else.
pub fn forget_marker_signal_safe() {
    exit::forget_marker_signal_safe();
}

// ---------------------------------------------------------------- fatal signals

/// A fatal signal (SIGSEGV, SIGBUS, SIGILL, SIGFPE, SIGABRT, SIGSYS) in the
/// program or in a library it loaded - a graphics driver, a model's SIMD
/// kernel - writes one entry to crash.log and the process then dies of that
/// very signal, as it would have. Linux only; elsewhere nothing happens.
///
/// The handler is async-signal-safe: no allocation, no lock, no `log`, no
/// unwinder - `open`/`read`/`write`/`prctl`/`process_vm_readv` on static
/// buffers filled at start. It writes addresses, register values and the
/// executable mappings only: no stack contents, no heap (frames and body
/// data stay out of the file, and core files stay off).
#[cfg(target_os = "linux")]
mod fatal {
    use std::cell::UnsafeCell;
    use std::ffi::{c_int, c_void};
    use std::mem::MaybeUninit;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};

    const SIGS: [c_int; 6] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
        libc::SIGSYS,
    ];
    const OUT: usize = 64 * 1024;
    const MAPS: usize = 48 * 1024;
    const CHUNK: usize = 8 * 1024;
    const PATH: usize = 4096;
    /// The descriptor of crash.log is moved up here, out of the way of a
    /// library that closes low descriptors.
    const HIGH_FD: c_int = 200;
    const MAX_FRAMES: usize = 32;

    struct Buf<const N: usize>(UnsafeCell<[u8; N]>);
    // SAFETY: written at start (before the handler is installed) or by the
    // one handler that won BUSY; read only by that handler.
    unsafe impl<const N: usize> Sync for Buf<N> {}
    impl<const N: usize> Buf<N> {
        const fn new() -> Self {
            Buf(UnsafeCell::new([0; N]))
        }
        fn ptr(&self) -> *mut u8 {
            self.0.get() as *mut u8
        }
    }

    struct Old(UnsafeCell<MaybeUninit<libc::sigaction>>);
    // SAFETY: written once at start, before the handler is installed.
    unsafe impl Sync for Old {}

    static INSTALLED: AtomicBool = AtomicBool::new(false);
    static FD: AtomicI32 = AtomicI32::new(-1);
    static PID: AtomicI32 = AtomicI32::new(0);
    static BUSY: AtomicU32 = AtomicU32::new(0);
    static PATH_BUF: Buf<PATH> = Buf::new();
    static HEAD: Buf<512> = Buf::new();
    static HEAD_LEN: AtomicUsize = AtomicUsize::new(0);
    static FILE_HEADER: Buf<2048> = Buf::new();
    static FILE_HEADER_LEN: AtomicUsize = AtomicUsize::new(0);
    static HOME: Buf<512> = Buf::new();
    static HOME_LEN: AtomicUsize = AtomicUsize::new(0);
    static OUTBUF: Buf<OUT> = Buf::new();
    static MAPSBUF: Buf<MAPS> = Buf::new();
    static MAPS_LEN: AtomicUsize = AtomicUsize::new(0);
    static CHUNKBUF: Buf<CHUNK> = Buf::new();
    static OLD: [Old; 6] = [const { Old(UnsafeCell::new(MaybeUninit::zeroed())) }; 6];

    fn store(buf: &Buf<512>, len: &AtomicUsize, s: &[u8]) {
        let n = s.len().min(511);
        // SAFETY: at start, one thread; n < the buffer's size.
        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), buf.ptr(), n) };
        len.store(n, Ordering::Release);
    }

    /// The text that opens crash.log (the start's header), for the first
    /// entry when the handler is the one to write it.
    pub fn set_header(text: &str) {
        let n = text.len().min(2047);
        // SAFETY: the buffer is read only by a handler after the write of
        // the length (Release/Acquire); a torn read is the worst case, and
        // a header never changes after start.
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), FILE_HEADER.ptr(), n) };
        FILE_HEADER_LEN.store(n, Ordering::Release);
    }

    /// Installs the handlers (once).
    pub fn install(tool: &str, version: &str, crash: &std::path::Path, home: Option<&str>) {
        use std::os::fd::IntoRawFd;
        use std::os::unix::ffi::OsStrExt;
        if INSTALLED.swap(true, Ordering::AcqRel) {
            return;
        }
        let pid = std::process::id();
        PID.store(pid as i32, Ordering::Relaxed);
        let path = crash.as_os_str().as_bytes();
        if path.len() >= PATH - 1 || path.contains(&0) {
            return;
        }
        // SAFETY: start-up, before any handler; sizes checked above.
        unsafe { std::ptr::copy_nonoverlapping(path.as_ptr(), PATH_BUF.ptr(), path.len()) };
        let head = format!("=== {tool} {version}: FATAL SIGNAL, pid {pid} ===\n");
        store(&HEAD, &HEAD_LEN, head.as_bytes());
        if let Some(h) = home.filter(|h| h.len() > 1 && h.len() < 500) {
            // SAFETY: as above.
            unsafe { std::ptr::copy_nonoverlapping(h.as_ptr(), HOME.ptr(), h.len()) };
            HOME_LEN.store(h.len(), Ordering::Release);
        }
        // crash.log when it exists: opened as strictly as every other write
        // to it. When it does not, the handler creates it (and writes the
        // header with the first entry): a run that crashes nothing leaves no
        // file.
        if std::fs::symlink_metadata(crash).is_ok()
            && let Ok(f) = super::open_private(crash)
        {
            let fd = f.into_raw_fd();
            // SAFETY: our own descriptor.
            unsafe {
                let hi = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, HIGH_FD);
                if hi >= 0 {
                    libc::close(fd);
                    FD.store(hi, Ordering::Relaxed);
                } else {
                    FD.store(fd, Ordering::Relaxed);
                }
            }
        }
        ensure_altstack();
        for (i, sig) in SIGS.iter().enumerate() {
            // SAFETY: sigaction with zeroed structs; the old action is kept
            // in its own slot, never touched again by anything but the
            // handler (read).
            unsafe {
                let old = (*OLD[i].0.get()).as_mut_ptr();
                if libc::sigaction(*sig, std::ptr::null(), old) != 0 {
                    continue;
                }
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction =
                    on_fatal as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) as usize;
                // (no other signal runs inside, our own SIGUSR1/2 included;
                // SA_RESETHAND: a second fault in here, or the re-raise, takes
                // the default action)
                sa.sa_flags =
                    libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_RESETHAND | libc::SA_NODEFER;
                libc::sigfillset(&mut sa.sa_mask);
                libc::sigaction(*sig, &sa, std::ptr::null_mut());
            }
        }
    }

    /// Gives the calling thread an alternate signal stack when it has none
    /// (std gives its own threads one; the main thread's may be missing). A
    /// thread of a library without one takes the signal on its own stack.
    pub fn ensure_altstack() {
        // SAFETY: sigaltstack reads and sets the calling thread's own; the
        // mapping is never freed (the thread may use it until it ends).
        unsafe {
            let mut cur: libc::stack_t = std::mem::zeroed();
            if libc::sigaltstack(std::ptr::null(), &mut cur) != 0
                || cur.ss_flags & libc::SS_DISABLE == 0
            {
                return;
            }
            let min = libc::getauxval(libc::AT_MINSIGSTKSZ) as usize;
            let size = (64 * 1024).max(min * 2).next_multiple_of(4096);
            let page = 4096;
            let base = libc::mmap(
                std::ptr::null_mut(),
                size + page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            if base == libc::MAP_FAILED {
                return;
            }
            // (the lowest page: a guard against an overflow of the handler)
            libc::mprotect(base, page, libc::PROT_NONE);
            let st = libc::stack_t {
                ss_sp: (base as *mut u8).add(page) as *mut c_void,
                ss_flags: 0,
                ss_size: size,
            };
            libc::sigaltstack(&st, std::ptr::null_mut());
        }
    }

    // ------------------------------------------------------------ output

    struct Out {
        p: *mut u8,
        cap: usize,
        len: usize,
    }

    impl Out {
        fn new(p: *mut u8, cap: usize) -> Out {
            Out { p, cap, len: 0 }
        }
        fn bytes(&mut self, b: &[u8]) {
            let n = b.len().min(self.cap - self.len);
            // SAFETY: n bytes fit in what is left of the buffer.
            unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), self.p.add(self.len), n) };
            self.len += n;
        }
        fn s(&mut self, s: &str) {
            self.bytes(s.as_bytes());
        }
        fn dec(&mut self, mut v: u64) {
            let mut t = [0u8; 20];
            let mut i = 20;
            if v == 0 {
                i -= 1;
                t[i] = b'0';
            }
            while v > 0 {
                i -= 1;
                t[i] = b'0' + (v % 10) as u8;
                v /= 10;
            }
            self.bytes(&t[i..]);
        }
        fn sdec(&mut self, v: i64) {
            if v < 0 {
                self.s("-");
            }
            self.dec(v.unsigned_abs());
        }
        fn pad2(&mut self, v: u32) {
            self.bytes(&[b'0' + (v / 10 % 10) as u8, b'0' + (v % 10) as u8]);
        }
        fn hex(&mut self, v: u64) {
            let mut t = [0u8; 16];
            let mut i = 16;
            let mut x = v;
            if x == 0 {
                i -= 1;
                t[i] = b'0';
            }
            while x > 0 {
                i -= 1;
                t[i] = b"0123456789abcdef"[(x & 15) as usize];
                x >>= 4;
            }
            self.s("0x");
            self.bytes(&t[i..]);
        }
        /// `b` with the home folder as `~`.
        fn scrubbed(&mut self, b: &[u8]) {
            let hl = HOME_LEN.load(Ordering::Acquire);
            // SAFETY: HOME holds hl bytes, set at start.
            let home = unsafe { std::slice::from_raw_parts(HOME.ptr(), hl) };
            let mut i = 0;
            while i < b.len() {
                if hl > 0 && b[i..].starts_with(home) {
                    self.s("~");
                    i += hl;
                } else {
                    self.bytes(&b[i..i + 1]);
                    i += 1;
                }
            }
        }
    }

    // ----------------------------------------------------- the mappings

    fn hex_at(b: &[u8], i: &mut usize) -> Option<u64> {
        let from = *i;
        let mut v = 0u64;
        while *i < b.len() {
            let d = match b[*i] {
                c @ b'0'..=b'9' => c - b'0',
                c @ b'a'..=b'f' => c - b'a' + 10,
                _ => break,
            };
            v = v.wrapping_mul(16).wrapping_add(u64::from(d));
            *i += 1;
        }
        (*i > from).then_some(v)
    }

    fn word(b: &[u8], i: &mut usize) {
        while *i < b.len() && b[*i] != b' ' && b[*i] != b'\n' {
            *i += 1;
        }
    }

    fn spaces(b: &[u8], i: &mut usize) {
        while *i < b.len() && b[*i] == b' ' {
            *i += 1;
        }
    }

    /// One /proc/self/maps line: (start, end, file offset, path's range in
    /// the line).
    fn parse_line(b: &[u8]) -> Option<(u64, u64, u64, usize, usize)> {
        let mut i = 0;
        let start = hex_at(b, &mut i)?;
        if b.get(i) != Some(&b'-') {
            return None;
        }
        i += 1;
        let end = hex_at(b, &mut i)?;
        spaces(b, &mut i);
        word(b, &mut i); // perms
        spaces(b, &mut i);
        let off = hex_at(b, &mut i)?;
        spaces(b, &mut i);
        word(b, &mut i); // dev
        spaces(b, &mut i);
        word(b, &mut i); // inode
        spaces(b, &mut i);
        let from = i;
        while i < b.len() && b[i] != b'\n' {
            i += 1;
        }
        Some((start, end, off, from, i))
    }

    /// Calls `f` with every kept line of the mappings.
    fn each_line(mut f: impl FnMut(&[u8]) -> bool) {
        let n = MAPS_LEN.load(Ordering::Acquire);
        // SAFETY: MAPSBUF holds n bytes, written by this handler.
        let all = unsafe { std::slice::from_raw_parts(MAPSBUF.ptr(), n) };
        let mut at = 0;
        while at < all.len() {
            let end = all[at..]
                .iter()
                .position(|c| *c == b'\n')
                .map_or(all.len(), |p| at + p + 1);
            if !f(&all[at..end]) {
                return;
            }
            at = end;
        }
    }

    /// Reads /proc/self/maps and keeps the executable lines (a library
    /// loaded since the start - the Vulkan driver - is in them; the loader's
    /// own list would need its lock).
    fn read_maps() {
        // SAFETY: open/read/close on a path of ours, into the static
        // buffers this handler owns.
        unsafe {
            let fd = libc::open(
                c"/proc/self/maps".as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC,
            );
            if fd < 0 {
                return;
            }
            let chunk = std::slice::from_raw_parts_mut(CHUNKBUF.ptr(), CHUNK);
            let mut kept = Out::new(MAPSBUF.ptr(), MAPS);
            let mut have = 0usize;
            let mut skipping = false;
            loop {
                let room = CHUNK - have;
                if room == 0 {
                    // a line longer than the buffer: dropped to its end
                    have = 0;
                    skipping = true;
                    continue;
                }
                let n = libc::read(fd, chunk.as_mut_ptr().add(have) as *mut c_void, room);
                if n < 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    break;
                }
                if n == 0 {
                    break;
                }
                have += n as usize;
                let mut at = 0;
                while let Some(p) = chunk[at..have].iter().position(|c| *c == b'\n') {
                    let line = &chunk[at..at + p + 1];
                    at += p + 1;
                    if skipping {
                        skipping = false;
                        continue;
                    }
                    // "start-end r-xp ..." : the permissions are the second word
                    let perms = line.iter().position(|c| *c == b' ').map(|i| &line[i + 1..]);
                    if perms.is_some_and(|p| p.starts_with(b"r-x")) {
                        kept.bytes(line);
                    }
                }
                chunk.copy_within(at..have, 0);
                have -= at;
            }
            libc::close(fd);
            MAPS_LEN.store(kept.len, Ordering::Release);
        }
    }

    fn in_code(addr: u64) -> bool {
        let mut found = false;
        each_line(|l| {
            if let Some((s, e, ..)) = parse_line(l)
                && addr >= s
                && addr < e
            {
                found = true;
                return false;
            }
            true
        });
        found
    }

    /// `file+0xoffset` of an address in a kept mapping.
    fn describe(o: &mut Out, addr: u64) {
        let mut done = false;
        each_line(|l| {
            if let Some((s, e, off, a, b)) = parse_line(l)
                && addr >= s
                && addr < e
            {
                let path = &l[a..b];
                let base = path
                    .iter()
                    .rposition(|c| *c == b'/')
                    .map_or(path, |p| &path[p + 1..]);
                if base.is_empty() {
                    o.s("[anonymous]");
                } else {
                    o.scrubbed(base);
                }
                o.s("+");
                o.hex(addr - s + off);
                done = true;
                return false;
            }
            true
        });
        if !done {
            o.s("(unknown)");
        }
    }

    // ------------------------------------------------------------ memory

    static NO_VM: AtomicBool = AtomicBool::new(false);

    /// Reads memory without ever faulting: `process_vm_readv` on our own
    /// process gives an error for an address that is not mapped.
    fn read_mem(addr: usize, dst: *mut u8, len: usize) -> usize {
        if NO_VM.load(Ordering::Relaxed) || len == 0 {
            return 0;
        }
        let local = libc::iovec {
            iov_base: dst as *mut c_void,
            iov_len: len,
        };
        let remote = libc::iovec {
            iov_base: addr as *mut c_void,
            iov_len: len,
        };
        // SAFETY: the kernel copies into dst (len bytes) or fails.
        let n = unsafe {
            libc::process_vm_readv(PID.load(Ordering::Relaxed), &local, 1, &remote, 1, 0)
        };
        if n < 0 {
            let e = std::io::Error::last_os_error().raw_os_error();
            if e != Some(libc::EFAULT) && e != Some(libc::ESRCH) {
                // (a seccomp filter: no walk, the registers only)
                NO_VM.store(true, Ordering::Relaxed);
            }
            return 0;
        }
        n as usize
    }

    fn read_word(addr: usize) -> Option<usize> {
        let mut w = 0usize;
        (read_mem(addr, &mut w as *mut usize as *mut u8, 8) == 8).then_some(w)
    }

    // ------------------------------------------------------------ writing

    fn write_all(fd: c_int, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            // SAFETY: write(2) of a slice's bytes.
            let n = unsafe { libc::write(fd, data.as_ptr() as *const c_void, data.len()) };
            if n < 0 {
                if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return false;
            }
            if n == 0 {
                return false;
            }
            data = &data[n as usize..];
        }
        true
    }

    /// Whether the descriptor opened at start is still the file at the path
    /// (not rotated away or deleted since).
    fn fd_is_current(fd: c_int) -> bool {
        // SAFETY: fstat/stat into local structs, the path is NUL-terminated.
        unsafe {
            let mut a: libc::stat = std::mem::zeroed();
            let mut b: libc::stat = std::mem::zeroed();
            libc::fstat(fd, &mut a) == 0
                && a.st_nlink > 0
                && libc::stat(PATH_BUF.ptr() as *const libc::c_char, &mut b) == 0
                && a.st_ino == b.st_ino
                && a.st_dev == b.st_dev
        }
    }

    /// One `write` of `data` to crash.log: the descriptor from the start,
    /// or the path opened anew (created 0600, never through a link, only a
    /// plain file of ours with one name).
    fn emit(data: &[u8]) -> bool {
        let fd = FD.load(Ordering::Relaxed);
        if fd >= 0 && fd_is_current(fd) && write_all(fd, data) {
            return true;
        }
        // SAFETY: open/fstat/close on the NUL-terminated path.
        unsafe {
            let fd = libc::open(
                PATH_BUF.ptr() as *const libc::c_char,
                libc::O_WRONLY
                    | libc::O_APPEND
                    | libc::O_CREAT
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK,
                0o600,
            );
            if fd < 0 {
                return false;
            }
            let mut st: libc::stat = std::mem::zeroed();
            let plain = libc::fstat(fd, &mut st) == 0
                && st.st_mode & libc::S_IFMT == libc::S_IFREG
                && st.st_uid == libc::geteuid()
                && st.st_nlink == 1;
            let ok = plain && write_all(fd, data);
            libc::close(fd);
            ok
        }
    }

    /// A short note to standard error (detached.log shows it), when that
    /// takes no wait; a closed pipe's SIGPIPE is taken back (it would end
    /// the process with the wrong signal once the handler returns).
    fn note_stderr(data: &[u8]) {
        // SAFETY: poll/write on descriptor 2; sigtimedwait drains the pending
        // SIGPIPE of this very write.
        unsafe {
            let mut p = libc::pollfd {
                fd: 2,
                events: libc::POLLOUT,
                revents: 0,
            };
            if libc::poll(&mut p, 1, 0) != 1 || p.revents & libc::POLLOUT == 0 {
                return;
            }
            let n = libc::write(2, data.as_ptr() as *const c_void, data.len().min(4096));
            if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EPIPE) {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigaddset(&mut set, libc::SIGPIPE);
                let zero = libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                };
                libc::sigtimedwait(&set, std::ptr::null_mut(), &zero);
            }
        }
    }

    // ------------------------------------------------------------ names

    fn sig_name(sig: c_int) -> &'static str {
        match sig {
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGBUS => "SIGBUS",
            libc::SIGILL => "SIGILL",
            libc::SIGFPE => "SIGFPE",
            libc::SIGABRT => "SIGABRT",
            libc::SIGSYS => "SIGSYS",
            _ => "signal",
        }
    }

    fn code_name(sig: c_int, code: c_int) -> &'static str {
        match (sig, code) {
            (_, 0) => "SI_USER",
            (_, -1) => "SI_QUEUE",
            (_, -6) => "SI_TKILL",
            (_, 0x80) => "SI_KERNEL",
            (libc::SIGSEGV, 1) => "SEGV_MAPERR",
            (libc::SIGSEGV, 2) => "SEGV_ACCERR",
            (libc::SIGSEGV, 3) => "SEGV_BNDERR",
            (libc::SIGSEGV, 4) => "SEGV_PKUERR",
            (libc::SIGBUS, 1) => "BUS_ADRALN",
            (libc::SIGBUS, 2) => "BUS_ADRERR",
            (libc::SIGBUS, 3) => "BUS_OBJERR",
            (libc::SIGBUS, 4) => "BUS_MCEERR_AR",
            (libc::SIGBUS, 5) => "BUS_MCEERR_AO",
            (libc::SIGILL, 1) => "ILL_ILLOPC",
            (libc::SIGILL, 2) => "ILL_ILLOPN",
            (libc::SIGILL, 3) => "ILL_ILLADR",
            (libc::SIGILL, 4) => "ILL_ILLTRP",
            (libc::SIGILL, 5) => "ILL_PRVOPC",
            (libc::SIGILL, 6) => "ILL_PRVREG",
            (libc::SIGILL, 7) => "ILL_COPROC",
            (libc::SIGILL, 8) => "ILL_BADSTK",
            (libc::SIGFPE, 1) => "FPE_INTDIV",
            (libc::SIGFPE, 2) => "FPE_INTOVF",
            (libc::SIGFPE, 3) => "FPE_FLTDIV",
            (libc::SIGFPE, 4) => "FPE_FLTOVF",
            (libc::SIGFPE, 5) => "FPE_FLTUND",
            (libc::SIGFPE, 6) => "FPE_FLTRES",
            (libc::SIGFPE, 7) => "FPE_FLTINV",
            (libc::SIGFPE, 8) => "FPE_FLTSUB",
            (libc::SIGSYS, 1) => "SYS_SECCOMP",
            _ => "?",
        }
    }

    // ----------------------------------------------------------- handler

    extern "C" fn on_fatal(sig: c_int, info: *mut libc::siginfo_t, uc: *mut c_void) {
        let e = super::unix::errno_ptr();
        // SAFETY: errno is this thread's own.
        let saved = unsafe { *e };
        // SAFETY: gettid has no arguments.
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as u32;
        match BUSY.compare_exchange(0, tid, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {}
            Err(owner) if owner == tid => {
                // a second signal of the one thread that is writing: std's
                // overflow message ends in abort(), or a fault in here. The
                // action is the default already (SA_RESETHAND): let it take it.
                // SAFETY: as above.
                unsafe { *e = saved };
                return;
            }
            Err(_) => {
                // another thread died first and is writing: no interleaving,
                // and its re-raise ends the process
                let ts = libc::timespec {
                    tv_sec: 3,
                    tv_nsec: 0,
                };
                // SAFETY: nanosleep and _exit are async-signal-safe.
                unsafe {
                    libc::nanosleep(&ts, std::ptr::null_mut());
                    libc::_exit(128 + sig);
                }
            }
        }
        // SAFETY: `info` and `uc` are the kernel's for this signal; the
        // buffers are ours (BUSY is held).
        let user_sent = unsafe { record(sig, info, uc, tid) };
        // the handler that was there (std's: the overflow message)
        if let Some(i) = SIGS.iter().position(|s| *s == sig) {
            // SAFETY: the old action was read at start.
            unsafe {
                let old = (*OLD[i].0.get()).assume_init_ref();
                let h = old.sa_sigaction;
                let me =
                    on_fatal as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) as usize;
                if h != libc::SIG_DFL && h != libc::SIG_IGN && h != me {
                    if old.sa_flags & libc::SA_SIGINFO != 0 {
                        let f: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) =
                            std::mem::transmute(h);
                        f(sig, info, uc);
                    } else {
                        let f: extern "C" fn(c_int) = std::mem::transmute(h);
                        f(sig);
                    }
                }
            }
        }
        if user_sent {
            // raise/kill/abort(): returning would go on; the signal again,
            // now at its default action (it waits, blocked, for the return)
            // SAFETY: tgkill on our own thread.
            unsafe {
                libc::syscall(
                    libc::SYS_tgkill,
                    PID.load(Ordering::Relaxed),
                    tid as libc::pid_t,
                    sig,
                );
            }
        }
        // (a fault returns to its instruction, which faults again, now with
        // the default action: the kernel's end and the shell's status)
        // SAFETY: as above.
        unsafe { *e = saved };
    }

    /// Writes the entry; true when the signal was sent (not a fault).
    ///
    /// # Safety
    /// `info` and `uc` as the kernel gave them to a SA_SIGINFO handler.
    unsafe fn record(sig: c_int, info: *mut libc::siginfo_t, uc: *mut c_void, tid: u32) -> bool {
        // SAFETY: the kernel's siginfo.
        let (code, addr) = unsafe { ((*info).si_code, (*info).si_addr() as usize) };
        let user_sent = code <= 0;
        let (sp, pc, fp, lr) = if uc.is_null() {
            (0, 0, 0, 0)
        } else {
            // SAFETY: the kernel's ucontext.
            unsafe { super::platform::fatal_regs(uc) }
        };
        let due = !super::HEADER_DONE.load(Ordering::Acquire);
        let mut o = Out::new(OUTBUF.ptr(), OUT);
        if due {
            // SAFETY: the header's bytes, set at start.
            o.bytes(unsafe {
                std::slice::from_raw_parts(
                    FILE_HEADER.ptr(),
                    FILE_HEADER_LEN.load(Ordering::Acquire).min(2047),
                )
            });
        }
        let sum_from = o.len;
        // SAFETY: the head, set at start.
        o.bytes(unsafe {
            std::slice::from_raw_parts(HEAD.ptr(), HEAD_LEN.load(Ordering::Acquire).min(511))
        });
        o.s("signal: ");
        o.s(sig_name(sig));
        o.s(" (");
        o.dec(sig as u64);
        o.s("), code ");
        o.s(code_name(sig, code));
        o.s(" (");
        o.sdec(i64::from(code));
        o.s(")");
        if !user_sent && sig != libc::SIGABRT {
            o.s(", at address ");
            o.hex(addr as u64);
        }
        o.s("\n");
        // the time (UTC: no zone database in a handler)
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime into a local.
        unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) };
        let (y, mo, d, h, mi, s) = super::civil(ts.tv_sec);
        o.s("time: ");
        o.sdec(y);
        o.s("-");
        o.pad2(mo);
        o.s("-");
        o.pad2(d);
        o.s(" ");
        o.pad2(h);
        o.s(":");
        o.pad2(mi);
        o.s(":");
        o.pad2(s);
        o.s(" UTC, thread \"");
        let mut name = [0u8; 17];
        // SAFETY: PR_GET_NAME writes at most 16 bytes.
        unsafe {
            libc::prctl(
                libc::PR_GET_NAME,
                name.as_mut_ptr() as libc::c_ulong,
                0,
                0,
                0,
            )
        };
        let n = name.iter().position(|c| *c == 0).unwrap_or(16);
        o.bytes(&name[..n]);
        o.s("\" (tid ");
        o.dec(u64::from(tid));
        o.s(")\n");
        let sum_to = o.len;
        if sig == libc::SIGSEGV && !user_sent && sp != 0 && addr.abs_diff(sp) < 64 * 1024 {
            o.s("note: the fault address is next to the stack pointer: a stack overflow, most likely\n");
        }
        o.s("registers: pc ");
        o.hex(pc as u64);
        o.s(", sp ");
        o.hex(sp as u64);
        o.s(", fp ");
        o.hex(fp as u64);
        if lr != 0 {
            o.s(", lr ");
            o.hex(lr as u64);
        }
        o.s("\n");
        // the first write: everything above, before anything that could go
        // wrong in the walk below
        // SAFETY: OUTBUF holds o.len bytes.
        let first = unsafe { std::slice::from_raw_parts(OUTBUF.ptr(), o.len) };
        if emit(first) && due {
            super::HEADER_DONE.store(true, Ordering::Release);
        }
        // SAFETY: as above.
        note_stderr(unsafe {
            std::slice::from_raw_parts(OUTBUF.ptr().add(sum_from), sum_to - sum_from)
        });

        // the frames: the pc, the frame-pointer chain, and words of the
        // stack that point into code
        let mut o = Out::new(OUTBUF.ptr(), OUT);
        read_maps();
        o.s(
            "frames (address, file+offset in the file; `addr2line -f -C -e <unstripped build>`):\n",
        );
        let mut n = 0u32;
        let mut frame = |o: &mut Out, a: usize| {
            o.s("    #");
            o.dec(u64::from(n));
            o.s(" ");
            o.hex(a as u64);
            o.s(" ");
            describe(o, a as u64);
            o.s("\n");
            n += 1;
        };
        if pc != 0 {
            frame(&mut o, pc);
        }
        if lr != 0 && in_code(lr as u64) {
            frame(&mut o, lr);
        }
        let mut f = fp;
        for _ in 0..MAX_FRAMES {
            if f == 0 || f & 15 != 0 || (sp != 0 && f < sp) {
                break;
            }
            let (Some(next), Some(ret)) = (read_word(f), read_word(f + 8)) else {
                break;
            };
            if !in_code(ret as u64) {
                break;
            }
            frame(&mut o, ret);
            if next <= f || next - f > (1 << 26) {
                break;
            }
            f = next;
        }
        if sp != 0 {
            o.s("stack words that point into code (candidates, not a proven call chain):\n");
            let chunk = CHUNKBUF.ptr();
            let got = read_mem(sp & !7, chunk, 2048) & !7;
            let mut shown = 0;
            let mut last = 0usize;
            let mut i = 0;
            while i < got && shown < 24 {
                // SAFETY: got bytes were read into the chunk buffer.
                let w = unsafe { (chunk.add(i) as *const usize).read_unaligned() };
                if w != last && w != pc && in_code(w as u64) {
                    o.s("    sp+");
                    o.dec(i as u64);
                    o.s(" ");
                    o.hex(w as u64);
                    o.s(" ");
                    describe(&mut o, w as u64);
                    o.s("\n");
                    shown += 1;
                }
                last = w;
                i += 8;
            }
        }
        o.s("executable mappings:\n");
        each_line(|l| {
            o.s("    ");
            o.scrubbed(l);
            true
        });
        o.s("=== end of fatal signal ===\n");
        // SAFETY: OUTBUF holds o.len bytes.
        emit(unsafe { std::slice::from_raw_parts(OUTBUF.ptr(), o.len) });
        user_sent
    }
}

#[cfg(not(target_os = "linux"))]
mod fatal {
    pub fn set_header(_text: &str) {}
    pub fn install(_tool: &str, _version: &str, _crash: &std::path::Path, _home: Option<&str>) {}
    pub fn ensure_altstack() {}
}

// ---------------------------------------------------------------- Unix

// gui-worker: the diag thread's (its wait, the dumps), a panic's and init's; poke is one
// write to a non-blocking pipe
#[cfg(unix)]
mod unix {
    use std::ffi::{CStr, c_int, c_void};
    use std::sync::atomic::{AtomicI32, Ordering};

    static WAKE_FD: AtomicI32 = AtomicI32::new(-1);
    static READ_FD: AtomicI32 = AtomicI32::new(-1);

    pub const TRIGGER_NAME: &str = "kill -USR1";

    #[repr(C)]
    pub struct UnwindContext {
        _private: [u8; 0],
    }
    pub type TraceFn = extern "C" fn(*mut UnwindContext, *mut c_void) -> c_int;
    unsafe extern "C" {
        pub fn _Unwind_Backtrace(trace: TraceFn, arg: *mut c_void) -> c_int;
        pub fn _Unwind_GetIP(ctx: *mut UnwindContext) -> usize;
    }

    /// Where `_Unwind_Backtrace` writes.
    pub struct Walk {
        pub buf: *mut usize,
        pub cap: usize,
        pub n: usize,
    }

    pub extern "C" fn trace(ctx: *mut UnwindContext, arg: *mut c_void) -> c_int {
        // SAFETY: `arg` is the &mut Walk handed to _Unwind_Backtrace, and
        // `ctx` the unwinder's own; `n < cap` keeps the write in `buf`.
        unsafe {
            let w = &mut *(arg as *mut Walk);
            let ip = _Unwind_GetIP(ctx);
            if ip == 0 || w.n >= w.cap {
                return 5; // _URC_END_OF_STACK: stop
            }
            *w.buf.add(w.n) = ip;
            w.n += 1;
        }
        0
    }

    /// The calling thread's own stack (not in a signal handler).
    pub fn capture_here() -> Vec<usize> {
        let mut buf = [0usize; super::MAX_FRAMES];
        let mut w = Walk {
            buf: buf.as_mut_ptr(),
            cap: buf.len(),
            n: 0,
        };
        // SAFETY: `trace` writes at most `cap` entries into `buf`.
        unsafe { _Unwind_Backtrace(trace, &mut w as *mut Walk as *mut c_void) };
        buf[..w.n].to_vec()
    }

    pub fn errno_ptr() -> *mut c_int {
        #[cfg(target_os = "linux")]
        // SAFETY: a plain libc call.
        unsafe {
            libc::__errno_location()
        }
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
        // SAFETY: a plain libc call.
        unsafe {
            libc::__error()
        }
        #[cfg(not(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd"
        )))]
        std::ptr::null_mut()
    }

    extern "C" fn on_usr1(_sig: c_int) {
        let fd = WAKE_FD.load(Ordering::Relaxed);
        if fd < 0 {
            return;
        }
        let e = errno_ptr();
        // SAFETY: errno is this thread's; write(2) is async-signal-safe and
        // the pipe is non-blocking.
        unsafe {
            let saved = if e.is_null() { 0 } else { *e };
            let b = b'U';
            libc::write(fd, &b as *const u8 as *const c_void, 1);
            if !e.is_null() {
                *e = saved;
            }
        }
    }

    /// Installs `handler` for `sig` when `sig` is at its default.
    pub fn install(sig: c_int, handler: usize, siginfo: bool) -> bool {
        // SAFETY: sigaction with zeroed structs, reading the old one first.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(sig, std::ptr::null(), &mut old) != 0
                || old.sa_sigaction != libc::SIG_DFL
            {
                return false;
            }
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handler;
            // (SA_ONSTACK: a thread near its stack's end takes the signal on
            // its alternate stack, std's, where it has one)
            sa.sa_flags = (libc::SA_RESTART
                | libc::SA_ONSTACK
                | if siginfo { libc::SA_SIGINFO } else { 0 }) as _;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut()) == 0
        }
    }

    pub fn nonblocking_pipe() -> Option<(c_int, c_int)> {
        let mut fds = [0 as c_int; 2];
        // SAFETY: pipe2(2) into a two-int array: close-on-exec from the
        // start (no fork in between can leak it).
        #[cfg(any(target_os = "linux", target_os = "android"))]
        unsafe {
            if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) != 0 {
                return None;
            }
        }
        // SAFETY: pipe(2) into a two-int array, then fcntl on its ends.
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        unsafe {
            if libc::pipe(fds.as_mut_ptr()) != 0 {
                return None;
            }
            for fd in fds {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                let fl = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
            }
        }
        Some((fds[0], fds[1]))
    }

    fn usr1_mask(how: c_int) {
        // SAFETY: a signal set on the stack, the calling thread's mask.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGUSR1);
            libc::pthread_sigmask(how, &set, std::ptr::null_mut());
        }
    }

    /// Blocks SIGUSR1 in the calling thread (and so in every thread it
    /// starts) - unless another handler than the default owns it.
    pub fn block_usr1() {
        // SAFETY: reads the disposition only.
        let default = unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(libc::SIGUSR1, std::ptr::null(), &mut old) == 0
                && old.sa_sigaction == libc::SIG_DFL
        };
        if default {
            usr1_mask(libc::SIG_BLOCK);
        }
    }

    /// The diag thread: the one thread SIGUSR1 is delivered to.
    /// The diag thread: SIGUSR1 stays blocked in it too, but for its waits
    /// on the pipe ([`wait`]). (Linux: no timer slack, so an interrupted
    /// sleep never grows.)
    pub fn diag_thread_start() {
        usr1_mask(libc::SIG_BLOCK);
        #[cfg(target_os = "linux")]
        // SAFETY: a plain prctl on the calling thread.
        unsafe {
            libc::prctl(libc::PR_SET_TIMERSLACK, 1, 0, 0, 0);
        }
    }

    /// Starts a helper thread from the diag thread with SIGUSR1 blocked, as
    /// every other thread has it.
    pub fn spawn_masked<F: FnOnce() + Send + 'static>(name: &str, f: F) -> std::io::Result<()> {
        let mut old: libc::sigset_t = unsafe { std::mem::zeroed() };
        // SAFETY: as in usr1_mask; the old mask is put back below.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGUSR1);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut old);
        }
        let r = std::thread::Builder::new()
            .name(name.into())
            .spawn(f)
            .map(|_| ());
        // SAFETY: the mask from before.
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut()) };
        r
    }

    /// The self-pipe and SIGUSR1's handler. Returns the pipe's write end
    /// when SIGUSR1 is ours.
    pub fn trigger(_tool: &str) -> Option<usize> {
        let (r, w) = nonblocking_pipe()?;
        READ_FD.store(r, Ordering::Relaxed);
        WAKE_FD.store(w, Ordering::Relaxed);
        let handler = on_usr1 as extern "C" fn(c_int);
        if install(libc::SIGUSR1, handler as usize, false) {
            Some(w as usize)
        } else {
            None
        }
    }

    pub fn hint(_tool: &str, pid: u32) -> String {
        format!(
            "(hanging? kill -USR1 {pid} writes every thread here, with the stacks of the program's own)"
        )
    }

    /// Wakes the diag thread (a dump asked for by [`super::write_dump`]).
    pub fn poke(_trigger: usize) {
        let fd = WAKE_FD.load(Ordering::Relaxed);
        if fd >= 0 {
            let b = b'D';
            // SAFETY: one byte into the non-blocking pipe.
            unsafe { libc::write(fd, &b as *const u8 as *const c_void, 1) };
        }
    }

    /// Waits for the pipe at most `ms`; true when SIGUSR1 came.
    pub fn wait(ms: u64) -> bool {
        let fd = READ_FD.load(Ordering::Relaxed);
        if fd < 0 {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            return false;
        }
        let mut p = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SIGUSR1 is unblocked only while the diag thread waits here: a
        // flood of it is one pending signal the rest of the time, never a
        // stream of interrupted sleeps (Linux: ppoll's mask, atomically;
        // elsewhere unblock - poll - block, the byte stays in the pipe).
        // SAFETY: poll on one pollfd, then one read into a local buffer.
        unsafe {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let ready = {
                let mut mask: libc::sigset_t = std::mem::zeroed();
                libc::pthread_sigmask(libc::SIG_SETMASK, std::ptr::null(), &mut mask);
                libc::sigdelset(&mut mask, libc::SIGUSR1);
                let ts = libc::timespec {
                    tv_sec: (ms / 1000) as libc::time_t,
                    tv_nsec: ((ms % 1000) * 1_000_000) as _,
                };
                libc::ppoll(&mut p, 1, &ts, &mask)
            };
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            let ready = {
                usr1_mask(libc::SIG_UNBLOCK);
                let r = libc::poll(&mut p, 1, ms as c_int);
                usr1_mask(libc::SIG_BLOCK);
                r
            };
            if ready <= 0 {
                // (EINTR: the handler wrote its byte - read it next time)
                return false;
            }
            // (one read, never a drain a flood keeps going)
            let mut buf = [0u8; 4096];
            let n = libc::read(fd, buf.as_mut_ptr() as *mut c_void, buf.len());
            n > 0 && buf[..n as usize].contains(&b'U')
        }
    }

    /// `module+0xoffset (symbol+0xoffset)`: file names only, never paths.
    /// (Linux has its own, from the module list: no loader lock.)
    #[cfg_attr(any(target_os = "linux", target_os = "macos"), allow(dead_code))]
    pub fn describe_dladdr(ip: usize, is_return: bool) -> String {
        // (a return address can be one past its function's end)
        let probe = if is_return { ip.saturating_sub(1) } else { ip };
        // SAFETY: dladdr fills `info`; its strings are the loader's.
        unsafe {
            let mut info: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(probe as *const c_void, &mut info) == 0 || info.dli_fname.is_null() {
                return "?".into();
            }
            let path = CStr::from_ptr(info.dli_fname).to_string_lossy();
            let mut s = format!(
                "{}+{:#x}",
                super::file_name(&path),
                ip.wrapping_sub(info.dli_fbase as usize)
            );
            if !info.dli_sname.is_null() {
                let mut sym = CStr::from_ptr(info.dli_sname)
                    .to_string_lossy()
                    .into_owned();
                super::cut(&mut sym, 200);
                s.push_str(&format!(
                    " ({sym}+{:#x})",
                    ip.wrapping_sub(info.dli_saddr as usize)
                ));
            }
            s
        }
    }

    /// `Linux 6.8.0` (no host name).
    pub fn release() -> Option<String> {
        // SAFETY: uname fills the struct; its fields are C strings.
        unsafe {
            let mut u: libc::utsname = std::mem::zeroed();
            if libc::uname(&mut u) != 0 {
                return None;
            }
            let sys = CStr::from_ptr(u.sysname.as_ptr()).to_string_lossy();
            let rel = CStr::from_ptr(u.release.as_ptr()).to_string_lossy();
            Some(format!("{sys} {rel}"))
        }
    }
}

// ---------------------------------------------------------------- Linux

// gui-worker: the diag thread's (its wait, the dumps), a panic's and init's; poke sets an
// event or writes to a non-blocking pipe
#[cfg(target_os = "linux")]
mod platform {
    pub use super::unix::{
        TRIGGER_NAME, block_usr1, capture_here, diag_thread_start, hint, poke, release,
        trigger as usr1_trigger, wait,
    };
    use super::unix::{errno_ptr, install};
    use super::{Crumbs, MAX_FRAMES, Scope, ThreadDump};
    use std::cell::UnsafeCell;
    use std::collections::HashMap;
    use std::ffi::{CStr, c_int, c_void};
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The signal that asks one of our own threads for its registers and stack.
    const SIG: c_int = libc::SIGUSR2;
    /// How much of a thread's stack (above its stack pointer) is copied.
    const WINDOW: usize = 256 * 1024;
    /// DWARF register numbers kept (x86_64: 0-16, 16 the return address;
    /// aarch64: x0-x30 and sp 31); the last slot is the pc.
    const NREGS: usize = 33;

    const IDLE: u64 = 0;
    const REQUESTED: u64 = 1;
    const CAPTURING: u64 = 2;
    const DONE: u64 = 3;

    /// The request: thread id (32 bits), generation (29), state (3), so a
    /// late handler of an older request never takes a newer one.
    static REQUEST: AtomicU64 = AtomicU64::new(0);
    static GENERATION: AtomicU64 = AtomicU64::new(0);
    static CAPTURE: AtomicBool = AtomicBool::new(false);
    /// A handler that never finished: the slot is never read or asked for again.
    static BROKEN: AtomicBool = AtomicBool::new(false);
    /// The asked thread's stack, as it registered it.
    static REQ_LO: AtomicUsize = AtomicUsize::new(0);
    static REQ_HI: AtomicUsize = AtomicUsize::new(0);
    /// What the handler copied: from this address, this many bytes.
    static COPY_BASE: AtomicUsize = AtomicUsize::new(0);
    static COPY_LEN: AtomicUsize = AtomicUsize::new(0);

    struct Slot {
        regs: UnsafeCell<[u64; NREGS + 1]>,
        stack: UnsafeCell<[u8; WINDOW]>,
    }
    // SAFETY: written only by the one handler that won REQUESTED ->
    // CAPTURING, read only by the diag thread after DONE.
    unsafe impl Sync for Slot {}
    static SLOT: Slot = Slot {
        regs: UnsafeCell::new([0; NREGS + 1]),
        stack: UnsafeCell::new([0; WINDOW]),
    };

    fn pack(tid: u64, generation: u64, state: u64) -> u64 {
        ((tid & 0xffff_ffff) << 32) | ((generation & 0x1fff_ffff) << 3) | state
    }

    pub fn tid() -> u64 {
        // SAFETY: gettid has no arguments.
        unsafe { libc::syscall(libc::SYS_gettid) as u64 }
    }

    /// When thread `tid` started (field 22 of its /proc stat, clock ticks
    /// since boot); 0 when it cannot be read.
    pub fn thread_start(tid: u64) -> u64 {
        read(tid, "stat")
            .and_then(|s| {
                let (_, rest) = s.rsplit_once(')')?;
                rest.split_whitespace().nth(19)?.parse().ok()
            })
            .unwrap_or(0)
    }

    /// The calling thread's stack: (lowest, highest address).
    pub fn stack_bounds() -> (usize, usize) {
        // SAFETY: the calling thread's attributes into a local, destroyed after.
        unsafe {
            let mut attr: libc::pthread_attr_t = std::mem::zeroed();
            if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
                return (0, 0);
            }
            let mut addr: *mut c_void = std::ptr::null_mut();
            let mut size: libc::size_t = 0;
            let ok = libc::pthread_attr_getstack(&attr, &mut addr, &mut size) == 0;
            libc::pthread_attr_destroy(&mut attr);
            if ok {
                (addr as usize, addr as usize + size)
            } else {
                (0, 0)
            }
        }
    }

    /// The interrupted registers, by DWARF number; returns the stack pointer.
    #[cfg(target_arch = "x86_64")]
    unsafe fn context_regs(uc: *mut c_void, regs: &mut [u64; NREGS + 1]) -> usize {
        // SAFETY: the kernel's ucontext of this signal.
        let g = unsafe { &(*(uc as *const libc::ucontext_t)).uc_mcontext.gregs };
        let order = [
            libc::REG_RAX,
            libc::REG_RDX,
            libc::REG_RCX,
            libc::REG_RBX,
            libc::REG_RSI,
            libc::REG_RDI,
            libc::REG_RBP,
            libc::REG_RSP,
            libc::REG_R8,
            libc::REG_R9,
            libc::REG_R10,
            libc::REG_R11,
            libc::REG_R12,
            libc::REG_R13,
            libc::REG_R14,
            libc::REG_R15,
            libc::REG_RIP,
        ];
        for (i, r) in order.iter().enumerate() {
            regs[i] = g[*r as usize] as u64;
        }
        regs[NREGS] = g[libc::REG_RIP as usize] as u64;
        g[libc::REG_RSP as usize] as usize
    }

    #[cfg(target_arch = "aarch64")]
    unsafe fn context_regs(uc: *mut c_void, regs: &mut [u64; NREGS + 1]) -> usize {
        // SAFETY: the kernel's ucontext of this signal.
        let m = unsafe { &(*(uc as *const libc::ucontext_t)).uc_mcontext };
        regs[..31].copy_from_slice(&m.regs);
        regs[31] = m.sp;
        regs[NREGS] = m.pc;
        m.sp as usize
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    unsafe fn context_regs(_uc: *mut c_void, _regs: &mut [u64; NREGS + 1]) -> usize {
        0
    }

    /// The registers a fatal-signal handler prints: (sp, pc, fp, lr).
    ///
    /// # Safety
    /// `uc` is the kernel's ucontext of a SA_SIGINFO handler.
    pub unsafe fn fatal_regs(uc: *mut c_void) -> (usize, usize, usize, usize) {
        let mut regs = [0u64; NREGS + 1];
        // SAFETY: as documented.
        let sp = unsafe { context_regs(uc, &mut regs) };
        #[cfg(target_arch = "x86_64")]
        {
            (sp, regs[NREGS] as usize, regs[6] as usize, 0)
        }
        #[cfg(target_arch = "aarch64")]
        {
            (
                sp,
                regs[NREGS] as usize,
                regs[29] as usize,
                regs[30] as usize,
            )
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            (sp, 0, 0, 0)
        }
    }

    /// SIGUSR2: only the asked thread, only once per request. It copies its
    /// registers and a bounded window of its own stack into the static slot:
    /// plain memory copies, async-signal-safe; no unwinder, no lock, no
    /// allocation. The diag thread unwinds the copy afterwards ([`unwind`]).
    extern "C" fn on_capture(_sig: c_int, _info: *mut libc::siginfo_t, uc: *mut c_void) {
        let e = errno_ptr();
        // SAFETY: errno is this thread's own.
        let saved = unsafe { *e };
        let me = tid();
        let req = REQUEST.load(Ordering::Acquire);
        if req >> 32 == me && req & 7 == REQUESTED {
            let base = req & !7;
            if REQUEST
                .compare_exchange(req, base | CAPTURING, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                // SAFETY: the slot is ours (we won the request); the copy
                // stays inside this thread's own stack ([sp, its top)) and
                // inside the slot (at most WINDOW bytes).
                unsafe {
                    let regs = &mut *SLOT.regs.get();
                    let sp = context_regs(uc, regs);
                    let lo = REQ_LO.load(Ordering::Relaxed);
                    let hi = REQ_HI.load(Ordering::Relaxed);
                    let len = if sp >= lo && sp < hi {
                        (hi - sp).min(WINDOW)
                    } else {
                        0
                    };
                    if len > 0 {
                        std::ptr::copy_nonoverlapping(
                            sp as *const u8,
                            SLOT.stack.get() as *mut u8,
                            len,
                        );
                    }
                    COPY_BASE.store(sp, Ordering::Relaxed);
                    COPY_LEN.store(len, Ordering::Relaxed);
                }
                REQUEST.store(base | DONE, Ordering::Release);
            }
        }
        // SAFETY: as above.
        unsafe { *e = saved };
    }

    pub fn trigger(tool: &str) -> Option<usize> {
        let handler = on_capture as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void);
        CAPTURE.store(install(SIG, handler as usize, true), Ordering::Relaxed);
        // (the module list, before any dump needs it)
        let _ = modules();
        usr1_trigger(tool)
    }

    /// One of our threads' registers and stack copy: ask it, wait (a
    /// second), take the copy out, unwind it here.
    fn capture(tid: u64, c: &Crumbs, mods: &[Module]) -> Result<Vec<usize>, &'static str> {
        let (lo, hi) = (
            c.stack_lo.load(Ordering::Relaxed),
            c.stack_hi.load(Ordering::Relaxed),
        );
        if !CAPTURE.load(Ordering::Relaxed) {
            return Err("SIGUSR2 is taken: no stacks");
        }
        // (a library may have put its own SIGUSR2 handler since: then it
        // would get our signals - looked at before every capture)
        // SAFETY: reads the disposition only.
        let still_ours = unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(SIG, std::ptr::null(), &mut old) == 0
                && old.sa_sigaction
                    == on_capture as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void)
                        as usize
        };
        if !still_ours {
            return Err("SIGUSR2 has another handler now: no stacks");
        }
        if BROKEN.load(Ordering::Relaxed) {
            return Err("stacks are off: an earlier capture never finished");
        }
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let asked = pack(tid, generation, REQUESTED);
        REQ_LO.store(lo, Ordering::Relaxed);
        REQ_HI.store(hi, Ordering::Relaxed);
        REQUEST.store(asked, Ordering::Release);
        // (looked at once more right before the signal: a thread that ended
        // meanwhile is never signalled, its tid may be another's)
        if !c.ours.load(Ordering::Acquire) || c.started.load(Ordering::Relaxed) != thread_start(tid)
        {
            REQUEST.store(pack(0, generation, IDLE), Ordering::Release);
            return Err("not one of ours (any more): not interrupted, the kernel's view only");
        }
        // SAFETY: tgkill to a thread of this process.
        let sent =
            unsafe { libc::syscall(libc::SYS_tgkill, libc::getpid(), tid as libc::pid_t, SIG) };
        if sent != 0 {
            REQUEST.store(pack(0, generation, IDLE), Ordering::Release);
            return Err("gone");
        }
        let started = Instant::now();
        loop {
            let now = REQUEST.load(Ordering::Acquire);
            match now & 7 {
                DONE => {
                    // SAFETY: DONE (acquire) - the handler is finished with it.
                    let regs = unsafe { *SLOT.regs.get() };
                    let base = COPY_BASE.load(Ordering::Relaxed);
                    let len = COPY_LEN.load(Ordering::Relaxed).min(WINDOW);
                    // SAFETY: as above; the slot is not written until the next request.
                    let stack = unsafe { &(&*SLOT.stack.get())[..len] };
                    let frames = unwind(&regs, base, stack, mods);
                    REQUEST.store(pack(0, generation, IDLE), Ordering::Release);
                    return Ok(frames);
                }
                REQUESTED if started.elapsed() > Duration::from_secs(1) => {
                    if REQUEST
                        .compare_exchange(
                            asked,
                            pack(0, generation, IDLE),
                            Ordering::AcqRel,
                            Ordering::Relaxed,
                        )
                        .is_ok()
                    {
                        return Err("no answer within a second");
                    }
                }
                CAPTURING if started.elapsed() > Duration::from_secs(3) => {
                    BROKEN.store(true, Ordering::Relaxed);
                    return Err("its capture did not finish");
                }
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    // ------------------------------------------------------------ modules

    /// A loaded ELF object: its segments and its `.eh_frame_hdr`.
    pub struct Module {
        name: String,
        /// (start, end, executable) of each readable PT_LOAD segment.
        segs: Vec<(usize, usize, bool)>,
        base: usize,
        hdr: usize,
    }

    impl Module {
        fn exec_contains(&self, a: usize) -> bool {
            self.segs.iter().any(|&(s, e, x)| x && a >= s && a < e)
        }

        /// The end of the segment that holds `a`.
        fn seg_end(&self, a: usize) -> Option<usize> {
            self.segs
                .iter()
                .find(|&&(s, e, _)| a >= s && a < e)
                .map(|&(_, e, _)| e)
        }
    }

    /// Copies memory of this process at `addr` into `buf` without ever
    /// faulting: an object unloaded since its list was taken gives an error
    /// (0 bytes), not SIGSEGV. `process_vm_readv` on our own pid; where it
    /// is refused (seccomp), a pipe of our own (`write` gives EFAULT).
    /// Returns how many bytes were copied.
    fn read_mem(addr: usize, buf: &mut [u8]) -> usize {
        static PVR_REFUSED: AtomicBool = AtomicBool::new(false);
        if buf.is_empty() {
            return 0;
        }
        if !PVR_REFUSED.load(Ordering::Relaxed) {
            let local = libc::iovec {
                iov_base: buf.as_mut_ptr() as *mut c_void,
                iov_len: buf.len(),
            };
            let remote = libc::iovec {
                iov_base: addr as *mut c_void,
                iov_len: buf.len(),
            };
            // SAFETY: the kernel copies into `buf` (its length) or fails.
            let n = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0) };
            if n >= 0 {
                return n as usize;
            }
            match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::EFAULT) | Some(libc::ESRCH) => return 0,
                _ => PVR_REFUSED.store(true, Ordering::Relaxed),
            }
        }
        pipe_read(addr, buf)
    }

    /// The fallback of [`read_mem`]: through a pipe, at most 4 KiB at a time.
    fn pipe_read(addr: usize, buf: &mut [u8]) -> usize {
        static PIPE: Mutex<Option<(c_int, c_int)>> = Mutex::new(None);
        let mut p = super::lock(&PIPE);
        if p.is_none() {
            *p = super::unix::nonblocking_pipe();
        }
        let Some((r, w)) = *p else { return 0 };
        let n = buf.len().min(4096);
        // SAFETY: write reads `n` bytes at `addr` in the kernel - EFAULT
        // when they are not mapped, never a fault here; read takes them back.
        unsafe {
            let wrote = libc::write(w, addr as *const c_void, n);
            if wrote <= 0 {
                return 0;
            }
            let got = libc::read(r, buf.as_mut_ptr() as *mut c_void, wrote as usize);
            got.max(0) as usize
        }
    }

    static MODULES: Mutex<Option<Arc<Vec<Module>>>> = Mutex::new(None);
    static MODULES_BUSY: AtomicBool = AtomicBool::new(false);
    /// How often the object list was taken (one per dump: a test checks).
    pub static ENUMERATIONS: AtomicUsize = AtomicUsize::new(0);

    /// The list a dump works from.
    pub type Mods = Arc<Vec<Module>>;

    extern "C" fn each_object(
        info: *mut libc::dl_phdr_info,
        _size: libc::size_t,
        data: *mut c_void,
    ) -> c_int {
        // SAFETY: the loader's own record of one object, for this call;
        // `data` is the Vec handed to dl_iterate_phdr.
        unsafe {
            let out = &mut *(data as *mut Vec<Module>);
            let i = &*info;
            let base = i.dlpi_addr as usize;
            let mut segs = Vec::new();
            let mut hdr = 0;
            for k in 0..usize::from(i.dlpi_phnum) {
                let p = &*i.dlpi_phdr.add(k);
                match p.p_type {
                    1 if p.p_flags & 4 != 0 => {
                        let s = base + p.p_vaddr as usize;
                        segs.push((s, s + p.p_memsz as usize, p.p_flags & 1 != 0));
                    }
                    0x6474_e550 => hdr = base + p.p_vaddr as usize,
                    _ => {}
                }
            }
            let name = if i.dlpi_name.is_null() {
                String::new()
            } else {
                CStr::from_ptr(i.dlpi_name).to_string_lossy().into_owned()
            };
            out.push(Module {
                name,
                segs,
                base,
                hdr,
            });
        }
        0
    }

    fn enumerate() -> Vec<Module> {
        ENUMERATIONS.fetch_add(1, Ordering::Relaxed);
        let mut out: Vec<Module> = Vec::new();
        // SAFETY: the callback only reads the loader's records into `out`.
        unsafe {
            libc::dl_iterate_phdr(
                Some(each_object),
                &mut out as *mut Vec<Module> as *mut c_void,
            )
        };
        let exe = std::fs::read_link("/proc/self/exe")
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "exe".into());
        for m in &mut out {
            if m.name.is_empty() {
                m.name = exe.clone();
            } else {
                m.name = super::file_name(&m.name).to_string();
            }
        }
        out
    }

    /// The loaded objects: a fresh list, taken on a thread of its own (the
    /// loader's lock may be held - a dlopen that never ends), else the last
    /// one taken. Never waits more than half a second.
    pub fn modules() -> Arc<Vec<Module>> {
        let cached = || super::lock(&MODULES).clone().unwrap_or_default();
        if MODULES_BUSY.swap(true, Ordering::AcqRel) {
            return cached();
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let spawned = super::unix::spawn_masked("diag-modules", move || {
            let list = Arc::new(enumerate());
            *super::lock(&MODULES) = Some(Arc::clone(&list));
            MODULES_BUSY.store(false, Ordering::Release);
            let _ = tx.send(list);
        });
        if spawned.is_err() {
            MODULES_BUSY.store(false, Ordering::Release);
            return cached();
        }
        rx.recv_timeout(Duration::from_millis(500))
            .unwrap_or_else(|_| cached())
    }

    /// `module+0xoffset` from the dump's list: file names only, never paths.
    pub fn describe(mods: &Mods, ip: usize, is_return: bool) -> String {
        describe_in(mods, ip, is_return)
    }

    fn describe_in(mods: &[Module], ip: usize, is_return: bool) -> String {
        let probe = if is_return { ip.saturating_sub(1) } else { ip };
        match mods
            .iter()
            .find(|m| m.segs.iter().any(|&(s, e, _)| probe >= s && probe < e))
        {
            Some(m) => format!("{}+{:#x}", m.name, ip.wrapping_sub(m.base)),
            None => "?".into(),
        }
    }

    // ------------------------------------------------------------ DWARF CFI

    #[cfg(target_arch = "x86_64")]
    const SP: usize = 7;
    #[cfg(target_arch = "x86_64")]
    const RA: usize = 16;
    #[cfg(not(target_arch = "x86_64"))]
    const SP: usize = 31;
    #[cfg(not(target_arch = "x86_64"))]
    const RA: usize = 30;

    /// A reader over a module's bytes, copied ([`read_mem`]) a window at a
    /// time; every length is checked, every overflow ends the read.
    struct Cur<'a> {
        m: &'a Module,
        pos: usize,
        win: [u8; 256],
        win_at: usize,
        win_len: usize,
    }

    impl<'a> Cur<'a> {
        fn new(m: &'a Module, pos: usize) -> Cur<'a> {
            Cur {
                m,
                pos,
                win: [0; 256],
                win_at: 0,
                win_len: 0,
            }
        }

        fn byte(&mut self) -> Option<u8> {
            let off = self.pos.wrapping_sub(self.win_at);
            if self.win_len == 0 || off >= self.win_len {
                // (never past the segment the module had)
                let end = self.m.seg_end(self.pos)?;
                let n = (end - self.pos).min(self.win.len());
                self.win_len = read_mem(self.pos, &mut self.win[..n]);
                self.win_at = self.pos;
                if self.win_len == 0 {
                    return None;
                }
            }
            let b = self.win[self.pos - self.win_at];
            self.pos = self.pos.checked_add(1)?;
            Some(b)
        }

        fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
            let mut out = [0u8; N];
            for b in &mut out {
                *b = self.byte()?;
            }
            Some(out)
        }

        /// Skips `n` bytes, never past `end`.
        fn skip(&mut self, n: usize, end: usize) -> Option<()> {
            self.pos = self.pos.checked_add(n).filter(|&p| p <= end)?;
            Some(())
        }

        fn u8(&mut self) -> Option<u8> {
            self.byte()
        }
        fn u16(&mut self) -> Option<u16> {
            self.take::<2>().map(u16::from_le_bytes)
        }
        fn u32(&mut self) -> Option<u32> {
            self.take::<4>().map(u32::from_le_bytes)
        }
        fn u64(&mut self) -> Option<u64> {
            self.take::<8>().map(u64::from_le_bytes)
        }
        fn uleb(&mut self) -> Option<u64> {
            let (mut v, mut shift) = (0u64, 0u32);
            loop {
                let b = self.u8()?;
                if shift < 64 {
                    v |= u64::from(b & 0x7f) << shift;
                }
                shift += 7;
                if b & 0x80 == 0 {
                    return Some(v);
                }
            }
        }
        fn sleb(&mut self) -> Option<i64> {
            let (mut v, mut shift) = (0i64, 0u32);
            loop {
                let b = self.u8()?;
                if shift < 64 {
                    v |= i64::from(b & 0x7f) << shift;
                }
                shift += 7;
                if b & 0x80 == 0 {
                    if shift < 64 && b & 0x40 != 0 {
                        v |= -1i64 << shift;
                    }
                    return Some(v);
                }
            }
        }
        /// A pointer in a DW_EH_PE encoding (absolute, pc-relative or
        /// relative to `data`; never indirect).
        fn ptr(&mut self, enc: u8, data: usize) -> Option<usize> {
            if enc == 0xff {
                return None;
            }
            let at = self.pos;
            let raw: i64 = match enc & 0x0f {
                0x00 => self.u64()? as i64,
                0x01 => self.uleb()? as i64,
                0x02 => i64::from(self.u16()?),
                0x03 => i64::from(self.u32()?),
                0x04 => self.u64()? as i64,
                0x09 => self.sleb()?,
                0x0a => i64::from(self.u16()? as i16),
                0x0b => i64::from(self.u32()? as i32),
                0x0c => self.u64()? as i64,
                _ => return None,
            };
            let base = match enc & 0x70 {
                0x00 => 0,
                0x10 => at,
                0x30 => data,
                _ => return None,
            };
            if enc & 0x80 != 0 {
                return None;
            }
            Some((base as i64).wrapping_add(raw) as usize)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Rule {
        Same,
        Undefined,
        Offset(i64),
        ValOffset(i64),
        Register(u16),
        /// A DWARF expression: not followed.
        Other,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Cfa {
        RegOffset(u16, i64),
        Other,
    }

    #[derive(Clone, Copy)]
    struct Row {
        cfa: Cfa,
        regs: [Rule; NREGS],
    }

    struct Cie {
        code_align: u64,
        data_align: i64,
        ra: usize,
        fde_enc: u8,
        aug_z: bool,
        instr: (usize, usize),
    }

    /// The length field of a CIE or FDE: (start of the body, its end).
    fn entry(c: &mut Cur<'_>) -> Option<(usize, usize)> {
        let len = c.u32()?;
        let len = if len == 0xffff_ffff {
            c.u64()? as usize
        } else {
            len as usize
        };
        if len == 0 {
            return None;
        }
        Some((c.pos, c.pos.checked_add(len)?))
    }

    fn cie(m: &Module, at: usize) -> Option<Cie> {
        let mut c = Cur::new(m, at);
        let (_, end) = entry(&mut c)?;
        if c.u32()? != 0 {
            return None; // (not a CIE)
        }
        let version = c.u8()?;
        let mut aug = Vec::new();
        loop {
            let b = c.u8()?;
            if b == 0 {
                break;
            }
            if aug.len() >= 16 {
                return None; // (no real augmentation is this long)
            }
            aug.push(b);
        }
        if aug.starts_with(b"eh") {
            return None;
        }
        let code_align = c.uleb()?;
        let data_align = c.sleb()?;
        let ra = if version == 1 {
            u64::from(c.u8()?)
        } else {
            c.uleb()?
        } as usize;
        let mut fde_enc = 0;
        let aug_z = aug.first() == Some(&b'z');
        if aug_z {
            let len = usize::try_from(c.uleb()?).ok()?;
            let data_end = c.pos.checked_add(len).filter(|&e| e <= end)?;
            for &a in &aug[1..] {
                match a {
                    b'R' => fde_enc = c.u8()?,
                    b'P' => {
                        let e = c.u8()?;
                        c.ptr(e & 0x7f, 0)?;
                    }
                    b'L' => {
                        c.u8()?;
                    }
                    b'S' | b'B' => {}
                    _ => break,
                }
            }
            c.pos = data_end;
        }
        (ra < NREGS && c.pos <= end).then_some(Cie {
            code_align,
            data_align,
            ra,
            fde_enc,
            aug_z,
            instr: (c.pos, end),
        })
    }

    /// The FDE at `at` when it covers `pc`: its CIE, its first address and
    /// its instructions.
    fn fde(m: &Module, at: usize, pc: usize) -> Option<(Cie, usize, (usize, usize))> {
        let mut c = Cur::new(m, at);
        let (body, end) = entry(&mut c)?;
        let id = c.u32()?;
        if id == 0 {
            return None;
        }
        let cie = cie(m, body.checked_sub(id as usize)?)?;
        let begin = c.ptr(cie.fde_enc, 0)?;
        let range = c.ptr(cie.fde_enc & 0x0f, 0)?;
        if pc < begin || pc >= begin.wrapping_add(range) {
            return None;
        }
        if cie.aug_z {
            let len = usize::try_from(c.uleb()?).ok()?;
            c.skip(len, end)?;
        }
        if c.pos > end {
            return None;
        }
        let instr = (c.pos, end);
        Some((cie, begin, instr))
    }

    /// Runs CFA instructions up to `pc` (`row` is the CIE's initial row when
    /// running an FDE; `init` the same, for DW_CFA_restore).
    fn run(
        m: &Module,
        cie: &Cie,
        span: (usize, usize),
        mut loc: usize,
        pc: usize,
        row: &mut Row,
        init: &Row,
    ) -> Option<()> {
        let mut c = Cur::new(m, span.0);
        let mut stack: Vec<Row> = Vec::new();
        let reg = |r: u64| -> Option<usize> { ((r as usize) < NREGS).then_some(r as usize) };
        // (scaled factors: an overflow ends the run)
        let data = |v: i64| -> Option<i64> { v.checked_mul(cie.data_align) };
        let udata = |v: u64| -> Option<i64> { i64::try_from(v).ok()?.checked_mul(cie.data_align) };
        let code =
            |v: u64| -> Option<usize> { usize::try_from(v.checked_mul(cie.code_align)?).ok() };
        // (bounded: no real CFA program is this long or this deep)
        let mut steps = 0u32;
        while c.pos < span.1 {
            steps += 1;
            if steps > 10_000 {
                return None;
            }
            let op = c.u8()?;
            let (high, low) = (op >> 6, u64::from(op & 0x3f));
            match high {
                1 => {
                    loc = loc.checked_add(code(low)?)?;
                    if loc > pc {
                        return Some(());
                    }
                    continue;
                }
                2 => {
                    let off = udata(c.uleb()?)?;
                    if let Some(r) = reg(low) {
                        row.regs[r] = Rule::Offset(off);
                    }
                    continue;
                }
                3 => {
                    if let Some(r) = reg(low) {
                        row.regs[r] = init.regs[r];
                    }
                    continue;
                }
                _ => {}
            }
            let advance = |delta: u64, loc: &mut usize| -> Option<bool> {
                *loc = loc.checked_add(code(delta)?)?;
                Some(*loc > pc)
            };
            match op {
                0x00 => {}
                0x01 => {
                    loc = c.ptr(cie.fde_enc, 0)?;
                    if loc > pc {
                        return Some(());
                    }
                }
                0x02 => {
                    if advance(u64::from(c.u8()?), &mut loc)? {
                        return Some(());
                    }
                }
                0x03 => {
                    if advance(u64::from(c.u16()?), &mut loc)? {
                        return Some(());
                    }
                }
                0x04 => {
                    if advance(u64::from(c.u32()?), &mut loc)? {
                        return Some(());
                    }
                }
                0x05 => {
                    let r = c.uleb()?;
                    let off = udata(c.uleb()?)?;
                    if let Some(r) = reg(r) {
                        row.regs[r] = Rule::Offset(off);
                    }
                }
                0x06 => {
                    if let Some(r) = reg(c.uleb()?) {
                        row.regs[r] = init.regs[r];
                    }
                }
                0x07 => {
                    if let Some(r) = reg(c.uleb()?) {
                        row.regs[r] = Rule::Undefined;
                    }
                }
                0x08 => {
                    if let Some(r) = reg(c.uleb()?) {
                        row.regs[r] = Rule::Same;
                    }
                }
                0x09 => {
                    let r = c.uleb()?;
                    let r2 = c.uleb()?;
                    if let Some(r) = reg(r) {
                        row.regs[r] = Rule::Register(r2 as u16);
                    }
                }
                0x0a => {
                    if stack.len() >= 64 {
                        return None;
                    }
                    stack.push(*row);
                }
                // (the whole row, the CFA too: an epilogue's
                // remember_state ... restore_state brings its CFA back)
                0x0b => *row = stack.pop()?,
                0x0c => {
                    let r = c.uleb()?;
                    let off = i64::try_from(c.uleb()?).ok()?;
                    row.cfa = Cfa::RegOffset(r as u16, off);
                }
                0x0d => {
                    let r = c.uleb()?;
                    row.cfa = match row.cfa {
                        Cfa::RegOffset(_, off) => Cfa::RegOffset(r as u16, off),
                        Cfa::Other => Cfa::RegOffset(r as u16, 0),
                    };
                }
                0x0e => {
                    let off = i64::try_from(c.uleb()?).ok()?;
                    if let Cfa::RegOffset(r, _) = row.cfa {
                        row.cfa = Cfa::RegOffset(r, off);
                    }
                }
                0x0f => {
                    let len = usize::try_from(c.uleb()?).ok()?;
                    c.skip(len, span.1)?;
                    row.cfa = Cfa::Other;
                }
                0x10 | 0x16 => {
                    let r = c.uleb()?;
                    let len = usize::try_from(c.uleb()?).ok()?;
                    c.skip(len, span.1)?;
                    if let Some(r) = reg(r) {
                        row.regs[r] = Rule::Other;
                    }
                }
                0x11 => {
                    let r = c.uleb()?;
                    let off = data(c.sleb()?)?;
                    if let Some(r) = reg(r) {
                        row.regs[r] = Rule::Offset(off);
                    }
                }
                0x12 => {
                    let r = c.uleb()?;
                    let off = data(c.sleb()?)?;
                    row.cfa = Cfa::RegOffset(r as u16, off);
                }
                0x13 => {
                    let off = data(c.sleb()?)?;
                    if let Cfa::RegOffset(r, _) = row.cfa {
                        row.cfa = Cfa::RegOffset(r, off);
                    }
                }
                0x14 | 0x15 => {
                    let r = c.uleb()?;
                    let off = if op == 0x14 {
                        udata(c.uleb()?)?
                    } else {
                        data(c.sleb()?)?
                    };
                    if let Some(r) = reg(r) {
                        row.regs[r] = Rule::ValOffset(off);
                    }
                }
                0x2d => {} // (DW_CFA_AARCH64_negate_ra_state: the bits are stripped)
                0x2e => {
                    c.uleb()?;
                }
                0x2f => {
                    let r = c.uleb()?;
                    let off = udata(c.uleb()?)?.checked_neg()?;
                    if let Some(r) = reg(r) {
                        row.regs[r] = Rule::Offset(off);
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }

    /// The unwind row of `pc` in `m`: its `.eh_frame_hdr` table searched,
    /// the FDE and its CIE run.
    fn row_for(m: &Module, pc: usize) -> Option<Row> {
        if m.hdr == 0 {
            return None;
        }
        let mut c = Cur::new(m, m.hdr);
        if c.u8()? != 1 {
            return None;
        }
        let eh_ptr_enc = c.u8()?;
        let count_enc = c.u8()?;
        let table_enc = c.u8()?;
        c.ptr(eh_ptr_enc, m.hdr)?;
        let count = c.ptr(count_enc, m.hdr)?;
        if table_enc != 0x3b || count == 0 {
            return None; // (only the datarel sdata4 table every linker writes)
        }
        let table = c.pos;
        let entry = |i: usize| -> Option<(usize, usize)> {
            let at = table.checked_add(i.checked_mul(8)?)?;
            if m.seg_end(at)?.checked_sub(at)? < 8 {
                return None;
            }
            let mut b = [0u8; 8];
            if read_mem(at, &mut b) != 8 {
                return None;
            }
            let loc = i32::from_le_bytes(b[..4].try_into().ok()?);
            let fde = i32::from_le_bytes(b[4..].try_into().ok()?);
            Some((
                (m.hdr as i64 + i64::from(loc)) as usize,
                (m.hdr as i64 + i64::from(fde)) as usize,
            ))
        };
        let (mut lo, mut hi) = (0usize, count.min(1 << 24));
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if entry(mid)?.0 <= pc {
                lo = mid
            } else {
                hi = mid
            }
        }
        let (start, fde_at) = entry(lo)?;
        if start > pc {
            return None;
        }
        let (cie, begin, instr) = fde(m, fde_at, pc)?;
        let mut init = Row {
            cfa: Cfa::Other,
            regs: [Rule::Same; NREGS],
        };
        let none = init;
        run(m, &cie, cie.instr, 0, usize::MAX, &mut init, &none)?;
        let mut row = init;
        run(m, &cie, instr, begin, pc, &mut row, &init)?;
        if cie.ra != RA {
            return None;
        }
        Some(row)
    }

    /// Unwinds a copied stack: `regs` by DWARF number (the pc last), the
    /// copy of `[base, base + stack.len())`. Every read outside the copy
    /// ends the walk; nothing of the live thread is read.
    fn unwind(regs0: &[u64; NREGS + 1], base: usize, stack: &[u8], mods: &[Module]) -> Vec<usize> {
        let read = |a: u64| -> Option<u64> {
            let off = (a as usize).checked_sub(base)?;
            let b = stack.get(off..off.checked_add(8)?)?;
            Some(u64::from_le_bytes(b.try_into().ok()?))
        };
        let mut regs: [Option<u64>; NREGS] = std::array::from_fn(|i| Some(regs0[i]));
        let mut pc = regs0[NREGS] as usize;
        let mut out = vec![pc];
        let mut first = true;
        while out.len() < MAX_FRAMES {
            let probe = if first { pc } else { pc.wrapping_sub(1) };
            let Some(m) = mods.iter().find(|m| m.exec_contains(probe)) else {
                break;
            };
            let Some(row) = row_for(m, probe) else { break };
            let Cfa::RegOffset(r, off) = row.cfa else {
                break;
            };
            let Some(Some(v)) = regs.get(r as usize) else {
                break;
            };
            let cfa = v.wrapping_add(off as u64);
            let mut next = regs;
            for (i, rule) in row.regs.iter().enumerate() {
                next[i] = match *rule {
                    Rule::Same => regs[i],
                    Rule::Undefined | Rule::Other => None,
                    Rule::Offset(o) => read(cfa.wrapping_add(o as u64)),
                    Rule::ValOffset(o) => Some(cfa.wrapping_add(o as u64)),
                    Rule::Register(x) => regs.get(x as usize).copied().flatten(),
                };
            }
            let old_sp = regs[SP].unwrap_or(0);
            next[SP] = Some(cfa);
            let Some(ra) = next[RA] else { break };
            // (aarch64: pointer-authentication bits off; user space is 48 bits)
            let ra = (ra & 0x0000_ffff_ffff_ffff) as usize;
            if ra == 0 || (!first && cfa <= old_sp) {
                break;
            }
            // (only an address in a loaded object's code is a frame: a walk
            // that went astray never prints a word of the stack)
            if !mods.iter().any(|m| m.exec_contains(ra.wrapping_sub(1))) {
                break;
            }
            next[RA] = Some(ra as u64);
            out.push(ra);
            pc = ra;
            regs = next;
            first = false;
        }
        out
    }

    // ------------------------------------------------------------ for the tests

    /// Runs a CFA program of `bytes` (held in this process's memory) the way
    /// a module's would be run. Returns whether it ended at all (it must, and
    /// never panic or run out of memory).
    #[cfg(test)]
    pub fn test_run(bytes: &[u8]) -> bool {
        let at = bytes.as_ptr() as usize;
        let m = Module {
            name: "test".into(),
            segs: vec![(at, at + bytes.len(), false)],
            base: at,
            hdr: 0,
        };
        let cie = Cie {
            code_align: 1,
            data_align: -8,
            ra: RA,
            fde_enc: 0x1b,
            aug_z: true,
            instr: (at, at),
        };
        let mut row = Row {
            cfa: Cfa::RegOffset(SP as u16, 8),
            regs: [Rule::Same; NREGS],
        };
        let init = row;
        let _ = run(
            &m,
            &cie,
            (at, at + bytes.len()),
            0,
            usize::MAX,
            &mut row,
            &init,
        );
        true
    }

    /// A library loaded, listed, unloaded; then its unwind data looked up
    /// from the old list - as a dump with a stale list would. It must not
    /// fault. None: no library here could be loaded and unloaded for good.
    #[cfg(test)]
    pub fn test_row_after_dlclose() -> Option<&'static str> {
        let before = enumerate();
        for lib in [
            "libz.so.1",
            "libbz2.so.1.0",
            "liblzma.so.5",
            "libexpat.so.1",
        ] {
            let c = std::ffi::CString::new(lib).ok()?;
            // SAFETY: a plain library, loaded and unloaded by name.
            let h = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if h.is_null() {
                continue;
            }
            let fresh = enumerate()
                .into_iter()
                .find(|m| m.name == lib && !before.iter().any(|b| b.base == m.base));
            let Some(m) = fresh else {
                // SAFETY: the handle from above.
                unsafe { libc::dlclose(h) };
                continue;
            };
            let pc = m.segs.iter().find(|s| s.2).map(|s| s.0 + 16)?;
            // SAFETY: the handle from above.
            unsafe { libc::dlclose(h) };
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
            if maps.contains(lib) {
                continue; // (still mapped: nothing to show)
            }
            // (the fault would be here, before the fix)
            let _ = row_for(&m, pc);
            let _ = describe_in(&[m], pc, false);
            return Some(lib);
        }
        None
    }

    #[cfg(test)]
    #[inline(never)]
    pub extern "C" fn junk_target() {
        std::hint::black_box(());
    }

    /// A walk from the entry of [`junk_target`] over a stack of junk: the
    /// junk (0x4141...) must never be printed as a frame.
    #[cfg(test)]
    pub fn test_unwind_junk() -> Vec<usize> {
        let mods = enumerate();
        let base = 0x1000_0000usize;
        let mut regs = [0u64; NREGS + 1];
        regs[SP] = base as u64;
        regs[RA] = 0x4141_4141_4141_4141;
        regs[NREGS] = junk_target as extern "C" fn() as usize as u64;
        unwind(&regs, base, &[0x41u8; 256], &mods)
    }

    // ------------------------------------------------------------ the kernel's view

    fn read(tid: u64, what: &str) -> Option<String> {
        std::fs::read_to_string(format!("/proc/self/task/{tid}/{what}")).ok()
    }

    fn syscall_name(nr: i64) -> Option<&'static str> {
        #[cfg(target_arch = "x86_64")]
        let name = match nr {
            0 => "read",
            1 => "write",
            3 => "close",
            7 => "poll",
            9 => "mmap",
            16 => "ioctl",
            17 => "pread64",
            18 => "pwrite64",
            19 => "readv",
            20 => "writev",
            23 => "select",
            34 => "pause",
            35 => "nanosleep",
            42 => "connect",
            43 => "accept",
            44 => "sendto",
            45 => "recvfrom",
            46 => "sendmsg",
            47 => "recvmsg",
            61 => "wait4",
            72 => "fcntl",
            74 => "fsync",
            75 => "fdatasync",
            128 => "rt_sigtimedwait",
            130 => "rt_sigsuspend",
            202 => "futex",
            217 => "getdents64",
            230 => "clock_nanosleep",
            232 => "epoll_wait",
            247 => "waitid",
            257 => "openat",
            262 => "newfstatat",
            270 => "pselect6",
            271 => "ppoll",
            281 => "epoll_pwait",
            288 => "accept4",
            332 => "statx",
            426 => "io_uring_enter",
            441 => "epoll_pwait2",
            449 => "futex_waitv",
            _ => return None,
        };
        #[cfg(target_arch = "aarch64")]
        let name = match nr {
            22 => "epoll_pwait",
            25 => "fcntl",
            29 => "ioctl",
            56 => "openat",
            57 => "close",
            61 => "getdents64",
            63 => "read",
            64 => "write",
            65 => "readv",
            66 => "writev",
            67 => "pread64",
            68 => "pwrite64",
            72 => "pselect6",
            73 => "ppoll",
            79 => "newfstatat",
            82 => "fsync",
            83 => "fdatasync",
            95 => "waitid",
            98 => "futex",
            101 => "nanosleep",
            115 => "clock_nanosleep",
            133 => "rt_sigsuspend",
            137 => "rt_sigtimedwait",
            202 => "accept",
            203 => "connect",
            206 => "sendto",
            207 => "recvfrom",
            211 => "sendmsg",
            212 => "recvmsg",
            222 => "mmap",
            242 => "accept4",
            260 => "wait4",
            291 => "statx",
            426 => "io_uring_enter",
            441 => "epoll_pwait2",
            449 => "futex_waitv",
            _ => return None,
        };
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let name = {
            let _ = nr;
            return None;
        };
        Some(name)
    }

    /// The thread sleeps in a wait for events (poll, select, epoll): the
    /// place an idle event loop is in. `Some(false)`: it runs or blocks in
    /// another call. `None`: the kernel does not say (no access, another
    /// architecture).
    pub fn waits_for_events(tid: u64) -> Option<bool> {
        let sc = read(tid, "syscall")?;
        let first = sc.split_whitespace().next()?;
        if first == "running" {
            return Some(false);
        }
        let nr = first.parse::<i64>().ok()?;
        if nr < 0 {
            // (blocked outside a system call: a page fault, a stop)
            return Some(false);
        }
        if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
            return None;
        }
        Some(matches!(
            syscall_name(nr),
            Some(
                "poll"
                    | "ppoll"
                    | "select"
                    | "pselect6"
                    | "epoll_wait"
                    | "epoll_pwait"
                    | "epoll_pwait2"
            )
        ))
    }

    /// `S futex (wchan futex_wait_queue)`: the kernel's view of a thread.
    fn kernel_state(tid: u64) -> String {
        let mut out = String::new();
        if let Some(stat) = read(tid, "stat")
            && let Some((_, rest)) = stat.rsplit_once(')')
            && let Some(c) = rest.trim_start().chars().next()
        {
            out.push(c);
        }
        if let Some(sc) = read(tid, "syscall") {
            let first = sc.split_whitespace().next().unwrap_or("");
            if first == "running" {
                out.push_str(" running");
            } else if let Ok(nr) = first.parse::<i64>()
                && nr >= 0
            {
                match syscall_name(nr) {
                    Some(n) => {
                        out.push(' ');
                        out.push_str(n);
                    }
                    None => out.push_str(&format!(" syscall {nr}")),
                }
            }
        }
        if let Some(w) = read(tid, "wchan") {
            let w = w.trim();
            if !w.is_empty() && w != "0" {
                out.push_str(&format!(" (wchan {w})"));
            }
        }
        out
    }

    fn blocks_sig(tid: u64) -> bool {
        read(tid, "status")
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("SigBlk:"))
                    .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
            })
            .is_some_and(|mask| mask & (1u64 << (SIG - 1)) != 0)
    }

    /// Every thread of this process with the kernel's view of it; our own
    /// threads (heartbeat, register_thread) - only the GUI thread for the
    /// watchdog's dump - also with their stacks. A thread that is not ours
    /// is never signalled (docs/diag.md).
    pub fn threads(
        scope: Scope,
        crumbs: &HashMap<u64, Arc<Crumbs>>,
        mods: &Mods,
    ) -> Vec<ThreadDump> {
        let me = tid();
        let mut tids: Vec<u64> = std::fs::read_dir("/proc/self/task")
            .map(|d| {
                d.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        tids.sort_unstable();
        let mut out = Vec::with_capacity(tids.len());
        let budget = Instant::now();
        for t in tids {
            let Some(name) = read(t, "comm") else {
                continue; // (ended meanwhile)
            };
            let state = kernel_state(t);
            let ours = crumbs.get(&t).filter(|c| c.ours.load(Ordering::Acquire));
            let asked = |c: &Crumbs| match scope {
                Scope::All => c.interruptible.load(Ordering::Acquire),
                Scope::Gui(g) => g == t,
            };
            let frames = match ours {
                _ if t == me => Err("this thread writes the dump"),
                None => Err("not one of ours: not interrupted, the kernel's view only"),
                Some(c) if !c.interruptible.load(Ordering::Acquire) => {
                    Err("one of ours, never interrupted: the kernel's view and its phases")
                }
                Some(c) if !asked(c) => Err("not interrupted for this dump"),
                // (a thread of ours that ended, its id now another thread's)
                Some(c) if c.started.load(Ordering::Relaxed) != thread_start(t) => {
                    Err("not one of ours (any more): not interrupted, the kernel's view only")
                }
                Some(_) if blocks_sig(t) => Err("it blocks SIGUSR2: no stack"),
                Some(_) if budget.elapsed() > Duration::from_secs(20) => {
                    Err("the dump ran out of time")
                }
                Some(c) => capture(t, c, mods),
            };
            out.push(ThreadDump {
                id: t,
                name: name.trim().to_string(),
                state,
                frames,
            });
        }
        out
    }
}

// ---------------------------------------------------------------- macOS

// gui-worker: the diag thread's (its wait, the dumps), a panic's and init's; poke sets an
// event or writes to a non-blocking pipe
#[cfg(target_os = "macos")]
mod platform {
    pub use super::unix::{
        TRIGGER_NAME, block_usr1, capture_here, diag_thread_start, hint, poke, release, trigger,
        wait,
    };
    use super::{MAX_FRAMES, ThreadDump};
    use std::ffi::{CStr, c_char, c_int};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    type Port = u32;
    type Kern = c_int;

    /// A loaded image: its name (file name only) and its __TEXT range.
    pub struct Image {
        name: String,
        header: usize,
        start: usize,
        end: usize,
    }

    /// The list a dump works from.
    pub type Mods = Arc<Vec<Image>>;

    unsafe extern "C" {
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_header(i: u32) -> *const u8;
        fn _dyld_get_image_vmaddr_slide(i: u32) -> isize;
        fn _dyld_get_image_name(i: u32) -> *const c_char;
    }

    /// The images and their __TEXT segments, from dyld (whose lock a
    /// `dlopen` that never ends may hold: hence on a thread of its own).
    fn enumerate() -> Vec<Image> {
        let mut out = Vec::new();
        // SAFETY: dyld's own records; a header is read only through its
        // load commands, within `sizeofcmds`.
        unsafe {
            for i in 0.._dyld_image_count() {
                let h = _dyld_get_image_header(i);
                let name = _dyld_get_image_name(i);
                if h.is_null() || name.is_null() {
                    continue;
                }
                let slide = _dyld_get_image_vmaddr_slide(i);
                // (mach_header_64: magic, cputype, cpusubtype, filetype,
                // ncmds, sizeofcmds, flags, reserved - 32 bytes)
                let ncmds = std::ptr::read_unaligned(h.add(16) as *const u32);
                let size = std::ptr::read_unaligned(h.add(20) as *const u32) as usize;
                let mut at = 32usize;
                let mut range = None;
                for _ in 0..ncmds.min(512) {
                    if at + 8 > 32 + size {
                        break;
                    }
                    let cmd = std::ptr::read_unaligned(h.add(at) as *const u32);
                    let len = std::ptr::read_unaligned(h.add(at + 4) as *const u32) as usize;
                    // (LC_SEGMENT_64 "__TEXT": vmaddr at 24, vmsize at 32)
                    if cmd == 0x19 && len >= 72 {
                        let seg = std::slice::from_raw_parts(h.add(at + 8), 16);
                        if seg.starts_with(b"__TEXT\0") {
                            let vmaddr = std::ptr::read_unaligned(h.add(at + 24) as *const u64);
                            let vmsize = std::ptr::read_unaligned(h.add(at + 32) as *const u64);
                            let start = (vmaddr as isize).wrapping_add(slide) as usize;
                            range = Some((start, start.wrapping_add(vmsize as usize)));
                        }
                    }
                    if len == 0 {
                        break;
                    }
                    at += len;
                }
                if let Some((start, end)) = range {
                    let path = CStr::from_ptr(name).to_string_lossy();
                    out.push(Image {
                        name: super::file_name(&path).to_string(),
                        header: h as usize,
                        start,
                        end,
                    });
                }
            }
        }
        out
    }

    static IMAGES: Mutex<Option<Mods>> = Mutex::new(None);
    static IMAGES_BUSY: AtomicBool = AtomicBool::new(false);

    /// The images: a fresh list taken on a thread of its own, else the last
    /// one (at most half a second's wait; never dyld's lock on the diag
    /// thread).
    pub fn modules() -> Mods {
        let cached = || super::lock(&IMAGES).clone().unwrap_or_default();
        if IMAGES_BUSY.swap(true, Ordering::AcqRel) {
            return cached();
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let spawned = super::unix::spawn_masked("diag-images", move || {
            let list = Arc::new(enumerate());
            *super::lock(&IMAGES) = Some(Arc::clone(&list));
            IMAGES_BUSY.store(false, Ordering::Release);
            let _ = tx.send(list);
        });
        if spawned.is_err() {
            IMAGES_BUSY.store(false, Ordering::Release);
            return cached();
        }
        rx.recv_timeout(Duration::from_millis(500))
            .unwrap_or_else(|_| cached())
    }

    /// `image+0xoffset` (from its Mach-O header) from the dump's list.
    pub fn describe(mods: &Mods, ip: usize, is_return: bool) -> String {
        let probe = if is_return { ip.saturating_sub(1) } else { ip };
        match mods.iter().find(|m| probe >= m.start && probe < m.end) {
            Some(m) => format!("{}+{:#x}", m.name, ip.wrapping_sub(m.header)),
            None => "?".into(),
        }
    }

    // (the kernel's layout: every field is there, not every one is read)
    #[allow(dead_code)]
    #[repr(C)]
    struct IdentifierInfo {
        thread_id: u64,
        thread_handle: u64,
        dispatch_qaddr: u64,
    }

    // (the kernel's layout: every field is there, not every one is read)
    #[allow(dead_code)]
    #[repr(C)]
    struct ExtendedInfo {
        user_time: u64,
        system_time: u64,
        cpu_usage: i32,
        policy: i32,
        run_state: i32,
        flags: i32,
        sleep_time: i32,
        curpri: i32,
        priority: i32,
        maxpriority: i32,
        name: [c_char; 64],
    }

    const THREAD_IDENTIFIER_INFO: c_int = 4;
    const THREAD_EXTENDED_INFO: c_int = 5;
    #[cfg(target_arch = "x86_64")]
    const STATE_FLAVOR: c_int = 4; // x86_THREAD_STATE64
    #[cfg(target_arch = "x86_64")]
    const STATE_WORDS: usize = 21;
    #[cfg(target_arch = "aarch64")]
    const STATE_FLAVOR: c_int = 6; // ARM_THREAD_STATE64
    #[cfg(target_arch = "aarch64")]
    const STATE_WORDS: usize = 34;

    unsafe extern "C" {
        static mach_task_self_: Port;
        fn mach_thread_self() -> Port;
        fn task_threads(task: Port, list: *mut *mut Port, count: *mut u32) -> Kern;
        fn thread_info(t: Port, flavor: c_int, out: *mut i32, count: *mut u32) -> Kern;
        fn thread_suspend(t: Port) -> Kern;
        fn thread_resume(t: Port) -> Kern;
        fn thread_get_state(t: Port, flavor: c_int, state: *mut u32, count: *mut u32) -> Kern;
        fn mach_vm_read_overwrite(
            task: Port,
            addr: u64,
            size: u64,
            data: u64,
            out: *mut u64,
        ) -> Kern;
        fn mach_port_deallocate(task: Port, name: Port) -> Kern;
        fn vm_deallocate(task: Port, addr: usize, size: usize) -> Kern;
    }

    fn task() -> Port {
        // SAFETY: the task's own port, set up before main.
        unsafe { mach_task_self_ }
    }

    pub fn tid() -> u64 {
        let mut id = 0u64;
        // SAFETY: the calling thread's id into a local.
        unsafe { libc::pthread_threadid_np(libc::pthread_self(), &mut id) };
        id
    }

    pub fn stack_bounds() -> (usize, usize) {
        (0, 0)
    }

    pub fn thread_start(_tid: u64) -> u64 {
        0
    }

    /// (only Linux says where a thread waits: here an idle window's
    /// requests are spaced out by time alone)
    pub fn waits_for_events(_tid: u64) -> Option<bool> {
        None
    }

    /// Pointer-authentication bits off (arm64e); user addresses are 47 bits.
    fn strip(p: u64) -> u64 {
        p & 0x0000_7fff_ffff_ffff
    }

    /// Two words at `addr`, read so that a bad address is an error, not a fault.
    fn read2(addr: u64) -> Option<[u64; 2]> {
        let mut out = [0u64; 2];
        let mut got = 0u64;
        // SAFETY: the kernel copies into `out` (16 bytes) or fails.
        let kr =
            unsafe { mach_vm_read_overwrite(task(), addr, 16, out.as_mut_ptr() as u64, &mut got) };
        (kr == 0 && got == 16).then_some(out)
    }

    /// Walks a suspended thread's frame pointers. No allocation and no lock
    /// in here: the thread may hold the malloc lock.
    fn walk(port: Port, out: &mut [usize; MAX_FRAMES]) -> Result<usize, &'static str> {
        let mut regs = [0u64; STATE_WORDS];
        let mut count = (STATE_WORDS * 2) as u32;
        // SAFETY: the kernel fills `regs` (count in 32-bit words).
        let kr = unsafe {
            thread_get_state(
                port,
                STATE_FLAVOR,
                regs.as_mut_ptr() as *mut u32,
                &mut count,
            )
        };
        if kr != 0 {
            return Err("no registers");
        }
        #[cfg(target_arch = "x86_64")]
        let (pc, mut fp, sp, lr) = (regs[16], regs[6], regs[7], 0u64);
        #[cfg(target_arch = "aarch64")]
        let (pc, mut fp, sp, lr) = (regs[32], regs[29], regs[31], regs[30]);
        let mut n = 0;
        let mut push = |ip: u64, n: &mut usize| {
            let ip = strip(ip);
            if ip != 0 && *n < MAX_FRAMES && (*n == 0 || out[*n - 1] != ip as usize) {
                out[*n] = ip as usize;
                *n += 1;
            }
        };
        push(pc, &mut n);
        // (arm64: a leaf without a frame of its own has its caller in lr)
        push(lr, &mut n);
        fp = strip(fp);
        while n < MAX_FRAMES && fp != 0 && fp & 7 == 0 && fp >= strip(sp) {
            let Some([next, ret]) = read2(fp) else { break };
            push(ret, &mut n);
            let next = strip(next);
            if next <= fp {
                break;
            }
            fp = next;
        }
        Ok(n)
    }

    fn info<T>(port: Port, flavor: c_int) -> Option<T> {
        // SAFETY: T is the plain C struct of `flavor`; the kernel fills it.
        unsafe {
            let mut v: T = std::mem::zeroed();
            let mut count = (std::mem::size_of::<T>() / 4) as u32;
            (thread_info(port, flavor, &mut v as *mut T as *mut i32, &mut count) == 0).then_some(v)
        }
    }

    pub fn threads(
        _scope: super::Scope,
        _crumbs: &super::HashMap<u64, std::sync::Arc<super::Crumbs>>,
        _mods: &Mods,
    ) -> Vec<ThreadDump> {
        let mut list: *mut Port = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: the kernel hands over an array of `count` ports.
        if unsafe { task_threads(task(), &mut list, &mut count) } != 0 || list.is_null() {
            return Vec::new();
        }
        // SAFETY: as above.
        let ports: Vec<Port> = unsafe { std::slice::from_raw_parts(list, count as usize) }.to_vec();
        // SAFETY: mach_thread_self hands out a send right, given back below.
        let me = unsafe { mach_thread_self() };
        let mut out = Vec::with_capacity(ports.len());
        for &port in &ports {
            let id =
                info::<IdentifierInfo>(port, THREAD_IDENTIFIER_INFO).map_or(0, |i| i.thread_id);
            let ext = info::<ExtendedInfo>(port, THREAD_EXTENDED_INFO);
            let name = ext
                .as_ref()
                // SAFETY: the kernel's name is NUL-terminated within 64 bytes.
                .map(|e| {
                    unsafe { CStr::from_ptr(e.name.as_ptr()) }
                        .to_string_lossy()
                        .into_owned()
                })
                .unwrap_or_default();
            let state = match ext.as_ref().map(|e| e.run_state) {
                Some(1) => "running",
                Some(2) => "stopped",
                Some(3) => "waiting",
                Some(4) => "waiting (uninterruptible)",
                Some(5) => "halted",
                _ => "",
            }
            .to_string();
            let frames = if port == me {
                Err("this thread writes the dump")
            } else {
                let mut buf = [0usize; MAX_FRAMES];
                // SAFETY: suspend, read, resume - nothing in between allocates.
                let got = unsafe {
                    if thread_suspend(port) != 0 {
                        Err("could not be suspended")
                    } else {
                        let r = walk(port, &mut buf);
                        thread_resume(port);
                        r
                    }
                };
                got.map(|n| buf[..n].to_vec())
            };
            out.push(ThreadDump {
                id,
                name,
                state,
                frames,
            });
        }
        // SAFETY: give back every port right and the array.
        unsafe {
            for &port in &ports {
                mach_port_deallocate(task(), port);
            }
            mach_port_deallocate(task(), me);
            vm_deallocate(
                task(),
                list as usize,
                count as usize * std::mem::size_of::<Port>(),
            );
        }
        out
    }
}

// ---------------------------------------------------------------- other Unix

// gui-worker: the diag thread's (its wait, the dumps), a panic's and init's; poke sets an
// event or writes to a non-blocking pipe
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
mod platform {
    use super::ThreadDump;
    pub use super::unix::{
        TRIGGER_NAME, block_usr1, capture_here, diag_thread_start, hint, poke, release, trigger,
        wait,
    };

    pub fn tid() -> u64 {
        // SAFETY: the calling thread's handle, as a number.
        unsafe { libc::pthread_self() as u64 }
    }

    pub fn stack_bounds() -> (usize, usize) {
        (0, 0)
    }

    pub fn thread_start(_tid: u64) -> u64 {
        0
    }

    /// (only Linux says where a thread waits: here an idle window's
    /// requests are spaced out by time alone)
    pub fn waits_for_events(_tid: u64) -> Option<bool> {
        None
    }

    /// (no list of objects: names come from dladdr per frame)
    #[derive(Clone, Copy, Default)]
    pub struct Mods;

    pub fn modules() -> Mods {
        Mods
    }

    pub fn describe(_mods: &Mods, ip: usize, is_return: bool) -> String {
        super::unix::describe_dladdr(ip, is_return)
    }

    /// (none: the dump lists the threads that left breadcrumbs)
    pub fn threads(
        _scope: super::Scope,
        _crumbs: &super::HashMap<u64, std::sync::Arc<super::Crumbs>>,
        _mods: &Mods,
    ) -> Vec<ThreadDump> {
        Vec::new()
    }
}

// ---------------------------------------------------------------- Windows

// gui-worker: the diag thread's (its wait, the dumps), a panic's and init's; poke sets an
// event or writes to a non-blocking pipe
#[cfg(windows)]
mod platform {
    use super::{MAX_FRAMES, ThreadDump};
    use std::ffi::c_void;

    type Handle = *mut c_void;

    pub const TRIGGER_NAME: &str = "dump event";

    // (the kernel's layout: every field is there, not every one is read)
    #[allow(dead_code)]
    #[repr(C)]
    struct ThreadEntry32 {
        size: u32,
        usage: u32,
        thread_id: u32,
        owner_pid: u32,
        base_pri: i32,
        delta_pri: i32,
        flags: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(attr: *const c_void, manual: i32, initial: i32, name: *const u16)
        -> Handle;
        fn SetEvent(h: Handle) -> i32;
        fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
        fn CloseHandle(h: Handle) -> i32;
        fn GetCurrentThreadId() -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Thread32First(snap: Handle, e: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snap: Handle, e: *mut ThreadEntry32) -> i32;
        fn OpenThread(access: u32, inherit: i32, tid: u32) -> Handle;
        fn GetModuleHandleW(name: *const u16) -> Handle;
        fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
        fn LocalFree(p: *mut c_void) -> *mut c_void;
        fn RtlCaptureStackBackTrace(
            skip: u32,
            n: u32,
            out: *mut *mut c_void,
            hash: *mut u32,
        ) -> u16;
        fn GetModuleHandleExW(flags: u32, addr: *const u16, out: *mut Handle) -> i32;
        fn GetModuleFileNameW(module: Handle, buf: *mut u16, n: u32) -> u32;
        fn GetLastError() -> u32;
    }

    // (the kernel's layout: every field is there, not every one is read)
    #[allow(dead_code)]
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: [u16; 8],
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: [u16; 8],
        daylight_bias: i32,
    }

    type GetTimeZone = unsafe extern "system" fn(*mut TimeZoneInformation) -> u32;

    /// The local time's offset from UTC now, in seconds. (Looked up at run
    /// time: a tool that declares GetTimeZoneInformation itself, with a
    /// struct of its own, would otherwise clash with this declaration.)
    pub fn utc_offset() -> i64 {
        let kernel = wide("kernel32.dll");
        // SAFETY: kernel32's own export, called with a struct of its layout.
        unsafe {
            let k = GetModuleHandleW(kernel.as_ptr());
            if k.is_null() {
                return 0;
            }
            let f = GetProcAddress(k, c"GetTimeZoneInformation".as_ptr() as *const u8);
            if f.is_null() {
                return 0;
            }
            let get = std::mem::transmute::<*mut c_void, GetTimeZone>(f);
            let mut tz: TimeZoneInformation = std::mem::zeroed();
            let bias = match get(&mut tz) {
                1 => tz.bias + tz.standard_bias,
                2 => tz.bias + tz.daylight_bias,
                0 => tz.bias,
                _ => return 0,
            };
            -i64::from(bias) * 60
        }
    }

    /// (no list of objects: names come from the loader per frame)
    #[derive(Clone, Copy, Default)]
    pub struct Mods;

    pub fn modules() -> Mods {
        Mods
    }

    pub fn block_usr1() {}

    pub fn diag_thread_start() {}

    static EVENT_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn event_name(tool: &str, pid: u32) -> String {
        format!("Local\\{tool}-diag-{pid}")
    }

    pub fn tid() -> u64 {
        // SAFETY: no arguments.
        u64::from(unsafe { GetCurrentThreadId() })
    }

    pub fn stack_bounds() -> (usize, usize) {
        (0, 0)
    }

    pub fn thread_start(_tid: u64) -> u64 {
        0
    }

    /// (only Linux says where a thread waits: here an idle window's
    /// requests are spaced out by time alone)
    pub fn waits_for_events(_tid: u64) -> Option<bool> {
        None
    }

    /// A new auto-reset event of ours: the usual name, or - when someone
    /// made one of that name first (it could be signalled, or closed to us)
    /// - a name with a random part. Returns its handle and name.
    pub fn create_event(tool: &str) -> Option<(usize, String)> {
        let base = event_name(tool, std::process::id());
        for i in 0..8u32 {
            let name = if i == 0 {
                base.clone()
            } else {
                let t = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.subsec_nanos());
                format!("{base}-{:08x}", t ^ (i.wrapping_mul(0x9e37_79b9)))
            };
            let w = wide(&name);
            // SAFETY: an auto-reset event with a NUL-terminated name.
            let h = unsafe { CreateEventW(std::ptr::null(), 0, 0, w.as_ptr()) };
            if h.is_null() {
                continue;
            }
            // (ERROR_ALREADY_EXISTS: not ours)
            // SAFETY: right after the call; then our handle to theirs closed.
            if unsafe { GetLastError() } == 183 {
                unsafe { CloseHandle(h) };
                continue;
            }
            return Some((h as usize, name));
        }
        None
    }

    pub fn trigger(tool: &str) -> Option<usize> {
        let (h, name) = create_event(tool)?;
        let _ = EVENT_NAME.set(name);
        Some(h)
    }

    pub fn hint(tool: &str, pid: u32) -> String {
        let name = EVENT_NAME
            .get()
            .cloned()
            .unwrap_or_else(|| event_name(tool, pid));
        format!(
            "(hanging? in PowerShell: [System.Threading.EventWaitHandle]::OpenExisting('{name}').Set() writes every thread here)"
        )
    }

    pub fn poke(trigger: usize) {
        if trigger != usize::MAX {
            // SAFETY: our own event's handle.
            unsafe { SetEvent(trigger as Handle) };
        }
    }

    pub fn wait(ms: u64) -> bool {
        let Some(st) = super::STATE.get() else {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            return false;
        };
        if st.trigger == usize::MAX {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            return false;
        }
        // SAFETY: our own event's handle. A poke by write_dump sets the same
        // event: the dump asked for comes then, and a dump without a reason
        // only when nothing was asked for.
        let signalled = unsafe { WaitForSingleObject(st.trigger as Handle, ms as u32) } == 0;
        signalled && super::lock(&super::REQUESTS).is_empty()
    }

    pub fn capture_here() -> Vec<usize> {
        let mut buf = [std::ptr::null_mut::<c_void>(); MAX_FRAMES];
        // SAFETY: at most MAX_FRAMES entries into `buf`.
        let n = unsafe {
            RtlCaptureStackBackTrace(0, MAX_FRAMES as u32, buf.as_mut_ptr(), std::ptr::null_mut())
        };
        buf[..usize::from(n)].iter().map(|p| *p as usize).collect()
    }

    pub fn describe(_mods: &Mods, ip: usize, is_return: bool) -> String {
        let probe = if is_return { ip.saturating_sub(1) } else { ip };
        let mut module: Handle = std::ptr::null_mut();
        // SAFETY: FROM_ADDRESS (4) | UNCHANGED_REFCOUNT (2); then its file name.
        unsafe {
            if GetModuleHandleExW(6, probe as *const u16, &mut module) == 0 || module.is_null() {
                return "?".into();
            }
            let mut buf = [0u16; 520];
            let n = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
            let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
            format!(
                "{}+{:#x}",
                super::file_name(&path),
                ip.wrapping_sub(module as usize)
            )
        }
    }

    pub fn release() -> Option<String> {
        None
    }

    type GetDescription = unsafe extern "system" fn(Handle, *mut *mut u16) -> i32;

    fn description(tid: u32) -> String {
        let kernel = wide("kernel32.dll");
        // SAFETY: GetThreadDescription is looked up (Windows 10 1607+), the
        // thread opened for limited query, the string freed with LocalFree.
        unsafe {
            let k = GetModuleHandleW(kernel.as_ptr());
            if k.is_null() {
                return String::new();
            }
            let f = GetProcAddress(k, c"GetThreadDescription".as_ptr() as *const u8);
            if f.is_null() {
                return String::new();
            }
            let get = std::mem::transmute::<*mut c_void, GetDescription>(f);
            let h = OpenThread(0x0800, 0, tid);
            if h.is_null() {
                return String::new();
            }
            let mut p: *mut u16 = std::ptr::null_mut();
            let mut name = String::new();
            if get(h, &mut p) >= 0 && !p.is_null() {
                let mut len = 0;
                while *p.add(len) != 0 && len < 512 {
                    len += 1;
                }
                name = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                LocalFree(p as *mut c_void);
            }
            CloseHandle(h);
            name
        }
    }

    /// Every thread of this process with its name; no stacks (docs/diag.md).
    pub fn threads(
        _scope: super::Scope,
        _crumbs: &super::HashMap<u64, std::sync::Arc<super::Crumbs>>,
        _mods: &Mods,
    ) -> Vec<ThreadDump> {
        let pid = std::process::id();
        let mut out = Vec::new();
        // SAFETY: a thread snapshot (TH32CS_SNAPTHREAD), walked and closed.
        unsafe {
            let snap = CreateToolhelp32Snapshot(4, 0);
            if snap.is_null() || snap as isize == -1 {
                return out;
            }
            let mut e: ThreadEntry32 = std::mem::zeroed();
            e.size = std::mem::size_of::<ThreadEntry32>() as u32;
            let mut ok = Thread32First(snap, &mut e);
            while ok != 0 {
                if e.owner_pid == pid {
                    out.push(ThreadDump {
                        id: u64::from(e.thread_id),
                        name: description(e.thread_id),
                        state: String::new(),
                        frames: Err("no stacks of other threads on Windows"),
                    });
                }
                ok = Thread32Next(snap, &mut e);
            }
            CloseHandle(snap);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    /// One look of the watchdog takes this long (as if stopped inside it).
    pub(super) static LOOK_PAUSE_MS: AtomicU64 = AtomicU64::new(0);

    const CHILD: &str = "AXROSS_DIAG_CHILD";
    const CHILD_DIR: &str = "AXROSS_DIAG_CHILD_DIR";
    /// A dump with this reason panics (the diag thread must go on).
    pub(super) const PANIC_REASON: &str = "__diag_test_panic__";

    /// This module's test `name` as libtest knows it, wherever the file sits.
    fn test_name(name: &str) -> String {
        match module_path!().split_once("::") {
            Some((_, rel)) => format!("{rel}::{name}"),
            None => name.to_string(),
        }
    }

    fn temp(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!(
            "axross-diag-{}-{name}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn spawn_child(scenario: &str, dir: &Path) -> std::process::Child {
        spawn_child_with(scenario, dir, Stdio::null())
    }

    fn spawn_child_with(scenario: &str, dir: &Path, stderr: Stdio) -> std::process::Child {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        // (Windows: no console window of its own - as every start of a
        // window-subsystem program; buddy's tests/no_console_window.rs)
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
        cmd.args([
            test_name("child").as_str(),
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, scenario)
        .env(CHILD_DIR, dir)
        .env_remove(STALL_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .unwrap()
    }

    fn child_config(dir: &Path, stall: Option<Duration>) -> Config {
        let mut cfg = Config::new("diag-test", "1.2.3");
        cfg.dir = Some(dir.to_path_buf());
        cfg.stall_after = stall;
        cfg
    }

    /// The child side: the test binary started again on this one test.
    #[test]
    fn child() {
        let Ok(scenario) = std::env::var(CHILD) else {
            return;
        };
        let dir = PathBuf::from(std::env::var_os(CHILD_DIR).unwrap());
        match scenario.as_str() {
            "panic" => child_panic(&dir),
            "quiet" => {
                init(child_config(&dir, None)).unwrap();
                log::info!("nothing goes wrong");
                flush();
                say("done");
            }
            "dump" => child_dump(&dir),
            "stall" => child_gui(&dir, true),
            "idle" => child_gui(&dir, false),
            "epipe" => child_epipe(&dir),
            "survive" => child_survive(&dir),
            "busy" => child_busy(&dir),
            "look" => {
                LOOK_PAUSE_MS.store(2_500, Ordering::Relaxed);
                child_busy(&dir)
            }
            "fifo" => child_fifo(&dir),
            #[cfg(unix)]
            "flood" => child_flood(&dir),
            #[cfg(target_os = "linux")]
            "rest" => child_rest(&dir),
            #[cfg(target_os = "linux")]
            "usr2" => child_usr2(&dir),
            #[cfg(target_os = "linux")]
            "stale" => child_stale(&dir),
            #[cfg(target_os = "linux")]
            fatal if fatal.starts_with("fatal-") => child_fatal(&dir, fatal),
            "exit-normal" => {
                init(child_config(&dir, None)).unwrap();
                log::info!("about to exit");
                mark_exit(7);
                std::process::exit(7);
            }
            // (its test is Unix-only: libc is a Unix-only dependency of this file)
            #[cfg(unix)]
            "exit-library" => {
                init(child_config(&dir, None)).unwrap();
                // SAFETY: exit(3) ends the process; the atexit handlers run.
                unsafe { libc::exit(3) };
            }
            "wait" => {
                init(child_config(&dir, None)).unwrap();
                say("ready");
                std::thread::sleep(Duration::from_secs(60));
            }
            other => panic!("unknown scenario {other}"),
        }
    }

    fn say(line: &str) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "diag-child: {line}");
        let _ = out.flush();
    }

    fn child_panic(dir: &Path) {
        init(child_config(dir, None)).unwrap();
        log::info!("hello from the child");
        // (any crate's line: the home folder is written as `~`)
        if let Some(h) = home_dir() {
            log::info!(target: "other_crate", "the home is {h}/x");
        }
        let h = std::thread::Builder::new()
            .name("diag-panicker".into())
            .spawn(|| {
                let _p = phase("about to panic");
                panic!("diag test panic {}", 4711);
            })
            .unwrap();
        assert!(h.join().is_err());
        flush();
        say("done");
    }

    /// `--debug` with standard error closed (`| head`): the log goes on.
    fn child_epipe(dir: &Path) {
        let mut cfg = child_config(dir, None);
        cfg.debug = true;
        init(cfg).unwrap();
        for i in 0..200 {
            log::info!("epipe line {i}");
        }
        log::info!("FINAL LINE");
        flush();
        say("done");
    }

    /// A dump that panics: the next dump is still written - and one dump
    /// takes the object list once.
    fn child_survive(dir: &Path) {
        init(child_config(dir, None)).unwrap();
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let l2 = Arc::clone(&lock);
        let t = std::thread::Builder::new()
            .name("diag-blocked".into())
            .spawn(move || {
                register_thread_interruptible();
                parked(&l2);
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        #[cfg(target_os = "linux")]
        let before = platform::ENUMERATIONS.load(Ordering::Relaxed);
        write_dump(PANIC_REASON);
        std::thread::sleep(Duration::from_millis(300));
        write_dump("after the panic");
        let started = Instant::now();
        let mut ok = false;
        while started.elapsed() < Duration::from_secs(15) {
            if crash_text(dir).contains("thread dump (after the panic)")
                && crash_text(dir).contains("=== end of thread dump ===")
            {
                ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        #[cfg(target_os = "linux")]
        say(&format!(
            "enumerations {}",
            platform::ENUMERATIONS.load(Ordering::Relaxed) - before
        ));
        drop(held);
        t.join().unwrap();
        say(&format!("survived {ok}"));
    }

    /// init with FIFOs at crash.log and the log's path: it must return.
    fn child_fifo(dir: &Path) {
        let started = Instant::now();
        init(child_config(dir, None));
        log::info!("after init");
        flush();
        say(&format!("init {}", started.elapsed().as_millis()));
    }

    /// One registered (interruptible) thread blocked on a lock, then the
    /// parent's flood of kill -USR1; after it, a dump asked for must come
    /// within 2 s.
    #[cfg(unix)]
    fn child_flood(dir: &Path) {
        init(child_config(dir, None)).unwrap();
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let l2 = Arc::clone(&lock);
        let t = std::thread::Builder::new()
            .name("diag-blocked".into())
            .spawn(move || {
                register_thread_interruptible();
                parked(&l2);
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        say("ready");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let started = Instant::now();
        write_dump("after the flood");
        let mut took = None;
        while started.elapsed() < Duration::from_secs(10) {
            let c = crash_text(dir);
            if let Some(at) = c.find("thread dump (after the flood)")
                && c[at..].contains("=== end of thread dump ===")
            {
                took = Some(started.elapsed().as_millis());
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(held);
        t.join().unwrap();
        say(&format!("after {}", took.map_or(-1, |t| t as i64)));
    }

    /// A library puts its own SIGUSR2 handler after init: a dump must not
    /// signal it.
    #[cfg(target_os = "linux")]
    fn child_usr2(dir: &Path) {
        extern "C" fn theirs(_: std::ffi::c_int) {}
        init(child_config(dir, None)).unwrap();
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let l2 = Arc::clone(&lock);
        let t = std::thread::Builder::new()
            .name("diag-blocked".into())
            .spawn(move || {
                register_thread_interruptible();
                parked(&l2);
            })
            .unwrap();
        // SAFETY: a plain handler that does nothing.
        unsafe {
            libc::signal(
                libc::SIGUSR2,
                theirs as extern "C" fn(std::ffi::c_int) as usize,
            )
        };
        std::thread::sleep(Duration::from_millis(200));
        write_dump("their SIGUSR2");
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10)
            && !crash_text(dir).contains("=== end of thread dump ===")
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(held);
        t.join().unwrap();
        say("done");
    }

    /// Frames of 12 ms every 16 ms for 9 s (the parent stops the process
    /// for 5 s in between: no stall), limit 2 s.
    fn child_busy(dir: &Path) {
        init(child_config(dir, Some(Duration::from_secs(2)))).unwrap();
        let gui = std::thread::Builder::new()
            .name("diag-gui".into())
            .spawn(|| {
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(9) {
                    {
                        let _f = heartbeat();
                        std::thread::sleep(Duration::from_millis(12));
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }
            })
            .unwrap();
        say("ready");
        gui.join().unwrap();
        // (a tick after the last frame, then the log)
        std::thread::sleep(Duration::from_millis(600));
        flush();
        say("done");
    }

    /// A record of ours that is stale - its tid now a foreign thread's (a
    /// tid used again): the foreign thread is never signalled.
    #[cfg(target_os = "linux")]
    fn child_stale(dir: &Path) {
        init(child_config(dir, None)).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (foreign, eintr, wr) = foreign_threads(&stop);
        std::thread::sleep(Duration::from_millis(200));
        let poll_tid: u64 = fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .find(|t: &u64| {
                fs::read_to_string(format!("/proc/self/task/{t}/comm"))
                    .is_ok_and(|n| n.trim() == "diag-poll")
            })
            .unwrap();
        let mut c = Crumbs::new();
        c.tid = poll_tid;
        c.ours.store(true, Ordering::Release);
        c.interruptible.store(true, Ordering::Release);
        c.started.store(12_345, Ordering::Relaxed);
        let (lo, hi) = platform::stack_bounds();
        c.stack_lo.store(lo, Ordering::Relaxed);
        c.stack_hi.store(hi, Ordering::Relaxed);
        let mut map = HashMap::new();
        map.insert(poll_tid, Arc::new(c));
        let mods = platform::modules();
        let dumped = platform::threads(Scope::All, &map, &mods);
        let got = dumped.iter().find(|t| t.id == poll_tid).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let frames = got.frames.is_ok();
        end_foreign(&stop, foreign, wr);
        say(&format!("stale {} {frames}", eintr.load(Ordering::Relaxed)));
    }

    /// Where a registered thread waits: a frame of the dump must fall in it.
    #[inline(never)]
    fn parked(lock: &Mutex<()>) {
        let _p = phase("waiting for the lock");
        drop(std::hint::black_box(lock.lock().unwrap()));
    }

    /// Foreign threads, as a library's would be: an epoll loop (Linux) and
    /// a poll loop (a libpulse-like main loop) that both end on EINTR - the
    /// count of their EINTRs is what a dump must leave at 0. They end when
    /// `stop` turns true and their pipe is written.
    #[cfg(unix)]
    fn foreign_threads(
        stop: &Arc<AtomicBool>,
    ) -> (
        Vec<std::thread::JoinHandle<()>>,
        Arc<AtomicUsize>,
        std::ffi::c_int,
    ) {
        use std::ffi::c_int;
        let eintr = Arc::new(AtomicUsize::new(0));
        let mut fds = [0 as c_int; 2];
        // SAFETY: a pipe into a two-int array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let rd = fds[0];
        let mut handles = Vec::new();
        let (e, st) = (Arc::clone(&eintr), Arc::clone(stop));
        handles.push(
            std::thread::Builder::new()
                .name("diag-poll".into())
                .spawn(move || {
                    while !st.load(Ordering::Relaxed) {
                        let mut p = libc::pollfd {
                            fd: rd,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        // SAFETY: poll on one pollfd, no timeout.
                        let r = unsafe { libc::poll(&mut p, 1, -1) };
                        if r < 0 {
                            // (the libpulse-like loop ends on EINTR)
                            e.fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                    }
                })
                .unwrap(),
        );
        #[cfg(target_os = "linux")]
        {
            let (e, st) = (Arc::clone(&eintr), Arc::clone(stop));
            handles.push(
                std::thread::Builder::new()
                    .name("diag-epoll".into())
                    .spawn(move || {
                        // SAFETY: an epoll set with the pipe's read end, waited on.
                        unsafe {
                            let ep = libc::epoll_create1(libc::EPOLL_CLOEXEC);
                            let mut ev = libc::epoll_event {
                                events: libc::EPOLLIN as u32,
                                u64: 0,
                            };
                            libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, rd, &mut ev);
                            while !st.load(Ordering::Relaxed) {
                                let mut out = [libc::epoll_event { events: 0, u64: 0 }; 1];
                                if libc::epoll_wait(ep, out.as_mut_ptr(), 1, -1) < 0 {
                                    e.fetch_add(1, Ordering::Relaxed);
                                    return;
                                }
                            }
                            libc::close(ep);
                        }
                    })
                    .unwrap(),
            );
        }
        (handles, eintr, fds[1])
    }

    #[cfg(unix)]
    fn end_foreign(
        stop: &AtomicBool,
        handles: Vec<std::thread::JoinHandle<()>>,
        wr: std::ffi::c_int,
    ) {
        stop.store(true, Ordering::Relaxed);
        // SAFETY: one byte into our own pipe.
        unsafe { libc::write(wr, b"x".as_ptr() as *const std::ffi::c_void, 1) };
        for h in handles {
            h.join().unwrap();
        }
    }

    /// Holds the loader's lock (as a dlopen that never ends would) until
    /// `release` turns true.
    #[cfg(target_os = "linux")]
    fn hold_loader_lock(release: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
        static RELEASE: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
        let _ = RELEASE.set(release);
        extern "C" fn held(
            _i: *mut libc::dl_phdr_info,
            _s: libc::size_t,
            _d: *mut std::ffi::c_void,
        ) -> std::ffi::c_int {
            while !RELEASE.get().is_some_and(|r| r.load(Ordering::Relaxed)) {
                std::thread::sleep(Duration::from_millis(5));
            }
            1
        }
        std::thread::Builder::new()
            .name("diag-loader".into())
            // SAFETY: the callback only waits.
            .spawn(|| unsafe {
                libc::dl_iterate_phdr(Some(held), std::ptr::null_mut());
            })
            .unwrap()
    }

    fn child_dump(dir: &Path) {
        init(child_config(dir, None)).unwrap();
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let l2 = Arc::clone(&lock);
        let blocked = std::thread::Builder::new()
            .name("diag-blocked".into())
            .spawn(move || {
                register_thread_interruptible();
                parked(&l2);
            })
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        // (one of ours, registered without interruption: listed, never signalled)
        let s3 = Arc::clone(&stop);
        let listed = std::thread::Builder::new()
            .name("diag-listed".into())
            .spawn(move || {
                register_thread();
                let _p = phase("listed work");
                while !s3.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .unwrap();
        let s2 = Arc::clone(&stop);
        let sleeper = std::thread::Builder::new()
            .name("diag-sleeper".into())
            .spawn(move || {
                while !s2.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .unwrap();
        #[cfg(unix)]
        let (foreign, eintr, wr) = foreign_threads(&stop);
        #[cfg(target_os = "linux")]
        let release = Arc::new(AtomicBool::new(false));
        #[cfg(target_os = "linux")]
        let loader = hold_loader_lock(Arc::clone(&release));
        std::thread::sleep(Duration::from_millis(300));
        say(&format!(
            "ready {} {:#x}",
            std::process::id(),
            parked as fn(&Mutex<()>) as usize
        ));
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        #[cfg(target_os = "linux")]
        {
            release.store(true, Ordering::Relaxed);
            loader.join().unwrap();
        }
        drop(held);
        stop.store(true, Ordering::Relaxed);
        blocked.join().unwrap();
        sleeper.join().unwrap();
        listed.join().unwrap();
        #[cfg(unix)]
        {
            end_foreign(&stop, foreign, wr);
            say(&format!("eintr {}", eintr.load(Ordering::Relaxed)));
        }
        say("alive");
    }

    /// A stand-in for an eframe app: frames only when asked (the waker) -
    /// and, with `stall`, one frame after a second that takes 6 s. Foreign
    /// threads beside it must not see an EINTR from the watchdog's dump.
    fn child_gui(dir: &Path, stall: bool) {
        init(child_config(dir, Some(STALL_AFTER))).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(unix)]
        let (foreign, eintr, wr) = foreign_threads(&stop);
        let (tx, rx) = mpsc::channel::<()>();
        let tx = Mutex::new(tx);
        set_waker(move || {
            let _ = lock(&tx).send(());
        });
        let gui = std::thread::Builder::new()
            .name("diag-gui".into())
            .spawn(move || {
                let started = Instant::now();
                let mut frames = 0u32;
                drop(heartbeat());
                let mut stalled = !stall;
                while started.elapsed() < Duration::from_secs(14) {
                    if !stalled && started.elapsed() > Duration::from_secs(1) {
                        stalled = true;
                        let _f = heartbeat();
                        let _p = phase("artificial stall");
                        std::thread::sleep(Duration::from_secs(6));
                    }
                    if rx.recv_timeout(Duration::from_millis(50)).is_ok() {
                        let _f = heartbeat();
                        frames += 1;
                    }
                }
                frames
            })
            .unwrap();
        // (one of ours that is not the GUI thread: the watchdog leaves it be)
        let s2 = Arc::clone(&stop);
        let worker = std::thread::Builder::new()
            .name("diag-worker".into())
            .spawn(move || {
                register_thread_interruptible();
                while !s2.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .unwrap();
        let frames = gui.join().unwrap();
        #[cfg(unix)]
        {
            end_foreign(&stop, foreign, wr);
            say(&format!("eintr {}", eintr.load(Ordering::Relaxed)));
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
        flush();
        say(&format!("done {frames}"));
    }

    /// A window at rest whose GUI thread waits in poll() as an event loop
    /// does, draws only when asked (two frames, as egui), and after 8 s
    /// hangs between two frames for 5 s. Limit 2 s.
    #[cfg(target_os = "linux")]
    fn child_rest(dir: &Path) {
        init(child_config(dir, Some(Duration::from_secs(2)))).unwrap();
        let (rd, wr) = unix::nonblocking_pipe().unwrap();
        set_waker(move || {
            // SAFETY: one byte into our own pipe.
            unsafe { libc::write(wr, b"w".as_ptr().cast(), 1) };
        });
        let gui = std::thread::Builder::new()
            .name("diag-gui".into())
            .spawn(move || {
                let started = Instant::now();
                let (mut before, mut after) = (0u32, 0u32);
                let mut hung = false;
                drop(heartbeat());
                while started.elapsed() < Duration::from_secs(15) {
                    if !hung && started.elapsed() >= Duration::from_secs(8) {
                        hung = true;
                        // (outside any frame: only a request shows it)
                        std::thread::sleep(Duration::from_secs(5));
                        // (the requests of the hang: read below)
                    }
                    let mut p = libc::pollfd {
                        fd: rd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: one pollfd of ours.
                    if unsafe { libc::poll(&mut p, 1, 1000) } <= 0 {
                        continue;
                    }
                    let mut buf = [0u8; 16];
                    // SAFETY: our pipe and our buffer.
                    if unsafe { libc::read(rd, buf.as_mut_ptr().cast(), buf.len()) } <= 0 {
                        continue;
                    }
                    if hung {
                        after += 1;
                    } else {
                        before += 1;
                    }
                    drop(heartbeat());
                    std::thread::sleep(Duration::from_millis(30));
                    drop(heartbeat());
                }
                (before, after)
            })
            .unwrap();
        let (before, after) = gui.join().unwrap();
        flush();
        say(&format!("asked {before} {after}"));
    }

    fn read_until(out: &mut impl BufRead, prefix: &str) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            assert!(
                out.read_line(&mut line).unwrap() > 0,
                "no '{prefix}' from the child"
            );
            // (libtest's "test ... " can come first on the line)
            let marker = format!("diag-child: {prefix}");
            if let Some(at) = line.find(&marker) {
                return line[at + marker.len()..].trim().to_string();
            }
        }
    }

    fn crash_text(dir: &Path) -> String {
        fs::read_to_string(dir.join(CRASH_FILE)).unwrap_or_default()
    }

    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// A start that crashes nothing leaves no crash.log (its header waits
    /// for the first entry).
    #[test]
    fn a_quiet_run_leaves_no_crash_log() {
        let dir = temp("quiet");
        let out = spawn_child("quiet", &dir).wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(!dir.join(CRASH_FILE).exists(), "{}", crash_text(&dir));
        assert!(dir.join("diag-test.log").exists());
    }

    #[test]
    fn a_panic_is_written_to_crash_log() {
        let dir = temp("panic");
        let out = spawn_child("panic", &dir).wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let crash = crash_text(&dir);
        assert!(crash.contains("--- diag-test 1.2.3, pid "), "{crash}");
        assert!(
            !crash.contains(&home_dir().unwrap_or_else(|| "\u{0}".into())),
            "{crash}"
        );
        #[cfg(unix)]
        assert!(crash.contains("(hanging? kill -USR1 "), "{crash}");
        #[cfg(windows)]
        assert!(crash.contains("EventWaitHandle"), "{crash}");
        assert!(
            crash.contains("panic in thread \"diag-panicker\""),
            "{crash}"
        );
        assert!(crash.contains("message: diag test panic 4711"), "{crash}");
        assert!(crash.contains("phases: about to panic"), "{crash}");
        assert!(crash.contains("diag.rs:"), "{crash}");
        assert!(crash.contains("backtrace:\n"), "{crash}");
        assert!(crash.contains("=== end of panic ==="), "{crash}");
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap();
        assert!(log.contains("INFO  diag: diag-test 1.2.3 started"), "{log}");
        assert!(log.contains("hello from the child"), "{log}");
        if home_dir().is_some() {
            assert!(log.contains("the home is ~/x"), "{log}");
        }
        assert!(
            log.contains("ERROR diag: panic in thread \"diag-panicker\""),
            "{log}"
        );
        #[cfg(unix)]
        {
            assert_eq!(mode(&dir.join(CRASH_FILE)), 0o600);
            assert_eq!(mode(&dir.join("diag-test.log")), 0o600);
            assert_eq!(mode(&dir), 0o700);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    fn ask_for_dump(pid: u32) {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut std::ffi::c_void;
            fn SetEvent(h: *mut std::ffi::c_void) -> i32;
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
        }
        let name: Vec<u16> = platform::event_name("diag-test", pid)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: EVENT_MODIFY_STATE on the child's event, set, closed.
        unsafe {
            let h = OpenEventW(2, 0, name.as_ptr());
            assert!(!h.is_null(), "the child's dump event is not there");
            assert_ne!(SetEvent(h), 0);
            CloseHandle(h);
        }
    }

    #[cfg(unix)]
    fn ask_for_dump(pid: u32) {
        // SAFETY: a signal to our own child.
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGUSR1) }, 0);
    }

    #[test]
    fn a_dump_writes_every_thread_and_the_process_goes_on() {
        let dir = temp("dump");
        let mut child = spawn_child("dump", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let ready = read_until(&mut out, "ready");
        let (pid, parked_at) = ready.split_once(' ').unwrap();
        let pid: u32 = pid.parse().unwrap();
        let parked_at = usize::from_str_radix(parked_at.trim_start_matches("0x"), 16).unwrap();
        #[cfg(target_os = "linux")]
        let tids: Vec<String> = fs::read_dir(format!("/proc/{pid}/task"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        ask_for_dump(pid);
        // (Linux: another thread holds the loader's lock all along - the
        // dump still ends, from the module list taken at the start)
        let started = Instant::now();
        let mut crash = String::new();
        while started.elapsed() < Duration::from_secs(30) {
            crash = crash_text(&dir);
            if crash.contains("=== end of thread dump ===") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // (SIGUSR1 reaches the diag thread only: every thread started after
        // init blocks it - the foreign loops among them)
        #[cfg(target_os = "linux")]
        for e in fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
            let t = e.unwrap().file_name().to_string_lossy().into_owned();
            let comm = fs::read_to_string(format!("/proc/{pid}/task/{t}/comm")).unwrap_or_default();
            let comm = comm.trim();
            if !comm.starts_with("diag") {
                continue; // (libtest's own, from before init)
            }
            let status = fs::read_to_string(format!("/proc/{pid}/task/{t}/status")).unwrap();
            let blk = status
                .lines()
                .find_map(|l| l.strip_prefix("SigBlk:"))
                .map(|v| u64::from_str_radix(v.trim(), 16).unwrap())
                .unwrap();
            let blocked = blk & (1 << (libc::SIGUSR1 - 1)) != 0;
            assert_eq!(blocked, comm != "diag", "{comm}: SigBlk {blk:x}");
        }
        // (a flood of kill -USR1 during and after a dump: no foreign EINTR)
        #[cfg(unix)]
        for _ in 0..300 {
            ask_for_dump(pid);
            std::thread::sleep(Duration::from_micros(500));
        }
        std::thread::sleep(Duration::from_millis(1500));
        let mut stdin = child.stdin.take().unwrap();
        let _ = writeln!(stdin, "go");
        drop(stdin);
        assert!(crash.contains("=== end of thread dump ==="), "{crash}");
        assert!(
            crash.contains(&format!(
                "thread dump ({}), pid {pid}",
                platform::TRIGGER_NAME
            )),
            "{crash}"
        );
        let section = |name: &str| -> String {
            let start = crash
                .find(&format!("\"{name}\""))
                .unwrap_or_else(|| panic!("no thread {name}: {crash}"));
            let rest = &crash[start..];
            let end = rest[1..].find("--- thread").map_or(rest.len(), |e| e + 1);
            rest[..end].to_string()
        };
        let blocked = section("diag-blocked");
        assert!(
            blocked.contains("phases: waiting for the lock"),
            "{blocked}"
        );
        let listed = section("diag-listed");
        assert!(listed.contains("phases: listed work"), "{listed}");
        #[cfg(target_os = "linux")]
        assert!(listed.contains("never interrupted"), "{listed}");
        let sleeper = section("diag-sleeper");
        let _ = section("diag");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            assert!(blocked.contains("#2 "), "{blocked}");
            // (the walk reached the function the thread waits in)
            let frames: Vec<usize> = blocked
                .lines()
                .filter_map(|l| l.trim().strip_prefix('#'))
                .filter_map(|l| l.split_whitespace().nth(1))
                .filter_map(|a| usize::from_str_radix(a.trim_start_matches("0x"), 16).ok())
                .collect();
            assert!(
                frames
                    .iter()
                    .any(|&f| f > parked_at && f < parked_at + 0x1000),
                "no frame in parked() at {parked_at:#x}: {blocked}"
            );
        }
        #[cfg(target_os = "linux")]
        {
            assert!(blocked.contains(" futex"), "{blocked}");
            assert!(
                blocked.contains("diag+0x") || blocked.contains("+0x"),
                "{blocked}"
            );
            // (not ours: listed with the kernel's view, never interrupted)
            assert!(sleeper.contains("not one of ours"), "{sleeper}");
            assert!(
                sleeper.contains("clock_nanosleep")
                    || sleeper.contains("nanosleep")
                    // a thread caught just as its sleep ends is "R running"
                    || sleeper.contains(" R running"),
                "{sleeper}"
            );
            for name in ["diag-epoll", "diag-poll", "diag-loader"] {
                assert!(section(name).contains("not one of ours"), "{name}: {crash}");
            }
            // (and the dump's own helper, stuck on the loader's lock)
            let listed: usize = crash
                .lines()
                .find_map(|l| l.strip_suffix(" threads"))
                .and_then(|n| n.parse().ok())
                .unwrap();
            assert!(listed == tids.len() || listed == tids.len() + 1, "{crash}");
            for t in &tids {
                assert!(crash.contains(&format!("--- thread {t} ")), "{t}: {crash}");
            }
            // (only the registered thread gave its stack)
            assert_eq!(crash.matches("    #0 ").count(), 1, "{crash}");
        }
        #[cfg(not(target_os = "linux"))]
        let _ = sleeper;
        #[cfg(windows)]
        let _ = parked_at;
        #[cfg(unix)]
        assert_eq!(
            read_until(&mut out, "eintr"),
            "0",
            "a foreign thread saw EINTR"
        );
        assert_eq!(read_until(&mut out, "alive"), "");
        assert!(child.wait().unwrap().success());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_closed_stderr_never_stops_the_log() {
        let dir = temp("epipe");
        let mut child = spawn_child_with("epipe", &dir, Stdio::piped());
        // (the read end closed at once: every echo gets EPIPE)
        drop(child.stderr.take());
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert_eq!(read_until(&mut out, "done"), "");
        assert!(child.wait().unwrap().success());
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap_or_default();
        assert!(log.contains("epipe line 199"), "{log}");
        assert!(log.contains("FINAL LINE"), "{log}");
        assert!(
            !crash_text(&dir).contains("panic in thread"),
            "{}",
            crash_text(&dir)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_diag_thread_survives_a_panic_and_a_dump_lists_objects_once() {
        let dir = temp("survive");
        let mut child = spawn_child("survive", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        #[cfg(target_os = "linux")]
        {
            let n: usize = read_until(&mut out, "enumerations").parse().unwrap();
            // (one dump with frames: one list - not one per frame)
            assert!(n <= 2, "{n} object lists for one dump");
        }
        assert_eq!(
            read_until(&mut out, "survived"),
            "true",
            "{}",
            crash_text(&dir)
        );
        assert!(child.wait().unwrap().success());
        assert!(crash_text(&dir).contains("a test's panic inside a dump"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The stop falls into the watchdog's own look, not its wait (a Mac
    /// under load, buddy's CI run 52945814715): it is said all the same.
    #[test]
    fn a_stop_inside_the_look_is_said_too() {
        let dir = temp("look");
        let mut child = spawn_child("look", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert_eq!(read_until(&mut out, "ready"), "");
        assert_eq!(read_until(&mut out, "done"), "");
        assert!(child.wait().unwrap().success());
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap_or_default();
        assert!(log.contains("the process was stopped for 2."), "{log}");
        assert!(!log.contains("stalled"), "{log}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_process_is_no_stall() {
        let dir = temp("busy");
        let mut child = spawn_child("busy", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert_eq!(read_until(&mut out, "ready"), "");
        let pid = child.id() as libc::pid_t;
        std::thread::sleep(Duration::from_secs(1));
        // SAFETY: signals to our own child.
        unsafe { libc::kill(pid, libc::SIGSTOP) };
        std::thread::sleep(Duration::from_secs(5));
        unsafe { libc::kill(pid, libc::SIGCONT) };
        assert_eq!(read_until(&mut out, "done"), "");
        assert!(child.wait().unwrap().success());
        let crash = crash_text(&dir);
        assert!(!crash.contains("thread dump"), "{crash}");
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap_or_default();
        assert!(log.contains("the process was stopped for"), "{log}");
        assert!(!log.contains("stalled"), "{log}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stale_record_never_signals_a_foreign_thread() {
        let dir = temp("stale");
        let mut child = spawn_child("stale", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert_eq!(read_until(&mut out, "stale"), "0 false");
        assert!(child.wait().unwrap().success());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unloaded_library_is_read_without_a_fault() {
        match platform::test_row_after_dlclose() {
            Some(lib) => eprintln!("{lib}: loaded, listed, unloaded, looked up: no fault"),
            None => eprintln!("no library here could be unloaded for good: nothing to show"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_wrapping_cfa_length_ends_the_run() {
        // DW_CFA_remember_state, DW_CFA_def_cfa_expression of 2^64 - 12 bytes
        let mut bytes = vec![0x0a, 0x0f, 0xf4];
        bytes.extend([0xff; 8]);
        bytes.push(0x01);
        assert!(platform::test_run(&bytes));
        // (and a long remember_state chain is bounded)
        assert!(platform::test_run(&[0x0a; 100_000]));
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn a_walk_that_goes_astray_prints_no_stack_word() {
        let frames = platform::test_unwind_junk();
        assert_eq!(frames.len(), 1, "{frames:x?}");
    }

    #[test]
    fn two_writers_rotate_without_losing_lines() {
        let dir = temp("two");
        make_private_dir(&dir).unwrap();
        let path = dir.join("t.log");
        let mut a = RotatingFile::new(path.clone(), 300, 3);
        let mut b = RotatingFile::new(path.clone(), 300, 3);
        a.write("A first\n");
        for i in 0..60 {
            b.write(&format!("B line {i:03} ....................\n"));
        }
        a.write("A LATE\n");
        a.flush();
        let now = fs::read_to_string(&path).unwrap();
        assert!(now.contains("A LATE"), "{now}");
        // (a file moved away under a writer - another instance's rotation,
        // logrotate: the next line goes to the file at the path)
        let mut c = RotatingFile::new(path.clone(), 300, 3);
        c.write("C first\n");
        fs::rename(&path, dir.join("moved.log")).unwrap();
        c.write("C LATE\n");
        c.flush();
        assert!(fs::read_to_string(&path).unwrap().contains("C LATE"));
        assert!(
            !fs::read_to_string(dir.join("moved.log"))
                .unwrap()
                .contains("C LATE")
        );
        for i in 0..3 {
            let p = if i == 0 {
                path.clone()
            } else {
                dir.join(format!("t.log.{i}"))
            };
            if let Ok(m) = fs::metadata(&p) {
                assert!(m.len() <= 300, "{}: {}", p.display(), m.len());
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_lock_is_had_and_excludes_another_handle() {
        // (Windows: an append-only handle can't be locked - Access is denied)
        let dir = temp("lockhad");
        make_private_dir(&dir).unwrap();
        let path = dir.join("l.log");
        let held = lock_file(&path).expect("the lock");
        let other = open_private_as(&dir.join("l.log.lock"), true).unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(held);
        // flock(2) belongs to the open file description, not to the descriptor: another test's
        // fork (before its exec) holds a copy of `held`'s description until the exec closes it
        // (the descriptor is close-on-exec), so the lock may outlive the drop for a moment.
        // Retried for up to 5 s; a lock that is never freed still fails.
        let t = Instant::now();
        loop {
            match other.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if t.elapsed() < Duration::from_secs(5) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("the lock was not freed by the drop: {e:?}"),
            }
        }
        drop(other);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The same, with processes being spawned all the time (review 4's probe: without the retry
    /// a try_lock right after the drop failed in a fifth of the rounds).
    #[cfg(unix)]
    #[test]
    fn the_lock_is_freed_by_a_drop_even_while_processes_are_spawned() {
        let dir = temp("lockspawn");
        make_private_dir(&dir).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let spawners: Vec<_> = (0..3)
            .map(|_| {
                let s = stop.clone();
                std::thread::spawn(move || {
                    while !s.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("true").status();
                    }
                })
            })
            .collect();
        for i in 0..300 {
            let path = dir.join(format!("l{}.log", i % 4));
            let held = lock_file(&path).expect("the lock");
            let other = open_private_as(&dir.join(format!("l{}.log.lock", i % 4)), true).unwrap();
            assert!(matches!(
                other.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            drop(held);
            let t = Instant::now();
            while other.try_lock().is_err() {
                assert!(
                    t.elapsed() < Duration::from_secs(5),
                    "the lock was never freed (round {i})"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        stop.store(true, Ordering::Relaxed);
        for s in spawners {
            s.join().unwrap();
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_rotation_keeps_a_full_older_file() {
        let dir = temp("crashrot");
        make_private_dir(&dir).unwrap();
        let path = Arc::new(dir.join("c.log"));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let path = Arc::clone(&path);
                std::thread::spawn(move || {
                    let entry = format!("{}\n", "x".repeat(99));
                    for _ in 0..200 {
                        append_capped(&path, &entry, 4000);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let older = fs::metadata(dir.join("c.log.1")).unwrap().len();
        assert!(
            older > 4000,
            "c.log.1 is {older} bytes: a small file was rotated over a full one"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_refused_and_the_folder_narrowed() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = temp("links");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        make_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        let victim = dir.join("victim.txt");
        fs::write(&victim, "precious").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.join("crash.log");
        symlink(&victim, &link).unwrap();
        assert!(open_private(&link).is_err());
        append_capped(&link, "header\n", 1000);
        assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
        assert_eq!(mode(&victim), 0o644);
        let dangling = dir.join("x.log");
        symlink(dir.join("nothing"), &dangling).unwrap();
        assert!(open_private(&dangling).is_err());
        assert!(!dir.join("nothing").exists());
        let real = temp("links-real");
        fs::create_dir_all(&real).unwrap();
        let linked = dir.join("logs");
        symlink(&real, &linked).unwrap();
        assert!(make_private_dir(&linked).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&real);
    }

    #[cfg(windows)]
    #[test]
    fn a_taken_event_name_is_never_used() {
        let (h1, n1) = platform::create_event("diag-test-taken").unwrap();
        let (h2, n2) = platform::create_event("diag-test-taken").unwrap();
        assert_ne!(n1, n2);
        assert!(n2.starts_with(&n1));
        let _ = (h1, h2);
    }

    #[cfg(windows)]
    #[test]
    fn windows_times_carry_the_local_offset() {
        let off = platform::utc_offset();
        assert!(off.abs() <= 14 * 3600 && off % 900 == 0, "{off}");
        let t = timestamp(SystemTime::now(), false);
        let sign = if off < 0 { '-' } else { '+' };
        let a = off.unsigned_abs();
        assert!(
            t.ends_with(&format!("{sign}{:02}{:02}", a / 3600, a % 3600 / 60)),
            "{t}"
        );
    }

    #[cfg(unix)]
    fn mkfifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }

    /// Runs `f` on a thread of its own: done within `limit`, or the test fails.
    fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(limit).expect("it hung")
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_at_a_log_path_never_hangs() {
        let dir = temp("fifo");
        make_private_dir(&dir).unwrap();
        for name in ["crash.log", "t.log", "y.log.lock"] {
            mkfifo(&dir.join(name));
        }
        let d = dir.clone();
        within(Duration::from_secs(5), move || {
            assert!(open_private(&d.join("crash.log")).is_err());
            append_capped(&d.join("crash.log"), "x\n", 1000);
            let mut f = RotatingFile::new(d.join("t.log"), 1000, 3);
            f.write("line\n");
            // (its lock a FIFO: written without the lock)
            append_capped(&d.join("y.log"), "y\n", 1000);
        });
        assert_eq!(fs::read_to_string(dir.join("y.log")).unwrap(), "y\n");
        // (and init itself, with FIFOs at crash.log and its log)
        let dir2 = temp("fifo-init");
        make_private_dir(&dir2).unwrap();
        mkfifo(&dir2.join("crash.log"));
        mkfifo(&dir2.join("diag-test.log"));
        let mut child = spawn_child("fifo", &dir2);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (ms, _out) = within(Duration::from_secs(10), move || {
            let ms: u128 = read_until(&mut out, "init").parse().unwrap();
            // (kept open: the child's last lines must not meet a closed pipe)
            (ms, out)
        });
        assert!(ms < 3000, "init took {ms} ms");
        assert!(child.wait().unwrap().success());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn a_lock_held_elsewhere_is_waited_for_a_while_only() {
        let dir = temp("lockheld");
        make_private_dir(&dir).unwrap();
        // (another process's lock: another open of the lock file)
        let held = open_private_as(&dir.join("c.log.lock"), true).unwrap();
        held.lock().unwrap();
        let d = dir.clone();
        let took = within(Duration::from_secs(5), move || {
            let started = Instant::now();
            append_capped(&d.join("c.log"), "written\n", 1000);
            started.elapsed()
        });
        assert!(
            took >= LOCK_WAIT && took < LOCK_WAIT + Duration::from_secs(1),
            "{took:?}"
        );
        assert_eq!(fs::read_to_string(dir.join("c.log")).unwrap(), "written\n");
        drop(held);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dumps_asked_for_are_capped() {
        let mut q = Vec::new();
        for i in 0..10 {
            let kept = queue_request(&mut q, &format!("r{i}"));
            assert_eq!(kept, i < MAX_REQUESTS);
        }
        assert_eq!(q.len(), MAX_REQUESTS);
    }

    /// 30 s of `kill -USR1` as fast as two threads can send it; then a dump
    /// asked for comes within 2 s (an interrupted sleep never grows).
    #[cfg(unix)]
    #[test]
    fn a_long_usr1_flood_never_starves_the_diag_thread() {
        let dir = temp("flood");
        let mut child = spawn_child("flood", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert_eq!(read_until(&mut out, "ready"), "");
        let pid = child.id() as libc::pid_t;
        let stop = Arc::new(AtomicBool::new(false));
        let flooders: Vec<_> = (0..2)
            .map(|_| {
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        // SAFETY: a signal to our own child.
                        unsafe { libc::kill(pid, libc::SIGUSR1) };
                    }
                })
            })
            .collect();
        std::thread::sleep(Duration::from_secs(30));
        stop.store(true, Ordering::Relaxed);
        for f in flooders {
            f.join().unwrap();
        }
        let mut stdin = child.stdin.take().unwrap();
        let _ = writeln!(stdin, "go");
        drop(stdin);
        let ms: i64 = read_until(&mut out, "after").parse().unwrap();
        assert!(
            (0..2000).contains(&ms),
            "the dump after the flood took {ms} ms"
        );
        assert!(child.wait().unwrap().success());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_sigusr2_taken_later_is_never_used() {
        let dir = temp("usr2");
        let mut child = spawn_child("usr2", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert_eq!(read_until(&mut out, "done"), "");
        assert!(child.wait().unwrap().success());
        let crash = crash_text(&dir);
        assert!(crash.contains("SIGUSR2 has another handler now"), "{crash}");
        assert!(!crash.contains("    #0 "), "{crash}");
        let _ = fs::remove_dir_all(&dir);
    }

    fn gui_run(scenario: &str) -> (String, String, u32) {
        let dir = temp(scenario);
        let mut child = spawn_child(scenario, &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        #[cfg(unix)]
        assert_eq!(
            read_until(&mut out, "eintr"),
            "0",
            "{scenario}: a foreign thread saw EINTR"
        );
        let frames: u32 = read_until(&mut out, "done").parse().unwrap();
        assert!(child.wait().unwrap().success());
        let crash = crash_text(&dir);
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        (crash, log, frames)
    }

    #[test]
    fn the_watchdog_writes_one_dump_for_a_stall_and_none_when_idle() {
        let idle = std::thread::spawn(|| gui_run("idle"));
        let (crash, log, _) = gui_run("stall");
        assert_eq!(
            crash.matches("thread dump (GUI stall").count(),
            1,
            "{crash}"
        );
        assert!(crash.contains("a frame has been running for 5."), "{crash}");
        assert!(
            crash.contains("phases: frame > artificial stall"),
            "{crash}"
        );
        assert!(crash.contains("[GUI]"), "{crash}");
        #[cfg(target_os = "linux")]
        {
            // (the watchdog interrupts the GUI thread only)
            assert_eq!(crash.matches("    #0 ").count(), 1, "{crash}");
            assert!(crash.contains("not interrupted for this dump"), "{crash}");
            assert!(crash.contains("not one of ours"), "{crash}");
        }
        assert_eq!(
            log.matches("WARN  diag: the GUI thread is stalled").count(),
            1,
            "{log}"
        );
        assert!(
            log.contains("INFO  diag: the GUI thread answers again"),
            "{log}"
        );

        let (crash, log, frames) = idle.join().unwrap();
        assert!(!crash.contains("thread dump"), "{crash}");
        assert!(!log.contains("stalled"), "{log}");
        // (asked for one after 5 s, and - at rest - again 10 s later: the
        // watchdog's pokes were answered)
        assert!(frames >= 1, "{frames} frames");
    }

    /// Whether this system shows where a thread waits (a /proc without
    /// `syscall`, or one this process may not read, does not: the tests of
    /// that view say so and pass - the watchdog then goes by time alone).
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn kernel_says() -> bool {
        let says = platform::waits_for_events(os_tid()).is_some();
        if !says {
            eprintln!("\n*** SKIPPED: /proc/self/task/<tid>/syscall cannot be read here ***\n");
        }
        says
    }

    /// End to end: a window at rest is asked for a frame less and less
    /// often (2 s, then 4 s, then 8 s after its last one - not every 2 s),
    /// and a GUI thread that hangs between two frames while the next
    /// request is 6 s away is still found within the hang.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn a_window_at_rest_costs_fewer_frames_and_its_hang_is_still_dumped() {
        if !kernel_says() {
            return;
        }
        let dir = temp("rest");
        let started = Instant::now();
        let mut child = spawn_child("rest", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let asked = read_until(&mut out, "asked");
        assert!(child.wait().unwrap().success());
        assert!(started.elapsed() < Duration::from_secs(40));
        let crash = crash_text(&dir);
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        let (before, after) = asked.split_once(' ').unwrap();
        // (every 2 s it would be three in the first 8 s)
        assert_eq!(before, "2", "requests at rest\n{log}");
        assert_eq!(
            crash
                .matches("thread dump (GUI stall: no frame for")
                .count(),
            1,
            "{crash}\n{log}"
        );
        assert!(crash.contains("one asked for was not drawn"), "{crash}");
        assert!(crash.contains("[GUI]"), "{crash}");
        assert!(
            log.contains("INFO  diag: the GUI thread answers again"),
            "{log}"
        );
        assert!(after.parse::<u32>().unwrap() >= 1, "{asked}");
    }

    #[test]
    fn folders() {
        // (built from the host's own absolute paths: "/home/u" is not
        // absolute on Windows)
        let base = std::env::temp_dir();
        let home = base.join("home");
        let state = base.join("st");
        let env = |vars: Vec<(&'static str, PathBuf)>| {
            move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
        };
        let linux = env(vec![
            ("HOME", home.clone()),
            ("XDG_STATE_HOME", state.clone()),
        ]);
        assert_eq!(
            dir_for("t", "linux", linux),
            Some(state.join("t").join("logs"))
        );
        let relative = env(vec![
            ("HOME", home.clone()),
            ("XDG_STATE_HOME", "st".into()),
        ]);
        assert_eq!(
            dir_for("t", "linux", relative),
            Some(home.join(".local").join("state").join("t").join("logs"))
        );
        assert_eq!(
            dir_for("t", "macos", env(vec![("HOME", home.clone())])),
            Some(home.join("Library").join("Logs").join("t"))
        );
        assert_eq!(
            dir_for("t", "windows", env(vec![("LOCALAPPDATA", base.clone())])),
            Some(base.join("t").join("logs"))
        );
        assert_eq!(
            dir_for("t", "windows", env(vec![("USERPROFILE", home.clone())])),
            Some(home.join("AppData").join("Local").join("t").join("logs"))
        );
        assert_eq!(dir_for("t", "linux", env(Vec::new())), None);
    }

    #[test]
    fn home_is_scrubbed() {
        assert_eq!(
            scrub_with("/home/u/x and /home/u", Some("/home/u/")),
            "~/x and ~"
        );
        assert_eq!(
            scrub_with("C:\\Users\\u\\a C:/Users/u/b", Some("C:\\Users\\u")),
            "~\\a ~/b"
        );
        assert_eq!(scrub_with("/x", Some("/")), "/x");
        assert_eq!(scrub_with("/x", None), "/x");
        let p = payload_text(
            &String::from("open /home/u/secret failed"),
            true,
            Some("/home/u"),
        );
        assert_eq!(p, "open ~/secret failed");
        let q = payload_text(&String::from("SMS text"), false, None);
        assert!(!q.contains("SMS"), "{q}");
        let long = payload_text(&"é".repeat(2000), true, None);
        assert!(long.len() <= PANIC_TEXT_MAX);
    }

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(civil(1_733_823_386), (2024, 12, 10, 9, 36, 26));
        assert_eq!(civil(-1), (1969, 12, 31, 23, 59, 59));
        assert_eq!(uptime(59_999), "59s");
        assert_eq!(uptime(3_725_000), "1h 2m");
    }

    #[test]
    fn levels() {
        use log::Level::*;
        let own = ["axross_amp"];
        assert!(level_allowed(Info, "axross_amp::app", &own, false));
        assert!(!level_allowed(Debug, "axross_amp", &own, false));
        assert!(level_allowed(Debug, "axross_amp", &own, true));
        assert!(!level_allowed(Info, "wgpu_core", &own, false));
        assert!(level_allowed(Warn, "wgpu_core", &own, false));
        assert!(level_allowed(Info, "wgpu_core", &own, true));
        assert!(!level_allowed(Info, "axross_ampx", &own, false));
        assert!(level_allowed(Info, "diag", &own, false));
        assert_eq!(stall_limit(Some(STALL_AFTER), Some("0")), (None, false));
        assert_eq!(
            stall_limit(None, Some("2.5")),
            (Some(Duration::from_millis(2500)), false)
        );
        assert_eq!(
            stall_limit(Some(STALL_AFTER), None),
            (Some(STALL_AFTER), false)
        );
        // (not a start's panic: ignored, and said)
        for bad in ["x", "5s", "1e20", "-3", "0.1", "inf", "NaN"] {
            assert_eq!(
                stall_limit(Some(STALL_AFTER), Some(bad)),
                (Some(STALL_AFTER), true),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_log_rotates_and_is_private() {
        let dir = temp("rotate");
        make_private_dir(&dir).unwrap();
        let path = dir.join("t.log");
        let mut f = RotatingFile::new(path.clone(), 100, 3);
        for i in 0..20 {
            f.write(&format!("line {i:02} .......................\n"));
        }
        f.flush();
        let names: Vec<_> = (0..4)
            .map(|i| {
                if i == 0 {
                    path.clone()
                } else {
                    dir.join(format!("t.log.{i}"))
                }
            })
            .collect();
        assert!(names[0].exists() && names[1].exists() && names[2].exists());
        assert!(!names[3].exists());
        for n in &names[..3] {
            assert!(fs::metadata(n).unwrap().len() <= 100);
            #[cfg(unix)]
            assert_eq!(mode(n), 0o600);
        }
        assert!(fs::read_to_string(&names[0]).unwrap().contains("line 19"));
        #[cfg(unix)]
        {
            // (an older file with wider rights is narrowed)
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            drop(RotatingFile::new(path.clone(), 100, 3));
            assert_eq!(mode(&path), 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn breadcrumbs() {
        let c = mine().unwrap();
        {
            let _a = phase("outer");
            let _b = phase("inner");
            let s = c.snapshot();
            let names: Vec<_> = s.phases.iter().map(|p| p.0).collect();
            assert_eq!(names, ["outer", "inner"]);
            let line = phases_line(&s, now_ms()).unwrap();
            assert!(line.starts_with("    phases: outer > inner ("), "{line}");
        }
        assert!(c.snapshot().phases.is_empty());
        let guards: Vec<_> = (0..CRUMBS + 3).map(|_| phase("deep")).collect();
        assert_eq!(c.snapshot().deeper, 3);
        drop(guards);
        assert!(c.snapshot().phases.is_empty());
    }

    fn gui(now: u64, depth: usize, begun: u64, ended: u64, last_begin: u64, last_end: u64) -> Gui {
        Gui {
            now,
            seen: true,
            closed: false,
            depth,
            begun,
            ended,
            last_begin,
            last_end,
            waker: true,
            parked: None,
        }
    }

    #[test]
    fn the_watchdog_rules() {
        let mut w = Watch::new(Duration::from_secs(5));
        // idle, answering every poke (asked for after the limit)
        assert_eq!(w.tick(gui(1_000, 0, 1, 1, 0, 100)), Act::Nothing);
        assert_eq!(w.tick(gui(5_100, 0, 1, 1, 0, 100)), Act::Poke);
        assert_eq!(w.tick(gui(5_200, 0, 2, 2, 5_150, 5_160)), Act::Nothing);
        // (at rest the next one is asked for twice as long after)
        assert_eq!(w.tick(gui(10_200, 0, 2, 2, 5_150, 5_160)), Act::Nothing);
        assert_eq!(w.tick(gui(15_200, 0, 2, 2, 5_150, 5_160)), Act::Poke);
        // a poke not answered for the limit: a stall, once
        assert_eq!(w.tick(gui(20_100, 0, 2, 2, 5_150, 5_160)), Act::Nothing);
        assert!(matches!(
            w.tick(gui(20_300, 0, 2, 2, 5_150, 5_160)),
            Act::Stall(_, true)
        ));
        assert_eq!(w.tick(gui(25_300, 0, 2, 2, 5_150, 5_160)), Act::Nothing);
        assert_eq!(
            w.tick(gui(26_000, 0, 3, 3, 25_900, 25_950)),
            Act::Recovered(20_840)
        );
        // a long frame: a stall, a warning only within 10 minutes
        assert_eq!(w.tick(gui(27_000, 1, 4, 3, 26_000, 25_950)), Act::Nothing);
        assert!(matches!(
            w.tick(gui(31_000, 1, 4, 3, 26_000, 25_950)),
            Act::Stall(_, false)
        ));
        assert_eq!(w.tick(gui(32_000, 1, 4, 3, 26_000, 25_950)), Act::Nothing);
        assert!(matches!(
            w.tick(gui(32_100, 0, 4, 4, 26_000, 32_050)),
            Act::Recovered(_)
        ));
        assert!(matches!(
            w.tick(gui(700_000, 1, 5, 4, 690_000, 32_050)),
            Act::Stall(_, true)
        ));
        // no waker: no pokes
        let mut w = Watch::new(Duration::from_secs(5));
        let mut g = gui(60_000, 0, 1, 1, 0, 100);
        g.waker = false;
        assert_eq!(w.tick(g), Act::Nothing);
        // before the first frame: nothing
        g.seen = false;
        g.waker = true;
        assert_eq!(w.tick(g), Act::Nothing);
    }

    /// One answered request: the poke at `at`, then two frames (egui's
    /// two) right after it. Returns the frames begun after it.
    fn answer(w: &mut Watch, at: u64, begun: u64, parked: Option<bool>) -> u64 {
        let mut g = gui(at, 0, begun, begun, 0, 0);
        g.parked = parked;
        // (the frame before it ended exactly one pause ago)
        g.last_end = at - w.every;
        g.last_begin = g.last_end.saturating_sub(20);
        assert_eq!(w.tick(g), Act::Poke, "at {at}");
        let mut g = gui(at + 250, 0, begun + 2, begun + 2, at + 60, at + 80);
        g.parked = parked;
        assert_eq!(w.tick(g), Act::Nothing);
        begun + 2
    }

    #[test]
    fn a_window_at_rest_is_asked_less_often_and_one_in_use_as_before() {
        let mut w = Watch::new(Duration::from_secs(5));
        assert!(!w.probing());
        // at rest: 5, 10, 20, 40, 60, 60 s after the last frame
        let mut at = 5_000;
        let mut begun = 1;
        for (every, next) in [(5, 10), (10, 20), (20, 40), (40, 60), (60, 60), (60, 60)] {
            assert_eq!(w.every, every * 1000);
            begun = answer(&mut w, at, begun, None);
            assert_eq!(w.every, next * 1000);
            assert!(w.probing());
            let end = at + 80;
            // (not a tick sooner)
            let early = gui(end + next * 1000 - 100, 0, begun, begun, at + 60, end);
            assert_eq!(w.tick(early), Act::Nothing);
            at = end + next * 1000;
        }
        // a request at rest that is not answered: a stall a limit later,
        // however long the window had been at rest
        let last = at - 60_000;
        assert_eq!(w.tick(gui(at, 0, begun, begun, last - 20, last)), Act::Poke);
        assert_eq!(
            w.tick(gui(at + 4_900, 0, begun, begun, last - 20, last)),
            Act::Nothing
        );
        assert!(matches!(
            w.tick(gui(at + 5_000, 0, begun, begun, last - 20, last)),
            Act::Stall(_, true)
        ));
        // the window in use again (more frames than a request brings):
        // from then on every 5 s again
        let mut w = Watch::new(Duration::from_secs(5));
        let begun = answer(&mut w, 5_000, 1, None);
        let begun = answer(&mut w, 15_080, begun, None);
        assert_eq!(w.every, 20_000);
        // (a frame or two of the window's own - a clock, a light - is no use)
        let own = gui(20_000, 0, begun + 4, begun + 4, 19_900, 19_950);
        assert_eq!(w.tick(own), Act::Nothing);
        assert_eq!(w.every, 20_000);
        assert!(w.probing());
        let used = gui(21_000, 0, begun + 30, begun + 30, 20_900, 20_950);
        assert_eq!(w.tick(used), Act::Nothing);
        assert_eq!(w.every, 5_000);
        assert!(!w.probing());
        let g = gui(25_900, 0, begun + 30, begun + 30, 20_900, 20_950);
        assert_eq!(w.tick(g), Act::Nothing);
        let g = gui(25_950, 0, begun + 30, begun + 30, 20_900, 20_950);
        assert_eq!(w.tick(g), Act::Poke);
        // (... and at rest again after it: twice as long once more)
        let g = gui(26_200, 0, begun + 32, begun + 32, 26_000, 26_020);
        assert_eq!(w.tick(g), Act::Nothing);
        assert_eq!(w.every, 10_000);
        // a slow renderer that answers a request seconds late, frame by
        // frame: still the request's frames, still at rest
        let mut w = Watch::new(Duration::from_secs(5));
        let begun = answer(&mut w, 5_000, 1, None);
        let late = gui(9_000, 1, begun + 2, begun + 1, 8_990, 8_000);
        assert_eq!(w.tick(late), Act::Nothing);
        assert_eq!(w.every, 10_000);
        // a limit longer than the longest pause: never spaced out further
        let mut w = Watch::new(Duration::from_secs(90));
        answer(&mut w, 90_000, 1, None);
        assert_eq!(w.every, 90_000);
        assert!(!w.probing());
    }

    #[test]
    fn a_gui_thread_stuck_between_frames_at_rest_is_found_as_soon_as_in_use() {
        // at rest and in its wait for events: left alone
        let mut w = Watch::new(Duration::from_secs(5));
        let mut begun = answer(&mut w, 5_000, 1, Some(true));
        begun = answer(&mut w, 15_080, begun, Some(true));
        begun = answer(&mut w, 35_160, begun, Some(true));
        assert_eq!(w.every, 40_000);
        let at = |now: u64, parked: Option<bool>| {
            let mut g = gui(now, 0, begun, begun, 35_220, 35_240);
            g.parked = parked;
            g
        };
        assert_eq!(w.tick(at(41_000, Some(true))), Act::Nothing);
        // out of its wait before the limit is over: nothing yet
        assert_eq!(w.tick(at(40_000, Some(false))), Act::Nothing);
        assert_eq!(w.tick(at(40_200, Some(false))), Act::Nothing);
        // out of its wait for one tick only (it handled an event): nothing
        assert_eq!(w.tick(at(41_250, Some(false))), Act::Nothing);
        assert_eq!(w.tick(at(41_500, Some(true))), Act::Nothing);
        assert_eq!(w.tick(at(41_750, Some(false))), Act::Nothing);
        // ... for a second tick: asked at once, 34 s before its turn
        assert_eq!(w.tick(at(42_000, Some(false))), Act::Poke);
        assert_eq!(w.tick(at(46_900, Some(false))), Act::Nothing);
        let Act::Stall(why, true) = w.tick(at(47_000, Some(false))) else {
            panic!("no stall");
        };
        assert_eq!(why, "no frame for 11.8 s, one asked for was not drawn");
        // where the system does not say (None), time alone decides
        let mut w = Watch::new(Duration::from_secs(5));
        let mut begun = answer(&mut w, 5_000, 1, None);
        begun = answer(&mut w, 15_080, begun, None);
        let g = gui(30_000, 0, begun, begun, 15_140, 15_160);
        assert_eq!(w.tick(g), Act::Nothing);
        assert_eq!(w.tick(g), Act::Nothing);
        let g = gui(35_160, 0, begun, begun, 15_140, 15_160);
        assert_eq!(w.tick(g), Act::Poke);
    }

    /// The kernel's view tells an idle event loop from a thread that is
    /// stuck or busy.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn the_kernel_says_whether_a_thread_waits_for_events() {
        if !kernel_says() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<u64>();
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: an array of two ints for pipe().
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (rd, wr) = (fds[0], fds[1]);
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| {
            let tx = tx.clone();
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    tx.send(os_tid()).unwrap();
                    f();
                })
                .unwrap()
        };
        let s = Arc::clone(&stop);
        let polling = spawn(
            "poll",
            Box::new(move || {
                while !s.load(Ordering::Relaxed) {
                    let mut p = libc::pollfd {
                        fd: rd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: one pollfd of ours.
                    unsafe { libc::poll(&mut p, 1, 200) };
                }
            }),
        );
        let poll_tid = rx.recv().unwrap();
        let s = Arc::clone(&stop);
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let l2 = Arc::clone(&lock);
        let stuck = spawn(
            "stuck",
            Box::new(move || {
                drop(l2.lock());
            }),
        );
        let stuck_tid = rx.recv().unwrap();
        let spinning = spawn(
            "spin",
            Box::new(move || {
                while !s.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            }),
        );
        let spin_tid = rx.recv().unwrap();
        // (each of them a few times: a poll that just timed out is between
        // two calls for a moment)
        let seen = |tid: u64, want: bool| {
            let started = Instant::now();
            let mut hits = 0;
            while started.elapsed() < Duration::from_secs(10) && hits < 5 {
                if platform::waits_for_events(tid) == Some(want) {
                    hits += 1;
                } else {
                    hits = 0;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            hits >= 5
        };
        assert!(seen(poll_tid, true), "a thread in poll()");
        assert!(seen(stuck_tid, false), "a thread waiting for a lock");
        assert!(seen(spin_tid, false), "a thread in a loop");
        // (a thread that is gone: unknown)
        stop.store(true, Ordering::Relaxed);
        drop(held);
        for t in [polling, stuck, spinning] {
            t.join().unwrap();
        }
        assert_eq!(platform::waits_for_events(spin_tid), None);
        // SAFETY: our pipe.
        unsafe {
            libc::close(rd);
            libc::close(wr);
        }
    }

    #[test]
    fn a_frozen_process_and_a_closed_window_are_no_stall() {
        // a frame open when the process was stopped for 8 s
        let mut w = Watch::new(Duration::from_secs(5));
        assert_eq!(w.tick(gui(1_000, 1, 1, 0, 900, 0)), Act::Nothing);
        w.resumed(9_000);
        assert_eq!(w.tick(gui(9_100, 1, 1, 0, 900, 0)), Act::Nothing);
        // (still the same frame a full limit after the resume: a stall)
        assert!(matches!(
            w.tick(gui(14_100, 1, 1, 0, 900, 0)),
            Act::Stall(_, true)
        ));
        // a poke outstanding across a stop
        let mut w = Watch::new(Duration::from_secs(5));
        assert_eq!(w.tick(gui(5_200, 0, 1, 1, 0, 100)), Act::Poke);
        w.resumed(12_000);
        assert_eq!(w.tick(gui(12_100, 0, 1, 1, 0, 100)), Act::Nothing);
        // a closed window: nothing at all
        let mut w = Watch::new(Duration::from_secs(5));
        let mut g = gui(60_000, 1, 1, 0, 0, 0);
        g.closed = true;
        assert_eq!(w.tick(g), Act::Nothing);
        g.depth = 0;
        assert_eq!(w.tick(g), Act::Nothing);
    }

    // ------------------------------------------------ fatal signals, exits

    #[cfg(target_os = "linux")]
    extern "C" fn foreign_fault(_: *mut std::ffi::c_void) -> *mut std::ffi::c_void {
        let name = c"fatal-foreign";
        // SAFETY: names the thread, then reads an address that is not mapped.
        unsafe {
            libc::prctl(libc::PR_SET_NAME, name.as_ptr() as libc::c_ulong, 0, 0, 0);
            std::ptr::read_volatile(std::hint::black_box(8usize as *const u8));
        }
        std::ptr::null_mut()
    }
    /// A store to address 0 by one instruction: the real fault of a null
    /// pointer (the compiler's debug checks would turn a Rust-level null
    /// write into a panic first).
    #[cfg(target_os = "linux")]
    fn null_store() {
        // SAFETY: faults on purpose: the test is the signal.
        unsafe {
            #[cfg(target_arch = "x86_64")]
            std::arch::asm!("mov byte ptr [{0}], 1", in(reg) std::hint::black_box(0usize));
            #[cfg(target_arch = "aarch64")]
            std::arch::asm!("strb wzr, [{0}]", in(reg) std::hint::black_box(0usize));
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            std::ptr::read_volatile(std::hint::black_box(8usize as *const u8));
        }
    }

    #[cfg(target_os = "linux")]
    fn recurse(n: u64) -> u64 {
        let buf = [n as u8; 512];
        let r = if n == u64::MAX { 0 } else { recurse(n + 1) };
        std::hint::black_box(&buf);
        r + u64::from(buf[0])
    }

    /// The child side of the fatal-signal tests: dies of the signal `kind`
    /// names, in a thread called "fatal-thread" (or a foreign one, made by
    /// pthread_create, without the alternate stack std gives its threads).
    #[cfg(target_os = "linux")]
    fn child_fatal(dir: &Path, kind: &str) {
        init(child_config(dir, None)).unwrap();
        log::info!("about to die: {kind}");
        flush();
        if kind == "fatal-foreign" {
            // SAFETY: a plain pthread: it faults and the process ends.
            unsafe {
                let mut t: libc::pthread_t = std::mem::zeroed();
                libc::pthread_create(
                    &mut t,
                    std::ptr::null(),
                    foreign_fault,
                    std::ptr::null_mut(),
                );
                libc::pthread_join(t, std::ptr::null_mut());
            }
            return;
        }
        let kind = kind.to_string();
        let mut b = std::thread::Builder::new().name("fatal-thread".into());
        if kind == "fatal-stack" {
            b = b.stack_size(256 * 1024);
        }
        let h = b
            .spawn(move || {
                register_thread();
                match kind.as_str() {
                    "fatal-segv" => {
                        // SAFETY: a read of an address that is not mapped: the
                        // fault is the test (a null pointer is refused by the
                        // debug checks of read_volatile; this is the same fault)
                        unsafe {
                            std::ptr::read_volatile(std::hint::black_box(8usize as *const u8))
                        };
                    }
                    "fatal-null" => null_store(),
                    "fatal-abort" => std::process::abort(),
                    "fatal-ill" => {
                        // SAFETY: raise sends the signal to this thread.
                        unsafe { libc::raise(libc::SIGILL) };
                    }
                    "fatal-fpe" => {
                        // SAFETY: as above.
                        unsafe { libc::raise(libc::SIGFPE) };
                    }
                    "fatal-stack" => {
                        std::hint::black_box(recurse(0));
                    }
                    "fatal-after-panic" => {
                        let _ = std::panic::catch_unwind(|| panic!("first, a panic"));
                        // SAFETY: as fatal-segv
                        unsafe {
                            std::ptr::read_volatile(std::hint::black_box(8usize as *const u8))
                        };
                    }
                    other => panic!("unknown fatal scenario {other}"),
                }
            })
            .unwrap();
        let _ = h.join();
        say("survived");
    }

    /// Runs the child `scenario`; its status, standard error and crash.log.
    #[cfg(target_os = "linux")]
    fn fatal_run(scenario: &str) -> (std::process::ExitStatus, String, String, PathBuf) {
        let dir = temp(scenario);
        let out = spawn_child_with(scenario, &dir, Stdio::piped())
            .wait_with_output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        (out.status, err, crash_text(&dir), dir)
    }

    #[cfg(target_os = "linux")]
    fn check_fatal(crash: &str, name: &str, thread: &str) {
        assert!(crash.contains("--- diag-test 1.2.3, pid "), "{crash}");
        assert_eq!(
            crash.matches("--- diag-test 1.2.3, pid ").count(),
            1,
            "{crash}"
        );
        assert!(crash.contains("FATAL SIGNAL"), "{crash}");
        assert!(crash.contains(&format!("signal: {name} (")), "{crash}");
        assert!(crash.contains(&format!("thread \"{thread}\"")), "{crash}");
        assert!(crash.contains("    #0 0x"), "{crash}");
        assert!(crash.contains("executable mappings:"), "{crash}");
        assert!(crash.contains("=== end of fatal signal ==="), "{crash}");
        // (the home folder never in it)
        if let Some(h) = home_dir().filter(|h| h.len() > 1) {
            assert!(!crash.contains(&h), "{crash}");
        }
    }

    #[cfg(target_os = "linux")]
    fn died_of(status: std::process::ExitStatus, sig: i32) {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(sig), "{status:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_segfault_is_written_and_the_process_still_dies_of_it() {
        let (status, _err, crash, dir) = fatal_run("fatal-segv");
        died_of(status, libc::SIGSEGV);
        check_fatal(&crash, "SIGSEGV", "fatal-thread");
        assert!(crash.contains("SEGV_MAPERR"), "{crash}");
        assert!(crash.contains("at address 0x8"), "{crash}");
        // the log has its lines up to the crash (flushed before it)
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap();
        assert!(log.contains("about to die: fatal-segv"), "{log}");
        // no normal end: no "exited normally", the marker stays for the next start
        assert!(!log.contains("exited normally"), "{log}");
        assert!(
            fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("running.")),
            "the marker of the killed run is left"
        );
        assert_eq!(mode(&dir.join(CRASH_FILE)), 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_null_store_is_written_with_its_address() {
        let (status, _err, crash, dir) = fatal_run("fatal-null");
        died_of(status, libc::SIGSEGV);
        check_fatal(&crash, "SIGSEGV", "fatal-thread");
        assert!(crash.contains("at address 0x0"), "{crash}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_abort_is_written_and_the_process_still_dies_of_it() {
        let (status, _err, crash, dir) = fatal_run("fatal-abort");
        died_of(status, libc::SIGABRT);
        check_fatal(&crash, "SIGABRT", "fatal-thread");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_illegal_instruction_and_an_fpe_are_written() {
        let (status, _err, crash, dir) = fatal_run("fatal-ill");
        died_of(status, libc::SIGILL);
        check_fatal(&crash, "SIGILL", "fatal-thread");
        assert!(crash.contains("SI_TKILL"), "{crash}");
        let _ = fs::remove_dir_all(&dir);
        let (status, _err, crash, dir) = fatal_run("fatal-fpe");
        died_of(status, libc::SIGFPE);
        check_fatal(&crash, "SIGFPE", "fatal-thread");
        let _ = fs::remove_dir_all(&dir);
    }

    /// std's overflow message is kept (the handler chains to std's), the
    /// entry names the fault, and the process ends as it did before.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stack_overflow_is_written_and_std_still_says_so() {
        use std::os::unix::process::ExitStatusExt;
        let (status, err, crash, dir) = fatal_run("fatal-stack");
        assert!(
            matches!(status.signal(), Some(libc::SIGSEGV) | Some(libc::SIGABRT)),
            "{status:?}"
        );
        check_fatal(&crash, "SIGSEGV", "fatal-thread");
        assert!(crash.contains("stack overflow, most likely"), "{crash}");
        assert!(err.contains("overflowed its stack"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A thread a C library made (no alternate stack) that faults.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_fault_in_a_foreign_thread_is_written() {
        let (status, _err, crash, dir) = fatal_run("fatal-foreign");
        died_of(status, libc::SIGSEGV);
        check_fatal(&crash, "SIGSEGV", "fatal-foreign");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The header comes once: with the panic's entry, not again with the
    /// fatal one.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_header_is_written_once_when_a_panic_came_first() {
        let (status, _err, crash, dir) = fatal_run("fatal-after-panic");
        died_of(status, libc::SIGSEGV);
        assert!(
            crash.contains("panic in thread \"fatal-thread\""),
            "{crash}"
        );
        check_fatal(&crash, "SIGSEGV", "fatal-thread");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A normal end: the log's line with the code, the marker gone.
    #[test]
    fn a_normal_exit_is_in_the_log_and_removes_the_marker() {
        let dir = temp("exitnormal");
        let out = spawn_child("exit-normal", &dir).wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(7), "{out:?}");
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap();
        assert!(log.contains("exited normally (code 7)"), "{log}");
        assert!(!dir.join(CRASH_FILE).exists(), "{}", crash_text(&dir));
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .filter(|n| n.to_string_lossy().starts_with("running."))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The thread name for the exit line comes from the OS, not from `std::thread` (whose
    /// thread-local data is gone at exit() on macOS: an abort, review of the CI of notepad).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_exit_line_names_the_thread_without_std_thread() {
        let name = std::thread::Builder::new()
            .name("diag-name".into())
            .spawn(super::exit::calling_thread_name)
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(name, "diag-name");
    }

    /// exit() from a library: a warning line, not an "exited normally".
    #[cfg(unix)]
    #[test]
    fn an_exit_without_mark_exit_is_said_in_the_log() {
        let dir = temp("exitlib");
        let out = spawn_child("exit-library", &dir)
            .wait_with_output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap();
        assert!(
            log.contains("ended through exit() without diag::mark_exit"),
            "{log}"
        );
        assert!(!log.contains("exited normally"), "{log}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A run that was killed leaves its marker; the next start reports it
    /// once, in crash.log and the log, and removes it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_killed_run_is_reported_by_the_next_start() {
        let dir = temp("killed");
        let mut child = spawn_child("wait", &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        read_until(&mut out, "ready");
        let pid = child.id();
        assert!(dir.join(format!("running.{pid}")).exists());
        child.kill().unwrap();
        let _ = child.wait();
        assert!(
            dir.join(format!("running.{pid}")).exists(),
            "a kill leaves the marker"
        );
        let again = spawn_child("quiet", &dir).wait_with_output().unwrap();
        assert!(again.status.success(), "{again:?}");
        let crash = crash_text(&dir);
        assert!(
            crash.contains(&format!("the previous run (pid {pid}, 1.2.3, started ")),
            "{crash}"
        );
        assert!(
            crash.contains("ended without a clean exit (killed or crashed)"),
            "{crash}"
        );
        assert!(crash.contains("journalctl -k -b | grep"), "{crash}");
        assert!(
            !dir.join(format!("running.{pid}")).exists(),
            "reported once"
        );
        let log = fs::read_to_string(dir.join("diag-test.log")).unwrap();
        assert!(
            log.contains(&format!("the previous run (pid {pid}")),
            "{log}"
        );
        // (and the second start reports nothing again)
        let third = spawn_child("quiet", &dir).wait_with_output().unwrap();
        assert!(third.status.success());
        assert_eq!(crash_text(&dir).matches("the previous run").count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A marker whose pid lives on (another instance) is left alone.
    #[test]
    fn a_marker_of_a_running_process_is_not_reported() {
        let dir = temp("liveclaim");
        let mut live = spawn_child("wait", &dir);
        let mut out = BufReader::new(live.stdout.take().unwrap());
        read_until(&mut out, "ready");
        let other = spawn_child("quiet", &dir).wait_with_output().unwrap();
        assert!(other.status.success());
        assert!(!dir.join(CRASH_FILE).exists(), "{}", crash_text(&dir));
        assert!(dir.join(format!("running.{}", live.id())).exists());
        live.kill().unwrap();
        let _ = live.wait();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_memory_heartbeat_notes_a_quarter_more() {
        assert!(!exit::grew(0, 1000));
        assert!(!exit::grew(1000, 1250));
        assert!(exit::grew(1000, 1251));
        assert!(!exit::grew(1000, 900));
        #[cfg(target_os = "linux")]
        assert!(exit::rss_kb().is_some_and(|(rss, hwm)| rss > 0 && hwm >= rss / 2));
    }

    /// The header of crash.log goes in again after a rotation, and a write
    /// that failed does not count as the header written.
    #[test]
    fn the_crash_header_follows_the_write_and_the_rotation() {
        let dir = temp("headerrot");
        make_private_dir(&dir).unwrap();
        let path = dir.join("crash.log");
        // a failed write: not written
        let (ok, with) = append_capped_with(
            &dir.join("nope/crash.log"),
            "e\n",
            100,
            Some(("H\n", false)),
        );
        assert!(!ok && !with);
        // the first entry takes it
        let (ok, with) = append_capped_with(&path, "one\n", 100, Some(("H\n", false)));
        assert!(ok && with);
        let (ok, with) = append_capped_with(&path, "two\n", 100, Some(("H\n", true)));
        assert!(ok && !with);
        assert_eq!(fs::read_to_string(&path).unwrap(), "H\none\ntwo\n");
        // past the cap: moved, and the new file starts with the header
        let big = "x".repeat(200);
        append_capped_with(&path, &format!("{big}\n"), 100, Some(("H\n", true)));
        let (ok, with) = append_capped_with(&path, "three\n", 100, Some(("H\n", true)));
        assert!(ok && with);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("H\nthree"), "{text}");
        assert!(
            fs::read_to_string(dir.join("crash.log.1"))
                .unwrap()
                .starts_with("H\none")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
