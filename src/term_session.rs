//! The shell's workers (docs/SHELL.md, section 1): a PTY session's two
//! jobs - one reads the phone's output into a bounded pipe the GUI drains,
//! one writes what is typed and the window's size - and the shell's other
//! work off the GUI thread: the root check, a dropped file's push, the
//! saved history and the session logs.
//!
//! The GUI thread only sends (never waiting: an unbounded channel, a paste
//! capped by the caller) and takes what came (`try_recv`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use buddy_adb::pty::{self, Ended, Proto, PtyRequest};
use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_device::{Cmd, Device, SHORT};
use buddy_rt::Repaint;
use buddy_rt::pipe::{Overflow, PipeRx, PipeTx, pipe};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use crate::jobs::{DeviceKey, Event, Jobs};

/// Which shell a tab runs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ShellKind {
    /// The adb shell.
    Plain,
    /// `su` (asked for by the user's click only - never on its own).
    Root,
    /// `run-as <package>` (a debuggable app's data).
    App(String),
}

impl ShellKind {
    /// The command the PTY is opened with (empty: the login shell).
    /// None for an app whose name is not a package name.
    pub fn command(&self) -> Option<Vec<u8>> {
        match self {
            ShellKind::Plain => Some(Vec::new()),
            ShellKind::Root => Some(b"su".to_vec()),
            ShellKind::App(p) => {
                buddy_device::cmd::is_package(p).then(|| format!("run-as {p}").into_bytes())
            }
        }
    }

    pub fn label(&self) -> String {
        match self {
            ShellKind::Plain => "shell".into(),
            ShellKind::Root => "root".into(),
            ShellKind::App(p) => format!("run-as {p}"),
        }
    }
}

/// To the writer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyCmd {
    Input(Vec<u8>),
    Resize {
        rows: u16,
        cols: u16,
        w: u16,
        h: u16,
    },
    /// The end of the input (the shell sees ^D at an empty line's end).
    CloseInput,
}

/// From the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyOut {
    Opened {
        proto: Proto,
        /// Why the legacy service was taken (said in the tab).
        fallback: Option<String>,
    },
    Data(Vec<u8>),
    Ended(EndReason),
}

/// How a session ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// The shell exited with this status.
    Exit(i32),
    /// The legacy stream ended: the status is not known there.
    Closed,
    /// The connection went before the end (the phone went away, the adb
    /// server ended): the text says what.
    Lost(String),
    /// It did not start (the text says why).
    Failed(String),
    /// Stopped from this side (the tab closed, the phone reopened).
    Stopped,
}

impl EndReason {
    pub fn text(&self) -> String {
        match self {
            EndReason::Exit(0) => "The session ended (exit status 0).".into(),
            EndReason::Exit(s) => format!("The session ended with exit status {s}."),
            EndReason::Closed => {
                "The session ended (its exit status is not known: legacy shell).".into()
            }
            EndReason::Lost(m) => format!("The connection was lost: {m}."),
            EndReason::Failed(m) => format!("The shell did not start: {m}."),
            EndReason::Stopped => "The session was stopped.".into(),
        }
    }
}

/// The output pipe's room: a flood waits on the phone's side, never here.
pub const PIPE_ITEMS: usize = 256;
pub const PIPE_BYTES: usize = 4 << 20;

/// The most bytes waiting for the phone (sent, not yet written) before
/// the terminal's own answers (DA, DSR) are dropped: a program that floods
/// queries and never reads cannot grow memory (review M3).
pub const MAX_ANSWERS_QUEUED: usize = 64 * 1024;

/// A running session, held by its tab. Dropping it ends the session.
pub struct PtyHandle {
    tx: Sender<PtyCmd>,
    pub rx: PipeRx<PtyOut>,
    cancel: Cancel,
    /// Bytes sent and not yet written to the phone.
    queued: Arc<AtomicUsize>,
    /// Answers dropped because too much waited.
    pub answers_dropped: u64,
}

impl PtyHandle {
    /// Typed bytes (never waits; a paste is capped by its caller).
    pub fn input(&self, b: Vec<u8>) {
        if !b.is_empty() {
            self.queued.fetch_add(b.len(), Ordering::AcqRel);
            if self.tx.send(PtyCmd::Input(b)).is_err() {
                self.queued.store(0, Ordering::Release);
            }
        }
    }

    /// The terminal's answer to a query: dropped (and counted) while too
    /// much waits for the phone - answers are best effort, as in xterm.
    pub fn answer(&mut self, b: Vec<u8>) -> bool {
        if self.queued() + b.len() > MAX_ANSWERS_QUEUED {
            self.answers_dropped += 1;
            return false;
        }
        self.input(b);
        true
    }

    /// Bytes waiting for the phone.
    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::Acquire)
    }

    pub fn resize(&self, rows: u16, cols: u16, w: u16, h: u16) {
        let _ = self.tx.send(PtyCmd::Resize { rows, cols, w, h });
    }

    pub fn close_input(&self) {
        let _ = self.tx.send(PtyCmd::CloseInput);
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }

    pub fn is_stopped(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

impl Drop for PtyHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// What a session is started with.
#[derive(Clone, Debug)]
pub struct Start {
    pub kind: ShellKind,
    pub rows: u16,
    pub cols: u16,
    pub width_px: u16,
    pub height_px: u16,
    /// The legacy service even where v2 is there.
    pub force_legacy: bool,
}

/// Starts a session on workers.
pub fn start(jobs: &Jobs, dev: Device, st: Start) -> PtyHandle {
    let (tx, in_rx) = unbounded();
    let queued = Arc::new(AtomicUsize::new(0));
    let q2 = queued.clone();
    let j = jobs.clone();
    let repaint = Repaint::new(move || j.repaint_once());
    let (out_tx, rx) = pipe(PIPE_ITEMS, PIPE_BYTES, Overflow::Block, Some(repaint));
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let j2 = jobs.clone();
    jobs.spawn("shell-pty", move |_| {
        let why = run(&j2, &dev, &st, &out_tx, in_rx, &c2, q2);
        // (the writer ends with it)
        c2.cancel();
        let _ = out_tx.send(PtyOut::Ended(why), 64, &Cancel::new());
    });
    PtyHandle {
        tx,
        rx,
        cancel,
        queued,
        answers_dropped: 0,
    }
}

// gui-worker: the session's reader job
fn run(
    jobs: &Jobs,
    dev: &Device,
    st: &Start,
    out: &PipeTx<PtyOut>,
    input: Receiver<PtyCmd>,
    cancel: &Cancel,
    queued: Arc<AtomicUsize>,
) -> EndReason {
    let Some(command) = st.kind.command() else {
        return EndReason::Failed("not a package name".into());
    };
    // an app shell: whether run-as works for it, asked first - a
    // non-debuggable app is said plainly and opens nothing
    if let ShellKind::App(pkg) = &st.kind {
        match run_as_probe(dev, pkg, cancel) {
            Ok(()) => {}
            Err(why) => return EndReason::Failed(why),
        }
    }
    let mut req = PtyRequest::new(&command, st.rows, st.cols);
    req.width_px = st.width_px;
    req.height_px = st.height_px;
    req.force_legacy = st.force_legacy;
    let open_ctl = Ctl::timeout(SHORT).with_cancel(cancel);
    let session = match pty::open(&dev.adb, &dev.t, &dev.features, &req, &open_ctl) {
        Ok(s) => s,
        Err(AdbError::Cancelled) => return EndReason::Stopped,
        Err(e) => return EndReason::Failed(e.to_string()),
    };
    let (proto, fallback) = (session.proto, session.fallback.clone());
    let ctl = Ctl::until_cancelled().with_cancel(cancel);
    let (mut reader, mut writer) = match session.split(ctl.clone(), ctl) {
        Ok(rw) => rw,
        Err(e) => return EndReason::Failed(e.to_string()),
    };
    log::info!(
        "shell: a {} session opened ({})",
        match &st.kind {
            ShellKind::Plain => "plain",
            ShellKind::Root => "root",
            ShellKind::App(_) => "app",
        },
        if proto == Proto::V2 { "v2" } else { "legacy" }
    );
    if out
        .send(PtyOut::Opened { proto, fallback }, 64, cancel)
        .is_err()
    {
        return EndReason::Stopped;
    }
    let wc = cancel.clone();
    jobs.spawn("shell-pty-in", move |_| {
        loop {
            match input.recv_timeout(Duration::from_millis(100)) {
                Ok(PtyCmd::Input(b)) => {
                    let r = writer.input(&b);
                    let mut q = queued.load(Ordering::Acquire);
                    while let Err(now) = queued.compare_exchange_weak(
                        q,
                        q.saturating_sub(b.len()),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        q = now;
                    }
                    if r.is_err() {
                        break;
                    }
                }
                Ok(PtyCmd::Resize { rows, cols, w, h }) => {
                    if writer.resize(rows, cols, w, h).is_err() {
                        break;
                    }
                }
                Ok(PtyCmd::CloseInput) => {
                    let _ = writer.close_input();
                }
                Err(RecvTimeoutError::Timeout) => {
                    if wc.is_cancelled() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        writer.shutdown();
    });
    let r = reader.run(&mut |data| {
        out.send(PtyOut::Data(data.to_vec()), data.len(), cancel)
            .is_ok()
    });
    reader.shutdown();
    let why = match r {
        Ok(Ended::Exit(s)) => EndReason::Exit(s),
        Ok(Ended::Closed) => EndReason::Closed,
        Err(AdbError::Cancelled) => EndReason::Stopped,
        Err(e) if cancel.is_cancelled() => {
            let _ = e;
            EndReason::Stopped
        }
        Err(AdbError::Lost(_)) => {
            EndReason::Lost("the session ended without its exit status".into())
        }
        Err(e) => EndReason::Lost(e.to_string()),
    };
    log::info!("shell: a session ended ({})", short(&why));
    why
}

/// The end's kind for the program's log: never the output, never a path.
fn short(e: &EndReason) -> &'static str {
    match e {
        EndReason::Exit(_) => "exit",
        EndReason::Closed => "closed",
        EndReason::Lost(_) => "lost",
        EndReason::Failed(_) => "failed",
        EndReason::Stopped => "stopped",
    }
}

/// `run-as <pkg> id`: Ok when the app's shell can open.
// gui-worker: the session's reader job
fn run_as_probe(dev: &Device, pkg: &str, cancel: &Cancel) -> Result<(), String> {
    let cmd = Cmd::new("run-as")
        .arg(pkg)
        .map_err(|e| e.to_string())?
        .lit("id");
    match dev.run(&cmd, &Ctl::timeout(SHORT).with_cancel(cancel)) {
        Ok(o) if o.status == 0 => Ok(()),
        Ok(o) => {
            let mut t = o.stderr;
            if t.is_empty() {
                t = o.stdout;
            }
            let t = buddy_adb::text::show_bytes(t.trim_ascii(), 200);
            Err(if t.is_empty() {
                format!("run-as {pkg} ended with status {}", o.status)
            } else {
                t
            })
        }
        Err(e) => Err(e.to_string()),
    }
}

// --- the shell's other work ---

/// What the shell's other jobs answer (`Event::Shell`).
#[derive(Debug)]
pub enum ShellEv {
    /// Whether the phone looks rooted (bootroot's way: a `su` on its
    /// paths, or a root app installed).
    Root(Result<RootInfo, String>),
    /// A dropped file's push: the phone's path of it, typed into tab `tab`.
    Dropped {
        tab: u64,
        result: Result<Vec<u8>, String>,
    },
    /// The phone's saved history (`hash`: the phone as the log names it).
    History { hash: String, list: Vec<String> },
    /// A session log could not be written on (the tab's recording ends).
    LogFailed { tab: u64, why: String },
    /// A session log was opened (or why not).
    LogOpened {
        tab: u64,
        result: Result<PathBuf, String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RootInfo {
    /// The shell itself runs as root (`id -u` is 0: adbd as root - a
    /// userdebug build, an emulator, `adb root`).
    pub shell_root: bool,
    /// The `su` paths found.
    pub su: Vec<String>,
    /// The root apps installed (their names).
    pub apps: Vec<String>,
}

impl RootInfo {
    pub fn rooted(&self) -> bool {
        self.shell_root || !self.su.is_empty() || !self.apps.is_empty()
    }

    pub fn how(&self) -> String {
        let mut v: Vec<String> = Vec::new();
        if self.shell_root {
            v.push("the ADB shell runs as root".into());
        }
        v.extend(self.apps.iter().cloned());
        v.extend(self.su.iter().cloned());
        v.join(", ")
    }
}

/// Reads whether the phone looks rooted, as the Boot and root tab does:
/// [`buddy_device::bootroot::SU_PATHS`] and
/// [`buddy_device::bootroot::ROOT_APPS`]. Reads only; never runs `su`.
pub fn probe_root(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("shell-root", move |jobs| {
        let r = read_root(&dev).map_err(|e| e.to_string());
        jobs.send(
            Event::Shell {
                key,
                ev: ShellEv::Root(r),
            },
            None,
        );
    });
}

// gui-worker: the root check's job
fn read_root(dev: &Device) -> buddy_adb::Result<RootInfo> {
    let mut info = RootInfo::default();
    // the shell's own uid (review M2): adbd as root makes every plain shell
    // a root one
    if let Ok(o) = dev.run(&Cmd::new("id").lit("-u"), &Ctl::timeout(SHORT))
        && o.status == 0
    {
        info.shell_root = o.stdout_text().trim() == "0";
    }
    let mut s = buddy_adb::Sync::open(&dev.adb, &dev.t, &dev.features, &Ctl::timeout(SHORT))?;
    for p in buddy_device::bootroot::SU_PATHS {
        if s.lstat(p.as_bytes())?.is_some() {
            info.su.push((*p).to_owned());
        }
    }
    s.quit();
    let out = dev.run(
        &Cmd::new("pm").lit("list").lit("packages"),
        &Ctl::timeout(SHORT),
    )?;
    let text = out.stdout_text();
    for (pkg, name) in buddy_device::bootroot::ROOT_APPS {
        if text
            .lines()
            .any(|l| l.trim().strip_prefix("package:") == Some(*pkg))
        {
            info.apps.push((*name).to_owned());
        }
    }
    Ok(info)
}

/// Pushes a dropped file or folder into `dir` on the phone under a free
/// name; its path there comes back for tab `tab`.
pub fn push_drop(jobs: &Jobs, key: DeviceKey, dev: Device, tab: u64, local: PathBuf, dir: Vec<u8>) {
    jobs.spawn("shell-drop", move |jobs| {
        let cancel = Cancel::new();
        let r = push_one(&dev, &local, &dir, &cancel);
        jobs.send(
            Event::Shell {
                key,
                ev: ShellEv::Dropped { tab, result: r },
            },
            None,
        );
    });
}

// gui-worker: the drop's job
fn push_one(dev: &Device, local: &Path, dir: &[u8], cancel: &Cancel) -> Result<Vec<u8>, String> {
    use buddy_device::transfer::{Conflict, Opts, push_with};
    let opts = Opts {
        record: true,
        ..Opts::new(Conflict::Rename)
    };
    let name = local
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("the dropped item has no name")?;
    let (report, copied) =
        push_with(dev, local, dir, &opts, cancel, &mut |_| {}).map_err(|e| e.to_string())?;
    if report.failed() > 0 {
        return Err("it was not copied whole".into());
    }
    // the top item's path on the phone (a folder's: its files' first part)
    let mut prefix = dir.to_vec();
    if !prefix.ends_with(b"/") {
        prefix.push(b'/');
    }
    let top = copied
        .first()
        .and_then(|c| c.phone.strip_prefix(prefix.as_slice()))
        .map(|rest| rest.split(|&b| b == b'/').next().unwrap_or(rest).to_vec())
        .unwrap_or_else(|| name.into_bytes());
    let mut p = prefix;
    p.extend_from_slice(&top);
    Ok(p)
}

/// The key a phone's saved history is kept under (review L1): its
/// identity - serialno, build fingerprint and android_id, as the reconnect
/// check compares them (two phones sharing a serial have two histories) -
/// hashed with this installation's random salt (the settings'): the file
/// does not let a phone's serial be confirmed by hashing guesses.
pub fn history_key(
    salt: &str,
    serialno: &str,
    fingerprint: &str,
    android_id: Option<&str>,
) -> String {
    let d = ring::digest::digest(
        &ring::digest::SHA256,
        format!(
            "axross-android-buddy shell history\0{salt}\0{serialno}\0{fingerprint}\0{}",
            android_id.unwrap_or("")
        )
        .as_bytes(),
    );
    let mut out = String::from("phone-");
    for b in &d.as_ref()[..16] {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// A new random salt for the history's keys: 16 bytes of the system's
/// randomness, as hex (review N6).
pub fn new_salt() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    if ring::rand::SystemRandom::new().fill(&mut b).is_err() {
        // (no system randomness: std's keyed hasher and the clock)
        return buddy_adb::shell::marker(); // gui-ok: random hex from std, no I/O
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The history file beside the settings: `{ "<phone hash>": [commands] }`.
pub fn history_path(settings_file: &Path) -> PathBuf {
    settings_file.with_file_name("shell-history.json")
}

/// The most commands kept per phone.
pub const MAX_HISTORY: usize = 500;
/// The longest command kept.
pub const MAX_COMMAND: usize = 4096;
/// The most bytes of the history file read.
const MAX_HISTORY_FILE: usize = 8 << 20;

/// Reads one phone's saved history.
pub fn load_history(jobs: &Jobs, key: DeviceKey, file: PathBuf, hash: String) {
    jobs.spawn("shell-history", move |jobs| {
        let list = read_history(&file).remove(&hash).unwrap_or_default();
        jobs.send(
            Event::Shell {
                key,
                ev: ShellEv::History { hash, list },
            },
            None,
        );
    });
}

/// Writes one phone's history (an empty list removes it from the file).
pub fn save_history(jobs: &Jobs, file: PathBuf, hash: String, list: Vec<String>) {
    jobs.spawn("shell-history", move |_| {
        if let Err(e) = write_history(&file, &hash, list) {
            log::warn!("shell: the history could not be saved: {e}");
        }
    });
}

// gui-worker: the history's jobs
pub fn read_history(file: &Path) -> std::collections::BTreeMap<String, Vec<String>> {
    let Ok(Some(b)) = crate::settings::read_regular(file, MAX_HISTORY_FILE) else {
        return Default::default();
    };
    let Ok(serde_json::Value::Object(m)) = serde_json::from_slice::<serde_json::Value>(&b) else {
        return Default::default();
    };
    m.into_iter()
        .filter(|(k, _)| k.len() <= 64)
        .map(|(k, v)| {
            let list = v
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str())
                        .filter(|s| s.len() <= MAX_COMMAND)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let skip = list.len().saturating_sub(MAX_HISTORY);
            (k, list.into_iter().skip(skip).collect())
        })
        .collect()
}

// gui-worker: the history's jobs
fn write_history(file: &Path, hash: &str, list: Vec<String>) -> std::io::Result<()> {
    use std::io::Write;
    // (one writer at a time: two saves never lose each other's phone)
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_history(file);
    if list.is_empty() {
        all.remove(hash);
    } else {
        let skip = list.len().saturating_sub(MAX_HISTORY);
        all.insert(hash.to_owned(), list.into_iter().skip(skip).collect());
    }
    let dir = file
        .parent()
        .ok_or_else(|| std::io::Error::other("no folder"))?;
    std::fs::create_dir_all(dir)?;
    let part = file.with_extension(format!("json.part-{}", std::process::id()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&part)?;
    f.write_all(&serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?)?;
    f.sync_all()?;
    drop(f);
    let r = std::fs::rename(&part, file);
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// A session log being written: the output goes in as it comes (never
/// waits); dropping it closes the file.
pub struct LogWriter {
    tx: Sender<Vec<u8>>,
}

impl LogWriter {
    pub fn write(&self, b: &[u8]) {
        let _ = self.tx.send(b.to_vec());
    }
}

/// Opens a new file at `path` (never one that is there: create-new) and
/// writes what comes until the writer is dropped.
/// Privacy mode as the recorders see it: one flag for the window, set by
/// App::sync_privacy whatever is on screen (review N1).
pub type PrivacyFlag = Arc<std::sync::atomic::AtomicBool>;

pub fn open_log(
    jobs: &Jobs,
    key: DeviceKey,
    tab: u64,
    path: PathBuf,
    header: String,
    privacy: PrivacyFlag,
) -> LogWriter {
    let (tx, rx) = unbounded::<Vec<u8>>();
    jobs.spawn("shell-log", move |jobs| {
        use std::io::Write;
        // (privacy mode: no recording starts)
        if privacy.load(Ordering::Acquire) {
            jobs.send(
                Event::Shell {
                    key,
                    ev: ShellEv::LogOpened {
                        tab,
                        result: Err("privacy mode is on: nothing is recorded".into()),
                    },
                },
                None,
            );
            return;
        }
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        // (only this user may read it: a root shell's output - review M5)
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let f = o.open(&path);
        let mut f = match f {
            Ok(f) => std::io::BufWriter::new(f),
            Err(e) => {
                let why = if e.kind() == std::io::ErrorKind::AlreadyExists {
                    "a file of that name is there already (it is never overwritten): choose another name".to_owned()
                } else {
                    e.to_string()
                };
                jobs.send(
                    Event::Shell {
                        key,
                        ev: ShellEv::LogOpened {
                            tab,
                            result: Err(why),
                        },
                    },
                    None,
                );
                return;
            }
        };
        jobs.send(
            Event::Shell {
                key: key.clone(),
                ev: ShellEv::LogOpened {
                    tab,
                    result: Ok(path.clone()),
                },
            },
            None,
        );
        let mut failed = f.write_all(header.as_bytes()).err();
        while failed.is_none() {
            match rx.recv_timeout(Duration::from_millis(500)) {
                // (privacy mode turned on: not one byte more - review N1)
                Ok(_) | Err(RecvTimeoutError::Timeout) if privacy.load(Ordering::Acquire) => {
                    failed = Some(std::io::Error::other("privacy mode is on"));
                }
                Ok(b) => failed = f.write_all(&b).err(),
                Err(RecvTimeoutError::Timeout) => failed = f.flush().err(),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let flushed = f.flush();
        if let Some(e) = failed.or(flushed.err()) {
            jobs.send(
                Event::Shell {
                    key,
                    ev: ShellEv::LogFailed {
                        tab,
                        why: e.to_string(),
                    },
                },
                None,
            );
        }
    });
    LogWriter { tx }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review M3: answers stop once 64 KiB wait for a phone that reads
    /// nothing (the writer never takes them here); typed keys still go.
    #[test]
    fn answers_stop_while_too_much_waits() {
        let (tx, rx) = unbounded();
        let (_out, pipe_rx) = pipe(4, 1024, Overflow::Block, None);
        let mut h = PtyHandle {
            tx,
            rx: pipe_rx,
            cancel: Cancel::new(),
            queued: Arc::new(AtomicUsize::new(0)),
            answers_dropped: 0,
        };
        let mut sent = 0;
        for _ in 0..20_000 {
            if h.answer(b"\x1b[?62;22c".to_vec()) {
                sent += 1;
            }
        }
        assert!(h.queued() <= MAX_ANSWERS_QUEUED, "{}", h.queued());
        assert!(h.answers_dropped > 0);
        assert_eq!(rx.len(), sent);
        h.input(b"q".to_vec());
        assert_eq!(rx.len(), sent + 1, "a typed key is never dropped");
    }

    #[test]
    fn commands_of_the_kinds() {
        assert_eq!(ShellKind::Plain.command(), Some(Vec::new()));
        assert_eq!(ShellKind::Root.command(), Some(b"su".to_vec()));
        assert_eq!(
            ShellKind::App("org.example.app".into()).command(),
            Some(b"run-as org.example.app".to_vec())
        );
        // (never a command spliced in through the package's name)
        for bad in ["org.x; reboot", "x", "org.x $(id)", "org.x\nreboot", ""] {
            assert_eq!(ShellKind::App(bad.into()).command(), None, "{bad:?}");
        }
    }

    /// Review L1 (mutation j): the salt is part of the key.
    #[test]
    fn the_history_key_depends_on_the_salt() {
        let a = history_key("salt-a", "SER", "fp", Some("id"));
        let b = history_key("salt-b", "SER", "fp", Some("id"));
        assert_ne!(a, b);
        assert_eq!(a, history_key("salt-a", "SER", "fp", Some("id")));
        assert_ne!(a, history_key("salt-a", "SER", "fp", Some("other")));
        assert_ne!(new_salt(), new_salt());
        assert_eq!(new_salt().len(), 32);
    }

    #[test]
    fn history_file_round_trip_and_limits() {
        let d = buddy_fake::scratch::shared(format!("buddy-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let f = d.join("shell-history.json");
        write_history(&f, "phone-a", vec!["ls".into(), "id".into()]).unwrap();
        let many: Vec<String> = (0..MAX_HISTORY + 10).map(|i| format!("c{i}")).collect();
        write_history(&f, "phone-b", many).unwrap();
        let all = read_history(&f);
        assert_eq!(all["phone-a"], ["ls", "id"]);
        assert_eq!(all["phone-b"].len(), MAX_HISTORY);
        assert_eq!(all["phone-b"][0], "c10");
        // cleared: gone from the file, the other phone kept
        write_history(&f, "phone-a", Vec::new()).unwrap();
        let all = read_history(&f);
        assert!(!all.contains_key("phone-a"));
        assert!(all.contains_key("phone-b"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
