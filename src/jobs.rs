//! The job runtime: work runs on threads, results come back as [`Event`]s
//! over one bounded channel, with a repaint asked for each. A worker whose
//! event finds the channel full waits - in slices, watching its cancel flag -
//! so a flood of output slows the worker, never the GUI and never memory.

use std::path::PathBuf;
use std::time::Duration;

use buddy_adb::{Cancel, DeviceEntry};
use buddy_device::Device;
use buddy_device::files::{Progress, RemoteEntry, Report};
use buddy_device::identity::Identity;
use buddy_device::info::Info;
use buddy_device::packages::Package;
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
    LocalList {
        key: DeviceKey,
        path: PathBuf,
        result: Result<Vec<LocalEntry>, String>,
    },
    RemoteList {
        key: DeviceKey,
        path: Vec<u8>,
        result: Result<Vec<RemoteEntry>, String>,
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
    Info {
        key: DeviceKey,
        result: Result<Info, String>,
    },
    Preview {
        key: DeviceKey,
        seq: u64,
        result: Result<crate::ops::Preview, String>,
    },
    SyncPlan {
        key: DeviceKey,
        result: Result<buddy_device::foldersync::SyncPlan, String>,
    },
    Fastboot(crate::fb::FbEvent),
    Certs {
        key: DeviceKey,
        ev: crate::ops::CertsEvent,
    },
    Network {
        key: DeviceKey,
        result: Result<crate::ops::NetworkRead, String>,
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
    /// The custom themes read again (crate::theme::load_custom).
    Themes(Vec<crate::theme::Palette>, Vec<String>),
    /// The identity read for the question `seq`.
    AskIdentity {
        key: DeviceKey,
        seq: u64,
        result: Result<buddy_device::identity::Identity, String>,
    },
}

/// Which pane an action belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Files,
    Apps,
    Info,
    Screen,
    Certs,
}

/// A number for a new worker of a pane (links, messages): its events carry
/// it, so a stopped worker's late events never reach its successor.
pub fn worker_id() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

/// Starts work and carries its results back.
#[derive(Clone)]
pub struct Jobs {
    tx: Sender<Event>,
    ctx: egui::Context,
    /// Changes running that must not be cut off by quitting (the system CA
    /// overlay): quitting asks first while this is above 0.
    critical: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Threads that could not be started (what, why): the window takes
    /// them each frame and says so (buddy review 1, L9).
    spawn_errors: (Sender<String>, Receiver<String>),
    /// The tests: the next spawn of this name fails as if the system had no
    /// thread left.
    fail_next: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

/// Held while a critical change runs (see [`Jobs::critical`]).
pub struct CriticalGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for CriticalGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Jobs {
    pub fn new(ctx: &egui::Context) -> (Jobs, Receiver<Event>) {
        let (tx, rx) = crossbeam_channel::bounded(CAPACITY);
        (
            Jobs {
                tx,
                ctx: ctx.clone(),
                critical: Default::default(),
                spawn_errors: crossbeam_channel::unbounded(),
                fail_next: Default::default(),
            },
            rx,
        )
    }

    /// Runs `f` on a thread of its own.
    pub fn spawn(&self, name: &str, f: impl FnOnce(&Jobs) + Send + 'static) {
        let me = self.clone();
        let fail = {
            let mut f = self.fail_next.lock().unwrap_or_else(|e| e.into_inner()); // gui-ok: held for a compare only, never across a call
            if f.as_deref() == Some(name) {
                f.take();
                true
            } else {
                false
            }
        };
        let started = if fail {
            Err(std::io::Error::other("no thread could be started (a test)"))
        } else {
            std::thread::Builder::new()
                .name(format!("buddy-{name}"))
                .spawn(move || f(&me))
                .map(|_| ())
        };
        if let Err(e) = started {
            // (no thread: said, never a hang)
            let _ = self.spawn_errors.0.send(format!("{name}: {e}"));
            self.ctx.request_repaint();
        }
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
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return false;
                    }
                    ev = e;
                }
                Err(SendTimeoutError::Disconnected(_)) => return false,
            }
        }
    }

    /// Threads that could not be started since the last call.
    pub fn spawn_errors(&self) -> Vec<String> {
        self.spawn_errors.1.try_iter().collect()
    }

    #[doc(hidden)]
    pub fn fail_next_spawn(&self, name: &str) {
        *self.fail_next.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.to_owned()); // gui-ok: the tests; held for a store only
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
}
