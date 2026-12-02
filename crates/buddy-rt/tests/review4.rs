//! Review 4's concurrency findings (N4-L8..L13), each held: the reviewer's
//! repros, adapted where the fix is a policy (an Interactive listing passes
//! 32 long jobs; a stuck pool says Busy instead of starving).

use std::time::{Duration, Instant};

use buddy_rt::{
    Action, CancelPolicy, Class, Clock, IdemKey, JobError, JobId, JobSpec, Limits, ManualClock,
    Needs, Outcome, PhoneTag, Priority, Runtime, SchedulerCore,
};
use crossbeam_channel::unbounded;

struct T {
    core: SchedulerCore,
    clock: ManualClock,
    next: u64,
}

impl T {
    fn with(l: Limits) -> T {
        T {
            core: SchedulerCore::new(l),
            clock: ManualClock::new(),
            next: 1,
        }
    }
    fn now(&self) -> Instant {
        self.clock.now()
    }
    fn submit(&mut self, spec: JobSpec) -> (JobId, Vec<Action>) {
        let id = JobId(self.next);
        self.next += 1;
        let a = self.core.submit(self.now(), id, spec);
        self.core.check_invariants().unwrap();
        (id, a)
    }
    fn finish(&mut self, id: JobId, o: Outcome) -> Vec<Action> {
        let a = self.core.finished(self.now(), id, o);
        self.core.check_invariants().unwrap();
        a
    }
    fn advance(&mut self, d: Duration) -> Vec<Action> {
        self.clock.advance(d);
        let a = self.core.tick(self.now());
        self.core.check_invariants().unwrap();
        a
    }
}

fn dispatched(a: &[Action]) -> Vec<JobId> {
    a.iter()
        .filter_map(|x| match x {
            Action::Dispatch(id, _) => Some(*id),
            _ => None,
        })
        .collect()
}

fn phone(n: u32) -> PhoneTag {
    PhoneTag::new(&format!("phone-{n}"))
}

fn danger(k: u128) -> JobSpec {
    JobSpec::new("rev4.flash", Class::Dangerous)
        .phone(phone(1))
        .cancel_policy(CancelPolicy::UntilCommit)
        .idem(IdemKey {
            phone: Some(phone(1)),
            op: "flash",
            client_ref: k,
        })
}

/// N4-L9: a dangerous job past its commit that then fails, panics or
/// times out may have done its step: a repeat attaches, never runs again.
#[test]
fn committed_then_failed_keeps_the_key() {
    for o in [
        Err(JobError::Panicked {
            at: "x.rs:1".into(),
        }),
        Err(JobError::Failed("read: reset".into())),
        Err(JobError::TimedOut),
        Err(JobError::Unknown("cut".into())),
    ] {
        let mut t = T::with(Limits::default());
        let (a, acts) = t.submit(danger(7));
        assert_eq!(dispatched(&acts), vec![a]);
        t.core.commit(a);
        let fin = t.finish(a, o.clone());
        assert!(
            fin.iter()
                .any(|x| matches!(x, Action::Finish(id, Err(JobError::Unknown(_))) if *id == a)),
            "{o:?}: {fin:?}"
        );
        let (b, acts) = t.submit(danger(7));
        assert!(
            acts.iter()
                .any(|x| matches!(x, Action::Finish(id, Err(JobError::Attached(p))) if *id == b && *p == a)),
            "{o:?}: the repeat ran again: {acts:?}"
        );
    }
}

/// Same-phone writes keep a queued dangerous job waiting for as long as
/// they overlap: each end admits the next write, never the older
/// dangerous job (aging does not help: it can never be admitted while a
/// write runs).
#[test]
fn a_dangerous_job_is_not_starved_by_overlapping_writes() {
    let mut t = T::with(Limits::default());
    let write = || {
        JobSpec::new("rev4.push", Class::Transfer)
            .phone(phone(1))
            .needs(Needs {
                sync_conns: 1,
                phone_write: true,
            })
    };
    let (w1, _) = t.submit(write());
    let (w2, _) = t.submit(write());
    let (d, acts) = t.submit(danger(9).priority(Priority::Interactive));
    assert!(dispatched(&acts).is_empty());
    let mut running = vec![w1, w2];
    let mut dispatched_d = false;
    for _ in 0..100 {
        t.advance(Duration::from_secs(5));
        let (w, _) = t.submit(write()); // the next write arrives
        let done = running.remove(0); // the oldest write ends
        let acts = t.finish(done, Ok(()));
        let ds = dispatched(&acts);
        if ds.contains(&d) {
            dispatched_d = true;
            break;
        }
        running.extend(ds);
        let _ = w;
    }
    eprintln!("dangerous job dispatched within 100 overlapping writes (500 s): {dispatched_d}");
    assert!(
        dispatched_d,
        "the dangerous job starved behind a stream of writes"
    );
}

/// The second click on the same question while the first one waits or
/// runs attaches; after a failure before its commit, a retry runs.
#[test]
fn attach_and_retry_before_the_commit() {
    let mut t = T::with(Limits::default());
    let (a, _) = t.submit(danger(1));
    let (_b, acts) = t.submit(danger(1));
    assert!(matches!(acts[..], [Action::Finish(_, Err(JobError::Attached(p)))] if p == a));
    t.finish(
        a,
        Err(JobError::Failed("refused: the phone changed".into())),
    );
    let (c, acts) = t.submit(danger(1));
    assert_eq!(dispatched(&acts), vec![c]);
}

fn legacy(label: &'static str) -> JobSpec {
    JobSpec::new(label, Class::Legacy)
}

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(secs), "never: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct PanicOnDrop;
impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            panic!("a Drop that panics");
        }
    }
}

/// A job's captured state whose Drop panics, dropped on the driver (the
/// job cancelled while queued): does the driver survive?
#[test]
fn a_panicking_drop_of_queued_work_never_kills_the_driver() {
    let mut l = Limits::default();
    l.global[Class::Legacy.index()] = 1;
    let rt = Runtime::start(l, None).unwrap();
    let s = rt.scheduler();
    let (gate_tx, gate) = unbounded::<()>();
    let blocker = s.submit(legacy("rev4.blocker"), move |_| {
        let _ = gate.recv_timeout(Duration::from_secs(10));
        Ok(())
    });
    until("blocker runs", 10, || s.table().running == 1);
    let bomb = PanicOnDrop;
    let queued = s.submit(legacy("rev4.bomb"), move |_| {
        let _keep = &bomb;
        Ok(())
    });
    until("queued", 10, || s.table().queued == 1);
    queued.cancel();
    until("cancelled", 10, || queued.try_result().is_some());
    drop(gate_tx);
    let r = blocker_result(&blocker);
    let later = s.submit(legacy("rev4.later"), |_| Ok(1u8));
    let mut got = None;
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) && got.is_none() {
        got = later.try_result();
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("blocker: {r:?}; a job after the panicking Drop: {got:?}");
    assert_eq!(
        got,
        Some(Ok(1)),
        "the runtime is dead after a captured value's Drop panicked on the driver"
    );
}

fn blocker_result(h: &buddy_rt::JobHandle<()>) -> Option<Result<(), JobError>> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if let Some(r) = h.try_result() {
            return Some(r);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

/// N4-L8: 32 long jobs fill the pool; a listing (Interactive, as the
/// program's short reads are) still runs at once on the reserve.
#[test]
fn thirty_two_long_jobs_never_hold_back_an_interactive_listing() {
    let rt = Runtime::start(Limits::default(), None).unwrap();
    let s = rt.scheduler();
    let (gate_tx, gate) = unbounded::<()>();
    for _ in 0..40 {
        let gate = gate.clone();
        s.submit(legacy("transfer"), move |_| {
            let _ = gate.recv_timeout(Duration::from_secs(30));
            Ok(())
        });
    }
    until("32 running", 10, || s.table().running == 32);
    let listing = s.submit(
        legacy("remote-list").priority(Priority::Interactive),
        |_| Ok("listed"),
    );
    until("listed while the long ones run", 2, || {
        listing.try_result().is_some()
    });
    assert_eq!(s.table().running, 32, "a long job took the reserve");
    drop(gate_tx);
    let _ = rt.shutdown_and_join(Duration::from_secs(2));
}

/// N4-L13: every pool thread written off by stuck jobs: queued pool work
/// ends at once as Busy (said), instead of waiting for ever.
#[test]
fn a_pool_of_stuck_jobs_says_busy_instead_of_starving() {
    let l = Limits {
        pool_min: 0,
        pool_max: 2,
        pool_hard_cap: 4,
        interactive_reserve: 0,
        cancel_grace: Duration::from_millis(10),
        abandon_grace: Duration::from_millis(30),
        ..Limits::default()
    };
    let rt = Runtime::start(l, None).unwrap();
    let s = rt.scheduler();
    let (gate_tx, gate) = unbounded::<()>();
    for _ in 0..8 {
        let gate = gate.clone();
        s.submit(
            legacy("rev4.stuck").deadline(Duration::from_millis(20)),
            move |_| {
                let _ = gate.recv_timeout(Duration::from_secs(30));
                Ok(())
            },
        );
    }
    until("four written off", 10, || s.table().abandoned == 4);
    let quick = s.submit(JobSpec::new("rev4.quick", Class::LocalFs), |_| Ok(()));
    assert_eq!(
        quick.wait(Duration::from_secs(2)),
        Some(Err(JobError::Busy)),
        "a quick job waited behind a pool of stuck ones"
    );
    drop(gate_tx);
    until("all back", 10, || s.table().abandoned == 0);
    assert!(rt.shutdown_and_join(Duration::from_secs(2)).clean());
}

/// CPU time (ms) of this process's threads whose name starts with `prefix`
/// (Linux's /proc, like the one test that uses it).
#[cfg(target_os = "linux")]
fn cpu_ms(prefix: &str) -> u64 {
    let mut total = 0;
    for e in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let p = e.path();
        let comm = std::fs::read_to_string(p.join("comm")).unwrap_or_default();
        if !comm.trim().starts_with(prefix) {
            continue;
        }
        let stat = std::fs::read_to_string(p.join("stat")).unwrap_or_default();
        let rest = stat.rsplit_once(')').map(|x| x.1).unwrap_or("");
        let f: Vec<&str> = rest.split_whitespace().collect();
        // (fields after the name: state is [0]; utime [11], stime [12])
        if f.len() > 12 {
            total += f[11].parse::<u64>().unwrap_or(0) + f[12].parse::<u64>().unwrap_or(0);
        }
    }
    total * 10 // (clock ticks of 10 ms)
}

/// After the root is cancelled its waiter is always ready: does the
/// driver spin while it lingers for a job that ignores the cancel?
#[test]
#[cfg(target_os = "linux")]
fn the_driver_does_not_spin_while_lingering() {
    let rt = Runtime::start(Limits::default(), None).unwrap();
    let s = rt.scheduler();
    s.submit(legacy("rev4.ignorer"), |_| {
        std::thread::sleep(Duration::from_secs(3));
        Ok(())
    });
    until("running", 10, || s.table().running == 1);
    std::thread::sleep(Duration::from_millis(100));
    let before = cpu_ms("buddy-sched");
    s.begin_shutdown();
    std::thread::sleep(Duration::from_millis(1500));
    let used = cpu_ms("buddy-sched") - before;
    eprintln!("driver CPU during 1.5 s of linger: {used} ms");
    let _ = rt.shutdown_and_join(Duration::from_secs(2));
    assert!(used < 300, "the driver spun: {used} ms CPU in 1.5 s");
}
