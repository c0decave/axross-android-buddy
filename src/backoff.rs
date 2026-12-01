//! Reconnect pauses for the supervisors (live view, Messages): exponential
//! from 0.5 s to 15 s with ±20 % jitter, reset only after a connection
//! stayed healthy for a stability window (chaos BUG-09: a link that dies
//! right after each handshake must not reconnect twice a second for ever;
//! one drop after a healthy hour must not wait the grown pause).

use std::time::{Duration, Instant};

pub const FIRST: Duration = Duration::from_millis(500);
pub const CAP: Duration = Duration::from_secs(15);
/// A connection that lived this long was healthy: the next pause is short.
pub const STABLE: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct Backoff {
    next: Duration,
    up_since: Option<Instant>,
    seed: u64,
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
        Backoff {
            next: FIRST,
            up_since: None,
            seed: h.finish() | 1,
        }
    }

    /// A connection is up (the handshake done).
    pub fn up(&mut self) {
        self.up_since = Some(Instant::now());
    }

    /// It went down: the pause before the next try. Short again only when
    /// it had stayed up for [`STABLE`].
    pub fn down(&mut self) -> Duration {
        if self.up_since.take().is_some_and(|t| t.elapsed() >= STABLE) {
            self.next = FIRST;
        }
        let base = self.next;
        self.next = (self.next * 2).min(CAP);
        self.jitter(base)
    }

    /// `d` ±20 %.
    fn jitter(&mut self, d: Duration) -> Duration {
        // xorshift: enough to spread phones apart, never a secret
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        let f = 0.8 + (self.seed % 4001) as f64 / 10_000.0;
        d.mul_f64(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_to_the_cap_with_jitter() {
        let mut b = Backoff::new();
        let mut last = Duration::ZERO;
        for i in 0..10 {
            b.up();
            let d = b.down();
            let base = (FIRST * 2u32.pow(i)).min(CAP);
            assert!(
                d >= base.mul_f64(0.79) && d <= base.mul_f64(1.21),
                "{i}: {d:?}"
            );
            last = d;
        }
        assert!(last >= CAP.mul_f64(0.79));
    }

    #[test]
    fn a_short_connection_does_not_reset_it() {
        let mut b = Backoff::new();
        b.down();
        b.down();
        b.up();
        let d = b.down();
        assert!(d >= Duration::from_millis(1600), "{d:?}");
    }
}
