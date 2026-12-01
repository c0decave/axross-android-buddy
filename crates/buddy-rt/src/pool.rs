//! The worker pool: elastic between `pool_min` and the hard cap, owned and
//! counted by the scheduler's driver thread alone (it knows exactly which
//! workers are idle: a worker is busy from its dispatch until the driver
//! has its end). Streams get a thread of their own.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::sync::{OrderedMutex, level};
use crate::thread::register;

/// A unit of work (it reports its own end to the driver, panics caught).
pub(crate) type Work = Box<dyn FnOnce() + Send>;

enum Msg {
    Run(Work),
    Retire,
}

/// The threads of one runtime (for its shutdown's join).
pub(crate) type Threads =
    Arc<OrderedMutex<std::collections::BTreeMap<u64, Arc<str>>, { level::REGISTRY }>>;

static NEXT_THREAD: AtomicU64 = AtomicU64::new(1);

/// Registered in the process registry and in the runtime's own list while
/// the thread runs.
struct Mine {
    id: u64,
    threads: Threads,
    _reg: crate::thread::Registered,
}

impl Mine {
    fn new(name: &str, threads: &Threads) -> Mine {
        let reg = register(name);
        let id = NEXT_THREAD.fetch_add(1, Ordering::Relaxed);
        threads.lock().insert(id, name.into());
        Mine {
            id,
            threads: threads.clone(),
            _reg: reg,
        }
    }
}

impl Drop for Mine {
    fn drop(&mut self) {
        self.threads.lock().remove(&self.id);
    }
}

pub(crate) struct Pool {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// Pool threads alive.
    live: u32,
    /// Of those, waiting for work.
    idle: u32,
    min: u32,
    hard_cap: u32,
    retire_after: Duration,
    last_busy: Instant,
    runtime: u64,
    next: u64,
    pub(crate) threads: Threads,
    /// The tests: the next dispatch of these labels fails as if no thread
    /// could be started.
    pub(crate) fail_next: Vec<&'static str>,
}

impl Pool {
    pub(crate) fn new(runtime: u64, min: u32, hard_cap: u32, now: Instant) -> Pool {
        let (tx, rx) = unbounded();
        Pool {
            tx,
            rx,
            live: 0,
            idle: 0,
            min,
            hard_cap: hard_cap.max(1),
            retire_after: Duration::from_secs(30),
            last_busy: now,
            runtime,
            next: 1,
            threads: Default::default(),
            fail_next: Vec::new(),
        }
    }

    fn test_failure(&mut self, label: &'static str) -> io::Result<()> {
        if let Some(p) = self.fail_next.iter().position(|l| *l == label) {
            self.fail_next.remove(p);
            return Err(io::Error::other("no thread could be started (a test)"));
        }
        Ok(())
    }

    /// Runs `work` on an idle worker, or a new one.
    pub(crate) fn run(&mut self, label: &'static str, work: Work, now: Instant) -> io::Result<()> {
        self.test_failure(label)?;
        self.last_busy = now;
        if self.idle > 0 {
            self.idle -= 1;
            // (the driver owns a receiver too: this send cannot fail)
            let _ = self.tx.send(Msg::Run(work));
            return Ok(());
        }
        if self.live >= self.hard_cap {
            return Err(io::Error::other("the worker pool is at its limit"));
        }
        let name = format!("buddy-pool-{}-{}", self.runtime, self.next);
        let rx = self.rx.clone();
        let threads = self.threads.clone();
        std::thread::Builder::new()
            .name(name.clone())
            .spawn(move || {
                let _me = Mine::new(&name, &threads);
                work();
                while let Ok(Msg::Run(w)) = rx.recv() {
                    w();
                }
            })?;
        self.next += 1;
        self.live += 1;
        Ok(())
    }

    /// Runs a stream's work on a thread of its own.
    pub(crate) fn run_own(&mut self, label: &'static str, work: Work) -> io::Result<()> {
        self.test_failure(label)?;
        let name = format!("buddy-{label}");
        let threads = self.threads.clone();
        std::thread::Builder::new()
            .name(name.clone())
            .spawn(move || {
                let _me = Mine::new(&name, &threads);
                work();
            })?;
        Ok(())
    }

    /// A pool job ended (its worker waits for work again).
    pub(crate) fn job_ended(&mut self) {
        self.idle += 1;
    }

    /// Lets go of idle workers above the minimum after a quiet spell.
    pub(crate) fn trim(&mut self, now: Instant) {
        if now < self.last_busy + self.retire_after {
            return;
        }
        while self.idle > 0 && self.live > self.min {
            let _ = self.tx.send(Msg::Retire);
            self.idle -= 1;
            self.live -= 1;
        }
    }

    /// When [`Pool::trim`] has something to do.
    pub(crate) fn next_trim(&self) -> Option<Instant> {
        (self.idle > 0 && self.live > self.min).then(|| self.last_busy + self.retire_after)
    }

    /// Every idle worker leaves (busy ones leave after their job, when the
    /// pool is dropped).
    pub(crate) fn retire_all(&mut self) {
        while self.idle > 0 {
            let _ = self.tx.send(Msg::Retire);
            self.idle -= 1;
            self.live -= 1;
        }
    }

    pub(crate) fn live(&self) -> u32 {
        self.live
    }

    pub(crate) fn idle(&self) -> u32 {
        self.idle
    }
}
