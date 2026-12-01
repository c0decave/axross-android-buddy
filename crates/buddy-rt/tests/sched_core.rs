//! The scheduler's policy without threads: a ManualClock's `now`, inputs,
//! and the actions that come back (design 11.1).

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use buddy_rt::rng::Rng;
use buddy_rt::{
    Action, CancelPolicy, CancelReason, Class, Clock, ExitPolicy, Grant, IdemKey, JobError, JobId,
    JobSpec, Limits, ManualClock, Needs, Outcome, PhoneTag, Priority, SchedulerCore,
};

fn phone(n: u32) -> PhoneTag {
    PhoneTag::new(&format!("phone-{n}"))
}

struct T {
    core: SchedulerCore,
    clock: ManualClock,
    next: u64,
}

impl T {
    fn new() -> T {
        T::with(Limits::default())
    }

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
        .filter_map(|a| match a {
            Action::Dispatch(id, _) => Some(*id),
            _ => None,
        })
        .collect()
}

fn query(p: u32) -> JobSpec {
    JobSpec::new("test.query", Class::Query).phone(phone(p))
}

#[test]
fn per_phone_and_global_limits() {
    let mut t = T::new();
    let mut run = Vec::new();
    let mut waiting = Vec::new();
    for _ in 0..5 {
        let (id, a) = t.submit(query(1));
        if dispatched(&a).contains(&id) {
            run.push(id);
        } else {
            waiting.push(id);
        }
    }
    assert_eq!(run.len(), 3, "Query: 3 per phone");
    assert_eq!(t.core.queued(), 2);
    // another phone is not held up by the first
    let (other, a) = t.submit(query(2));
    assert_eq!(dispatched(&a), vec![other]);
    // an end lets the oldest waiting one run
    let a = t.finish(run[0], Ok(()));
    assert_eq!(a[0], Action::Finish(run[0], Ok(())));
    assert_eq!(dispatched(&a), vec![waiting[0]]);
    // the global limit: Control 16 in all, 2 per phone
    let mut t = T::new();
    let mut n = 0;
    for p in 0..10 {
        for _ in 0..3 {
            let (_, a) = t.submit(JobSpec::new("test.control", Class::Control).phone(phone(p)));
            n += dispatched(&a).len();
        }
    }
    assert_eq!(n, 16);
    assert_eq!(t.core.queued(), 14);
}

#[test]
fn dangerous_work_is_alone_on_its_phone() {
    let mut t = T::new();
    let (d, a) = t.submit(JobSpec::new("apps.uninstall", Class::Dangerous).phone(phone(1)));
    assert_eq!(dispatched(&a), vec![d]);
    let write = JobSpec::new("files.mkdir", Class::Control)
        .phone(phone(1))
        .needs(Needs {
            phone_write: true,
            ..Needs::default()
        });
    let (w, a) = t.submit(write.clone());
    assert!(dispatched(&a).is_empty(), "a write beside a dangerous job");
    let (r, a) = t.submit(query(1));
    assert_eq!(dispatched(&a), vec![r], "a read may run");
    let (d2, a) = t.submit(JobSpec::new("apps.clear", Class::Dangerous).phone(phone(1)));
    assert!(dispatched(&a).is_empty());
    let (d3, a) = t.submit(JobSpec::new("apps.clear", Class::Dangerous).phone(phone(2)));
    assert_eq!(dispatched(&a), vec![d3], "another phone");
    let a = t.finish(d, Ok(()));
    // (a dangerous job waiting for the phone goes first: no write starts
    // while one waits - else a stream of writes starves it, review 4,
    // N4-L10; the write runs after it)
    assert_eq!(dispatched(&a), vec![d2]);
    let a = t.finish(d2, Ok(()));
    assert_eq!(dispatched(&a), vec![w]);
}

#[test]
fn sync_connections_are_granted_from_the_budgets() {
    let mut l = Limits::default();
    l.per_phone[Class::Transfer.index()] = 4;
    let mut t = T::with(l);
    let spec = |p| {
        JobSpec::new("files.pull", Class::Transfer)
            .phone(phone(p))
            .needs(Needs {
                sync_conns: 4,
                ..Needs::default()
            })
    };
    let grants = |a: &[Action]| -> Vec<u8> {
        a.iter()
            .filter_map(|a| match a {
                Action::Dispatch(_, Grant { sync_conns }) => Some(*sync_conns),
                _ => None,
            })
            .collect()
    };
    let (_, a) = t.submit(spec(1));
    assert_eq!(grants(&a), vec![4]);
    let (second, a) = t.submit(spec(1));
    assert_eq!(grants(&a), vec![2], "what is left of the phone's 6");
    let (_, a) = t.submit(spec(1));
    assert!(grants(&a).is_empty(), "none left on the phone");
    // global 16: phones 2..=4 take 4 each, then only 0 is left
    for p in 2..=3 {
        let (_, a) = t.submit(spec(p));
        assert_eq!(grants(&a), vec![4]);
    }
    let (_, a) = t.submit(spec(4));
    assert_eq!(grants(&a), vec![2], "the global budget's rest");
    let (_, a) = t.submit(spec(5));
    assert!(grants(&a).is_empty());
    let a = t.finish(second, Ok(()));
    assert_eq!(grants(&a), vec![2]);
}

#[test]
fn priorities_then_age() {
    let mut l = Limits::default();
    l.per_phone[Class::Query.index()] = 1;
    let mut t = T::with(l);
    let (first, _) = t.submit(query(1));
    let (bulk, _) = t.submit(query(1).priority(Priority::Bulk));
    let (normal, _) = t.submit(query(1).priority(Priority::Normal));
    let (now, _) = t.submit(query(1).priority(Priority::Interactive));
    let a = t.finish(first, Ok(()));
    assert_eq!(dispatched(&a), vec![now]);
    let a = t.finish(now, Ok(()));
    assert_eq!(dispatched(&a), vec![normal]);
    let a = t.finish(normal, Ok(()));
    assert_eq!(dispatched(&a), vec![bulk]);
    t.finish(bulk, Ok(()));

    // a Bulk job waiting 30 s is promoted three levels: it then runs before
    // Interactive work asked for after it
    let (block, _) = t.submit(query(1));
    let (old, _) = t.submit(query(1).priority(Priority::Bulk));
    assert_eq!(
        t.core.next_wakeup(),
        Some(t.now() + Duration::from_secs(10))
    );
    for _ in 0..3 {
        t.advance(Duration::from_secs(10));
    }
    assert_eq!(t.core.next_wakeup(), None, "at the top: no more aging");
    let (fresh, _) = t.submit(query(1).priority(Priority::Interactive));
    let a = t.finish(block, Ok(()));
    assert_eq!(dispatched(&a), vec![old]);
    let a = t.finish(old, Ok(()));
    assert_eq!(dispatched(&a), vec![fresh]);
}

fn key(n: u128) -> IdemKey {
    IdemKey {
        phone: Some(phone(1)),
        op: "apps.uninstall",
        client_ref: n,
    }
}

#[test]
fn a_repeated_question_attaches() {
    let mut t = T::new();
    let spec = JobSpec::new("apps.uninstall", Class::Dangerous)
        .phone(phone(1))
        .idem(key(7));
    let (a1, a) = t.submit(spec.clone());
    assert_eq!(dispatched(&a), vec![a1]);
    let (a2, a) = t.submit(spec.clone());
    assert_eq!(a, vec![Action::Finish(a2, Err(JobError::Attached(a1)))]);
    t.finish(a1, Ok(()));
    // done: a repeat within the TTL still attaches (it ran)
    t.advance(Duration::from_secs(60));
    let (a3, a) = t.submit(spec.clone());
    assert_eq!(a, vec![Action::Finish(a3, Err(JobError::Attached(a1)))]);
    // after the TTL: a new question
    t.advance(Duration::from_secs(600));
    let (a4, a) = t.submit(spec.clone());
    assert_eq!(dispatched(&a), vec![a4]);
    // a failure lets the key go: a retry runs
    t.finish(a4, Err(JobError::Failed("no".into())));
    let (a5, a) = t.submit(spec.clone());
    assert_eq!(dispatched(&a), vec![a5]);
    // a queued one attaches too, and a cancel of it lets the key go
    let other = JobSpec::new("apps.uninstall", Class::Dangerous)
        .phone(phone(1))
        .idem(key(8));
    let (q1, a) = t.submit(other.clone());
    assert!(dispatched(&a).is_empty());
    let (q2, a) = t.submit(other.clone());
    assert_eq!(a, vec![Action::Finish(q2, Err(JobError::Attached(q1)))]);
    let a = t.core.cancel(q1, CancelReason::User);
    assert_eq!(
        a,
        vec![Action::Finish(
            q1,
            Err(JobError::Cancelled(CancelReason::User))
        )]
    );
    let (q3, _) = t.submit(other);
    assert!(t.core.is_queued(q3));
}

#[test]
fn deadline_then_cancel_then_abandon() {
    let l = Limits {
        pool_max: 1,
        ..Limits::default()
    };
    let mut t = T::with(l);
    let (j, a) = t.submit(
        JobSpec::new("files.list", Class::Query)
            .phone(phone(1))
            .deadline(Duration::from_secs(3)),
    );
    assert_eq!(dispatched(&a), vec![j]);
    let (next, a) = t.submit(query(2));
    assert!(dispatched(&a).is_empty(), "the pool's one thread is busy");
    assert_eq!(t.core.next_wakeup(), Some(t.now() + Duration::from_secs(5)));
    assert!(t.advance(Duration::from_secs(3)).is_empty());
    let a = t.advance(Duration::from_secs(2));
    assert_eq!(a, vec![Action::Cancel(j, CancelReason::Deadline)]);
    let a = t.advance(Duration::from_secs(3));
    assert_eq!(
        a,
        vec![
            Action::Abandon(j),
            Action::Finish(j, Err(JobError::TimedOut)),
            Action::Dispatch(next, Grant::default()),
        ],
        "written off: a replacement thread takes the next job"
    );
    assert_eq!(t.core.abandoned(), 1);
    // the stuck thread comes back late: no second outcome
    let a = t.finish(j, Ok(()));
    assert!(a.is_empty(), "{a:?}");
    assert_eq!(t.core.abandoned(), 0);
}

#[test]
fn past_its_commit_a_job_is_not_stopped() {
    let mut t = T::new();
    let (j, _) = t.submit(
        JobSpec::new("certs.overlay", Class::Dangerous)
            .phone(phone(1))
            .cancel_policy(CancelPolicy::UntilCommit)
            .deadline(Duration::from_secs(1)),
    );
    t.core.commit(j);
    assert!(t.core.cancel(j, CancelReason::User).is_empty());
    assert!(
        t.advance(Duration::from_secs(4)).is_empty(),
        "no deadline cancel"
    );
    let a = t.advance(Duration::from_secs(2));
    assert_eq!(
        a,
        vec![
            Action::Abandon(j),
            Action::Finish(
                j,
                Err(JobError::Unknown(
                    "cut off after its point of no return".into()
                ))
            ),
        ]
    );
}

#[test]
fn shutdown_ends_queued_work_and_leaves_detached_work() {
    let mut l = Limits::default();
    l.per_phone[Class::Query.index()] = 1;
    let mut t = T::with(l);
    let (run, _) = t.submit(query(1));
    let (waits, _) = t.submit(query(1));
    let (keep, _) = t.submit(query(1).on_exit(ExitPolicy::Detach));
    let (detached, _) =
        t.submit(JobSpec::new("settings.save", Class::LocalFs).on_exit(ExitPolicy::Detach));
    let a = t.core.shutdown(t.now());
    assert!(a.contains(&Action::Finish(
        waits,
        Err(JobError::Cancelled(CancelReason::Shutdown))
    )));
    assert!(a.contains(&Action::Cancel(run, CancelReason::Shutdown)));
    assert!(
        !a.iter()
            .any(|a| matches!(a, Action::Cancel(id, _) if *id == detached))
    );
    assert!(t.core.is_queued(keep), "a detached job still runs");
    let (late, a) = t.submit(query(3));
    assert_eq!(
        a,
        vec![Action::Finish(
            late,
            Err(JobError::Cancelled(CancelReason::Shutdown))
        )]
    );
    assert!(!t.core.idle());
    let a = t.finish(run, Err(JobError::Cancelled(CancelReason::Shutdown)));
    assert_eq!(dispatched(&a), vec![keep]);
    t.finish(keep, Ok(()));
    t.finish(detached, Ok(()));
    assert!(t.core.idle());
}

#[test]
fn too_much_waiting_is_refused() {
    let mut l = Limits {
        queued_phone: 2,
        ..Limits::default()
    };
    l.per_phone[Class::Query.index()] = 1;
    let mut t = T::with(l);
    t.submit(query(1));
    t.submit(query(1));
    t.submit(query(1));
    let (id, a) = t.submit(query(1));
    assert_eq!(a, vec![Action::Finish(id, Err(JobError::Busy))]);
}

// ---- random sequences ------------------------------------------------------

const CLASSES: [Class; 7] = [
    Class::Control,
    Class::Query,
    Class::Transfer,
    Class::Dangerous,
    Class::LocalFs,
    Class::Cpu,
    Class::Legacy,
];

fn random_spec(r: &mut Rng) -> JobSpec {
    let class = CLASSES[r.below(CLASSES.len() as u64) as usize];
    let mut s = JobSpec::new("random", class).priority(match r.below(4) {
        0 => Priority::Interactive,
        1 => Priority::Normal,
        2 => Priority::Background,
        _ => Priority::Bulk,
    });
    if r.chance(4, 5) {
        s = s.phone(phone(r.below(4) as u32));
    }
    if r.chance(1, 3) {
        s = s.deadline(Duration::from_millis(500 + r.below(5000)));
    }
    if r.chance(1, 4) {
        s = s.cancel_policy(CancelPolicy::UntilCommit);
    }
    if r.chance(1, 10) {
        s = s.on_exit(ExitPolicy::Detach);
    }
    if r.chance(1, 4) {
        let phone = s.phone.clone();
        s = s.idem(IdemKey {
            phone,
            op: "random",
            client_ref: r.below(6) as u128,
        });
    }
    s.needs = Needs {
        sync_conns: if class == Class::Transfer {
            1 + r.below(4) as u8
        } else {
            0
        },
        phone_write: r.chance(1, 3),
    };
    s
}

fn random_outcome(r: &mut Rng) -> Outcome {
    match r.below(6) {
        0 | 1 => Ok(()),
        2 => Err(JobError::Failed("x".into())),
        3 => Err(JobError::Unknown("x".into())),
        4 => Err(JobError::Cancelled(CancelReason::User)),
        _ => Err(JobError::Panicked {
            at: "x.rs:1".into(),
        }),
    }
}

/// What the test saw of one job.
#[derive(Default, Debug)]
struct Seen {
    spec: Option<JobSpec>,
    dispatched: u32,
    outcomes: Vec<Outcome>,
    /// The worker reported its end (the job holds nothing any more).
    ended: bool,
    /// Passed its point of no return while running.
    committed: bool,
}

fn run_sequence(seed: u64, ops: usize) {
    let mut r = Rng::new(seed);
    let mut l = Limits::default();
    // (small limits: they are reached often)
    l.pool_max = 1 + r.below(12) as u32;
    l.pool_hard_cap = l.pool_max + r.below(6) as u32;
    l.queued_global = 20 + r.below(60) as usize;
    l.queued_phone = 5 + r.below(20) as usize;
    l.sync_conns_global = 3 + r.below(10) as u32;
    l.idem_ttl = Duration::from_secs(5 + r.below(30));
    let mut t = T::with(l.clone());
    let mut seen: BTreeMap<JobId, Seen> = BTreeMap::new();
    // per key: when an Ok/Unknown end let it stand (a repeat must attach)
    let mut key_done: BTreeMap<IdemKey, Instant> = BTreeMap::new();

    let apply = |t: &mut T, seen: &mut BTreeMap<JobId, Seen>, acts: Vec<Action>| {
        for a in acts {
            match a {
                Action::Dispatch(id, _) => {
                    let s = seen.get_mut(&id).expect("dispatch of an unknown job");
                    assert!(
                        s.outcomes.is_empty(),
                        "seed {seed}: {id} dispatched after its end"
                    );
                    s.dispatched += 1;
                    assert_eq!(s.dispatched, 1, "seed {seed}: {id} dispatched twice");
                }
                Action::Finish(id, o) => {
                    let s = seen.get_mut(&id).expect("finish of an unknown job");
                    s.outcomes.push(o);
                    assert_eq!(s.outcomes.len(), 1, "seed {seed}: {id}: two outcomes");
                }
                Action::Cancel(id, _) | Action::Abandon(id) => {
                    let s = &seen[&id];
                    assert_eq!(
                        s.dispatched, 1,
                        "seed {seed}: {id} cancelled or abandoned unrun"
                    );
                    assert!(!s.ended);
                }
            }
        }
        t.core
            .check_invariants()
            .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        // one live job per key: never two running or queued at once
        let mut live = BTreeSet::new();
        for (id, s) in seen.iter() {
            let Some(k) = s.spec.as_ref().and_then(|s| s.idem.clone()) else {
                continue;
            };
            let attached = matches!(s.outcomes.first(), Some(Err(JobError::Attached(_))));
            let busy = matches!(s.outcomes.first(), Some(Err(JobError::Busy)));
            if !attached && !busy && s.outcomes.is_empty() {
                assert!(
                    live.insert(k),
                    "seed {seed}: {id}: a second live job for its key"
                );
            }
            if attached {
                assert_eq!(s.dispatched, 0, "seed {seed}: an attached job ran");
            }
        }
    };

    for _ in 0..ops {
        match r.below(10) {
            0..=3 => {
                let spec = random_spec(&mut r);
                let id = JobId(t.next);
                seen.insert(
                    id,
                    Seen {
                        spec: Some(spec.clone()),
                        ..Seen::default()
                    },
                );
                let must_attach = spec
                    .idem
                    .as_ref()
                    .and_then(|k| key_done.get(k))
                    .is_some_and(|at| t.now() < *at + l.idem_ttl)
                    && !t.core.shutting_down();
                let (_, acts) = t.submit(spec);
                apply(&mut t, &mut seen, acts);
                if must_attach {
                    assert!(
                        matches!(seen[&id].outcomes.first(), Some(Err(JobError::Attached(_)))),
                        "seed {seed}: a repeat after a done job ran: {:?}",
                        seen[&id]
                    );
                }
            }
            4..=6 => {
                // a running job's worker ends (abandoned ones too)
                let running: Vec<JobId> = seen
                    .iter()
                    .filter(|(_, s)| s.dispatched == 1 && !s.ended)
                    .map(|(id, _)| *id)
                    .collect();
                if running.is_empty() {
                    continue;
                }
                let id = running[r.below(running.len() as u64) as usize];
                let o = random_outcome(&mut r);
                seen.get_mut(&id).unwrap().ended = true;
                let had = seen[&id].outcomes.len();
                let acts = t.finish(id, o.clone());
                apply(&mut t, &mut seen, acts);
                if had == 0 {
                    // (past its commit any failure is "it may have
                    // happened": Unknown - review 4, N4-L9)
                    let o = match o {
                        Err(e) if seen[&id].committed && !matches!(e, JobError::Unknown(_)) => Err(
                            JobError::Unknown(format!("after its point of no return: {e}")),
                        ),
                        o => o,
                    };
                    assert_eq!(seen[&id].outcomes.first(), Some(&o), "seed {seed}");
                    let spec = seen[&id].spec.clone().unwrap();
                    if let Some(k) = spec.idem
                        && matches!(o, Ok(()) | Err(JobError::Unknown(_)))
                    {
                        key_done.insert(k, t.now());
                    }
                }
            }
            7 => {
                let ids: Vec<JobId> = seen.keys().copied().collect();
                if ids.is_empty() {
                    continue;
                }
                let id = ids[r.below(ids.len() as u64) as usize];
                let acts = t.core.cancel(id, CancelReason::User);
                apply(&mut t, &mut seen, acts);
                if r.chance(1, 2) {
                    t.core.commit(id);
                    let s = seen.get_mut(&id).unwrap();
                    if s.dispatched == 1 && !s.ended {
                        s.committed = true;
                    }
                }
            }
            8 => {
                let d = Duration::from_millis(r.below(4000));
                let acts = t.advance(d);
                // (keys whose job was written off: as if it may have happened)
                for a in &acts {
                    if let Action::Finish(id, Err(JobError::TimedOut | JobError::Unknown(_))) = a
                        && let Some(k) = seen[id].spec.clone().and_then(|s| s.idem)
                    {
                        key_done.insert(k, t.now());
                    }
                }
                apply(&mut t, &mut seen, acts);
            }
            _ => {
                if r.chance(1, 50) && !t.core.shutting_down() {
                    let acts = t.core.shutdown(t.now());
                    apply(&mut t, &mut seen, acts);
                }
            }
        }
        if let Some(w) = t.core.next_wakeup() {
            assert!(
                w > t.now() - Duration::from_secs(1),
                "seed {seed}: a wakeup long past"
            );
        }
    }
    // the end: shut down, every worker ends, time passes - every job has
    // exactly one outcome and the core is empty
    let acts = t.core.shutdown(t.now());
    apply(&mut t, &mut seen, acts);
    for _ in 0..10_000 {
        let running: Vec<JobId> = seen
            .iter()
            .filter(|(_, s)| s.dispatched == 1 && !s.ended)
            .map(|(id, _)| *id)
            .collect();
        if running.is_empty() && t.core.queued() == 0 {
            break;
        }
        for id in running {
            seen.get_mut(&id).unwrap().ended = true;
            let acts = t.finish(id, Ok(()));
            apply(&mut t, &mut seen, acts);
        }
        let acts = t.advance(Duration::from_secs(1));
        apply(&mut t, &mut seen, acts);
    }
    assert!(t.core.idle(), "seed {seed}: work left");
    assert_eq!(t.core.running(), 0);
    for (id, s) in &seen {
        assert_eq!(s.outcomes.len(), 1, "seed {seed}: {id}: {s:?}");
    }
}

#[test]
fn random_sequences_keep_the_invariants() {
    for seed in 0..300 {
        run_sequence(seed, 1500);
    }
}
