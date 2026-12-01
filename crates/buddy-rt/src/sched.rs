//! The scheduler's policy, sans I/O: driven by messages and a `now`, it
//! answers with [`Action`]s for the driver to carry out. Everything that
//! decides - limits, budgets, priorities with aging, idempotent attach,
//! deadline → cancel → abandon - is here and tested without threads.
//!
//! Ordered maps only: the same inputs give the same actions.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::cancel::CancelReason;
use crate::job::{
    CancelPolicy, Class, ExitPolicy, IdemKey, JobError, JobId, JobSpec, JobState, Outcome, PhoneTag,
};

const N: usize = Class::ALL.len();

/// The limits (design 6.2): settings, with these starting values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Running jobs per phone, by class.
    pub per_phone: [u32; N],
    /// Running jobs in all, by class.
    pub global: [u32; N],
    pub sync_conns_phone: u32,
    pub sync_conns_global: u32,
    pub queued_phone: usize,
    pub queued_global: usize,
    /// Pool threads kept (never retired below this).
    pub pool_min: u32,
    /// Pool jobs running at once (abandoned ones come on top).
    pub pool_max: u32,
    /// Pool threads at most, abandoned ones included.
    pub pool_hard_cap: u32,
    /// A job waiting this long moves up one priority level.
    pub aging: Duration,
    /// After its deadline: cancelled after this...
    pub cancel_grace: Duration,
    /// ...and written off (abandoned) after this.
    pub abandon_grace: Duration,
    /// How long a finished job's key still attaches a repeat.
    pub idem_ttl: Duration,
    /// Slots kept for Interactive work (review 4, N4-L8): above a class's
    /// global limit and in the pool, only Interactive jobs take these - 32
    /// long jobs never hold back a listing. In the pool at most half of
    /// `pool_max` is held back.
    pub interactive_reserve: u32,
}

const NONE: u32 = u32::MAX;

impl Default for Limits {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get() as u32);
        let mut per_phone = [NONE; N];
        let mut global = [NONE; N];
        for (c, p, g) in [
            (Class::Control, 2, 16),
            (Class::Query, 3, 24),
            (Class::Transfer, 2, 8),
            (Class::Dangerous, 1, 4),
            (Class::LocalFs, NONE, 4),
            (Class::Cpu, NONE, (cores / 2).max(2)),
            (Class::Legacy, NONE, 32),
            (Class::Stream, NONE, NONE),
        ] {
            per_phone[c.index()] = p;
            global[c.index()] = g;
        }
        Limits {
            per_phone,
            global,
            sync_conns_phone: 6,
            sync_conns_global: 16,
            queued_phone: 256,
            queued_global: 4096,
            pool_min: 4,
            // (32 for every class, 8 more kept for Interactive work)
            pool_max: 40,
            pool_hard_cap: 64,
            aging: Duration::from_secs(10),
            cancel_grace: Duration::from_secs(2),
            abandon_grace: Duration::from_secs(5),
            idem_ttl: Duration::from_secs(600),
            interactive_reserve: 8,
        }
    }
}

/// What a dispatched job was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Grant {
    pub sync_conns: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Start it (on the pool, or a stream's own thread).
    Dispatch(JobId, Grant),
    /// Cancel its token.
    Cancel(JobId, CancelReason),
    /// Its thread is written off (the outcome follows as a `Finish`).
    Abandon(JobId),
    /// Its one terminal outcome.
    Finish(JobId, Outcome),
}

#[derive(Clone, Debug)]
struct Waiting {
    spec: JobSpec,
    seq: u64,
    /// The priority level now (aging lowers it).
    level: u8,
    /// Since when at this level.
    since: Instant,
    submitted: Instant,
}

#[derive(Clone, Debug)]
struct Running {
    spec: JobSpec,
    grant: Grant,
    started: Instant,
    deadline: Option<Instant>,
    cancelled: bool,
    committed: bool,
    abandoned: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PhoneUsage {
    class: [u32; N],
    sync_conns: u32,
    phone_write: u32,
    dangerous: u32,
    queued: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Usage {
    class: [u32; N],
    sync_conns: u32,
    /// Pool jobs running (abandoned ones included: their threads are busy).
    pool: u32,
    phones: BTreeMap<PhoneTag, PhoneUsage>,
}

#[derive(Clone, Copy, Debug)]
enum Idem {
    Live(JobId),
    Done { at: Instant, id: JobId },
}

type QueueKey = (Option<PhoneTag>, Class);

#[derive(Debug)]
pub struct SchedulerCore {
    limits: Limits,
    waiting: BTreeMap<JobId, Waiting>,
    /// Per phone and class: (level, seq) → job; the first is the head.
    queues: BTreeMap<QueueKey, BTreeMap<(u8, u64), JobId>>,
    running: BTreeMap<JobId, Running>,
    usage: Usage,
    idem: BTreeMap<IdemKey, Idem>,
    abandoned: u32,
    seq: u64,
    shutting_down: bool,
}

/// A queued or running job, as the table shows it.
#[derive(Clone, Debug)]
pub struct JobInfo<'a> {
    pub id: JobId,
    pub spec: &'a JobSpec,
    pub state: JobState,
    pub submitted: Option<Instant>,
    pub started: Option<Instant>,
}

impl SchedulerCore {
    pub fn new(limits: Limits) -> SchedulerCore {
        SchedulerCore {
            limits,
            waiting: BTreeMap::new(),
            queues: BTreeMap::new(),
            running: BTreeMap::new(),
            usage: Usage::default(),
            idem: BTreeMap::new(),
            abandoned: 0,
            seq: 0,
            shutting_down: false,
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// A new job. Its outcome may come at once (refused, attached), or the
    /// job is queued and dispatched as the limits allow.
    pub fn submit(&mut self, now: Instant, id: JobId, spec: JobSpec) -> Vec<Action> {
        if self.shutting_down && spec.on_exit != ExitPolicy::Detach {
            return vec![Action::Finish(
                id,
                Err(JobError::Cancelled(CancelReason::Shutdown)),
            )];
        }
        if let Some(k) = &spec.idem {
            match self.idem.get(k) {
                Some(Idem::Done { at, .. }) if now >= *at + self.limits.idem_ttl => {}
                Some(Idem::Live(other) | Idem::Done { id: other, .. }) => {
                    return vec![Action::Finish(id, Err(JobError::Attached(*other)))];
                }
                None => {}
            }
        }
        let phone_queued = spec
            .phone
            .as_ref()
            .and_then(|p| self.usage.phones.get(p))
            .map_or(0, |u| u.queued);
        if self.waiting.len() >= self.limits.queued_global
            || (spec.phone.is_some() && phone_queued >= self.limits.queued_phone)
        {
            return vec![Action::Finish(id, Err(JobError::Busy))];
        }
        if let Some(k) = &spec.idem {
            self.idem.insert(k.clone(), Idem::Live(id));
        }
        if let Some(p) = &spec.phone {
            self.usage.phones.entry(p.clone()).or_default().queued += 1;
        }
        let seq = self.seq;
        self.seq += 1;
        let level = spec.priority as u8;
        self.queues
            .entry((spec.phone.clone(), spec.class))
            .or_default()
            .insert((level, seq), id);
        self.waiting.insert(
            id,
            Waiting {
                spec,
                seq,
                level,
                since: now,
                submitted: now,
            },
        );
        self.pump(now)
    }

    /// A job's own end (from its worker). An abandoned job's late end only
    /// gives its resources back: its outcome was given already.
    pub fn finished(&mut self, now: Instant, id: JobId, outcome: Outcome) -> Vec<Action> {
        let Some(r) = self.running.remove(&id) else {
            return Vec::new();
        };
        self.release(&r);
        let mut out = Vec::new();
        if r.abandoned {
            self.abandoned -= 1;
        } else {
            // (past its point of no return, any end but Ok is "it may have
            // happened": the key stays - review 4, N4-L9)
            let outcome = match outcome {
                Err(e) if r.committed && !matches!(e, JobError::Unknown(_)) => Err(
                    JobError::Unknown(format!("after its point of no return: {e}")),
                ),
                o => o,
            };
            self.remember(&r.spec, id, now, &outcome);
            out.push(Action::Finish(id, outcome));
        }
        out.extend(self.pump(now));
        out
    }

    /// The point of no return of an `UntilCommit` job.
    pub fn commit(&mut self, id: JobId) {
        if let Some(r) = self.running.get_mut(&id) {
            r.committed = true;
        }
    }

    /// Cancels a job: a queued one ends at once; a running one is asked
    /// (unless it is past its commit).
    pub fn cancel(&mut self, id: JobId, why: CancelReason) -> Vec<Action> {
        if self.waiting.contains_key(&id) {
            self.unqueue(id);
            return vec![Action::Finish(id, Err(JobError::Cancelled(why)))];
        }
        match self.running.get_mut(&id) {
            Some(r) if !r.abandoned && !r.cancelled => {
                if r.committed && r.spec.cancel == CancelPolicy::UntilCommit {
                    return Vec::new();
                }
                r.cancelled = true;
                vec![Action::Cancel(id, why)]
            }
            _ => Vec::new(),
        }
    }

    /// Time passed: aging, deadlines (cancel, then abandon), key expiry.
    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        // aging: one level up per `aging` waited at a level
        let aged: Vec<JobId> = self
            .waiting
            .iter()
            .filter(|(_, w)| w.level > 0 && now >= w.since + self.limits.aging)
            .map(|(id, _)| *id)
            .collect();
        for id in aged {
            let w = self.waiting.get_mut(&id).expect("waiting");
            let q = self
                .queues
                .get_mut(&(w.spec.phone.clone(), w.spec.class))
                .expect("queue");
            q.remove(&(w.level, w.seq));
            w.level -= 1;
            w.since = now;
            q.insert((w.level, w.seq), id);
        }
        // deadlines
        for (id, r) in self.running.iter_mut() {
            let Some(d) = r.deadline else { continue };
            if r.abandoned {
                continue;
            }
            let unstoppable = r.committed && r.spec.cancel == CancelPolicy::UntilCommit;
            if now >= d + self.limits.abandon_grace {
                if !r.cancelled && !unstoppable {
                    r.cancelled = true;
                    out.push(Action::Cancel(*id, CancelReason::Deadline));
                }
                r.abandoned = true;
                self.abandoned += 1;
                out.push(Action::Abandon(*id));
                let outcome = if r.committed {
                    Err(JobError::Unknown(
                        "cut off after its point of no return".into(),
                    ))
                } else {
                    Err(JobError::TimedOut)
                };
                out.push(Action::Finish(*id, outcome));
            } else if now >= d + self.limits.cancel_grace && !r.cancelled && !unstoppable {
                r.cancelled = true;
                out.push(Action::Cancel(*id, CancelReason::Deadline));
            }
        }
        // (an abandoned job's key: as if it may have happened)
        let gone: Vec<(JobSpec, JobId)> = out
            .iter()
            .filter_map(|a| match a {
                Action::Finish(id, _) => Some((self.running[id].spec.clone(), *id)),
                _ => None,
            })
            .collect();
        for (spec, id) in gone {
            if let Some(k) = &spec.idem {
                self.idem.insert(k.clone(), Idem::Done { at: now, id });
            }
        }
        let ttl = self.limits.idem_ttl;
        self.idem.retain(|_, e| match e {
            Idem::Live(_) => true,
            Idem::Done { at, .. } => now < *at + ttl,
        });
        out.extend(self.pump(now));
        out
    }

    /// When [`SchedulerCore::tick`] next has something to do.
    pub fn next_wakeup(&self) -> Option<Instant> {
        let aging = self
            .waiting
            .values()
            .filter(|w| w.level > 0)
            .map(|w| w.since + self.limits.aging);
        let deadlines = self.running.values().filter_map(|r| {
            let d = r.deadline?;
            if r.abandoned {
                None
            } else if r.cancelled || (r.committed && r.spec.cancel == CancelPolicy::UntilCommit) {
                Some(d + self.limits.abandon_grace)
            } else {
                Some(d + self.limits.cancel_grace)
            }
        });
        let keys = self.idem.values().filter_map(|e| match e {
            Idem::Done { at, .. } => Some(*at + self.limits.idem_ttl),
            Idem::Live(_) => None,
        });
        aging.chain(deadlines).chain(keys).min()
    }

    /// Closing: queued jobs end (detached ones still run), running ones are
    /// cancelled (detached ones are left), nothing new is admitted.
    pub fn shutdown(&mut self, now: Instant) -> Vec<Action> {
        self.shutting_down = true;
        let mut out = Vec::new();
        let queued: Vec<JobId> = self
            .waiting
            .iter()
            .filter(|(_, w)| w.spec.on_exit != ExitPolicy::Detach)
            .map(|(id, _)| *id)
            .collect();
        for id in queued {
            out.extend(self.cancel(id, CancelReason::Shutdown));
        }
        let running: Vec<JobId> = self
            .running
            .iter()
            .filter(|(_, r)| r.spec.on_exit != ExitPolicy::Detach)
            .map(|(id, _)| *id)
            .collect();
        for id in running {
            out.extend(self.cancel(id, CancelReason::Shutdown));
        }
        out.extend(self.pump(now));
        out
    }

    pub fn shutting_down(&self) -> bool {
        self.shutting_down
    }

    /// Nothing queued and nothing running that was not written off.
    pub fn idle(&self) -> bool {
        self.waiting.is_empty() && self.running.values().all(|r| r.abandoned)
    }

    pub fn queued(&self) -> usize {
        self.waiting.len()
    }

    /// Running jobs, written-off ones included.
    pub fn running(&self) -> usize {
        self.running.len()
    }

    pub fn abandoned(&self) -> u32 {
        self.abandoned
    }

    pub fn is_running(&self, id: JobId) -> bool {
        self.running.contains_key(&id)
    }

    pub fn is_queued(&self, id: JobId) -> bool {
        self.waiting.contains_key(&id)
    }

    pub fn deadline_of(&self, id: JobId) -> Option<Instant> {
        self.running.get(&id).and_then(|r| r.deadline)
    }

    /// The queued and running jobs, by id.
    pub fn jobs(&self) -> impl Iterator<Item = JobInfo<'_>> {
        let w = self.waiting.iter().map(|(id, w)| JobInfo {
            id: *id,
            spec: &w.spec,
            state: JobState::Queued,
            submitted: Some(w.submitted),
            started: None,
        });
        let r = self.running.iter().map(|(id, r)| JobInfo {
            id: *id,
            spec: &r.spec,
            state: if r.abandoned {
                JobState::Abandoned
            } else if r.committed {
                JobState::Committed
            } else {
                JobState::Running
            },
            submitted: None,
            started: Some(r.started),
        });
        w.chain(r)
    }

    /// The invariants, checked (the tests): usage is what the running jobs
    /// add up to, and never above a limit.
    #[doc(hidden)]
    pub fn check_invariants(&self) -> Result<(), String> {
        let mut u = Usage::default();
        for r in self.running.values() {
            add(&mut u, &r.spec, r.grant, 1);
        }
        for w in self.waiting.values() {
            if let Some(p) = &w.spec.phone {
                u.phones.entry(p.clone()).or_default().queued += 1;
            }
        }
        let mut mine = self.usage.clone();
        mine.phones.retain(|_, p| *p != PhoneUsage::default());
        u.phones.retain(|_, p| *p != PhoneUsage::default());
        if mine != u {
            return Err(format!("usage {mine:?} but the jobs add up to {u:?}"));
        }
        let l = &self.limits;
        for c in Class::ALL {
            let reserve = if c == Class::Legacy {
                l.interactive_reserve
            } else {
                0
            };
            if u.class[c.index()] > l.global[c.index()].saturating_add(reserve) {
                return Err(format!("{c:?}: {} running globally", u.class[c.index()]));
            }
        }
        if u.sync_conns > l.sync_conns_global {
            return Err(format!("{} sync connections", u.sync_conns));
        }
        let pool_cap = (l.pool_max + self.abandoned).min(l.pool_hard_cap);
        if u.pool > pool_cap {
            return Err(format!("{} pool jobs, cap {pool_cap}", u.pool));
        }
        if u.pool - self.abandoned.min(u.pool) > l.pool_max {
            return Err(format!("{} live pool jobs", u.pool - self.abandoned));
        }
        for (p, pu) in &u.phones {
            for c in Class::ALL {
                if pu.class[c.index()] > l.per_phone[c.index()] {
                    return Err(format!("{p:?} {c:?}: {}", pu.class[c.index()]));
                }
            }
            if pu.sync_conns > l.sync_conns_phone {
                return Err(format!("{p:?}: {} sync connections", pu.sync_conns));
            }
            if pu.dangerous > 1 || (pu.dangerous == 1 && pu.phone_write > 0) {
                return Err(format!("{p:?}: a dangerous job beside other writes"));
            }
        }
        let abandoned = self.running.values().filter(|r| r.abandoned).count() as u32;
        if abandoned != self.abandoned {
            return Err(format!("{abandoned} abandoned, counted {}", self.abandoned));
        }
        Ok(())
    }

    // ---- inside ----------------------------------------------------------

    fn unqueue(&mut self, id: JobId) -> Option<Waiting> {
        let w = self.waiting.remove(&id)?;
        let key = (w.spec.phone.clone(), w.spec.class);
        if let Some(q) = self.queues.get_mut(&key) {
            q.remove(&(w.level, w.seq));
            if q.is_empty() {
                self.queues.remove(&key);
            }
        }
        if let Some(p) = &w.spec.phone
            && let Some(u) = self.usage.phones.get_mut(p)
        {
            u.queued -= 1;
        }
        if let Some(k) = &w.spec.idem
            && matches!(self.idem.get(k), Some(Idem::Live(x)) if *x == id)
        {
            self.idem.remove(k);
        }
        Some(w)
    }

    fn release(&mut self, r: &Running) {
        add(&mut self.usage, &r.spec, r.grant, -1);
        if let Some(p) = &r.spec.phone
            && self
                .usage
                .phones
                .get(p)
                .is_some_and(|u| *u == PhoneUsage::default())
        {
            self.usage.phones.remove(p);
        }
    }

    /// A finished job's key: kept (a repeat attaches) when it did or may
    /// have done its work; let go when it surely did not (a retry runs).
    fn remember(&mut self, spec: &JobSpec, id: JobId, now: Instant, o: &Outcome) {
        let Some(k) = &spec.idem else { return };
        match o {
            Ok(()) | Err(JobError::Unknown(_)) => {
                self.idem.insert(k.clone(), Idem::Done { at: now, id });
            }
            Err(_) => {
                self.idem.remove(k);
            }
        }
    }

    /// The grant `spec` would get now, or None when it must wait.
    fn admit(&self, spec: &JobSpec) -> Option<Grant> {
        let l = &self.limits;
        let c = spec.class.index();
        // (Interactive work may use the reserve above the class's limit and
        // the pool's: N4-L8)
        let interactive = spec.priority == crate::job::Priority::Interactive;
        // (only the Legacy class - the program's short and long work alike
        // - gets the reserve above its limit; a Dangerous or Transfer
        // limit stays what it is: review 5, N5-L9)
        let class_cap = if interactive && spec.class == Class::Legacy {
            l.global[c].saturating_add(l.interactive_reserve)
        } else {
            l.global[c]
        };
        if self.usage.class[c] >= class_cap {
            return None;
        }
        if spec.class.pooled() {
            let cap = (l.pool_max + self.abandoned).min(l.pool_hard_cap);
            let cap = if interactive {
                cap
            } else {
                // (at most half the pool is held back: a small pool still
                // runs long work)
                cap.saturating_sub(l.interactive_reserve.min(l.pool_max / 2))
            };
            if self.usage.pool >= cap {
                return None;
            }
        }
        let empty = PhoneUsage::default();
        let pu = spec
            .phone
            .as_ref()
            .and_then(|p| self.usage.phones.get(p))
            .unwrap_or(&empty);
        if spec.phone.is_some() {
            if pu.class[c] >= l.per_phone[c] {
                return None;
            }
            if spec.class == Class::Dangerous && (pu.dangerous > 0 || pu.phone_write > 0) {
                return None;
            }
            if spec.needs.phone_write && pu.dangerous > 0 {
                return None;
            }
            // a dangerous job waiting for the phone goes first: no new write
            // starts beside the ones it waits for (review 4, N4-L10) - but
            // only while the phone's writes are all that keep it waiting,
            // not the global limit (busy on other phones: review 5, N5-L10)
            let d = Class::Dangerous.index();
            if spec.needs.phone_write
                && spec.class != Class::Dangerous
                && pu.dangerous == 0
                && self.usage.class[d] < l.global[d]
                && self
                    .queues
                    .get(&(spec.phone.clone(), Class::Dangerous))
                    .is_some_and(|q| !q.is_empty())
            {
                return None;
            }
        }
        let mut grant = Grant::default();
        if spec.needs.sync_conns > 0 {
            let free_global = l.sync_conns_global.saturating_sub(self.usage.sync_conns);
            let free_phone = if spec.phone.is_some() {
                l.sync_conns_phone.saturating_sub(pu.sync_conns)
            } else {
                u32::MAX
            };
            let k = (spec.needs.sync_conns as u32)
                .min(free_global)
                .min(free_phone);
            if k == 0 {
                return None;
            }
            grant.sync_conns = k as u8;
        }
        Some(grant)
    }

    /// Dispatches what the limits allow, best first: the lowest level, then
    /// the oldest.
    fn pump(&mut self, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        loop {
            let mut best: Option<((u8, u64), JobId, Grant)> = None;
            for q in self.queues.values() {
                let Some((&order, &id)) = q.first_key_value() else {
                    continue;
                };
                if best.as_ref().is_some_and(|(b, _, _)| *b <= order) {
                    continue;
                }
                if let Some(g) = self.admit(&self.waiting[&id].spec) {
                    best = Some((order, id, g));
                    continue;
                }
                // the head can't run (an aged long job with no reserve, a
                // write waiting for its phone): Interactive work behind it
                // may still take the reserve (review 5, N5-L8)
                for (&order, &id) in q.iter().skip(1) {
                    if best.as_ref().is_some_and(|(b, _, _)| *b <= order) {
                        break;
                    }
                    let spec = &self.waiting[&id].spec;
                    if spec.priority != crate::job::Priority::Interactive {
                        continue;
                    }
                    if let Some(g) = self.admit(spec) {
                        best = Some((order, id, g));
                        break;
                    }
                }
            }
            let Some((_, id, grant)) = best else { break };
            let w = self.unqueue(id).expect("queued");
            if let Some(k) = &w.spec.idem {
                self.idem.insert(k.clone(), Idem::Live(id));
            }
            add(&mut self.usage, &w.spec, grant, 1);
            let deadline = w.spec.deadline.map(|d| now + d);
            self.running.insert(
                id,
                Running {
                    spec: w.spec,
                    grant,
                    started: now,
                    deadline,
                    cancelled: false,
                    committed: false,
                    abandoned: false,
                },
            );
            out.push(Action::Dispatch(id, grant));
        }
        // every pool thread written off (stuck phones): queued pool work
        // would wait for ever - it ends now, Busy, said (review 4, N4-L13)
        if self.abandoned >= self.limits.pool_hard_cap {
            let stuck: Vec<JobId> = self
                .waiting
                .iter()
                .filter(|(_, w)| w.spec.class.pooled())
                .map(|(id, _)| *id)
                .collect();
            for id in stuck {
                self.unqueue(id);
                out.push(Action::Finish(id, Err(JobError::Busy)));
            }
        }
        out
    }
}

/// Adds (`sign` 1) or takes away (-1) a job's usage.
fn add(u: &mut Usage, spec: &JobSpec, grant: Grant, sign: i32) {
    let f = |x: &mut u32, n: u32| {
        if sign > 0 {
            *x += n;
        } else {
            *x -= n;
        }
    };
    let c = spec.class.index();
    f(&mut u.class[c], 1);
    f(&mut u.sync_conns, grant.sync_conns as u32);
    if spec.class.pooled() {
        f(&mut u.pool, 1);
    }
    if let Some(p) = &spec.phone {
        let pu = u.phones.entry(p.clone()).or_default();
        f(&mut pu.class[c], 1);
        f(&mut pu.sync_conns, grant.sync_conns as u32);
        // (a dangerous job is a write itself: counted as such)
        if spec.needs.phone_write && spec.class != Class::Dangerous {
            f(&mut pu.phone_write, 1);
        }
        if spec.class == Class::Dangerous {
            f(&mut pu.dangerous, 1);
        }
    }
}
