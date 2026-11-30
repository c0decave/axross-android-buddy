//! Deadlines and cancellation for every call.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A cancel flag shared between the one who asks and the worker that does it.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// How long a call may take: a wall-clock deadline (for commands), a stall
/// limit (for transfers and streams: so long without a byte moving), or
/// neither (a stream that ends only by cancel) - and always a cancel flag.
#[derive(Clone, Debug)]
pub struct Ctl {
    pub cancel: Cancel,
    pub deadline: Option<Instant>,
    pub stall: Option<Duration>,
}

impl Ctl {
    /// A command that must be done within `timeout`, wall clock.
    pub fn timeout(timeout: Duration) -> Self {
        Self {
            cancel: Cancel::new(),
            deadline: Some(Instant::now() + timeout),
            stall: None,
        }
    }

    /// A transfer: fails when no byte moved for `stall`.
    pub fn stall(stall: Duration) -> Self {
        Self {
            cancel: Cancel::new(),
            deadline: None,
            stall: Some(stall),
        }
    }

    /// A stream that ends only when cancelled (or the peer ends it).
    pub fn until_cancelled() -> Self {
        Self {
            cancel: Cancel::new(),
            deadline: None,
            stall: None,
        }
    }

    pub fn with_cancel(mut self, cancel: &Cancel) -> Self {
        self.cancel = cancel.clone();
        self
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
