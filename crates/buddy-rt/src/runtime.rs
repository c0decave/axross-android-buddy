//! The scheduler's driver: one thread that feeds [`SchedulerCore`] with
//! submissions, cancels, job ends and time, and carries out its actions on
//! the [`Pool`](crate::pool). Submitting never blocks (a bounded mailbox:
//! `Busy` when full), and every job reaches exactly one outcome: a
//! [`Finisher`] owns the job's report and gives `Stopped` when it is dropped
//! unused, wherever that happens.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_adb::ctl::{Scope, with_scope};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, never, select, unbounded};

use crate::cancel::{CancelReason, waiter};
use crate::clock::{ClockRef, system};
use crate::job::{ExitPolicy, JobError, JobId, JobRow, JobSpec, JobState, JobTable, Outcome};
use crate::pool::Pool;
use crate::sched::{Action, Limits, SchedulerCore};
use crate::thread::catch;
use crate::watch::Snapshot;

/// The mailbox's size: a full one refuses work (`Busy`), never waits.
pub const MAILBOX: usize = 4096;
/// The job table is published at most this often.
pub const PUBLISH_EVERY: Duration = Duration::from_millis(50);
/// Finished jobs kept in the table.
pub const RECENT: usize = 64;
/// After the shutdown began, the driver waits this long for running jobs.
pub const LINGER: Duration = Duration::from_secs(5);

type Report = Box<dyn FnOnce(JobId, Outcome) + Send>;
type Run = Box<dyn FnOnce(&JobCtx) -> Outcome + Send>;

/// A job's report, given exactly once: by [`Finisher::finish`], or - when
/// it is dropped unused (a mailbox let go, a driver that stopped) - as
/// [`JobError::Stopped`].
struct Finisher {
    id: JobId,
    report: Option<Report>,
}

impl Finisher {
    fn finish(mut self, o: Outcome) {
        if let Some(r) = self.report.take() {
            // (a report must not take the caller down)
            let id = self.id;
            let _ = catch(move || r(id, o));
        }
    }
}

impl Drop for Finisher {
    fn drop(&mut self) {
        if let Some(r) = self.report.take() {
            let id = self.id;
            let _ = catch(move || r(id, Err(JobError::Stopped)));
        }
    }
}

struct Entry {
    id: JobId,
    spec: JobSpec,
    token: Cancel,
    run: Run,
    finisher: Finisher,
    submitted: Instant,
}

enum Ctl {
    Cancel(JobId, CancelReason),
    Shutdown,
}

/// The tests: what the next dispatch of a label does instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Fails as if no thread could be started.
    NoThread,
    /// Panics on its worker.
    Panic,
}

enum FromJob {
    Ended(JobId, Outcome),
    Committed(JobId),
}

/// What a running job sees.
pub struct JobCtx {
    pub id: JobId,
    pub cancel: Cancel,
    pub deadline: Option<Instant>,
    pub clock: ClockRef,
    committed: AtomicBool,
    tx: Sender<FromJob>,
}

impl JobCtx {
    /// Cancelled, or past the deadline: the job should stop here.
    pub fn check(&self) -> Result<(), JobError> {
        if let Some(why) = self.cancel.reason()
            && !self.committed.load(Ordering::Acquire)
        {
            return Err(JobError::Cancelled(why));
        }
        if self.deadline.is_some_and(|d| self.clock.now() >= d) {
            return Err(JobError::TimedOut);
        }
        Ok(())
    }

    /// The point of no return: an `UntilCommit` job is no longer cancelled.
    pub fn commit(&self) {
        if !self.committed.swap(true, Ordering::AcqRel) {
            let _ = self.tx.send(FromJob::Committed(self.id));
        }
    }

    pub fn committed(&self) -> bool {
        self.committed.load(Ordering::Acquire)
    }
}

/// A typed job (closures work as well: [`Scheduler::submit_fn`]).
pub trait Job: Send + 'static {
    type Output: Send + 'static;
    fn spec(&self) -> JobSpec;
    /// Runs on a pool thread inside the job's scope (cancel and deadline).
    fn run(self: Box<Self>, cx: &JobCtx) -> Result<Self::Output, JobError>;
}

/// The submitter's side of a job: its result, its cancel. Dropping it does
/// not cancel the job.
pub struct JobHandle<T> {
    pub id: JobId,
    sched: Scheduler,
    result: Receiver<Result<T, JobError>>,
}

impl<T> JobHandle<T> {
    /// The result once there is one (never waits: GUI-safe).
    pub fn try_result(&self) -> Option<Result<T, JobError>> {
        self.result.try_recv().ok()
    }

    /// Asks the job to stop (never waits: GUI-safe).
    pub fn cancel(&self) {
        self.sched.cancel(self.id, CancelReason::User);
    }

    /// Waits at most `d` (a worker's call, never the GUI's).
    pub fn wait(self, d: Duration) -> Option<Result<T, JobError>> {
        buddy_adb::guard::assert_worker();
        self.result.recv_timeout(d).ok()
    }
}

struct Shared {
    alive: AtomicBool,
    shutting_down: AtomicBool,
    next_id: AtomicU64,
    /// The tests' faults ([`Scheduler::fault_next`]). Not a message of its
    /// own: beside the submissions' channel, the driver could take the job
    /// submitted after it first.
    faults: Mutex<Vec<(&'static str, Fault)>>,
}

/// The handle to the scheduler: cloneable, never blocking.
#[derive(Clone)]
pub struct Scheduler {
    submit: Sender<Entry>,
    /// (a clone of the mailbox's receiver: when the driver is gone, what is
    /// left in it is taken out here and so reported)
    spare: Receiver<Entry>,
    ctl: Sender<Ctl>,
    sh: Arc<Shared>,
    root: Cancel,
    table: Snapshot<JobTable>,
    clock: ClockRef,
}

impl Scheduler {
    /// Submits `run`; `report` gets its one outcome (on whichever thread
    /// ends it: it must not block). Never waits: a full mailbox is reported
    /// as `Busy` at once.
    pub fn submit_fn(
        &self,
        spec: JobSpec,
        run: impl FnOnce(&JobCtx) -> Outcome + Send + 'static,
        report: impl FnOnce(JobId, Outcome) + Send + 'static,
    ) -> JobId {
        let id = JobId(self.sh.next_id.fetch_add(1, Ordering::Relaxed));
        let token = if spec.on_exit == ExitPolicy::Detach {
            Cancel::new()
        } else {
            self.root.child()
        };
        let finisher = Finisher {
            id,
            report: Some(Box::new(report)),
        };
        let entry = Entry {
            id,
            spec,
            token,
            run: Box::new(run),
            finisher,
            submitted: self.clock.now(),
        };
        match self.submit.try_send(entry) {
            Ok(()) => {
                if !self.sh.alive.load(Ordering::Acquire) {
                    // (the driver stopped meanwhile: what it left is ours)
                    for e in self.spare.try_iter() {
                        e.finisher.finish(Err(JobError::Stopped));
                    }
                }
            }
            Err(TrySendError::Full(e)) => e.finisher.finish(Err(JobError::Busy)),
            Err(TrySendError::Disconnected(e)) => e.finisher.finish(Err(JobError::Stopped)),
        }
        id
    }

    /// Submits a job with a typed result.
    pub fn submit<T: Send + 'static>(
        &self,
        spec: JobSpec,
        run: impl FnOnce(&JobCtx) -> Result<T, JobError> + Send + 'static,
    ) -> JobHandle<T> {
        let (val_tx, val_rx) = bounded(1);
        let (res_tx, result) = bounded(1);
        let id = self.submit_fn(
            spec,
            move |cx| {
                let v = run(cx)?;
                let _ = val_tx.send(v);
                Ok(())
            },
            move |_, o| {
                let r = match o {
                    Ok(()) => val_rx.try_recv().map_err(|_| JobError::Stopped),
                    Err(e) => Err(e),
                };
                let _ = res_tx.try_send(r);
            },
        );
        JobHandle {
            id,
            sched: self.clone(),
            result,
        }
    }

    /// Submits a [`Job`].
    pub fn submit_job<J: Job>(&self, job: J) -> JobHandle<J::Output> {
        let spec = job.spec();
        let job = Box::new(job);
        self.submit(spec, move |cx| job.run(cx))
    }

    /// Cancels a job (GUI-safe).
    pub fn cancel(&self, id: JobId, why: CancelReason) {
        let _ = self.ctl.send(Ctl::Cancel(id, why));
    }

    /// The job table, as last published.
    pub fn table(&self) -> Arc<JobTable> {
        self.table.get()
    }

    pub fn table_watch(&self) -> Snapshot<JobTable> {
        self.table.clone()
    }

    pub fn clock(&self) -> &ClockRef {
        &self.clock
    }

    /// The root of every job's cancel (detached jobs' excepted).
    pub fn root(&self) -> &Cancel {
        &self.root
    }

    /// Closing (never waits): queued work ends, running work is cancelled
    /// (detached work is left), nothing new is admitted.
    pub fn begin_shutdown(&self) {
        self.sh.shutting_down.store(true, Ordering::Release);
        self.root.cancel_with(CancelReason::Shutdown);
        let _ = self.ctl.send(Ctl::Shutdown);
    }

    pub fn shutting_down(&self) -> bool {
        self.sh.shutting_down.load(Ordering::Acquire)
    }

    /// The tests: the next dispatch of `label` fails as if no thread could
    /// be started.
    #[doc(hidden)]
    pub fn fail_next_dispatch(&self, label: &'static str) {
        self.fault_next(label, Fault::NoThread);
    }

    /// The tests: the next dispatch of `label` does `fault` instead.
    #[doc(hidden)]
    pub fn fault_next(&self, label: &'static str, fault: Fault) {
        if let Ok(mut f) = self.sh.faults.lock() {
            f.push((label, fault));
        }
    }

    /// A scheduler without a driver (none could be started): every job is
    /// reported at once as stopped.
    pub fn stopped() -> Scheduler {
        let (submit, spare) = bounded(1);
        let (ctl, _) = unbounded();
        Scheduler {
            submit,
            spare,
            ctl,
            sh: Arc::new(Shared {
                alive: AtomicBool::new(false),
                shutting_down: AtomicBool::new(false),
                next_id: AtomicU64::new(1),
                faults: Mutex::default(),
            }),
            root: Cancel::new(),
            table: Snapshot::new(JobTable::default(), None),
            clock: system(),
        }
    }
}

/// The runtime: the scheduler, its driver thread and its pool.
pub struct Runtime {
    sched: Scheduler,
    driver: Option<std::thread::JoinHandle<()>>,
    driver_done: Receiver<()>,
    threads: crate::pool::Threads,
}

/// What a shutdown's join left behind.
#[derive(Debug, Default)]
pub struct ShutdownReport {
    /// The driver ended within the limit.
    pub driver_joined: bool,
    /// Threads of this runtime still running (stuck or detached work).
    pub left: Vec<Arc<str>>,
}

impl ShutdownReport {
    pub fn clean(&self) -> bool {
        self.driver_joined && self.left.is_empty()
    }
}

static RUNTIMES: AtomicU64 = AtomicU64::new(1);

impl Drop for Runtime {
    fn drop(&mut self) {
        // (a runtime let go without its shutdown: its driver still ends)
        if self.driver.is_some() {
            self.sched.begin_shutdown();
        }
    }
}

impl Runtime {
    /// Starts the driver (its pool threads start on demand).
    pub fn start(limits: Limits, clock: Option<ClockRef>) -> io::Result<Runtime> {
        let clock = clock.unwrap_or_else(system);
        let (submit, submit_rx) = bounded(MAILBOX);
        let (ctl, ctl_rx) = unbounded();
        let sh = Arc::new(Shared {
            alive: AtomicBool::new(true),
            shutting_down: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            faults: Mutex::default(),
        });
        let root = Cancel::new();
        let table = Snapshot::new(JobTable::default(), None);
        let n = RUNTIMES.fetch_add(1, Ordering::Relaxed);
        let pool = Pool::new(n, limits.pool_min, limits.pool_hard_cap, clock.now());
        let threads = pool.threads.clone();
        let (done_tx, driver_done) = bounded(1);
        let driver = Driver {
            core: SchedulerCore::new(limits),
            slots: BTreeMap::new(),
            recent: VecDeque::new(),
            pool,
            clock: clock.clone(),
            table: table.clone(),
            sh: sh.clone(),
            submit_rx: submit_rx.clone(),
            ctl_rx,
            root: root.clone(),
            finished: 0,
            panicked: 0,
            streams: 0,
            dirty: true,
            last_publish: None,
            linger_until: None,
            panic_next: Vec::new(),
        };
        let name = format!("buddy-sched-{n}");
        let t = threads.clone();
        let handle = std::thread::Builder::new()
            .name(name.clone())
            .spawn(move || {
                let reg = crate::thread::register(&name);
                let id = u64::MAX - n;
                t.lock().insert(id, name.as_str().into());
                // (a panic of the driver: its Drop reports every job it held)
                let _ = catch(move || driver.run());
                t.lock().remove(&id);
                drop(reg);
                let _ = done_tx.send(());
            })?;
        Ok(Runtime {
            sched: Scheduler {
                submit,
                spare: submit_rx,
                ctl,
                sh,
                root,
                table,
                clock,
            },
            driver: Some(handle),
            driver_done,
            threads,
        })
    }

    pub fn scheduler(&self) -> Scheduler {
        self.sched.clone()
    }

    /// Lets the driver run on its own (it ends after a shutdown).
    pub fn detach(mut self) -> Scheduler {
        self.driver.take();
        self.sched.clone()
    }

    /// Begins the shutdown and waits at most `within` for the driver and
    /// the pool's threads (SPEC 9.7: what is not done by then is left to
    /// the process exit). Called by `main` after the window closed.
    pub fn shutdown_and_join(mut self, within: Duration) -> ShutdownReport {
        let until = Instant::now() + within;
        self.sched.begin_shutdown();
        let mut report = ShutdownReport {
            driver_joined: self
                .driver_done
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .is_ok(),
            left: Vec::new(),
        };
        if report.driver_joined
            && let Some(h) = self.driver.take()
        {
            let _ = h.join();
        }
        loop {
            let left: Vec<Arc<str>> = self.threads.lock().values().cloned().collect();
            if left.is_empty() || Instant::now() >= until {
                report.left = left;
                return report;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A job the driver knows: queued or running.
struct Slot {
    spec: JobSpec,
    token: Cancel,
    run: Option<Run>,
    finisher: Option<Finisher>,
    submitted: Instant,
    started: Option<Instant>,
}

struct Driver {
    core: SchedulerCore,
    slots: BTreeMap<JobId, Slot>,
    recent: VecDeque<JobRow>,
    pool: Pool,
    clock: ClockRef,
    table: Snapshot<JobTable>,
    sh: Arc<Shared>,
    submit_rx: Receiver<Entry>,
    ctl_rx: Receiver<Ctl>,
    root: Cancel,
    finished: u64,
    panicked: u64,
    streams: u32,
    dirty: bool,
    last_publish: Option<Instant>,
    linger_until: Option<Instant>,
    panic_next: Vec<&'static str>,
}

impl Drop for Driver {
    fn drop(&mut self) {
        // (ending for any reason - a panic too: what was submitted and not
        // finished is reported, once, as stopped)
        self.sh.alive.store(false, Ordering::Release);
        for e in self.submit_rx.try_iter() {
            e.finisher.finish(Err(JobError::Stopped));
        }
        self.slots.clear();
        self.pool.retire_all();
    }
}

impl Driver {
    fn run(mut self) {
        let (from_jobs_tx, from_jobs) = unbounded::<FromJob>();
        let root_wait = waiter(&self.root);
        let (ctl_rx, submit_rx) = (self.ctl_rx.clone(), self.submit_rx.clone());
        loop {
            let now = self.clock.now();
            let wake = [
                self.core.next_wakeup(),
                self.pool.next_trim(),
                self.dirty.then(|| self.publish_due()).flatten(),
                self.linger_until,
            ]
            .into_iter()
            .flatten()
            .min();
            let timer = match wake {
                Some(t) => self.clock.after(t.saturating_duration_since(now)),
                None => never(),
            };
            let mut actions = Vec::new();
            // (once shutting down the root's waiter is always ready: not
            // waited on any more - the driver sleeps while it lingers,
            // review 4, N4-L12)
            let root_rx = if self.core.shutting_down() {
                crossbeam_channel::never()
            } else {
                root_wait.rx().clone()
            };
            select! {
                recv(ctl_rx) -> m => match m {
                    Ok(Ctl::Cancel(id, why)) => actions = self.core.cancel(id, why),
                    Ok(Ctl::Shutdown) if !self.core.shutting_down() => actions = self.shutdown(),
                    Ok(Ctl::Shutdown) => {}
                    Err(_) => {}
                },
                recv(from_jobs) -> m => match m {
                    Ok(FromJob::Ended(id, o)) => actions = self.ended(id, o),
                    Ok(FromJob::Committed(id)) => {
                        self.core.commit(id);
                        self.dirty = true;
                    }
                    Err(_) => {}
                },
                recv(submit_rx) -> m => {
                    if let Ok(e) = m {
                        actions = self.admit(e);
                    }
                },
                recv(root_rx) -> _ => {
                    if !self.core.shutting_down() {
                        actions = self.shutdown();
                    }
                },
                recv(timer) -> _ => {}
            }
            let now = self.clock.now();
            actions.extend(self.core.tick(now));
            self.pool.trim(now);
            self.carry_out(actions, &from_jobs_tx);
            if self.dirty && self.publish_due().is_none_or(|t| t <= now) {
                self.publish(now);
            }
            if self.core.shutting_down()
                && (self.core.idle() || self.linger_until.is_some_and(|t| now >= t))
            {
                break;
            }
        }
        self.publish(self.clock.now());
    }

    /// A job's own end, from its thread.
    fn ended(&mut self, id: JobId, o: Outcome) -> Vec<Action> {
        match self.slots.get(&id).map(|s| s.spec.class.pooled()) {
            Some(true) => self.pool.job_ended(),
            Some(false) => self.streams = self.streams.saturating_sub(1),
            None => {}
        }
        if matches!(o, Err(JobError::Panicked { .. })) {
            self.panicked += 1;
        }
        let actions = self.core.finished(self.clock.now(), id, o);
        // (an abandoned job's late end: its outcome was given, its slot goes)
        if self.slots.get(&id).is_some_and(|s| s.finisher.is_none()) {
            self.slots.remove(&id);
            self.dirty = true;
        }
        actions
    }

    fn publish_due(&self) -> Option<Instant> {
        Some(self.last_publish? + PUBLISH_EVERY)
    }

    fn shutdown(&mut self) -> Vec<Action> {
        self.linger_until = Some(self.clock.now() + LINGER);
        self.sh.shutting_down.store(true, Ordering::Release);
        self.dirty = true;
        self.core.shutdown(self.clock.now())
    }

    fn admit(&mut self, e: Entry) -> Vec<Action> {
        let id = e.id;
        self.slots.insert(
            id,
            Slot {
                spec: e.spec.clone(),
                token: e.token,
                run: Some(e.run),
                finisher: Some(e.finisher),
                submitted: e.submitted,
                started: None,
            },
        );
        self.dirty = true;
        self.core.submit(self.clock.now(), id, e.spec)
    }

    fn carry_out(&mut self, actions: Vec<Action>, from_jobs: &Sender<FromJob>) {
        let mut todo: VecDeque<Action> = actions.into();
        while let Some(a) = todo.pop_front() {
            self.dirty = true;
            match a {
                Action::Dispatch(id, _grant) => {
                    if let Err(e) = self.dispatch(id, from_jobs) {
                        let now = self.clock.now();
                        todo.extend(self.core.finished(
                            now,
                            id,
                            Err(JobError::SpawnFailed(e.to_string())),
                        ));
                    }
                }
                Action::Cancel(id, why) => {
                    if let Some(s) = self.slots.get(&id) {
                        s.token.cancel_with(why);
                    }
                }
                Action::Abandon(_) => {}
                Action::Finish(id, o) => self.finish(id, o),
            }
        }
    }

    fn dispatch(&mut self, id: JobId, from_jobs: &Sender<FromJob>) -> io::Result<()> {
        let now = self.clock.now();
        if let Ok(mut faults) = self.sh.faults.lock() {
            for (label, fault) in faults.drain(..) {
                match fault {
                    Fault::NoThread => self.pool.fail_next.push(label),
                    Fault::Panic => self.panic_next.push(label),
                }
            }
        }
        // (never without a slot and its work: else the job would never end)
        let lost = || io::Error::other("the job's work was lost");
        let s = self.slots.get_mut(&id).ok_or_else(lost)?;
        let mut run = s.run.take().ok_or_else(lost)?;
        if let Some(p) = self.panic_next.iter().position(|l| *l == s.spec.label) {
            self.panic_next.remove(p);
            run = Box::new(|_| panic!("a test's fault"));
        }
        s.started = Some(now);
        let deadline = self.core.deadline_of(id);
        let cx = JobCtx {
            id,
            cancel: s.token.clone(),
            deadline,
            clock: self.clock.clone(),
            committed: AtomicBool::new(false),
            tx: from_jobs.clone(),
        };
        let tx = from_jobs.clone();
        let work: crate::pool::Work = Box::new(move || {
            let scope = Scope {
                cancel: cx.cancel.clone(),
                deadline: cx.deadline,
            };
            let outcome = match catch(|| with_scope(scope, || run(&cx))) {
                Ok(o) => o,
                Err((at, _kind)) => Err(JobError::Panicked { at: at.0 }),
            };
            let _ = tx.send(FromJob::Ended(id, outcome));
        });
        let label = s.spec.label;
        if s.spec.class.pooled() {
            self.pool.run(label, work, now)
        } else {
            self.pool.run_own(label, work)?;
            self.streams += 1;
            Ok(())
        }
    }

    fn finish(&mut self, id: JobId, o: Outcome) {
        let now = self.clock.now();
        self.finished += 1;
        let Some(s) = self.slots.get_mut(&id) else {
            return;
        };
        let state = if self.core.is_running(id) {
            // (written off: its thread is still busy)
            JobState::Abandoned
        } else {
            JobState::of(&o)
        };
        let row = JobRow {
            id,
            label: s.spec.label,
            class: s.spec.class,
            phone: s.spec.phone.clone(),
            state,
            submitted: s.submitted,
            started: s.started,
            ended: Some(now),
        };
        if let Some(f) = s.finisher.take() {
            f.finish(o);
        }
        // a job that never ran: its work (and what it captured) is dropped
        // here, its panic caught - the driver never dies of a Drop (N4-L11)
        if let Some(run) = s.run.take() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(run)));
        }
        if state != JobState::Abandoned {
            self.slots.remove(&id);
        }
        self.recent.push_front(row);
        self.recent.truncate(RECENT);
    }

    fn publish(&mut self, now: Instant) {
        self.dirty = false;
        self.last_publish = Some(now);
        let mut rows: Vec<JobRow> = self
            .core
            .jobs()
            .map(|j| {
                let s = self.slots.get(&j.id);
                JobRow {
                    id: j.id,
                    label: j.spec.label,
                    class: j.spec.class,
                    phone: j.spec.phone.clone(),
                    state: j.state,
                    submitted: s.map_or(now, |s| s.submitted),
                    started: j.started,
                    ended: None,
                }
            })
            .collect();
        rows.sort_by_key(|r| r.id);
        rows.extend(self.recent.iter().cloned());
        self.table.set(JobTable {
            rows,
            queued: self.core.queued() as u32,
            running: self.core.running() as u32 - self.core.abandoned(),
            abandoned: self.core.abandoned(),
            pool_live: self.pool.live(),
            pool_idle: self.pool.idle(),
            streams: self.streams,
            finished: self.finished,
            panicked: self.panicked,
            shutting_down: self.core.shutting_down(),
        });
    }
}
