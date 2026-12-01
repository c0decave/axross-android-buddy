//! The two lock-free protocols, stressed (no model checker in the lock:
//! design 11.4): the cancel token's register/cancel race and the Watch
//! version protocol. Randomized yields, seeded; 10^5 rounds each.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use buddy_adb::Cancel;
use buddy_adb::ctl::CancelReason;
use buddy_rt::Watch;
use buddy_rt::rng::Rng;

const ROUNDS: usize = 100_000;

/// A barrier that spins (yielding): a futex sleep per round would make the
/// rounds slow, and the threads meet more closely this way.
struct Barrier {
    n: usize,
    count: AtomicUsize,
    generation: AtomicUsize,
}

impl Barrier {
    fn new(n: usize) -> Barrier {
        Barrier {
            n,
            count: AtomicUsize::new(0),
            generation: AtomicUsize::new(0),
        }
    }

    fn wait(&self) {
        let generation = self.generation.load(Ordering::Acquire);
        if self.count.fetch_add(1, Ordering::AcqRel) + 1 == self.n {
            self.count.store(0, Ordering::Release);
            self.generation.fetch_add(1, Ordering::AcqRel);
        } else {
            while self.generation.load(Ordering::Acquire) == generation {
                std::thread::yield_now();
            }
        }
    }
}

fn jitter(rng: &mut Rng) {
    for _ in 0..rng.below(3) {
        std::thread::yield_now();
    }
}

/// A child and a hook registered while another thread cancels the parent:
/// each ends cancelled, each hook runs exactly once - never zero times,
/// never twice; a hook taken back concurrently runs at most once.
#[test]
fn register_and_cancel_race() {
    let rounds = ROUNDS;
    let start = Arc::new(Barrier::new(3));
    let end = Arc::new(Barrier::new(3));
    let slot: Arc<std::sync::Mutex<Option<Cancel>>> = Default::default();
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_taken = Arc::new(AtomicUsize::new(0));
    let children: Arc<std::sync::Mutex<Vec<Cancel>>> = Default::default();

    let registrar = {
        let (start, end, slot, ran, ran_taken, children) = (
            start.clone(),
            end.clone(),
            slot.clone(),
            ran.clone(),
            ran_taken.clone(),
            children.clone(),
        );
        std::thread::spawn(move || {
            let mut rng = Rng::new(1);
            for _ in 0..rounds {
                start.wait();
                let parent = slot.lock().unwrap().clone().unwrap();
                jitter(&mut rng);
                let child = parent.child();
                let grandchild = child.child();
                let r = ran.clone();
                let kept = parent.on_cancel(move || {
                    r.fetch_add(1, Ordering::SeqCst);
                });
                jitter(&mut rng);
                let r = ran_taken.clone();
                let taken = grandchild.on_cancel(move || {
                    r.fetch_add(1, Ordering::SeqCst);
                });
                jitter(&mut rng);
                drop(taken);
                children.lock().unwrap().extend([child, grandchild]);
                end.wait();
                drop(kept);
            }
        })
    };
    let canceller = {
        let (start, end, slot) = (start.clone(), end.clone(), slot.clone());
        std::thread::spawn(move || {
            let mut rng = Rng::new(2);
            for _ in 0..rounds {
                start.wait();
                let parent = slot.lock().unwrap().clone().unwrap();
                jitter(&mut rng);
                parent.cancel_with(CancelReason::DeviceLost);
                end.wait();
            }
        })
    };
    for round in 0..rounds {
        *slot.lock().unwrap() = Some(Cancel::new());
        ran.store(0, Ordering::SeqCst);
        ran_taken.store(0, Ordering::SeqCst);
        start.wait();
        end.wait();
        assert_eq!(ran.load(Ordering::SeqCst), 1, "round {round}: the hook");
        assert!(ran_taken.load(Ordering::SeqCst) <= 1, "round {round}");
        for c in children.lock().unwrap().drain(..) {
            assert!(c.is_cancelled(), "round {round}: a child missed the cancel");
            assert_eq!(c.reason(), Some(CancelReason::DeviceLost));
        }
    }
    registrar.join().unwrap();
    canceller.join().unwrap();
}

/// Two cancels at once with different reasons: one reason everywhere, the
/// hooks once.
#[test]
fn concurrent_cancels_agree() {
    let mut rng = Rng::new(3);
    for _ in 0..ROUNDS / 10 {
        let root = Cancel::new();
        let kids: Vec<_> = (0..4).map(|_| root.child()).collect();
        let n = Arc::new(AtomicUsize::new(0));
        let k = n.clone();
        let _g = root.on_cancel(move || {
            k.fetch_add(1, Ordering::SeqCst);
        });
        let a = root.clone();
        let seed = rng.next_u64();
        let t = std::thread::spawn(move || {
            jitter(&mut Rng::new(seed));
            a.cancel_with(CancelReason::Shutdown);
        });
        jitter(&mut rng);
        root.cancel_with(CancelReason::User);
        t.join().unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 1);
        let why = root.reason().unwrap();
        for k in &kids {
            assert_eq!(k.reason(), Some(why));
        }
    }
}

/// One writer sets 1..=N; readers see versions that only grow, and the
/// value they get is the value of the version they record (no torn pair);
/// the last change is seen.
#[test]
fn watch_versions_never_tear() {
    let w = Watch::new(0u64, None);
    let n = ROUNDS as u64;
    let readers: Vec<_> = (0..3)
        .map(|i| {
            let w = w.clone();
            std::thread::spawn(move || {
                let mut r = w.reader();
                let mut rng = Rng::new(10 + i);
                let mut last = None;
                let mut seen = 0u64;
                loop {
                    if let Some(v) = r.changed() {
                        let ver = r.seen().unwrap();
                        assert_eq!(*v, ver, "value and version apart");
                        assert!(last.is_none_or(|l| ver > l), "{last:?} then {ver}");
                        last = Some(ver);
                        seen += 1;
                        if ver == n {
                            return seen;
                        }
                    }
                    jitter(&mut rng);
                }
            })
        })
        .collect();
    let mut rng = Rng::new(4);
    for i in 1..=n {
        if rng.chance(1, 2) {
            assert_eq!(w.set(i), i);
        } else {
            assert_eq!(w.update(|v| v + 1), i);
        }
        jitter(&mut rng);
    }
    for r in readers {
        assert!(r.join().unwrap() >= 1);
    }
    // concurrent updates: none lost
    let w = Watch::new(0u64, None);
    let ts: Vec<_> = (0..4)
        .map(|_| {
            let w = w.clone();
            std::thread::spawn(move || {
                for _ in 0..10_000 {
                    w.update(|v| v + 1);
                }
            })
        })
        .collect();
    for t in ts {
        t.join().unwrap();
    }
    assert_eq!(*w.get(), 40_000);
    assert_eq!(w.version(), 40_000);
}
