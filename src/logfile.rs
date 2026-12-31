//! The program's log: the `log` facade into a file of its own (and, asked
//! for, standard error) - written by a thread of its own, never by the
//! caller (the window's thread never waits on a disk: SPEC section 9).
//!
//! - Levels: error, warn, info (the default), debug, trace. `--debug`,
//!   `--log-level LEVEL`, `BUDDY_LOG=LEVEL`, and the View menu's "Debug
//!   log" (at run time).
//! - The file: `buddy.log` in the log folder ([`dir`]), mode 0600, five of
//!   at most 5 MB each (`buddy.log`, `buddy.log.1` ... `buddy.log.4`).
//! - Privacy: no message, notification or clipboard text, no contact name,
//!   phone number or typed text is ever passed to it - nor a Wi-Fi
//!   pairing code or QR password; serials and network addresses are hashed
//!   ([`serial`]); file paths only at trace level with `--log-paths`
//!   ([`path`]). Every line is scrubbed once more on the way out ([`scrub`]):
//!   what looks like a path, a phone number or an IP address is replaced.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

/// One file's size limit, and how many are kept.
pub const FILE_MAX: u64 = 5 * 1024 * 1024;
pub const FILES: usize = 5;
pub const FILE_NAME: &str = "buddy.log";
/// Lines waiting for the writer; more are dropped (and counted).
const QUEUE: usize = 4096;
/// A line's longest length.
const LINE_MAX: usize = 2000;

static BASE: AtomicUsize = AtomicUsize::new(LevelFilter::Info as usize);
static PATHS: AtomicBool = AtomicBool::new(false);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static LOGGER: OnceLock<Logger> = OnceLock::new();

#[derive(Clone, Debug)]
pub struct Options {
    pub level: LevelFilter,
    pub stderr: bool,
    /// File paths in the log (at trace level only).
    pub paths: bool,
    /// The folder (None: [`dir`]).
    pub dir: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            level: LevelFilter::Info,
            stderr: false,
            paths: false,
            dir: None,
        }
    }
}

impl Options {
    /// From the command line and `BUDDY_LOG` (the command line wins).
    pub fn from_args(args: &[String]) -> Result<Options, String> {
        let mut o = Options::default();
        if let Ok(v) = std::env::var("BUDDY_LOG")
            && !v.is_empty()
        {
            o.level = parse_level(&v).ok_or_else(|| format!("BUDDY_LOG={v}: not a level"))?;
        }
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--debug" => o.level = o.level.max(LevelFilter::Debug),
                "--log-stderr" => o.stderr = true,
                "--log-paths" => o.paths = true,
                "--log-level" => {
                    let v = args.get(i + 1).ok_or("--log-level needs a level")?;
                    o.level =
                        parse_level(v).ok_or_else(|| format!("--log-level {v}: not a level"))?;
                    i += 1;
                }
                a if a.starts_with("--log-level=") => {
                    let v = &a["--log-level=".len()..];
                    o.level =
                        parse_level(v).ok_or_else(|| format!("--log-level {v}: not a level"))?;
                }
                _ => {}
            }
            i += 1;
        }
        Ok(o)
    }
}

pub fn parse_level(s: &str) -> Option<LevelFilter> {
    match s.trim().to_ascii_lowercase().as_str() {
        "off" => Some(LevelFilter::Off),
        "error" => Some(LevelFilter::Error),
        "warn" | "warning" => Some(LevelFilter::Warn),
        "info" => Some(LevelFilter::Info),
        "debug" => Some(LevelFilter::Debug),
        "trace" => Some(LevelFilter::Trace),
        _ => None,
    }
}

/// The log folder: `BUDDY_LOG_DIR`; else Linux `$XDG_STATE_HOME/
/// axross-android-buddy` (`~/.local/state/...`), macOS `~/Library/Logs/
/// axross-android-buddy`, Windows `%LOCALAPPDATA%\axross-android-buddy\logs`.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("BUDDY_LOG_DIR") {
        return PathBuf::from(d);
    }
    let base = if cfg!(target_os = "macos") {
        dirs::home_dir().map(|h| h.join("Library").join("Logs"))
    } else if cfg!(windows) {
        dirs::data_local_dir()
    } else {
        dirs::state_dir().or_else(|| dirs::home_dir().map(|h| h.join(".local").join("state")))
    };
    let d = base
        .unwrap_or_else(crate::settings::fallback_dir)
        .join("axross-android-buddy");
    if cfg!(windows) { d.join("logs") } else { d }
}

/// The folder the running log writes to (None: no file log).
pub fn active_dir() -> Option<PathBuf> {
    LOGGER.get().and_then(|l| l.dir.clone())
}

/// Starts the log (once a process; later calls change nothing): the file
/// opened by its writer thread, the level set. Returns the folder.
pub fn init(o: Options) -> Result<PathBuf, String> {
    let dir = o.dir.clone().unwrap_or_else(dir);
    if LOGGER.get().is_some() {
        return Ok(dir);
    }
    PATHS.store(o.paths, Ordering::SeqCst);
    BASE.store(o.level as usize, Ordering::SeqCst);
    load_salt();
    let (tx, rx) = crossbeam_channel::bounded::<String>(QUEUE);
    let file_dir = dir.clone();
    let stderr = o.stderr;
    std::thread::Builder::new()
        .name("buddy-log".into())
        .spawn(move || writer(&file_dir, stderr, rx))
        .map_err(|e| e.to_string())?;
    let logger = Logger {
        tx,
        dir: Some(dir.clone()),
    };
    if LOGGER.set(logger).is_err() {
        return Ok(dir);
    }
    log::set_logger(LOGGER.get().unwrap()).map_err(|e| e.to_string())?;
    log::set_max_level(o.level);
    log::info!(
        "axross-android-buddy {} on {} ({}), log level {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        o.level
    );
    Ok(dir)
}

/// The debug level on or off at run time (off: back to the level started with).
pub fn set_debug(on: bool) {
    let base = level_of(BASE.load(Ordering::SeqCst));
    let l = if on {
        base.max(LevelFilter::Debug)
    } else {
        base
    };
    log::set_max_level(l);
    log::info!("log level {l}");
}

pub fn debug_on() -> bool {
    log::max_level() >= LevelFilter::Debug
}

fn level_of(n: usize) -> LevelFilter {
    [
        LevelFilter::Off,
        LevelFilter::Error,
        LevelFilter::Warn,
        LevelFilter::Info,
        LevelFilter::Debug,
        LevelFilter::Trace,
    ]
    .get(n)
    .copied()
    .unwrap_or(LevelFilter::Info)
}

/// This installation's secret for the names of phones and addresses in the
/// log: random, kept beside the settings (never in the log's folder, which
/// is what gets sent), so a log alone cannot be tested against every
/// address and serial there could be (review wifi F12).
static SALT: std::sync::OnceLock<[u8; 16]> = std::sync::OnceLock::new();

fn salt() -> &'static [u8; 16] {
    SALT.get_or_init(random_salt)
}

/// This installation's secret, for hashes kept in the settings that must
/// not be tested against every network there could be (review net-1 N6).
pub fn install_salt() -> [u8; 16] {
    *salt()
}

fn random_salt() -> [u8; 16] {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    // (no random source: a fixed one is no better than none, but no panic)
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b
}

/// The salt from its file beside the settings, or a new one written there
/// (0600). Start-up only; a failed read or write leaves the salt of this
/// run alone.
// gui-worker: main() at start-up, before the window
fn load_salt() {
    let p = crate::settings::path().with_file_name("log-salt");
    let read = crate::settings::read_regular(&p, 64)
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|t| {
            let t = t.trim();
            if t.len() != 32 {
                return None;
            }
            let mut out = [0u8; 16];
            for (i, o) in out.iter_mut().enumerate() {
                *o = u8::from_str_radix(t.get(i * 2..i * 2 + 2)?, 16).ok()?;
            }
            Some(out)
        });
    let salt = read.unwrap_or_else(|| {
        let s = random_salt();
        let hex: String = s.iter().map(|b| format!("{b:02x}")).collect();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        if let Ok(mut f) = o.open(&p) {
            use std::io::Write;
            let _ = f.write_all(hex.as_bytes());
        }
        s
    });
    let _ = SALT.set(salt);
}

/// A serial (or an address) as the log names it: a hash with this
/// installation's salt, 48 bits - the same within a log and across runs,
/// meaning nothing outside it.
pub fn serial(s: &str) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(salt());
    ctx.update(b"axross-android-buddy serial:");
    ctx.update(s.as_bytes());
    let d = ctx.finish();
    let mut out = String::from("phone-");
    for b in &d.as_ref()[..6] {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// A file path as the log names it: itself only at trace level with
/// `--log-paths`, else "<path>".
pub fn path(p: &Path) -> String {
    if PATHS.load(Ordering::SeqCst) && log::max_level() >= LevelFilter::Trace {
        p.display().to_string()
    } else {
        "<path>".into()
    }
}

/// Whether a log line is the program's own (its crates): other crates'
/// lines (egui, ureq, rustls, ...) reach the file at warn and above only -
/// "never content" holds whatever a dependency logs (012-privacy I1).
pub fn own_target(target: &str) -> bool {
    target.starts_with("axross_android_buddy") || target.starts_with("buddy_")
}

/// A line made safe for the file: control characters out, cut to a
/// length; what looks like a file path (unless allowed), a phone number
/// (six digits or more in a run, with + or spaces - also spread over
/// words: "+1 555 000 9876"), an address (IP, with a zone; a MAC), an
/// identifier (IMEI, ICCID with its trailing F) or a wireless-debugging
/// service name (`adb-<serial>-…`, hashed as serials are) replaced - also
/// as the value of a `key=value` (review 0.2.0 privacy I1).
pub fn scrub(line: &str) -> String {
    let paths = PATHS.load(Ordering::SeqCst) && log::max_level() >= LevelFilter::Trace;
    let mut out = String::with_capacity(line.len().min(LINE_MAX));
    let words: Vec<&str> = line.split(' ').collect();
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        if !out.is_empty() {
            out.push(' ');
        }
        // (a number spread over words: "+1 555 000 9876", "555 000 9876")
        let run = spread_number(&words[i..]);
        if run > 0 {
            out.push_str("<number>");
            if let Some(tail) = words[i + run - 1]
                .rfind(|c: char| c.is_ascii_digit())
                .map(|k| &words[i + run - 1][k + 1..])
            {
                out.push_str(tail);
            }
            i += run;
            continue;
        }
        i += 1;
        let core = word.trim_matches(|c: char| "()[]{}\"',;:".contains(c));
        // (a key=value: the value is what may be private)
        let (key, value) = match core.split_once('=') {
            Some((k, v)) if !k.is_empty() && !v.is_empty() => (Some(k), v),
            _ => (None, core),
        };
        // (what goes before a replaced value: "number=" of "number=+1555…")
        let before = match key {
            Some(_) => &word[..word.find('=').map_or(0, |k| k + 1)],
            None => "",
        };
        if let Some(r) = sensitive(value) {
            out.push_str(before);
            out.push_str(r);
            continue;
        }
        let pathish = !paths
            && core.len() > 1
            && !core.contains("://")
            && (core.matches('/').count() >= 2
                || core.matches('\\').count() >= 1
                || core.starts_with('~')
                || (core.starts_with('/') && core.len() > 1));
        if let Some(s) = mdns_serial(value) {
            out.push_str(before);
            out.push_str(&s);
        } else if pathish {
            // (a path may go on after a space - "Bank Statements/2026
            // tax.apk": the rest of the line goes with it, never a word
            // of a name - 012-privacy L1)
            out.push_str("<path …>");
            break;
        } else {
            out.push_str(word);
        }
    }
    let mut s: String = out
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if s.len() > LINE_MAX {
        let mut cut = LINE_MAX;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push('…');
    }
    s
}

/// What a word (or a key=value's value) is replaced with, if it is an
/// address, a number or an identifier.
fn sensitive(core: &str) -> Option<&'static str> {
    let digits = core.chars().filter(char::is_ascii_digit).count();
    let numberish = digits >= 6
        && core
            .chars()
            .all(|c| c.is_ascii_digit() || "+-./".contains(c))
        && !core.contains("..")
        && core.matches('.').count() < 3;
    // (an address - a phone on Wi-Fi, 192.168.1.20:5555 - as a serial:
    // never in the file; the program logs them hashed already; an IPv6
    // address with its zone, fe80::1%wlan0)
    // (loopback - the adb server's own - is no one's address)
    let unzoned = core.split_once('%').map_or(core, |(a, _)| a);
    let address = unzoned
        .parse::<std::net::IpAddr>()
        .ok()
        .or_else(|| buddy_adb::wifi::tcp_addr(core).map(|a| a.ip()))
        .is_some_and(|ip| !ip.is_loopback());
    if address || mac(core) {
        Some("<address>")
    } else if (numberish && (core.starts_with('+') || digits >= 7))
        // (an IMEI, IMSI or ICCID - its trailing F too)
        || buddy_modem::mask::identifiers(core) != core
    {
        Some("<number>")
    } else {
        None
    }
}

/// A MAC address: six pairs of hex digits by `:` or `-`.
fn mac(core: &str) -> bool {
    [':', '-'].iter().any(|&sep| {
        let parts: Vec<&str> = core.split(sep).collect();
        parts.len() == 6
            && parts
                .iter()
                .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
    })
}

/// A wireless-debugging service name carries the phone's serial
/// (`adb-<serial>-<random>`, with `._adb-tls-connect._tcp` and the like):
/// hashed as serials are.
fn mdns_serial(core: &str) -> Option<String> {
    let name = core.split("._adb").next().unwrap_or(core);
    let rest = name.strip_prefix("adb-")?;
    let (serial_part, _) = rest.rsplit_once('-')?;
    (!serial_part.is_empty()).then(|| serial(serial_part))
}

/// How many words from the first make one number spread over words (0:
/// none): two or more groups of digits, the first maybe with a `+`, the
/// last maybe with punctuation after it; 7 digits or more in all, and a
/// `+` or three groups.
fn spread_number(words: &[&str]) -> usize {
    let mut n = 0;
    let mut digits = 0;
    let plus = words.first().is_some_and(|w| w.starts_with('+'));
    for (k, w) in words.iter().enumerate() {
        let w = if k == 0 {
            w.strip_prefix('+').unwrap_or(w)
        } else {
            w
        };
        let body = w.trim_end_matches(|c: char| ",;:.)".contains(c));
        let body = if k == 0 {
            body.trim_start_matches('(')
        } else {
            body
        };
        if body.is_empty() || body.len() > 8 || !body.chars().all(|c| c.is_ascii_digit()) {
            break;
        }
        digits += body.len();
        n += 1;
        if body.len() != w.len() && k > 0 {
            // (punctuation after it: the number ends here)
            break;
        }
        if body.len() != w.trim_start_matches('(').len() && k == 0 {
            break;
        }
    }
    if n >= 2 && digits >= 7 && (plus || n >= 3) {
        n
    } else {
        0
    }
}

/// "2026-12-02T17:03:12.123Z".
pub fn timestamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // (civil from days: Howard Hinnant's algorithm)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60,
        d.subsec_millis()
    )
}

struct Logger {
    tx: crossbeam_channel::Sender<String>,
    dir: Option<PathBuf>,
}

impl Log for Logger {
    fn enabled(&self, m: &Metadata<'_>) -> bool {
        m.level() <= log::max_level() && (m.level() <= Level::Warn || own_target(m.target()))
    }

    fn log(&self, r: &Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!(
            "{} {:<5} {}: {}",
            timestamp(SystemTime::now()),
            r.level(),
            r.target(),
            scrub(&r.args().to_string())
        );
        // (never waits: a full queue drops the line, counted)
        if self.tx.try_send(line).is_err() {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn flush(&self) {}
}

// gui-worker: the log's writer thread only (and its tests)
fn open(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // (a link planted where the log goes is never followed:
        // 012-privacy L6)
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let f = o.open(path)?;
    #[cfg(unix)]
    {
        // (an older file made with another mode)
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(f)
}

/// The log files moved one on (the oldest goes).
// gui-worker: the log's writer thread only (and its tests)
fn rotate(dir: &Path) {
    let name = |i: usize| {
        if i == 0 {
            dir.join(FILE_NAME)
        } else {
            dir.join(format!("{FILE_NAME}.{i}"))
        }
    };
    let _ = std::fs::remove_file(name(FILES - 1));
    for i in (0..FILES - 1).rev() {
        let _ = std::fs::rename(name(i), name(i + 1));
    }
}

// gui-worker: the log's writer thread only (and its tests)
fn writer(dir: &Path, stderr: bool, rx: crossbeam_channel::Receiver<String>) {
    let file_path = dir.join(FILE_NAME);
    let mut file = None;
    let mut size = 0u64;
    let mut failed = false;
    #[cfg(unix)]
    let make_dir = || {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    };
    #[cfg(not(unix))]
    let make_dir = || std::fs::create_dir_all(dir);
    for line in rx.iter() {
        let dropped = DROPPED.swap(0, Ordering::Relaxed);
        let mut text = String::new();
        if dropped > 0 {
            text.push_str(&format!(
                "{} WARN  buddy-log: {dropped} line(s) dropped (the log could not keep up)\n",
                timestamp(SystemTime::now())
            ));
        }
        text.push_str(&line);
        text.push('\n');
        if stderr {
            let _ = std::io::stderr().write_all(text.as_bytes());
        }
        if failed {
            continue;
        }
        if file.is_none() {
            match make_dir().and_then(|_| open(&file_path)) {
                Ok(f) => {
                    size = f.metadata().map(|m| m.len()).unwrap_or(0);
                    file = Some(f);
                }
                Err(e) => {
                    failed = true;
                    let _ = writeln!(std::io::stderr(), "axross-android-buddy: no log file ({e})");
                    continue;
                }
            }
        }
        if size + text.len() as u64 > FILE_MAX && size > 0 {
            file = None;
            rotate(dir);
            match open(&file_path) {
                Ok(f) => {
                    size = 0;
                    file = Some(f);
                }
                Err(_) => {
                    failed = true;
                    continue;
                }
            }
        }
        if let Some(f) = file.as_mut()
            && f.write_all(text.as_bytes()).is_ok()
        {
            size += text.len() as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_phones_are_salted_and_long_enough() {
        let a = serial("192.168.1.20:37123");
        assert_eq!(a, serial("192.168.1.20:37123"), "stable within a run");
        assert_ne!(a, serial("192.168.1.20:37124"));
        assert!(a.starts_with("phone-") && a.len() == 6 + 12, "{a}");
        // the unsalted hash of the old scheme does not name it
        let d = ring::digest::digest(
            &ring::digest::SHA256,
            b"axross-android-buddy serial:192.168.1.20:37123",
        );
        let old: String = d.as_ref()[..4].iter().map(|b| format!("{b:02x}")).collect();
        assert!(!a.contains(&old), "{a} vs {old}");
    }

    #[test]
    fn levels_from_the_command_line() {
        let a = |v: &[&str]| {
            Options::from_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
        };
        assert_eq!(a(&[]).level, LevelFilter::Info);
        assert_eq!(a(&["--debug"]).level, LevelFilter::Debug);
        assert_eq!(a(&["--log-level", "trace"]).level, LevelFilter::Trace);
        assert_eq!(a(&["--log-level=warn"]).level, LevelFilter::Warn);
        assert!(a(&["--log-stderr"]).stderr);
        assert!(a(&["--log-paths"]).paths);
        assert!(Options::from_args(&["--log-level".into(), "loud".into()]).is_err());
    }

    #[test]
    fn numbers_and_paths_are_scrubbed() {
        let s = scrub("send to +49 1512 3456789 failed: /home/ada/notes.txt (C:\\Users\\ada) ~/x");
        assert!(!s.contains("3456789") && !s.contains("ada"), "{s}");
        assert!(s.contains("<path"), "{s}");
        // (a name with spaces: nothing of it after the path's first word)
        let s =
            scrub("not sent: /sdcard/Download/Bank Statements/2026 tax secret.apk is not an APK");
        assert!(!s.contains("Statements") && !s.contains("secret"), "{s}");
        assert!(s.starts_with("not sent: <path"), "{s}");
        let s = scrub("adb server version 41, transport 7, 12 frames in 10 s, at 127.0.0.1:5037");
        assert_eq!(
            s,
            "adb server version 41, transport 7, 12 frames in 10 s, at 127.0.0.1:5037"
        );
        let s = scrub("+15555215554");
        assert_eq!(s, "<number>");
        // a phone's network address (Wi-Fi debugging): never in the file
        let s = scrub("wifi: connected to 192.168.1.20:37123, was at (10.0.0.7) fe80::1");
        assert_eq!(s, "wifi: connected to <address> was at <address> <address>");
        assert!(!scrub("a\nb\u{1b}[31m").contains('\n'));
        assert_eq!(scrub(&"x".repeat(5000)).chars().count(), LINE_MAX + 1);
    }

    /// Review 0.2.0 privacy I1: what the scrubber kept before.
    #[test]
    fn the_scrubbers_gaps_are_closed() {
        for (line, canary) in [
            ("sent number=+15550009876 ok", "15550009876"),
            ("to +1 555 000 9876 now", "555 000"),
            ("to 555 000 9876, then", "000 9876"),
            ("bt peer aa:bb:cc:dd:ee:ff gone", "aa:bb"),
            ("bt peer AA-BB-CC-DD-EE-0F gone", "AA-BB"),
            ("sim 8949020000012345678F read", "894902"),
            ("sim iccid=8949020000012345678F read", "894902"),
            ("imei 490154203237518 read", "4901542"),
            ("link fe80::1%wlan0 up", "fe80"),
            ("peer=192.168.1.20:5555 up", "192.168"),
            (
                "mdns adb-R58M12345XYZ-a1B2c3._adb-tls-connect._tcp found",
                "R58M12345XYZ",
            ),
            (
                "serial=adb-R58M12345XYZ-a1B2c3._adb-tls-connect._tcp",
                "R58M12345XYZ",
            ),
        ] {
            let s = scrub(line);
            assert!(!s.contains(canary), "{line:?} -> {s:?}");
        }
        assert_eq!(scrub("number=+15550009876"), "number=<number>");
        assert_eq!(scrub("to +1 555 000 9876, then"), "to <number>, then");
        assert_eq!(
            scrub("mdns adb-R58M12345XYZ-a1B2c3._adb-tls-connect._tcp"),
            format!("mdns {}", serial("R58M12345XYZ"))
        );
        // (what is no one's: kept)
        for keep in [
            "12 frames in 10 s at 60 fps",
            "jobs=3 lanes=8 level=debug",
            "version 0.2.0 at 127.0.0.1:5037",
            "a picture 1280x720, 2 of 3",
        ] {
            assert_eq!(scrub(keep), keep);
        }
    }

    #[test]
    fn serials_are_hashed() {
        let a = serial("R58M12345XYZ");
        assert!(a.starts_with("phone-") && a.len() == 18 && !a.contains("R58M"));
        assert_eq!(a, serial("R58M12345XYZ"));
        assert_ne!(a, serial("R58M12345XYW"));
    }

    #[test]
    fn timestamps_in_utc() {
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let t = UNIX_EPOCH + std::time::Duration::from_millis(1_796_207_000_123);
        assert_eq!(timestamp(t), "2026-12-02T10:23:20.123Z");
    }

    #[test]
    fn files_rotate_at_five() {
        let d = buddy_fake::scratch::shared(format!("buddy-rotate-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for i in 0..7 {
            std::fs::write(d.join(FILE_NAME), format!("{i}")).unwrap();
            rotate(&d);
        }
        let mut names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["buddy.log.1", "buddy.log.2", "buddy.log.3", "buddy.log.4"]
        );
        assert_eq!(std::fs::read_to_string(d.join("buddy.log.1")).unwrap(), "6");
        let _ = std::fs::remove_dir_all(&d);
    }
}
