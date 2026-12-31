//! The job runtime: work runs on the scheduler's pool (buddy-rt), results
//! come back as [`Event`]s over one bounded channel, with a repaint asked
//! for each. A worker whose event finds the channel full waits - in slices,
//! watching its cancel flag - so a flood of output slows the worker, never
//! the GUI and never memory.
//!
//! [`Jobs::spawn`] submits a *legacy* job (design S2): the global limit
//! only, its panic caught, and exactly one outcome - a job that panicked or
//! could not start is said in the window, never waited for.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use buddy_adb::{Cancel, DeviceEntry};
use buddy_device::Device;
use buddy_device::files::{Progress, RemoteEntry, Report};
use buddy_device::identity::Identity;
use buddy_device::info::Info;
use buddy_device::packages::Package;
use buddy_rt::{Class, ExitPolicy, JobError, JobSpec, JobTable, Limits, Runtime, Scheduler};
use crossbeam_channel::{Receiver, SendTimeoutError, Sender};

use crate::ops::LocalEntry;

/// A device as the program keys it: the serial and the transport id. Two
/// phones with one serial are two keys; a replug makes a new key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceKey {
    pub serial: String,
    pub transport_id: Option<u64>,
}

impl DeviceKey {
    pub fn of(e: &DeviceEntry) -> DeviceKey {
        DeviceKey {
            serial: e.serial.clone(),
            transport_id: e.transport_id,
        }
    }
}

/// The capacity of the event channel.
pub const CAPACITY: usize = 1024;

pub type Outcome = Result<String, String>;

#[derive(Debug)]
pub enum Event {
    /// The adb server's device list.
    Devices(Vec<DeviceEntry>),
    /// The adb server does not answer (the text says why).
    ServerDown(String),
    /// The start of the ADB server (src/adbstart.rs).
    AdbStart(crate::adbstart::Note),
    /// The companion's APK beside the program (checked), or none.
    CompanionBundle(Option<PathBuf>),
    /// The companion installed on a phone, or why not.
    CompanionInstalled {
        key: DeviceKey,
        result: Result<String, String>,
    },
    /// A line for the connection log (src/connlog.rs): about a phone or
    /// (None) the server.
    ConnNote {
        serial: Option<String>,
        text: String,
    },
    Opened {
        key: DeviceKey,
        result: Result<(Device, Identity), String>,
    },
    /// A root CA overlay whose outcome is not known yet (chaos BUG-04): read
    /// again when that phone is opened next.
    OverlayPending {
        identity: Identity,
        pending: buddy_cert::android::Pending,
    },
    /// This computer's drives (Windows; none elsewhere).
    Drives {
        key: DeviceKey,
        drives: Vec<PathBuf>,
    },
    LocalList {
        key: DeviceKey,
        path: PathBuf,
        to: ListTo,
        result: Result<crate::ui::filelist::Prepared<LocalEntry>, String>,
    },
    RemoteList {
        key: DeviceKey,
        path: Vec<u8>,
        to: ListTo,
        result: Result<crate::ui::filelist::Prepared<RemoteEntry>, String>,
    },
    /// A quick search in subfolders (0.2.1): how far it got ...
    SearchProgress {
        key: DeviceKey,
        seq: u64,
        found: usize,
        /// Folders walked (this computer) or names read (the phone).
        looked: usize,
    },
    /// ... and its results (`seq`: the search's own number - a late one
    /// of an earlier search never lands).
    SearchDone {
        key: DeviceKey,
        seq: u64,
        result: Result<crate::search::SearchHits, String>,
    },
    /// A file's or folder's size, all told (Properties).
    FolderSize {
        key: DeviceKey,
        id: u64,
        result: Result<buddy_device::fileops::Size, String>,
    },
    Transfer {
        key: DeviceKey,
        id: u64,
        progress: Progress,
    },
    TransferDone {
        key: DeviceKey,
        id: u64,
        result: Result<Report, String>,
    },
    Packages {
        key: DeviceKey,
        result: Result<Vec<Package>, String>,
    },
    /// Installs held because their app is installed already (0.2.2): a
    /// question each, asked one after another.
    InstallHeld {
        key: DeviceKey,
        held: Vec<crate::install_check::Held>,
    },
    /// A job on several apps (crate::appbatch: an install of several
    /// APKs, an uninstall of several apps): its rows and their progress.
    AppsBatch {
        key: DeviceKey,
        id: u64,
        ev: crate::appbatch::BatchEv,
    },
    /// The selected apps read for the question before an uninstall of
    /// several (`seq`: that read's own number).
    /// Fetch APK's jobs (crate::fetchapk): setup, rows, log, end - no phone.
    Play {
        id: u64,
        ev: crate::fetchapk::PlayEv,
    },
    UninstallPlan {
        key: DeviceKey,
        seq: u64,
        result: Result<crate::appbatch::UninstallPlan, String>,
    },
    /// An action of a pane ended (uninstall, rename, ...).
    Done {
        key: DeviceKey,
        pane: Pane,
        what: String,
        result: Outcome,
    },
    LogEnded {
        key: DeviceKey,
        error: Option<String>,
    },
    LogFiltered {
        key: DeviceKey,
        generation: u64,
        upto: u64,
        seqs: Vec<u64>,
    },
    ShellOutput {
        key: DeviceKey,
        run: u64,
        text: String,
        stderr: bool,
    },
    ShellDone {
        key: DeviceKey,
        run: u64,
        result: Result<i32, String>,
    },
    /// The terminal's other work (src/term_session.rs, 0.3.0): the root
    /// check, a dropped file's push, the saved history, session logs.
    Shell {
        key: DeviceKey,
        ev: crate::term_session::ShellEv,
    },
    Info {
        key: DeviceKey,
        result: Result<Info, String>,
    },
    Preview {
        key: DeviceKey,
        seq: u64,
        result: Result<crate::ops::Preview, String>,
    },
    /// The file editor's job for the editor `id` (0.3.0, src/fileedit.rs).
    Edit {
        key: DeviceKey,
        id: u64,
        ev: crate::fileedit::EditEv,
    },
    /// A new file made on the phone ("New file…"), or why not; then
    /// opened in the editor when asked.
    FileMade {
        key: DeviceKey,
        result: Result<buddy_device::edit::Saved, buddy_device::edit::EditError>,
        then_edit: bool,
    },
    SyncPlan {
        key: DeviceKey,
        result: Result<buddy_device::foldersync::SyncPlan, String>,
    },
    Fastboot(crate::fb::FbEvent),
    /// A boot-and-root wizard's job answered (src/bootroot.rs).
    Boot(crate::bootroot::BootEvent),
    Certs {
        key: DeviceKey,
        ev: crate::ops::CertsEvent,
    },
    Network {
        key: DeviceKey,
        result: Result<crate::ops::NetworkRead, String>,
    },
    /// The Health tab's workers (crate::health).
    Health {
        key: DeviceKey,
        ev: crate::health::HealthEvent,
    },
    Messages {
        key: DeviceKey,
        /// Which worker (a restarted one's late events are not the new one's).
        worker: u64,
        ev: crate::messages::MsgEvent,
    },
    AppDetails {
        key: DeviceKey,
        package: String,
        result: Result<buddy_device::packages::Details, String>,
    },
    /// The phone audio's worker (crate::audio); id 0: the devices and
    /// download jobs.
    Audio {
        key: DeviceKey,
        id: u64,
        ev: crate::audio::AudioEvent,
    },
    /// The live view's worker (crate::link).
    Link {
        key: DeviceKey,
        /// Which link (a restarted one's late events are not the new one's).
        link: u64,
        ev: crate::link::LinkEvent,
    },
    Screenshot {
        key: DeviceKey,
        result: Result<(Vec<u8>, egui::ColorImage), String>,
    },
    /// Wake, lock and unlock (crate::unlock).
    Unlock {
        key: DeviceKey,
        ev: crate::unlock::UnlockEvent,
    },
    /// The Companion tab's workers (crate::companion_status).
    Companion {
        key: DeviceKey,
        ev: crate::companion_status::CompanionEvent,
    },
    /// The Modem tab's workers (crate::modem): a phone's, or (None) the
    /// serial modems of this computer.
    Modem {
        key: Option<DeviceKey>,
        ev: crate::modem::ModemEvent,
    },
    /// The Backup tab's jobs (crate::ui::backup: media backup, export,
    /// call log).
    Backup {
        key: DeviceKey,
        ev: crate::ui::backup::BackupEvent,
    },
    /// The local cache's jobs for the Settings page (crate::cache).
    Cache(crate::cache::CacheEvent),
    /// The custom themes read again (crate::theme::load_custom).
    Themes(Vec<crate::theme::Palette>, Vec<String>),
    /// What the system says about animations (reduce motion), read once
    /// at the start on a worker (src/motion.rs); None: it says nothing.
    ReduceMotion(Option<bool>),
    /// The computer's offset from UTC is known (src/localtime.rs): the
    /// times are drawn again.
    LocalTime,
    /// Wireless debugging's workers (crate::wifi).
    Wifi(crate::wifi::WifiEvent),
    /// The phone's own network: its detection, the link's measurement,
    /// the connects through it (crate::netlink).
    Net(crate::netlink::NetEvent),
    /// One phone's part of an action on several phones (crate::multi).
    Multi {
        run: u64,
        key: DeviceKey,
        ev: crate::multi::MultiEv,
    },
    /// The identity read for the question `seq`.
    AskIdentity {
        key: DeviceKey,
        seq: u64,
        result: Result<buddy_device::identity::Identity, String>,
    },
}

/// Who asked for a listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListTo {
    /// The Files tab's panes.
    Files,
    /// The Apps tab's "Install APK…" browser.
    Picker,
    /// The Files tab's left pane showing another phone: its listing number
    /// (an earlier phone's late listing never lands there).
    Peer(u64),
    /// The several-phones view's browser of this computer.
    Multi,
}

/// Which pane an action belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Files,
    Apps,
    Info,
    Screen,
    Certs,
    /// The Messages tab: a permission granted for the companion makes it
    /// read its lists again (buddy review "messages", MR-M1).
    Messages,
    /// The Companion tab: a grant or an uninstall makes it read the
    /// companion's state again.
    Companion,
}

/// A number for a new worker of a pane (links, messages): its events carry
/// it, so a stopped worker's late events never reach its successor.
pub fn worker_id() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

/// Work that does not end by itself: a thread of its own, outside the
/// pool's limit (S5-S7 make them supervised children).
const STREAMS: &[&str] = &[
    "hub",
    "fastboot-hub",
    "logcat",
    "link",
    "messages",
    "shell",
    "wifi-mdns",
    "modem",
    "modem-info",
    "audio",
    // (the screen-off helper for as long as the display is off; a bug
    // report for minutes: src/display.rs, src/bugreport.rs)
    "display",
    "bugreport",
    // (a camera's or an app's window, for as long as it is open:
    // src/views.rs - never a pool slot for its whole life, review
    // 020-robustness I1)
    "view",
    // (a terminal's two sides and its recording, for as long as the tab
    // is open: src/term_session.rs - never pool slots)
    "shell-pty",
    "shell-pty-in",
    "shell-log",
    // (one paired phone's encrypted connection, for as long as the
    // window lives: src/relaysup.rs)
    "relay",
    // (this computer's clipboard for as long as the window lives, a
    // phone's for as long as the phone does: src/clipboard)
    "clipboard of this computer",
    "clipboard of the phone",
];

/// Changes the user asked for: closing the program does not cancel them -
/// the process exit ends them, as before the runtime (the quit dialog asks
/// first for the ones that matter).
const DETACHED: &[&str] = &[
    "change",
    "install",
    "install-split",
    "cert-install",
    "fastboot-change",
    "settings",
    "save",
    "screenshot-save",
    "delete",
    "modem-export",
];

/// Short reads the user waits for (a listing, opening a phone, a pane's
/// facts): Interactive, so the reserve keeps them going while long jobs
/// fill the pool (review 4, N4-L8).
const INTERACTIVE: &[&str] = &[
    "remote-list",
    "local-list",
    "open",
    "info",
    "packages",
    "app-details",
    "network",
    "certs",
    "certs-user",
    "ask-identity",
    "fastboot-vars",
    "fastboot-check",
    "root",
    "preview",
    "log-filter",
    "themes",
    "screenshot",
    "drives",
    "companion-probe",
    "companion-test",
    "modem-catalog",
    "modem-search",
    "modem-detect",
    "modem-identity",
    "modem-ports",
    "modem-devinfo",
    "audio-devices",
    "switches",
    "bugreport-estimate",
];

/// A local listing written off after this (a dead network mount blocks a
/// read_dir for ever: its worker no longer counts against the pool -
/// 012-robustness L5).
pub const LOCAL_LIST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// What a job of the old `spawn` is to the scheduler.
pub fn legacy_spec(name: &'static str) -> JobSpec {
    let class = if STREAMS.contains(&name) {
        Class::Stream
    } else {
        Class::Legacy
    };
    let mut spec = JobSpec::new(name, class);
    if name == "local-list" {
        spec = spec.deadline(LOCAL_LIST_DEADLINE);
    }
    if INTERACTIVE.contains(&name) {
        spec = spec.priority(buddy_rt::Priority::Interactive);
    }
    if DETACHED.contains(&name) {
        spec.on_exit(ExitPolicy::Detach)
    } else {
        spec
    }
}

/// The program's runtime (set by `main`). Without it - the tests - every
/// [`Jobs::new`] starts a runtime of its own, ended with its window.
static RUNTIME: OnceLock<Scheduler> = OnceLock::new();

/// `main`: every window's jobs run on `rt`.
pub fn use_runtime(rt: &Runtime) {
    let _ = RUNTIME.set(rt.scheduler());
}

/// A failure of [`Jobs::spawn_errors`] as one line for a pane ("open"'s
/// first, else the first): what went wrong without the job's name.
pub fn failure_note(failed: &[String]) -> String {
    let pick = failed
        .iter()
        .find(|f| f.starts_with("open: "))
        .or(failed.first());
    pick.and_then(|f| f.split_once(": "))
        .map_or_else(|| "could not run".to_owned(), |(_, why)| why.to_owned())
}

/// Starts work and carries its results back.
#[derive(Clone)]
pub struct Jobs {
    tx: Sender<Event>,
    ctx: egui::Context,
    /// Changes running that must not be cut off by quitting (the system CA
    /// overlay): quitting asks first while this is above 0.
    critical: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Work that could not start or ended by an internal error (what,
    /// why): the window takes them each frame and says so (buddy review 1,
    /// L9; design F1).
    spawn_errors: (Sender<String>, Receiver<String>),
    sched: Scheduler,
}

/// What [`Jobs::spawn_or`] runs when its job did not end normally.
type AbortFn = Box<dyn FnOnce(&Jobs) + Send>;

/// Runs its callback when dropped armed (a panic unwinding through the
/// job, or the job dropped unrun).
struct Aborted(Option<(Jobs, AbortFn)>);

impl Drop for Aborted {
    // gui-worker: dropped on the job's thread (or the runtime's, unrun)
    fn drop(&mut self) {
        if let Some((jobs, f)) = self.0.take() {
            f(&jobs);
        }
    }
}

/// Held while a critical change runs (see [`Jobs::critical`]).
pub struct CriticalGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for CriticalGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Jobs {
    /// Jobs on the program's runtime (or, without one, a runtime of their
    /// own: ended by [`Jobs::begin_shutdown`]).
    pub fn new(ctx: &egui::Context) -> (Jobs, Receiver<Event>) {
        let sched = match RUNTIME.get() {
            Some(s) => s.clone(),
            None => Runtime::start(Limits::default(), None)
                .map(Runtime::detach)
                // (no thread for the driver: every job is said to fail)
                .unwrap_or_else(|_| Scheduler::stopped()),
        };
        Self::with_scheduler(ctx, sched)
    }

    pub fn with_scheduler(ctx: &egui::Context, sched: Scheduler) -> (Jobs, Receiver<Event>) {
        let (tx, rx) = crossbeam_channel::bounded(CAPACITY);
        (
            Jobs {
                tx,
                ctx: ctx.clone(),
                critical: Default::default(),
                spawn_errors: crossbeam_channel::unbounded(),
                sched,
            },
            rx,
        )
    }

    /// Runs `f` as a job: on the pool (a stream on a thread of its own),
    /// inside its cancel scope. Never waits: the job is queued. Exactly one
    /// outcome: a job that could not start or panicked is said through
    /// [`Jobs::spawn_errors`].
    pub fn spawn(&self, name: &'static str, f: impl FnOnce(&Jobs) + Send + 'static) {
        let me = self.clone();
        let (errs, ctx, sched) = (
            self.spawn_errors.0.clone(),
            self.ctx.clone(),
            self.sched.clone(),
        );
        self.sched.submit_fn(
            legacy_spec(name),
            move |_| {
                log::trace!("job {name}: started");
                f(&me);
                Ok(())
            },
            move |_, outcome| {
                match &outcome {
                    Ok(()) => log::trace!("job {name}: ended"),
                    Err(e) => log::debug!("job {name}: ended: {e}"),
                }
                let quiet = match &outcome {
                    Ok(()) | Err(JobError::Cancelled(_)) => true,
                    Err(JobError::Stopped) => sched.shutting_down(),
                    Err(_) => false,
                };
                if let Err(e) = outcome
                    && !quiet
                {
                    // (said, never a hang)
                    let _ = errs.send(format!("{name}: {e}"));
                    ctx.request_repaint();
                }
            },
        );
    }

    /// [`Jobs::spawn`], and `aborted` when `f` did not end normally - it
    /// panicked, or it never ran (the program closed first): a feature's
    /// own busy flag is cleared then too, never left set for the rest of
    /// the run (review 020-robustness I4). `aborted` runs on the job's
    /// thread, or wherever the never-run job is dropped (the GUI thread
    /// too): it must never wait - send with [`Jobs::post`].
    pub fn spawn_or(
        &self,
        name: &'static str,
        f: impl FnOnce(&Jobs) + Send + 'static,
        aborted: impl FnOnce(&Jobs) + Send + 'static,
    ) {
        let guard = Aborted(Some((self.clone(), Box::new(aborted))));
        self.spawn(name, move |jobs| {
            let mut guard = guard;
            f(jobs);
            guard.0 = None;
        });
    }

    /// The scheduler the jobs run on.
    pub fn scheduler(&self) -> &Scheduler {
        &self.sched
    }

    /// The jobs queued, running and recently ended.
    pub fn table(&self) -> std::sync::Arc<JobTable> {
        self.sched.table()
    }

    /// Closing (never waits): queued jobs end, running ones are cancelled -
    /// their connections shut at once - except the changes left to finish.
    pub fn begin_shutdown(&self) {
        self.sched.begin_shutdown();
    }

    /// Sends an event; false when the window is gone or `cancel` was set
    /// while the channel stayed full.
    pub fn send(&self, mut ev: Event, cancel: Option<&Cancel>) -> bool {
        loop {
            match self.tx.send_timeout(ev, Duration::from_millis(100)) {
                Ok(()) => {
                    self.ctx.request_repaint();
                    return true;
                }
                Err(SendTimeoutError::Timeout(e)) => {
                    // (the job's own scope too: closing ends the wait)
                    if cancel.is_some_and(|c| c.is_cancelled())
                        || buddy_adb::ctl::current_scope().is_some_and(|s| s.cancel.is_cancelled())
                    {
                        return false;
                    }
                    ev = e;
                }
                Err(SendTimeoutError::Disconnected(_)) => return false,
            }
        }
    }

    /// Sends an event without waiting (a full channel drops it, said
    /// false): for [`Jobs::spawn_or`]'s `aborted`, which may run anywhere.
    pub fn post(&self, ev: Event) -> bool {
        let ok = self.tx.try_send(ev).is_ok();
        if ok {
            self.ctx.request_repaint();
        }
        ok
    }

    /// Work that could not start or ended by an internal error since the
    /// last call ("name: why").
    pub fn spawn_errors(&self) -> Vec<String> {
        self.spawn_errors.1.try_iter().collect()
    }

    /// The tests: the next job of this name fails as if the system had no
    /// thread left.
    #[doc(hidden)]
    pub fn fail_next_spawn(&self, name: &'static str) {
        self.sched.fail_next_dispatch(name);
    }

    /// The tests: the next job of this name panics (design F1).
    #[doc(hidden)]
    pub fn panic_next_spawn(&self, name: &'static str) {
        self.sched.fault_next(name, buddy_rt::runtime::Fault::Panic);
    }

    /// Marks a critical change as running until the guard is dropped.
    pub fn critical_guard(&self) -> CriticalGuard {
        self.critical
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        CriticalGuard(self.critical.clone())
    }

    /// How many critical changes run now.
    pub fn critical(&self) -> usize {
        self.critical.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn repaint(&self) {
        self.ctx.request_repaint();
    }

    /// A frame after `d`, even when nothing else asks for one.
    pub fn repaint_after(&self, d: std::time::Duration) {
        self.ctx.request_repaint_after(d);
    }

    /// One frame, at once: egui paints twice for a request without a delay
    /// (to let layouts settle) and once for one with a delay - a live
    /// picture needs one (half the frames of a 30-pictures stream).
    pub fn repaint_once(&self) {
        self.ctx.request_repaint_after(Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_clipboard_workers_hold_no_pool_slot() {
        // (they live as long as the window or the phone: review clipboard-1, M6)
        for name in ["clipboard of this computer", "clipboard of the phone"] {
            assert!(super::STREAMS.contains(&name), "{name}");
        }
    }
}
