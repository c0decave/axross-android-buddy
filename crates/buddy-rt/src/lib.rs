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
//! - [`backoff`], [`repaint`].
//!
//! Nothing here blocks the GUI thread: every call that waits asserts that
//! it is on a worker (`buddy_adb::guard`).

pub mod backoff;
pub mod cancel;
pub mod clock;
pub mod pipe;
pub mod repaint;
#[doc(hidden)]
pub mod rng;
pub mod sync;
pub mod thread;
pub mod watch;

pub use backoff::Backoff;
pub use cancel::{CancelReason, CancelToken, Scope, Waiter, waiter, with_scope};
pub use clock::{Clock, ClockRef, ManualClock, SystemClock};
pub use pipe::{Overflow, PipeError, PipeRx, PipeTx, pipe};
pub use repaint::Repaint;
pub use sync::OrderedMutex;
pub use thread::{Child, Exit, PanicSite, live_threads, spawn};
pub use watch::{FrameSlot, Snapshot, Watch, WatchReader};
