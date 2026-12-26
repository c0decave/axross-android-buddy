//! Deadlines and cancellation for every call.
//!
//! A [`Cancel`] is a node in a tree: [`Cancel::child`] makes a token that is
//! cancelled with its parent, and [`Cancel::on_cancel`] runs a hook (shut a
//! socket down, drop a sender) the moment it is cancelled - a blocked read
//! ends at once instead of at its next slice.
//!
//! The ambient [`Scope`] is the job's: [`with_scope`] sets it for the
//! thread, and every [`Ctl`] made inside captures its cancel and deadline,
//! so a call deep in a device operation stops with the job that runs it.

use std::cell::RefCell;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Why a token was cancelled (the first reason wins).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CancelReason {
    /// The user asked.
    User,
    /// The program closes.
    Shutdown,
    /// The phone went away.
    DeviceLost,
    /// The phone or the adb server came back as another binding.
    EpochChanged,
    /// The job's deadline (and its grace) passed.
    Deadline,
    /// A newer request replaced this one.
    Superseded,
    /// Another part of the same work failed.
    SiblingFailed,
}

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Hooks {
    /// Set, under this lock, by the one cancel that drains: a child or hook
    /// registered later sees it and runs at once.
    fired: bool,
    children: Vec<Weak<Node>>,
    on_cancel: Vec<(u64, Hook)>,
    next: u64,
}

#[derive(Default)]
struct Node {
    /// Set before anything else: `is_cancelled` is one load.
    flag: AtomicBool,
    reason: OnceLock<CancelReason>,
    /// A leaf lock: held for a push, a removal or a swap - never while a
    /// hook runs or a child is cancelled.
    hooks: Mutex<Hooks>,
}

impl Node {
    fn hooks(&self) -> MutexGuard<'_, Hooks> {
        // (nothing runs under this lock that could panic halfway)
        self.hooks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A cancel flag shared between the one who asks and the worker that does
/// it; cloning shares it. Hierarchical: see [`Cancel::child`].
#[derive(Clone, Default)]
pub struct Cancel(Arc<Node>);

impl fmt::Debug for Cancel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cancel")
            .field("cancelled", &self.is_cancelled())
            .field("reason", &self.reason())
            .finish()
    }
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// A token cancelled with this one (at once when this one already is);
    /// cancelling the child leaves this one alone.
    pub fn child(&self) -> Cancel {
        let child = Cancel::new();
        let fired = {
            let mut h = self.0.hooks();
            if !h.fired {
                // (dead children are let go before the list would grow)
                if h.children.len() == h.children.capacity() {
                    h.children.retain(|w| w.strong_count() > 0);
                }
                h.children.push(Arc::downgrade(&child.0));
            }
            h.fired
        };
        if fired {
            child.cancel_with(self.reason().unwrap_or(CancelReason::User));
        }
        child
    }

    /// Cancels for the user.
    pub fn cancel(&self) {
        self.cancel_with(CancelReason::User)
    }

    /// Cancels with a reason: the flag first, then - outside the lock - the
    /// hooks and every child. A second cancel changes nothing.
    pub fn cancel_with(&self, why: CancelReason) {
        let mut stack = vec![(self.0.clone(), why)];
        while let Some((node, why)) = stack.pop() {
            let _ = node.reason.set(why);
            node.flag.store(true, Ordering::Release);
            let (hooks, children) = {
                let mut h = node.hooks();
                if h.fired {
                    continue;
                }
                h.fired = true;
                (
                    std::mem::take(&mut h.on_cancel),
                    std::mem::take(&mut h.children),
                )
            };
            let why = node.reason.get().copied().unwrap_or(why);
            for (_, hook) in hooks {
                // (a hook that panics must not keep the others from running)
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(hook));
            }
            stack.extend(children.iter().filter_map(Weak::upgrade).map(|c| (c, why)));
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::Acquire)
    }

    /// Why it was cancelled (None while it is not).
    pub fn reason(&self) -> Option<CancelReason> {
        if self.is_cancelled() {
            self.0.reason.get().copied()
        } else {
            None
        }
    }

    /// Runs `f` once when this is cancelled - at once (on this thread) when
    /// it already is. Dropping the guard takes the hook back - unless a
    /// cancel in progress on another thread has taken it out already: then
    /// it may still run, once, after the guard is gone (review 4, N4-L14),
    /// so a hook must stay safe to run late (hold what it acts on, as the
    /// socket hook holds its stream). `f` must not block: it runs on the
    /// thread that cancels (often the GUI's).
    pub fn on_cancel(&self, f: impl FnOnce() + Send + 'static) -> HookGuard {
        {
            let mut h = self.0.hooks();
            if !h.fired {
                let id = h.next;
                h.next += 1;
                h.on_cancel.push((id, Box::new(f)));
                return HookGuard {
                    node: Arc::downgrade(&self.0),
                    id: Some(id),
                };
            }
        }
        f();
        HookGuard {
            node: Weak::new(),
            id: None,
        }
    }

    /// Whether `self` and `other` are the same token.
    pub fn same(&self, other: &Cancel) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Hooks registered and not yet run (the tests).
    #[doc(hidden)]
    pub fn pending_hooks(&self) -> usize {
        self.0.hooks().on_cancel.len()
    }

    /// Children registered and still alive (the tests).
    #[doc(hidden)]
    pub fn live_children(&self) -> usize {
        self.0
            .hooks()
            .children
            .iter()
            .filter(|w| w.strong_count() > 0)
            .count()
    }
}

/// Takes a hook of [`Cancel::on_cancel`] back when dropped (a hook that
/// already ran is gone anyway).
#[must_use = "dropping the guard takes the hook back at once"]
pub struct HookGuard {
    node: Weak<Node>,
    id: Option<u64>,
}

impl fmt::Debug for HookGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HookGuard").field("id", &self.id).finish()
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        let (Some(id), Some(node)) = (self.id, self.node.upgrade()) else {
            return;
        };
        // (the hook is dropped outside the lock: it may own a socket)
        let hook = {
            let mut h = node.hooks();
            h.on_cancel
                .iter()
                .position(|(i, _)| *i == id)
                .map(|p| h.on_cancel.swap_remove(p))
        };
        drop(hook);
    }
}

/// The ambient scope of a thread: the cancel and deadline of the job (or
/// actor) running on it. Set with [`with_scope`].
#[derive(Clone, Debug)]
pub struct Scope {
    pub cancel: Cancel,
    pub deadline: Option<Instant>,
}

thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// Restores the scope before it, also when `f` panics.
struct Restore(Option<Scope>);

impl Drop for Restore {
    fn drop(&mut self) {
        let before = self.0.take();
        SCOPE.with(|s| *s.borrow_mut() = before);
    }
}

/// Runs `f` with `scope` as the thread's ambient scope. Nested scopes keep
/// the earlier of the two deadlines; the cancel is the inner one (make it a
/// [`Cancel::child`] of the outer one to keep both).
pub fn with_scope<R>(mut scope: Scope, f: impl FnOnce() -> R) -> R {
    let before = SCOPE.with(|s| s.borrow().clone());
    if let Some(outer) = before.as_ref().and_then(|s| s.deadline) {
        scope.deadline = Some(scope.deadline.map_or(outer, |d| d.min(outer)));
    }
    SCOPE.with(|s| *s.borrow_mut() = Some(scope));
    let _restore = Restore(before);
    f()
}

/// The thread's ambient scope, if any.
pub fn current_scope() -> Option<Scope> {
    SCOPE.with(|s| s.borrow().clone())
}

/// The times calls are allowed are multiplied by this (1: as written).
/// Raised by the program while a phone is on a slow link (Bluetooth
/// tethering), where a command that is quick on a cable can take its
/// seconds; never below 1, never above [`MAX_TIME_FACTOR`].
static TIME_FACTOR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

pub const MAX_TIME_FACTOR: u32 = 6;

pub fn set_time_factor(f: u32) {
    TIME_FACTOR.store(
        f.clamp(1, MAX_TIME_FACTOR),
        std::sync::atomic::Ordering::Relaxed,
    );
}

pub fn time_factor() -> u32 {
    TIME_FACTOR.load(std::sync::atomic::Ordering::Relaxed)
}

fn stretched(d: Duration) -> Duration {
    stretch(d, time_factor())
}

/// `d` times `factor` (at least 1, at most [`MAX_TIME_FACTOR`]).
pub fn stretch(d: Duration, factor: u32) -> Duration {
    d.saturating_mul(factor.clamp(1, MAX_TIME_FACTOR))
}

/// How long a call may take: a wall-clock deadline (for commands), a stall
/// limit (for transfers and streams: so long without a byte moving), or
/// neither (a stream that ends only by cancel) - and always a cancel flag.
///
/// Every constructor captures the ambient [`Scope`]: the call also stops
/// when the scope's cancel is set, and its deadline is never later than the
/// scope's.
#[derive(Clone, Debug)]
pub struct Ctl {
    pub cancel: Cancel,
    /// The ambient scope's cancel, captured when this was made.
    scope: Option<Cancel>,
    pub deadline: Option<Instant>,
    pub stall: Option<Duration>,
}

impl Ctl {
    fn ambient(deadline: Option<Instant>, stall: Option<Duration>) -> Self {
        let scope = current_scope();
        let deadline = match (deadline, scope.as_ref().and_then(|s| s.deadline)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        Self {
            cancel: Cancel::new(),
            scope: scope.map(|s| s.cancel),
            deadline,
            stall,
        }
    }

    /// A command that must be done within `timeout`, wall clock (times
    /// the process's [`time_factor`]: longer while a slow link is in use).
    pub fn timeout(timeout: Duration) -> Self {
        Self::ambient(Some(Instant::now() + stretched(timeout)), None)
    }

    /// A transfer: fails when no byte moved for `stall` (times the
    /// [`time_factor`]).
    pub fn stall(stall: Duration) -> Self {
        Self::ambient(None, Some(stretched(stall)))
    }

    /// A stream that ends only when cancelled (or the peer ends it).
    pub fn until_cancelled() -> Self {
        Self::ambient(None, None)
    }

    /// A clean-up command that must run although the job it belongs to was
    /// cancelled (a copy of private data deleted from the phone, review
    /// 0.2.0 privacy M3): it does NOT capture the ambient [`Scope`] - only
    /// its own deadline stops it. Keep `timeout` short: the program may be
    /// quitting.
    pub fn cleanup(timeout: Duration) -> Self {
        Self {
            cancel: Cancel::new(),
            scope: None,
            deadline: Some(Instant::now() + timeout),
            stall: None,
        }
    }

    pub fn with_cancel(mut self, cancel: &Cancel) -> Self {
        self.cancel = cancel.clone();
        self
    }

    /// Cancelled by its own flag or by the scope it was made in.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled() || self.scope.as_ref().is_some_and(Cancel::is_cancelled)
    }

    /// The tokens whose cancel stops this call: its own and its scope's.
    pub fn tokens(&self) -> impl Iterator<Item = &Cancel> {
        std::iter::once(&self.cancel).chain(self.scope.as_ref().filter(|s| !s.same(&self.cancel)))
    }

    /// Time left before the deadline (None: no deadline).
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    pub fn expired(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() >= d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn times_stretch_on_a_slow_link_within_bounds() {
        let s = Duration::from_secs(10);
        assert_eq!(stretch(s, 1), s);
        assert_eq!(stretch(s, 3), Duration::from_secs(30));
        assert_eq!(stretch(s, 0), s, "never shorter");
        assert_eq!(stretch(s, 99), s * MAX_TIME_FACTOR, "never endless");
    }

    #[test]
    fn a_child_follows_its_parent_not_the_other_way() {
        let root = Cancel::new();
        let a = root.child();
        let b = a.child();
        b.cancel();
        assert!(b.is_cancelled() && !a.is_cancelled() && !root.is_cancelled());
        root.cancel_with(CancelReason::Shutdown);
        assert!(a.is_cancelled());
        assert_eq!(a.reason(), Some(CancelReason::Shutdown));
        // (the first reason wins)
        assert_eq!(b.reason(), Some(CancelReason::User));
        // a child of a cancelled token is born cancelled, with its reason
        let late = root.child();
        assert_eq!(late.reason(), Some(CancelReason::Shutdown));
    }

    #[test]
    fn hooks_run_once_and_guards_take_them_back() {
        let c = Cancel::new();
        let n = Arc::new(AtomicUsize::new(0));
        let k = n.clone();
        let kept = c.on_cancel(move || {
            k.fetch_add(1, Ordering::SeqCst);
        });
        let k = n.clone();
        let taken = c.on_cancel(move || {
            k.fetch_add(100, Ordering::SeqCst);
        });
        assert_eq!(c.pending_hooks(), 2);
        drop(taken);
        assert_eq!(c.pending_hooks(), 1);
        c.cancel();
        c.cancel();
        assert_eq!(n.load(Ordering::SeqCst), 1);
        drop(kept);
        // (registered after the cancel: runs at once)
        let k = n.clone();
        let _g = c.on_cancel(move || {
            k.fetch_add(10, Ordering::SeqCst);
        });
        assert_eq!(n.load(Ordering::SeqCst), 11);
    }

    #[test]
    fn a_panicking_hook_does_not_stop_the_cascade() {
        let root = Cancel::new();
        let child = root.child();
        let _g = root.on_cancel(|| panic!("a hook"));
        root.cancel();
        assert!(child.is_cancelled());
    }

    #[test]
    fn dead_children_do_not_pile_up() {
        let root = Cancel::new();
        for _ in 0..10_000 {
            let _ = root.child();
        }
        assert_eq!(root.live_children(), 0);
        let cap = root.0.hooks().children.capacity();
        assert!(cap <= 64, "{cap}");
    }

    #[test]
    fn ctl_captures_the_scope() {
        let job = Cancel::new();
        let soon = Instant::now() + Duration::from_millis(50);
        let (ctl, plain) = with_scope(
            Scope {
                cancel: job.clone(),
                deadline: Some(soon),
            },
            || {
                (
                    Ctl::timeout(Duration::from_secs(60)),
                    Ctl::until_cancelled(),
                )
            },
        );
        assert_eq!(ctl.deadline, Some(soon));
        assert_eq!(plain.deadline, Some(soon));
        assert_eq!(ctl.tokens().count(), 2);
        assert!(!ctl.is_cancelled());
        job.cancel();
        assert!(ctl.is_cancelled() && plain.is_cancelled());
        assert!(!ctl.cancel.is_cancelled());
        // (outside the scope: nothing captured)
        assert!(current_scope().is_none());
        let free = Ctl::timeout(Duration::from_secs(1));
        assert_eq!(free.tokens().count(), 1);
        assert!(!free.is_cancelled());
    }

    #[test]
    fn a_cleanup_outlives_its_cancelled_scope() {
        let job = Cancel::new();
        let soon = Instant::now() + Duration::from_millis(50);
        let c = with_scope(
            Scope {
                cancel: job.clone(),
                deadline: Some(soon),
            },
            || Ctl::cleanup(Duration::from_secs(5)),
        );
        job.cancel();
        assert!(!c.is_cancelled());
        assert_eq!(c.tokens().count(), 1);
        assert!(c.deadline.is_some_and(|d| d > soon));
    }

    #[test]
    fn scopes_nest_and_unwind() {
        let outer = Cancel::new();
        let early = Instant::now() + Duration::from_secs(1);
        with_scope(
            Scope {
                cancel: outer.clone(),
                deadline: Some(early),
            },
            || {
                let inner = outer.child();
                let r = std::panic::catch_unwind(|| {
                    with_scope(
                        Scope {
                            cancel: inner.clone(),
                            deadline: Some(early + Duration::from_secs(60)),
                        },
                        || {
                            let s = current_scope().unwrap();
                            assert!(s.cancel.same(&inner));
                            assert_eq!(s.deadline, Some(early));
                            panic!("inside");
                        },
                    )
                });
                assert!(r.is_err());
                assert!(current_scope().unwrap().cancel.same(&outer));
            },
        );
        assert!(current_scope().is_none());
    }
}
