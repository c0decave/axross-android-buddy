//! Retry delays: decorrelated jitter between a base and a cap, seeded (per
//! phone) so two phones that fail together do not retry together.

use std::time::Duration;

use crate::rng::Rng;

#[derive(Clone, Debug)]
pub struct Backoff {
    base: Duration,
    cap: Duration,
    prev: Duration,
    rng: Rng,
}

impl Backoff {
    pub fn new(base: Duration, cap: Duration, seed: u64) -> Backoff {
        let cap = cap.max(base);
        Backoff {
            base,
            cap,
            prev: base,
            rng: Rng::new(seed),
        }
    }

    /// The next delay: random between the base and three times the last
    /// one, never above the cap.
    pub fn next_delay(&mut self) -> Duration {
        let lo = self.base.as_nanos() as u64;
        let hi = (self.prev.as_nanos() as u64).saturating_mul(3).max(lo);
        let d = lo + self.rng.below((hi - lo).saturating_add(1));
        self.prev = Duration::from_nanos(d).min(self.cap);
        self.prev
    }

    /// After a success: the next failure starts from the base again.
    pub fn reset(&mut self) {
        self.prev = self.base;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: Duration = Duration::from_millis(250);
    const CAP: Duration = Duration::from_secs(10);

    #[test]
    fn within_bounds_and_reaching_the_cap() {
        for seed in 0..64 {
            let mut b = Backoff::new(BASE, CAP, seed);
            let mut top = Duration::ZERO;
            for _ in 0..200 {
                let d = b.next_delay();
                assert!(d >= BASE && d <= CAP, "{d:?}");
                top = top.max(d);
            }
            assert!(top > CAP / 2, "seed {seed}: never near the cap ({top:?})");
            b.reset();
            assert!(b.next_delay() <= BASE * 3);
        }
    }

    #[test]
    fn seeds_spread() {
        let firsts: std::collections::BTreeSet<_> = (0..64)
            .map(|s| {
                let mut b = Backoff::new(BASE, CAP, s);
                (0..3).map(|_| b.next_delay()).collect::<Vec<_>>()
            })
            .collect();
        assert!(firsts.len() >= 60, "{} distinct of 64", firsts.len());
        // the same seed, the same delays
        let mut a = Backoff::new(BASE, CAP, 7);
        let mut b = Backoff::new(BASE, CAP, 7);
        for _ in 0..20 {
            assert_eq!(a.next_delay(), b.next_delay());
        }
    }
}
