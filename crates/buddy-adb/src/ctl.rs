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
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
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

/// The most a link's factor stretches the times of its calls.
pub const MAX_TIME_FACTOR: u32 = 6;

/// What is known of each network phone's link, by transport serial (review
/// net-1 N5): the factor its calls' times are stretched by (1: a cable or
/// a good link) and when a byte last moved on any of its streams. The
/// factor is applied where a call meets its phone ([`Ctl::for_link`], in
/// `Adb::open` and `Conn::set_ctl`) - never to the adb server's own
/// probes, never to another phone, and never twice.
#[derive(Default)]
struct Links {
    factors: HashMap<String, u32>,
    activity: HashMap<String, Arc<AtomicU64>>,
    busy: HashMap<String, Arc<AtomicU32>>,
}

static LINKS: Mutex<Option<Links>> = Mutex::new(None);

fn with_links<R>(f: impl FnOnce(&mut Links) -> R) -> R {
    let mut g = LINKS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Links::default))
}

/// More phones than this: new ones are not kept (a bound, not a policy).
const MAX_LINKS: usize = 256;

/// Sets one phone's factor (1 forgets it).
pub fn set_link_factor(serial: &str, f: u32) {
    let f = f.clamp(1, MAX_TIME_FACTOR);
    with_links(|l| {
        if f == 1 {
            l.factors.remove(serial);
        } else if l.factors.len() < MAX_LINKS || l.factors.contains_key(serial) {
            l.factors.insert(serial.to_owned(), f);
        }
    });
}

/// One phone's factor (1 when nothing is known).
pub fn link_factor(serial: &str) -> u32 {
    with_links(|l| l.factors.get(serial).copied().unwrap_or(1))
}

/// Every phone with a factor above 1 (the tests, the diagnostics).
pub fn link_factors() -> Vec<(String, u32)> {
    with_links(|l| {
        let mut v: Vec<_> = l.factors.iter().map(|(k, v)| (k.clone(), *v)).collect();
        v.sort();
        v
    })
}

fn epoch() -> Instant {
    static E: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *E.get_or_init(Instant::now)
}

/// The cell a phone's streams write "a byte moved now" to.
pub(crate) fn activity_cell(serial: &str) -> Arc<AtomicU64> {
    with_links(|l| {
        if l.activity.len() >= MAX_LINKS && !l.activity.contains_key(serial) {
            l.activity.clear();
        }
        l.activity
            .entry(serial.to_owned())
            .or_insert_with(|| Arc::new(AtomicU64::new(0)))
            .clone()
    })
}

/// The count of transfers of a phone that are under way (a push or a pull
/// of a file): while one is, the link is busy with it, and a late answer to
/// anything else of that phone is the transfer's traffic in front of it, not
/// a dead link. On a slow link one chunk, and the ack behind it, can take
/// longer than the heartbeat's timeout without a single byte arriving.
pub(crate) fn busy_cell(serial: &str) -> Arc<AtomicU32> {
    with_links(|l| {
        if l.busy.len() >= MAX_LINKS && !l.busy.contains_key(serial) {
            l.busy.clear();
        }
        l.busy
            .entry(serial.to_owned())
            .or_insert_with(|| Arc::new(AtomicU32::new(0)))
            .clone()
    })
}

/// A transfer under way, until dropped.
pub(crate) struct Busy(Arc<AtomicU32>);

impl Busy {
    pub(crate) fn begin(cell: &Arc<AtomicU32>) -> Busy {
        cell.fetch_add(1, Ordering::Relaxed);
        Busy(cell.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn mark_activity(cell: &AtomicU64) {
    // (+1: 0 means "never")
    cell.store(epoch().elapsed().as_millis() as u64 + 1, Ordering::Relaxed);
}

/// How long ago a byte moved on any stream of this phone (None: never
/// seen). A big transfer keeps its other streams waiting, never the link
/// dead: the companion's heartbeat counts this as the link being alive.
pub fn since_activity(serial: &str) -> Option<Duration> {
    if with_links(|l| l.busy.get(serial).cloned()).is_some_and(|b| b.load(Ordering::Relaxed) > 0) {
        return Some(Duration::ZERO);
    }
    let v = with_links(|l| l.activity.get(serial).cloned())?.load(Ordering::Relaxed);
    (v != 0).then(|| {
        epoch()
            .elapsed()
            .saturating_sub(Duration::from_millis(v - 1))
    })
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
    /// When it was made, the call's own deadline and the scope's: what
    /// [`Ctl::for_link`] stretches from.
    made: Instant,
    own: Option<Instant>,
    scope_deadline: Option<Instant>,
    /// Already stretched for a link.
    linked: bool,
}

impl Ctl {
    fn ambient(made: Instant, deadline: Option<Instant>, stall: Option<Duration>) -> Self {
        let scope = current_scope();
        let scope_dl = scope.as_ref().and_then(|s| s.deadline);
        Self {
            cancel: Cancel::new(),
            made,
            own: deadline,
            scope_deadline: scope_dl,
            scope: scope.map(|s| s.cancel),
            deadline: match (deadline, scope_dl) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
            stall,
            linked: false,
        }
    }

    /// This call's times for a phone on a link with `factor` (1: as
    /// written): its own deadline and its stall limit are `factor` times
    /// as long, never past the scope's deadline. Done once - a call already
    /// stretched is returned as it is - and from the moment it was made, so
    /// the time already used counts.
    pub fn for_link(&self, factor: u32) -> Ctl {
        let f = factor.clamp(1, MAX_TIME_FACTOR);
        if f == 1 || self.linked {
            return self.clone();
        }
        let mut c = self.clone();
        c.linked = true;
        c.own = self
            .own
            .map(|d| self.made + stretch(d.saturating_duration_since(self.made), f));
        c.stall = self.stall.map(|s| stretch(s, f));
        c.deadline = match (c.own, self.scope_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        c
    }

    /// A command that must be done within `timeout`, wall clock (stretched for a slow link where it meets its phone: [`Ctl::for_link`]).
    pub fn timeout(timeout: Duration) -> Self {
        let now = Instant::now();
        Self::ambient(now, Some(now + timeout), None)
    }

    /// A transfer: fails when no byte moved for `stall` (stretched for a slow link like a timeout).
    pub fn stall(stall: Duration) -> Self {
        Self::ambient(Instant::now(), None, Some(stall))
    }

    /// A stream that ends only when cancelled (or the peer ends it).
    pub fn until_cancelled() -> Self {
        Self::ambient(Instant::now(), None, None)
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
            made: Instant::now(),
            own: Some(Instant::now() + timeout),
            scope_deadline: None,
            deadline: Some(Instant::now() + timeout),
            stall: None,
            linked: true,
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
    fn a_link_stretches_its_own_calls_once_and_from_their_start() {
        let c = Ctl::timeout(Duration::from_secs(10));
        let span = |c: &Ctl| c.deadline.unwrap().saturating_duration_since(c.made);
        assert_eq!(span(&c.for_link(1)), Duration::from_secs(10));
        let s3 = c.for_link(3);
        assert_eq!(span(&s3), Duration::from_secs(30));
        // never twice
        assert_eq!(span(&s3.for_link(3)), Duration::from_secs(30));
        assert_eq!(span(&s3.for_link(6)), Duration::from_secs(30));
        // a stall limit too, and a cleanup never
        let t = Ctl::stall(Duration::from_secs(4)).for_link(3);
        assert_eq!(t.stall, Some(Duration::from_secs(12)));
        let k = Ctl::cleanup(Duration::from_secs(2)).for_link(6);
        assert!(k.remaining().unwrap() <= Duration::from_secs(2));
        // the scope's deadline still ends it
        let sc = Scope {
            cancel: Cancel::new(),
            deadline: Some(Instant::now() + Duration::from_secs(5)),
        };
        let inner = with_scope(sc, || Ctl::timeout(Duration::from_secs(10)).for_link(3));
        assert!(inner.remaining().unwrap() <= Duration::from_secs(5));
    }

    #[test]
    fn link_factors_are_per_phone() {
        set_link_factor("test-a:1", 3);
        assert_eq!(link_factor("test-a:1"), 3);
        assert_eq!(link_factor("test-b:1"), 1, "another phone is untouched");
        set_link_factor("test-a:1", 99);
        assert_eq!(link_factor("test-a:1"), MAX_TIME_FACTOR);
        set_link_factor("test-a:1", 1);
        assert_eq!(link_factor("test-a:1"), 1);
        let cell = activity_cell("test-c:1");
        assert!(since_activity("test-c:1").is_none());
        mark_activity(&cell);
        assert!(since_activity("test-c:1").unwrap() < Duration::from_secs(1));
        // a transfer under way is activity while it lasts, and not after
        let b = busy_cell("test-w:1");
        let _ = activity_cell("test-w:1");
        assert!(since_activity("test-w:1").is_none());
        {
            let _g = Busy::begin(&b);
            assert_eq!(since_activity("test-w:1"), Some(Duration::ZERO));
        }
        assert!(since_activity("test-w:1").is_none());
    }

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
