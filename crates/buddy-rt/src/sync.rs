//! Locks with a level: a thread takes them in increasing level order only,
//! checked in debug builds. No I/O, no blocking send and no callback is done
//! while one is held; in practice every lock is a leaf.

use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

/// The levels, lowest first (design section 9.3).
pub mod level {
    pub const SCHED: u8 = 10;
    pub const REGISTRY: u8 = 20;
    pub const SESSION_PENDING: u8 = 30;
    pub const CANCEL_HOOKS: u8 = 40;
    /// Watch values: never held while another lock is taken.
    pub const LEAF: u8 = 50;
}

thread_local! {
    /// The levels this thread holds (debug builds).
    static HELD: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

static POISONED: AtomicU64 = AtomicU64::new(0);

/// How often a lock was found poisoned (a holder panicked) and used anyway.
pub fn poisonings() -> u64 {
    POISONED.load(Ordering::Relaxed)
}

pub struct OrderedMutex<T, const LEVEL: u8> {
    m: Mutex<T>,
}

impl<T: Default, const L: u8> Default for OrderedMutex<T, L> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T, const L: u8> OrderedMutex<T, L> {
    pub const fn new(v: T) -> Self {
        Self { m: Mutex::new(v) }
    }

    /// Takes the lock. Debug builds panic when this thread already holds a
    /// lock of this level or higher. A poisoned lock is used as it is (the
    /// state behind every lock here stays valid at every step) and counted.
    #[track_caller]
    pub fn lock(&self) -> Guard<'_, T, L> {
        if cfg!(debug_assertions) {
            HELD.with(|h| {
                if let Some(&top) = h.borrow().iter().max()
                    && top >= L
                {
                    panic!("lock order: level {L} taken while holding level {top}");
                }
            });
        }
        let g = self.m.lock().unwrap_or_else(|e| {
            POISONED.fetch_add(1, Ordering::Relaxed);
            e.into_inner()
        });
        if cfg!(debug_assertions) {
            HELD.with(|h| h.borrow_mut().push(L));
        }
        Guard { g }
    }

    pub fn into_inner(self) -> T {
        self.m.into_inner().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.m.get_mut().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Guard<'a, T, const L: u8> {
    g: MutexGuard<'a, T>,
}

impl<T, const L: u8> Drop for Guard<'_, T, L> {
    fn drop(&mut self) {
        if cfg!(debug_assertions) {
            HELD.with(|h| {
                let mut h = h.borrow_mut();
                if let Some(p) = h.iter().rposition(|&l| l == L) {
                    h.remove(p);
                }
            });
        }
    }
}

impl<T, const L: u8> Deref for Guard<'_, T, L> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.g
    }
}

impl<T, const L: u8> DerefMut for Guard<'_, T, L> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.g
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increasing_order_is_fine() {
        let a = OrderedMutex::<u32, { level::SCHED }>::new(1);
        let b = OrderedMutex::<u32, { level::LEAF }>::new(2);
        let ga = a.lock();
        let gb = b.lock();
        assert_eq!(*ga + *gb, 3);
        drop(gb);
        drop(ga);
        // (released: the other order now works too)
        let _gb = b.lock();
    }

    #[test]
    #[cfg(debug_assertions)]
    fn the_wrong_order_panics_in_debug_builds() {
        let a = OrderedMutex::<u32, { level::SCHED }>::new(1);
        let b = OrderedMutex::<u32, { level::LEAF }>::new(2);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _gb = b.lock();
            let _ga = a.lock();
        }));
        assert!(r.is_err());
        // (two leaves at once are refused as well)
        let c = OrderedMutex::<u32, { level::LEAF }>::new(3);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _gb = b.lock();
            let _gc = c.lock();
        }));
        assert!(r.is_err());
        // (the panics left nothing marked as held)
        let _ga = a.lock();
        let _gb = b.lock();
    }

    #[test]
    fn a_poisoned_lock_is_used_and_counted() {
        let m = std::sync::Arc::new(OrderedMutex::<u32, { level::LEAF }>::new(7));
        let before = poisonings();
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.lock();
            panic!("holder");
        })
        .join();
        assert_eq!(*m.lock(), 7);
        assert!(poisonings() > before);
    }
}
