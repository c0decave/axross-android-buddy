//! Reconnect pauses for the supervisors (live view, Messages): buddy-rt's
//! decorrelated jitter from 0.5 s to 15 s (design §7), reset only after a
//! connection stayed healthy for a stability window (chaos BUG-09: a link
//! that dies right after each handshake must not reconnect twice a second
//! for ever; one drop after a healthy hour must not wait the grown pause).

use std::time::{Duration, Instant};

pub const FIRST: Duration = Duration::from_millis(500);
pub const CAP: Duration = Duration::from_secs(15);
/// A connection that lived this long was healthy: the next pause is short.
pub const STABLE: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct Backoff {
    inner: buddy_rt::Backoff,
    up_since: Option<Instant>,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff::new()
    }
}

impl Backoff {
    pub fn new() -> Backoff {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        let mut h = RandomState::new().build_hasher();
        h.write_u64(0x0062_7564_6479);
        Backoff::seeded(h.finish())
    }

    /// With a given seed (the tests: the same delays every run).
    pub fn seeded(seed: u64) -> Backoff {
        Backoff {
            inner: buddy_rt::Backoff::new(FIRST, CAP, seed),
            up_since: None,
        }
    }

    /// A connection is up (the handshake done).
    pub fn up(&mut self) {
        self.up_since = Some(Instant::now());
    }

    /// It went down: the pause before the next try. From the start again
    /// only when it had stayed up for [`STABLE`].
    pub fn down(&mut self) -> Duration {
        if self.up_since.take().is_some_and(|t| t.elapsed() >= STABLE) {
            self.inner.reset();
        }
        self.inner.next_delay()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within_bounds_and_growing() {
        for seed in 0..32 {
            let mut b = Backoff::seeded(seed);
            let mut total = Duration::ZERO;
            for _ in 0..12 {
                b.up();
                let d = b.down();
                assert!(d >= FIRST && d <= CAP, "{d:?}");
                total += d;
            }
            // (a flapping link: never two tries a second on average)
            assert!(total >= Duration::from_secs(12), "seed {seed}: {total:?}");
        }
    }

    #[test]
    fn a_short_connection_does_not_reset_it() {
        // the same seed: with and without a short "up" between, the same
        // delays - only a stable connection starts again from the base
        let mut a = Backoff::seeded(9);
        let mut b = Backoff::seeded(9);
        for _ in 0..5 {
            a.up();
            assert_eq!(a.down(), b.down());
        }
    }
}
