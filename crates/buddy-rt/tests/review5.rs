//! Review 5's scheduler findings (N5-L8..L10), held: the reviewer's
//! repros.

use std::time::{Duration, Instant};

use buddy_rt::{
    Action, Class, Clock, JobId, JobSpec, Limits, ManualClock, Needs, PhoneTag, Priority,
    SchedulerCore,
};

fn phone(n: u32) -> PhoneTag {
    PhoneTag::new(&format!("phone-{n}"))
}

fn dispatched(a: &[Action]) -> Vec<JobId> {
    a.iter()
        .filter_map(|x| match x {
            Action::Dispatch(id, _) => Some(*id),
            _ => None,
        })
        .collect()
}

struct T {
    core: SchedulerCore,
    clock: ManualClock,
    next: u64,
}

impl T {
    fn new() -> T {
        T {
            core: SchedulerCore::new(Limits::default()),
            clock: ManualClock::new(),
            next: 1,
        }
    }
    fn now(&self) -> Instant {
        self.clock.now()
    }
    fn submit(&mut self, s: JobSpec) -> (JobId, Vec<Action>) {
        let id = JobId(self.next);
        self.next += 1;
        let a = self.core.submit(self.now(), id, s);
        self.core.check_invariants().unwrap();
        (id, a)
    }
    fn advance(&mut self, d: Duration) -> Vec<Action> {
        self.clock.advance(d);
        let a = self.core.tick(self.now());
        self.core.check_invariants().unwrap();
        a
    }
}

/// N4-L8 again after 10 s: 32 long legacy jobs run, one more waits. Aging
/// lifts the waiting one to level 0 - with the oldest seq it heads the
/// (phone, Legacy) queue, is not admissible (no reserve for it), and pump
/// looks at queue heads only: the Interactive listing behind it waits.
#[test]
fn an_aged_long_job_at_the_head_never_holds_back_a_listing() {
    let mut t = T::new();
    let mut running = 0;
    for _ in 0..33 {
        let (_, a) = t.submit(JobSpec::new("transfer", Class::Legacy));
        running += dispatched(&a).len();
    }
    assert_eq!(running, 32, "32 run, the 33rd waits");
    // a listing now passes (the reserve) ...
    let (_, a) =
        t.submit(JobSpec::new("remote-list", Class::Legacy).priority(Priority::Interactive));
    assert_eq!(dispatched(&a).len(), 1, "fresh: the listing passes");
    // ... 11 s later the waiting transfer has aged to level 0
    t.advance(Duration::from_secs(11));
    let (_, a) =
        t.submit(JobSpec::new("remote-list", Class::Legacy).priority(Priority::Interactive));
    let ok = dispatched(&a).len() == 1;
    eprintln!("a listing 11 s into the saturation dispatched: {ok}");
    assert!(
        ok,
        "N5-L: an aged Normal job at the queue's head holds back every Interactive listing"
    );
}

/// The Interactive reserve is added to every class's global limit, not
/// only the pool's: Interactive Dangerous jobs (a flash the user waits for)
/// run 12 at once where the limit (design 6.2) says 4.
#[test]
fn the_reserve_never_lifts_the_dangerous_global_limit() {
    let mut t = T::new();
    let mut n = 0;
    for p in 1..=12 {
        let (_, a) = t.submit(
            JobSpec::new("rev5.flash", Class::Dangerous)
                .phone(phone(p))
                .priority(Priority::Interactive),
        );
        n += dispatched(&a).len();
    }
    eprintln!("Interactive Dangerous jobs running at once: {n} (global limit 4)");
    assert!(
        n <= 4,
        "N5-L: {n} dangerous jobs at once, the global limit is 4"
    );
}

/// A Dangerous job waiting for the *global* Dangerous limit (busy on other
/// phones) holds back every write on its own, idle phone.
#[test]
fn a_dangerous_job_waiting_elsewhere_never_blocks_writes_on_an_idle_phone() {
    let mut t = T::new();
    for p in 1..=4 {
        let (_, a) = t.submit(JobSpec::new("rev5.flash", Class::Dangerous).phone(phone(p)));
        assert_eq!(dispatched(&a).len(), 1);
    }
    let (_, a) = t.submit(JobSpec::new("rev5.flash", Class::Dangerous).phone(phone(5)));
    assert!(
        dispatched(&a).is_empty(),
        "the 5th waits for the global limit"
    );
    let (_, a) = t.submit(
        JobSpec::new("rev5.push", Class::Transfer)
            .phone(phone(5))
            .needs(Needs {
                sync_conns: 1,
                phone_write: true,
            }),
    );
    let ok = !dispatched(&a).is_empty();
    eprintln!("a write on phone 5 (nothing running there) dispatched: {ok}");
    assert!(
        ok,
        "N5-L: a write on an idle phone waits for dangerous jobs on four other phones"
    );
}
