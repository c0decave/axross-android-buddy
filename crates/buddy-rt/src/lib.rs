//! buddy-rt: the program's runtime on std threads (design: "concurrency
//! architecture", sections 5 and 6). std and crossbeam-channel only.
//!
//! - [`cancel`]: the hierarchical cancel token (`buddy_adb::ctl`) and a
//!   waiter for `select!`;
//! - [`clock`]: the injectable clock ([`ManualClock`] in tests);
//! - [`watch`]: latest-value cells ([`Watch`], [`Snapshot`], [`FrameSlot`]);
//! - [`pipe`]: bounded output with a byte budget and an overflow policy;
//! - [`sync`]: [`OrderedMutex`], locks with a checked order;
//! - [`thread`]: registered, panic-catching threads;
//! - [`backoff`], [`repaint`];
//! - [`job`], [`sched`], [`runtime`]: the job system - typed jobs, the
//!   sans-IO [`SchedulerCore`], its driver thread and worker pool.
//!
//! Nothing here blocks the GUI thread: every call that waits asserts that
//! it is on a worker (`buddy_adb::guard`).

pub mod backoff;
pub mod cancel;
pub mod clock;
pub mod job;
pub mod pipe;
mod pool;
pub mod repaint;
#[doc(hidden)]
pub mod rng;
pub mod runtime;
pub mod sched;
pub mod sync;
pub mod thread;
pub mod watch;

pub use backoff::Backoff;
pub use cancel::{CancelReason, CancelToken, Scope, Waiter, waiter, with_scope};
pub use clock::{Clock, ClockRef, ManualClock, SystemClock};
pub use job::{
    CancelPolicy, Class, ExitPolicy, IdemKey, JobError, JobId, JobRow, JobSpec, JobState, JobTable,
    Needs, Outcome, PhoneTag, Priority,
};
pub use pipe::{Overflow, PipeError, PipeRx, PipeTx, pipe};
pub use repaint::Repaint;
pub use runtime::{Fault, Job, JobCtx, JobHandle, Runtime, Scheduler, ShutdownReport};
pub use sched::{Action, Grant, Limits, SchedulerCore};
pub use sync::OrderedMutex;
pub use thread::{Child, Exit, PanicSite, live_threads, spawn};
pub use watch::{FrameSlot, Snapshot, Watch, WatchReader};
