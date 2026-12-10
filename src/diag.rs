//! Logs, crash reports and hang dumps for the axross Rust tools: the log
//! file, `crash.log` (a header for every start, every panic), a dump of every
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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering, fence};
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
static REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
type Waker = Arc<dyn Fn() + Send + Sync>;
static WAKER: Mutex<Option<Waker>> = Mutex::new(None);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Sets everything up, once per process: the log folder and file, crash.log
/// and its header, the panic hook, the dump trigger and the diag thread.
/// Returns the folder, or None (already set up, or no folder could be made:
/// a start never fails over its diagnostics).
pub fn init(cfg: Config) -> Option<PathBuf> {
    if STATE.get().is_some() {
        return None;
    }
    let _ = EPOCH.get_or_init(Instant::now);
    let dir = cfg.dir.clone().or_else(|| default_dir(cfg.tool))?;
    make_private_dir(&dir).ok()?;
    let crash = dir.join(CRASH_FILE);
    let home = home_dir();
    let stall_after = stall_limit(cfg.stall_after, std::env::var(STALL_ENV).ok().as_deref());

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
            .spawn(move || write_log(rx, file, echo));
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
    let on_demand = trigger.is_some();
    let _ = std::thread::Builder::new()
        .name("diag".into())
        .spawn(move || diag_thread(stall_after));
    log::info!(
        target: "diag",
        "{} {} started; log folder {}; stall watchdog {}",
        cfg.tool,
        cfg.version,
        scrub(&dir.display().to_string()),
        match stall_after {
            Some(d) => format!("{} s", d.as_secs_f32()),
            None => "off".into(),
        }
    );
    if !on_demand {
        log::warn!(target: "diag", "no on-demand thread dump: its signal or event is taken");
    }
    Some(dir)
}

/// The watchdog's limit: the config's, unless the environment says otherwise.
fn stall_limit(cfg: Option<Duration>, env: Option<&str>) -> Option<Duration> {
    match env.map(str::trim).and_then(|v| v.parse::<f64>().ok()) {
        Some(s) if s > 0.0 && s.is_finite() => Some(Duration::from_secs_f64(s)),
        Some(_) => None,
        None => cfg,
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

/// Asks the diag thread for a dump of every thread (a menu entry's "Write
/// diagnostics"). Returns at once.
pub fn write_dump(reason: &str) {
    let Some(st) = STATE.get() else { return };
    lock(&REQUESTS).push(reason.chars().take(200).collect());
    platform::poke(st.trigger);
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

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Opens `path` to append, created 0600 (Unix), and narrowed to 0600 when it
/// was wider.
// gui-worker: the log writer's, the diag thread's, a panic's and init's (before the window)
fn open_private(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let f = o.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if f.metadata()
            .map(|m| m.permissions().mode() & 0o777 != 0o600)
            .unwrap_or(false)
        {
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }
    }
    Ok(f)
}

/// `path` -> `path.1` -> ... -> `path.<keep-1>` (the oldest is overwritten).
// gui-worker: the log writer's and init's
fn rotate(path: &Path, keep: usize) {
    let name = |i: usize| -> PathBuf {
        if i == 0 {
            path.to_path_buf()
        } else {
            let mut s = path.as_os_str().to_os_string();
            s.push(format!(".{i}"));
            PathBuf::from(s)
        }
    };
    if keep <= 1 {
        let _ = fs::remove_file(path);
        return;
    }
    for i in (1..keep).rev() {
        let from = name(i - 1);
        if from.exists() {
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

#[cfg(not(unix))]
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
fn write_log(rx: Receiver<Msg>, mut file: RotatingFile, echo: bool) {
    for msg in rx {
        match msg {
            Msg::Line(t, line) => {
                let stamp = timestamp(t, true);
                let dropped = DROPPED.swap(0, Ordering::Relaxed);
                if dropped > 0 {
                    file.write(&format!(
                        "{stamp} WARN  diag: {dropped} log lines dropped (the queue was full)\n"
                    ));
                }
                let full = format!("{stamp} {line}");
                file.write(&full);
                if echo {
                    eprint!("{full}");
                }
            }
            Msg::Flush(ack) => {
                file.flush();
                let _ = ack.send(());
            }
        }
    }
}

/// A file that moves to `.1` ... once it passes its size.
struct RotatingFile {
    path: PathBuf,
    max: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
}

impl RotatingFile {
    fn new(path: PathBuf, max: u64, keep: usize) -> RotatingFile {
        let mut r = RotatingFile {
            path,
            max,
            keep,
            file: None,
            size: 0,
        };
        r.open();
        r
    }

    fn open(&mut self) {
        self.file = open_private(&self.path).ok();
        self.size = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.len());
    }

    fn write(&mut self, text: &str) {
        let len = text.len() as u64;
        if self.file.is_none() || (self.size > 0 && self.size + len > self.max) {
            if self.file.is_some() {
                self.file = None;
                rotate(&self.path, self.keep);
            }
            self.open();
        }
        if let Some(f) = &mut self.file
            && f.write_all(text.as_bytes()).is_ok()
        {
            self.size += len;
        }
    }

    fn flush(&mut self) {
        if let Some(f) = &mut self.file {
            let _ = f.flush();
        }
    }
}

// ---------------------------------------------------------------- crash.log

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
    if fs::metadata(&st.crash).is_ok_and(|m| m.len() > CRASH_FILE_MAX) {
        let _ = fs::rename(&st.crash, st.dir.join(format!("{CRASH_FILE}.1")));
    }
    if let Ok(mut f) = open_private(&st.crash) {
        let _ = f.write_all(text.as_bytes());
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
    append_crash(&out);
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
    platform::unwinding(tid, true);
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    let raw = if bt.lines().any(|l| l.contains("::")) {
        Vec::new()
    } else {
        platform::capture_here()
    };
    platform::unwinding(tid, false);
    out.push_str("backtrace:\n");
    out.push_str(&scrub(&bt));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !raw.is_empty() {
        out.push_str("frames (module+offset):\n");
        write_frames(&mut out, &raw);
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

thread_local! {
    static MINE: Arc<Crumbs> = {
        let c = Arc::new(Crumbs::new());
        let mut r = lock(&REGISTRY);
        r.retain(|w| w.strong_count() > 0);
        r.push(Arc::downgrade(&c));
        c
    };
}

fn mine() -> Option<Arc<Crumbs>> {
    MINE.try_with(Arc::clone).ok()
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
    let _ = MINE.try_with(|c| c.push(name));
    Phase {
        _not_send: PhantomData,
    }
}

impl Drop for Phase {
    fn drop(&mut self) {
        let _ = MINE.try_with(|c| c.pop());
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
    let tid = MINE.try_with(|c| c.tid).unwrap_or(0);
    let _ = GUI_TID.compare_exchange(0, tid, Ordering::Relaxed, Ordering::Relaxed);
    LAST_BEGIN.store(now_ms(), Ordering::Relaxed);
    FRAME_DEPTH.fetch_add(1, Ordering::Relaxed);
    FRAMES_BEGUN.fetch_add(1, Ordering::Release);
    Frame {
        _phase: phase("frame"),
    }
}

/// Frames begun so far: for a tool's test that its window calls
/// [`heartbeat`].
pub fn frames() -> u64 {
    FRAMES_BEGUN.load(Ordering::Acquire)
}

impl Drop for Frame {
    fn drop(&mut self) {
        LAST_END.store(now_ms(), Ordering::Relaxed);
        FRAME_DEPTH.fetch_sub(1, Ordering::Relaxed);
        FRAMES_ENDED.fetch_add(1, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug)]
struct Gui {
    now: u64,
    seen: bool,
    depth: usize,
    begun: u64,
    ended: u64,
    last_begin: u64,
    last_end: u64,
    waker: bool,
}

impl Gui {
    fn read(waker: bool) -> Gui {
        Gui {
            now: now_ms(),
            seen: GUI_TID.load(Ordering::Relaxed) != 0,
            depth: FRAME_DEPTH.load(Ordering::Relaxed),
            begun: FRAMES_BEGUN.load(Ordering::Acquire),
            ended: FRAMES_ENDED.load(Ordering::Acquire),
            last_begin: LAST_BEGIN.load(Ordering::Relaxed),
            last_end: LAST_END.load(Ordering::Relaxed),
            waker,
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
    stalled: Option<(u64, u64)>,
    last_dump: Option<u64>,
}

impl Watch {
    fn new(limit: Duration) -> Watch {
        Watch {
            limit: limit.as_millis() as u64,
            ping: None,
            stalled: None,
            last_dump: None,
        }
    }

    fn tick(&mut self, g: Gui) -> Act {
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
        if g.depth > 0 {
            self.ping = None;
            let open = g.now.saturating_sub(g.last_begin);
            if open >= self.limit {
                return self.stall(
                    g,
                    g.last_begin,
                    format!("a frame has been running for {:.1} s", open as f64 / 1000.0),
                );
            }
            return Act::Nothing;
        }
        if let Some((at, begun)) = self.ping {
            if g.begun > begun {
                self.ping = None;
            } else {
                let waited = g.now.saturating_sub(at);
                if waited >= self.limit {
                    return self.stall(
                        g,
                        at,
                        format!(
                            "no frame for {:.1} s after one was asked for",
                            waited as f64 / 1000.0
                        ),
                    );
                }
                return Act::Nothing;
            }
        }
        if g.waker && g.now.saturating_sub(g.last_end) >= self.limit {
            self.ping = Some((g.now, g.begun));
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

fn diag_thread(stall: Option<Duration>) {
    let mut watch = stall.map(Watch::new);
    loop {
        let usr1 = platform::wait(TICK_MS);
        if usr1 {
            dump(platform::TRIGGER_NAME);
        }
        let asked = std::mem::take(&mut *lock(&REQUESTS));
        for reason in asked {
            dump(&reason);
        }
        let Some(w) = watch.as_mut() else { continue };
        let waker = lock(&WAKER).is_some();
        match w.tick(Gui::read(waker)) {
            Act::Nothing => {}
            Act::Poke => {
                if let Some(tx) = STATE.get().and_then(|s| s.wake.as_ref()) {
                    let _ = tx.try_send(());
                }
            }
            Act::Stall(why, true) => {
                log::warn!(target: "diag", "the GUI thread is stalled ({why}); thread dump written to crash.log");
                dump(&format!("GUI stall: {why}"));
            }
            Act::Stall(why, false) => {
                log::warn!(target: "diag", "the GUI thread is stalled ({why}); no dump, one was written less than 10 minutes ago");
            }
            Act::Recovered(ms) => {
                log::info!(target: "diag", "the GUI thread answers again, after {:.1} s", ms as f64 / 1000.0);
            }
        }
    }
}

// ---------------------------------------------------------------- the dump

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

fn dump(reason: &str) {
    let Some(st) = STATE.get() else { return };
    let crumbs = registry();
    let gui = GUI_TID.load(Ordering::Relaxed);
    let mut threads = platform::threads();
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
            Ok(f) => write_frames(&mut out, f),
            Err(why) => {
                let _ = writeln!(out, "    ({why})");
            }
        }
    }
    out.push_str("=== end of thread dump ===\n");
    append_crash(&out);
    log::info!(target: "diag", "thread dump ({reason}) written to crash.log");
}

fn write_frames(out: &mut String, frames: &[usize]) {
    for (i, ip) in frames.iter().enumerate() {
        let _ = writeln!(
            out,
            "    #{i:<2} {ip:#018x} {}",
            platform::describe(*ip, i > 0)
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
            sa.sa_flags = (libc::SA_RESTART | if siginfo { libc::SA_SIGINFO } else { 0 }) as _;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut()) == 0
        }
    }

    fn nonblocking_pipe() -> Option<(c_int, c_int)> {
        let mut fds = [0 as c_int; 2];
        // SAFETY: pipe(2) into a two-int array, then fcntl on its ends.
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
        format!("(hanging? kill -USR1 {pid} writes every thread's stack here)")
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
        // SAFETY: poll on one pollfd, then reads into a local buffer.
        unsafe {
            if libc::poll(&mut p, 1, ms as c_int) <= 0 {
                return false;
            }
            let mut usr1 = false;
            let mut buf = [0u8; 64];
            loop {
                let n = libc::read(fd, buf.as_mut_ptr() as *mut c_void, buf.len());
                if n <= 0 {
                    break;
                }
                usr1 |= buf[..n as usize].contains(&b'U');
            }
            usr1
        }
    }

    /// `module+0xoffset (symbol+0xoffset)`: file names only, never paths.
    pub fn describe(ip: usize, is_return: bool) -> String {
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
    use super::unix::{_Unwind_Backtrace, Walk, errno_ptr, install, trace};
    pub use super::unix::{
        TRIGGER_NAME, capture_here, describe, hint, poke, release, trigger as usr1_trigger, wait,
    };
    use super::{MAX_FRAMES, ThreadDump};
    use std::cell::UnsafeCell;
    use std::ffi::{c_int, c_void};
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// The signal that asks one thread for its stack.
    const SIG: c_int = libc::SIGUSR2;
    /// Room for the handler's own frames above the interrupted one.
    const SLOT: usize = MAX_FRAMES + 16;

    const IDLE: u64 = 0;
    const REQUESTED: u64 = 1;
    const CAPTURING: u64 = 2;
    const DONE: u64 = 3;
    const SKIPPED: u64 = 4;

    /// The request: thread id (32 bits), generation (29), state (3), so a
    /// late handler of an older request never takes a newer one.
    static REQUEST: AtomicU64 = AtomicU64::new(0);
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    static PC: AtomicUsize = AtomicUsize::new(0);
    static CAPTURE: AtomicBool = AtomicBool::new(false);
    /// A handler that never finished: the slot is never read or asked for again.
    static BROKEN: AtomicBool = AtomicBool::new(false);
    /// The thread inside our own panic hook's unwind (not interrupted).
    static UNWINDING: AtomicU64 = AtomicU64::new(0);
    static GENERATION: AtomicU64 = AtomicU64::new(0);

    struct Slot(UnsafeCell<[usize; SLOT]>);
    // SAFETY: written only by the one handler that won REQUESTED ->
    // CAPTURING, read only by the diag thread after DONE.
    unsafe impl Sync for Slot {}
    static FRAMES: Slot = Slot(UnsafeCell::new([0; SLOT]));

    fn pack(tid: u64, generation: u64, state: u64) -> u64 {
        ((tid & 0xffff_ffff) << 32) | ((generation & 0x1fff_ffff) << 3) | state
    }

    pub fn tid() -> u64 {
        // SAFETY: gettid has no arguments.
        unsafe { libc::syscall(libc::SYS_gettid) as u64 }
    }

    pub fn unwinding(tid: u64, on: bool) {
        UNWINDING.store(if on { tid } else { 0 }, Ordering::Relaxed);
    }

    #[cfg(target_arch = "x86_64")]
    unsafe fn interrupted_pc(uc: *mut c_void) -> usize {
        // SAFETY: the kernel's ucontext of this signal.
        unsafe {
            (*(uc as *const libc::ucontext_t)).uc_mcontext.gregs[libc::REG_RIP as usize] as usize
        }
    }

    #[cfg(target_arch = "aarch64")]
    unsafe fn interrupted_pc(uc: *mut c_void) -> usize {
        // SAFETY: the kernel's ucontext of this signal.
        unsafe { (*(uc as *const libc::ucontext_t)).uc_mcontext.pc as usize }
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    unsafe fn interrupted_pc(_uc: *mut c_void) -> usize {
        0
    }

    /// SIGUSR2: only the asked thread, only once per request, only the
    /// unwind into the static slot. No allocation, no lock of ours.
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
                if UNWINDING.load(Ordering::Relaxed) == me {
                    REQUEST.store(base | SKIPPED, Ordering::Release);
                } else {
                    // SAFETY: the ucontext is the kernel's; the slot is ours
                    // (we won the request); trace() stays within SLOT.
                    unsafe {
                        PC.store(interrupted_pc(uc), Ordering::Relaxed);
                        let mut w = Walk {
                            buf: FRAMES.0.get() as *mut usize,
                            cap: SLOT,
                            n: 0,
                        };
                        _Unwind_Backtrace(trace, &mut w as *mut Walk as *mut c_void);
                        COUNT.store(w.n, Ordering::Relaxed);
                    }
                    REQUEST.store(base | DONE, Ordering::Release);
                }
            }
        }
        // SAFETY: as above.
        unsafe { *e = saved };
    }

    pub fn trigger(tool: &str) -> Option<usize> {
        let handler = on_capture as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void);
        CAPTURE.store(install(SIG, handler as usize, true), Ordering::Relaxed);
        usr1_trigger(tool)
    }

    /// One thread's stack: ask it, wait for it (a second), copy it out.
    fn capture(tid: u64) -> Result<Vec<usize>, &'static str> {
        if !CAPTURE.load(Ordering::Relaxed) {
            return Err("SIGUSR2 is taken: no stacks");
        }
        if BROKEN.load(Ordering::Relaxed) {
            return Err("stacks are off: an earlier capture never finished");
        }
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let asked = pack(tid, generation, REQUESTED);
        COUNT.store(0, Ordering::Relaxed);
        REQUEST.store(asked, Ordering::Release);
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
                    let n = COUNT.load(Ordering::Relaxed).min(SLOT);
                    // SAFETY: DONE (acquire) - the handler is finished with it.
                    let all = unsafe { (&*FRAMES.0.get())[..n].to_vec() };
                    let pc = PC.load(Ordering::Relaxed);
                    REQUEST.store(pack(0, generation, IDLE), Ordering::Release);
                    // (the handler's own frames: up to the interrupted one)
                    let from = all.iter().position(|&ip| ip == pc).unwrap_or(0);
                    let mut frames = all[from..].to_vec();
                    frames.truncate(MAX_FRAMES);
                    return Ok(frames);
                }
                SKIPPED => {
                    REQUEST.store(pack(0, generation, IDLE), Ordering::Release);
                    return Err("the thread was unwinding its own stack");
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

    /// Every thread of this process, with its stack where it answers.
    pub fn threads() -> Vec<ThreadDump> {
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
            let frames = if t == me {
                Err("this thread writes the dump")
            } else if blocks_sig(t) {
                Err("it blocks SIGUSR2: no stack")
            } else if budget.elapsed() > Duration::from_secs(20) {
                Err("the dump ran out of time")
            } else {
                capture(t)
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
        TRIGGER_NAME, capture_here, describe, hint, poke, release, trigger, wait,
    };
    use super::{MAX_FRAMES, ThreadDump};
    use std::ffi::{CStr, c_char, c_int};

    type Port = u32;
    type Kern = c_int;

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

    pub fn unwinding(_tid: u64, _on: bool) {}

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

    pub fn threads() -> Vec<ThreadDump> {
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
        TRIGGER_NAME, capture_here, describe, hint, poke, release, trigger, wait,
    };

    pub fn tid() -> u64 {
        // SAFETY: the calling thread's handle, as a number.
        unsafe { libc::pthread_self() as u64 }
    }

    pub fn unwinding(_tid: u64, _on: bool) {}

    /// (none: the dump lists the threads that left breadcrumbs)
    pub fn threads() -> Vec<ThreadDump> {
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
    }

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

    pub fn unwinding(_tid: u64, _on: bool) {}

    pub fn trigger(tool: &str) -> Option<usize> {
        let name = wide(&event_name(tool, std::process::id()));
        // SAFETY: an auto-reset event with a NUL-terminated name.
        let h = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        (!h.is_null()).then_some(h as usize)
    }

    pub fn hint(tool: &str, pid: u32) -> String {
        format!(
            "(hanging? in PowerShell: [System.Threading.EventWaitHandle]::OpenExisting('{}').Set() writes every thread here)",
            event_name(tool, pid)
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

    pub fn describe(ip: usize, is_return: bool) -> String {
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
    pub fn threads() -> Vec<ThreadDump> {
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
    use std::sync::atomic::AtomicBool;

    const CHILD: &str = "AXROSS_DIAG_CHILD";
    const CHILD_DIR: &str = "AXROSS_DIAG_CHILD_DIR";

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
        .stderr(Stdio::null())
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
            "dump" => child_dump(&dir),
            "stall" => child_gui(&dir, true),
            "idle" => child_gui(&dir, false),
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

    fn child_dump(dir: &Path) {
        init(child_config(dir, None)).unwrap();
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let l2 = Arc::clone(&lock);
        let blocked = std::thread::Builder::new()
            .name("diag-blocked".into())
            .spawn(move || {
                let _p = phase("waiting for the lock");
                drop(l2.lock().unwrap());
            })
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = Arc::clone(&stop);
        let sleeper = std::thread::Builder::new()
            .name("diag-sleeper".into())
            .spawn(move || {
                while !s2.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        say(&format!("ready {}", std::process::id()));
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        drop(held);
        stop.store(true, Ordering::Relaxed);
        blocked.join().unwrap();
        sleeper.join().unwrap();
        say("alive");
    }

    /// A stand-in for an eframe app: frames only when asked (the waker) -
    /// and, with `stall`, one frame after a second that takes 6 s.
    fn child_gui(dir: &Path, stall: bool) {
        init(child_config(dir, Some(STALL_AFTER))).unwrap();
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
        let frames = gui.join().unwrap();
        flush();
        say(&format!("done {frames}"));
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
        let pid: u32 = read_until(&mut out, "ready").parse().unwrap();
        #[cfg(target_os = "linux")]
        let tids: Vec<String> = fs::read_dir(format!("/proc/{pid}/task"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        ask_for_dump(pid);
        let started = Instant::now();
        let mut crash = String::new();
        while started.elapsed() < Duration::from_secs(60) {
            crash = crash_text(&dir);
            if crash.contains("=== end of thread dump ===") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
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
        let _ = section("diag-sleeper");
        let _ = section("diag");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            assert!(blocked.contains("#0 "), "{blocked}");
            assert!(blocked.contains("#2 "), "{blocked}");
        }
        #[cfg(target_os = "linux")]
        {
            assert!(blocked.contains(" futex"), "{blocked}");
            assert!(
                crash.contains(&format!("{} threads", tids.len())),
                "{crash}"
            );
            for t in &tids {
                assert!(crash.contains(&format!("--- thread {t} ")), "{t}: {crash}");
            }
            // (every thread but the dumping one gave its stack)
            let stacks = crash.matches("    #0 ").count();
            assert_eq!(stacks, tids.len() - 1, "{crash}");
        }
        assert_eq!(read_until(&mut out, "alive"), "");
        assert!(child.wait().unwrap().success());
        let _ = fs::remove_dir_all(&dir);
    }

    fn gui_run(scenario: &str) -> (String, String, u32) {
        let dir = temp(scenario);
        let mut child = spawn_child(scenario, &dir);
        let mut out = BufReader::new(child.stdout.take().unwrap());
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
        // (asked for one every 5 s: the watchdog's pokes were answered)
        assert!(frames >= 2, "{frames} frames");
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
        assert_eq!(stall_limit(Some(STALL_AFTER), Some("0")), None);
        assert_eq!(
            stall_limit(None, Some("2.5")),
            Some(Duration::from_millis(2500))
        );
        assert_eq!(stall_limit(Some(STALL_AFTER), Some("x")), Some(STALL_AFTER));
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
            depth,
            begun,
            ended,
            last_begin,
            last_end,
            waker: true,
        }
    }

    #[test]
    fn the_watchdog_rules() {
        let mut w = Watch::new(Duration::from_secs(5));
        // idle, answering every poke: never a stall
        assert_eq!(w.tick(gui(1_000, 0, 1, 1, 0, 100)), Act::Nothing);
        assert_eq!(w.tick(gui(5_100, 0, 1, 1, 0, 100)), Act::Poke);
        assert_eq!(w.tick(gui(5_200, 0, 2, 2, 5_150, 5_160)), Act::Nothing);
        assert_eq!(w.tick(gui(10_200, 0, 2, 2, 5_150, 5_160)), Act::Poke);
        // a poke not answered: a stall, once
        assert!(matches!(
            w.tick(gui(15_300, 0, 2, 2, 5_150, 5_160)),
            Act::Stall(_, true)
        ));
        assert_eq!(w.tick(gui(25_300, 0, 2, 2, 5_150, 5_160)), Act::Nothing);
        assert_eq!(
            w.tick(gui(26_000, 0, 3, 3, 25_900, 25_950)),
            Act::Recovered(15_800)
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
}
