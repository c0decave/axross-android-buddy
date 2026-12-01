//! The clock everything that decides by time reads: deadlines, backoff,
//! debounces, the repaint throttle. Tests drive a [`ManualClock`]; the wire
//! layer (a socket's slices) stays on real time.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded};

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Instant;
    /// Fires once at `now() + d` (the signature of crossbeam's `after`, so
    /// it takes part in `select!`).
    fn after(&self, d: Duration) -> Receiver<Instant>;
}

pub type ClockRef = Arc<dyn Clock>;

/// The real clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn after(&self, d: Duration) -> Receiver<Instant> {
        crossbeam_channel::after(d)
    }
}

/// The real clock, shared.
pub fn system() -> ClockRef {
    Arc::new(SystemClock)
}

/// A clock that moves only when told to ([`ManualClock::advance`]).
pub struct ManualClock {
    base: Instant,
    st: Mutex<ManualState>,
}

#[derive(Default)]
struct ManualState {
    offset: Duration,
    seq: u64,
    timers: BinaryHeap<Reverse<(Duration, u64)>>,
    senders: std::collections::HashMap<u64, Sender<Instant>>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualClock {
    pub fn new() -> ManualClock {
        ManualClock {
            base: Instant::now(),
            st: Mutex::new(ManualState::default()),
        }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, ManualState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Moves time on and fires every timer now due (in order).
    pub fn advance(&self, d: Duration) {
        let (now, due) = {
            let mut st = self.st();
            st.offset += d;
            let mut due = Vec::new();
            while let Some(Reverse((at, id))) = st.timers.peek().copied() {
                if at > st.offset {
                    break;
                }
                st.timers.pop();
                if let Some(tx) = st.senders.remove(&id) {
                    due.push(tx);
                }
            }
            (self.base + st.offset, due)
        };
        for tx in due {
            let _ = tx.try_send(now);
        }
    }

    /// Timers set and not yet fired.
    pub fn pending_timers(&self) -> usize {
        self.st().senders.len()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.base + self.st().offset
    }

    fn after(&self, d: Duration) -> Receiver<Instant> {
        let (tx, rx) = bounded(1);
        let mut st = self.st();
        if d.is_zero() {
            let _ = tx.try_send(self.base + st.offset);
            return rx;
        }
        let at = st.offset + d;
        let id = st.seq;
        st.seq += 1;
        st.timers.push(Reverse((at, id)));
        st.senders.insert(id, tx);
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_time_moves_only_when_told() {
        let c = ManualClock::new();
        let t0 = c.now();
        let a = c.after(Duration::from_secs(2));
        let b = c.after(Duration::from_secs(1));
        let z = c.after(Duration::ZERO);
        assert_eq!(z.try_recv().unwrap(), t0);
        assert_eq!(c.pending_timers(), 2);
        c.advance(Duration::from_millis(999));
        assert!(a.try_recv().is_err() && b.try_recv().is_err());
        c.advance(Duration::from_millis(1));
        assert_eq!(b.try_recv().unwrap(), t0 + Duration::from_secs(1));
        assert!(a.try_recv().is_err());
        c.advance(Duration::from_secs(5));
        assert_eq!(a.try_recv().unwrap(), t0 + Duration::from_secs(6));
        assert_eq!(c.pending_timers(), 0);
        assert_eq!(c.now(), t0 + Duration::from_secs(6));
    }

    #[test]
    fn system_clock_fires() {
        let c = SystemClock;
        let t = c.now();
        let at = c.after(Duration::from_millis(5)).recv().unwrap();
        assert!(at >= t + Duration::from_millis(5));
    }
}
