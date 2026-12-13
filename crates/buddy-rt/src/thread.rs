//! Threads of the program: named `buddy-<area>-<what>`, registered (a
//! portable leak check), run inside `catch_unwind` and their own cancel
//! scope. A panic is reported by place (`file:line`) and kind only: its
//! text can carry content (SPEC 8.6) and is never kept.

use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_adb::ctl::{Scope, with_scope};
use crossbeam_channel::{Receiver, RecvTimeoutError, bounded};

use crate::sync::{OrderedMutex, level};

// ---- the registry --------------------------------------------------------

static REGISTRY: OrderedMutex<BTreeMap<u64, (Arc<str>, Instant)>, { level::REGISTRY }> =
    OrderedMutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// A thread's entry in the registry, removed when dropped.
pub struct Registered(u64);

impl Drop for Registered {
    fn drop(&mut self) {
        REGISTRY.lock().remove(&self.0);
    }
}

static START_HOOK: OnceLock<fn()> = OnceLock::new();

/// A function every thread calls first when it registers here (the pool's,
/// the schedulers', `spawn`'s): the program's own - axross-android-buddy
/// hands diag's `register_thread`, so that a thread dump may take these
/// threads' stacks. Set once; later calls are ignored.
pub fn set_start_hook(f: fn()) {
    let _ = START_HOOK.set(f);
}

/// Registers the calling thread under `name` until the guard is dropped.
pub fn register(name: &str) -> Registered {
    if let Some(f) = START_HOOK.get() {
        f();
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    REGISTRY.lock().insert(id, (name.into(), Instant::now()));
    Registered(id)
}

/// The registered threads alive now: name and age.
pub fn live_threads() -> Vec<(Arc<str>, Duration)> {
    REGISTRY
        .lock()
        .values()
        .map(|(n, t)| (n.clone(), t.elapsed()))
        .collect()
}

// ---- panics --------------------------------------------------------------

/// Where a panic happened: `file:line`, nothing of its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanicSite(pub Arc<str>);

impl fmt::Display for PanicSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

thread_local! {
    static LAST_PANIC: RefCell<Option<PanicSite>> = const { RefCell::new(None) };
}

/// What the process's panic hook prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanicReport {
    /// The program: thread name and place only, never the text.
    Quiet,
    /// The tests: the place is kept, then the hook before prints as usual.
    Chain,
}

static HOOK: OnceLock<PanicReport> = OnceLock::new();

/// Installs the panic hook (once per process; the first call wins).
pub fn install_panic_hook(report: PanicReport) {
    if HOOK.set(report).is_err() {
        return;
    }
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let site = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown".into());
        LAST_PANIC.with(|p| *p.borrow_mut() = Some(PanicSite(site.as_str().into())));
        match report {
            PanicReport::Quiet => {
                let t = std::thread::current();
                eprintln!(
                    "internal error in thread '{}' at {site}",
                    t.name().unwrap_or("unnamed")
                );
            }
            PanicReport::Chain => before(info),
        }
    }));
}

/// The place of this thread's last panic (taken: the next call is None).
pub fn take_panic_site() -> Option<PanicSite> {
    LAST_PANIC.with(|p| p.borrow_mut().take())
}

/// The kind of a panic's payload - never its text.
pub fn payload_kind(p: &(dyn Any + Send)) -> &'static str {
    if p.is::<&'static str>() {
        "str"
    } else if p.is::<String>() {
        "string"
    } else {
        "other"
    }
}

/// Runs `f`, catching a panic as its site and kind. The payload is dropped
/// here (inside a second catch: a payload whose drop panics is let go).
pub fn catch<R>(f: impl FnOnce() -> R) -> Result<R, (PanicSite, &'static str)> {
    // (a hook makes the place known; the tests' output stays as it was)
    install_panic_hook(PanicReport::Chain);
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => Ok(r),
        Err(p) => {
            let kind = payload_kind(&*p);
            let _ = catch_unwind(AssertUnwindSafe(move || drop(p)));
            let site = take_panic_site().unwrap_or_else(|| PanicSite("unknown".into()));
            Err((site, kind))
        }
    }
}

// ---- threads -------------------------------------------------------------

/// How a thread of [`spawn`] ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    Returned,
    /// Returned with its cancel set.
    Cancelled,
    Panicked {
        at: PanicSite,
        kind: &'static str,
    },
}

/// A thread of [`spawn`]: its cancel, and how it ended.
pub struct Child {
    name: Arc<str>,
    cancel: Cancel,
    done: Receiver<Exit>,
    exit: Option<Exit>,
    handle: Option<JoinHandle<()>>,
}

impl fmt::Debug for Child {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Child")
            .field("name", &self.name)
            .field("exit", &self.exit)
            .finish()
    }
}

/// Starts `f` on a thread named `name` (`buddy-` is put in front when it is
/// not there), with a cancel that is a child of `parent`, inside its scope.
pub fn spawn(
    name: &str,
    parent: &Cancel,
    f: impl FnOnce(&Cancel) + Send + 'static,
) -> io::Result<Child> {
    let name: Arc<str> = if name.starts_with("buddy-") {
        name.into()
    } else {
        format!("buddy-{name}").into()
    };
    let cancel = parent.child();
    let (tx, done) = bounded(1);
    let (n, c) = (name.clone(), cancel.clone());
    let handle = std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let reg = register(&n);
            let scope = Scope {
                cancel: c.clone(),
                deadline: None,
            };
            let r = catch(|| with_scope(scope, || f(&c)));
            let exit = match r {
                Ok(()) if c.is_cancelled() => Exit::Cancelled,
                Ok(()) => Exit::Returned,
                Err((at, kind)) => Exit::Panicked { at, kind },
            };
            // (out of the registry before the exit is seen)
            drop(reg);
            let _ = tx.send(exit);
        })?;
    Ok(Child {
        name,
        cancel,
        done,
        exit: None,
        handle: Some(handle),
    })
}

impl Child {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn token(&self) -> &Cancel {
        &self.cancel
    }

    /// Ready once the thread ended (for `select!`).
    pub fn done(&self) -> &Receiver<Exit> {
        &self.done
    }

    /// How it ended, if it did (never waits).
    pub fn try_exit(&mut self) -> Option<&Exit> {
        if self.exit.is_none()
            && let Ok(e) = self.done.try_recv()
        {
            self.exit = Some(e);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
        self.exit.as_ref()
    }

    /// Waits at most `within` for the end (a worker's call, never the GUI's).
    pub fn join(mut self, within: Duration) -> Option<Exit> {
        buddy_adb::guard::assert_worker();
        if self.exit.is_none() {
            match self.done.recv_timeout(within) {
                Ok(e) => self.exit = Some(e),
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {
                    // (the thread ended without a word: it could not)
                    self.exit = Some(Exit::Panicked {
                        at: PanicSite("unknown".into()),
                        kind: "other",
                    });
                }
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.exit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_hook_runs_in_every_registered_thread() {
        use std::sync::atomic::AtomicUsize;
        static N: AtomicUsize = AtomicUsize::new(0);
        fn bump() {
            N.fetch_add(1, Ordering::Relaxed);
        }
        super::set_start_hook(bump);
        let before = N.load(Ordering::Relaxed);
        std::thread::spawn(|| drop(super::register("buddy-rt-test-hook")))
            .join()
            .unwrap();
        assert!(N.load(Ordering::Relaxed) > before);
    }

    fn named(name: &str) -> usize {
        live_threads().iter().filter(|(n, _)| &**n == name).count()
    }

    #[test]
    fn a_thread_is_registered_while_it_runs() {
        let root = Cancel::new();
        let (go_tx, go) = bounded::<()>(0);
        let c = spawn("rt-test-reg", &root, move |_| {
            let _ = go.recv();
        })
        .unwrap();
        assert_eq!(c.name(), "buddy-rt-test-reg");
        let t = Instant::now();
        while named("buddy-rt-test-reg") == 0 && t.elapsed() < Duration::from_secs(5) {
            std::thread::yield_now();
        }
        assert_eq!(named("buddy-rt-test-reg"), 1);
        go_tx.send(()).unwrap();
        assert_eq!(c.join(Duration::from_secs(5)), Some(Exit::Returned));
        assert_eq!(named("buddy-rt-test-reg"), 0);
    }

    #[test]
    fn cancel_reaches_the_thread_and_its_scope() {
        let root = Cancel::new();
        let c = spawn("rt-test-cancel", &root, |me| {
            let s = buddy_adb::ctl::current_scope().unwrap();
            assert!(s.cancel.same(me));
            let ctl = buddy_adb::Ctl::timeout(Duration::from_secs(60));
            while !ctl.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
        })
        .unwrap();
        root.cancel_with(buddy_adb::ctl::CancelReason::Shutdown);
        assert_eq!(c.join(Duration::from_secs(5)), Some(Exit::Cancelled));
    }

    #[test]
    fn a_panic_is_its_place_not_its_text() {
        let root = Cancel::new();
        let mut c = spawn("rt-test-panic", &root, |_| {
            let secret = String::from("+49 170 1234567");
            panic!("{secret}");
        })
        .unwrap();
        let t = Instant::now();
        while c.try_exit().is_none() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        match c.try_exit() {
            Some(Exit::Panicked { at, kind }) => {
                assert!(at.0.contains("thread.rs:"), "{at}");
                assert!(!at.0.contains("1234567"));
                assert_eq!(*kind, "string");
            }
            other => panic!("{other:?}"),
        }
    }
}
