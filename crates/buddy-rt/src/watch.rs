//! Latest-value cells: one value, the newest wins, readers see versions.
//! The lock is held for an `Arc` swap or clone only (O(1), a leaf), so the
//! GUI may read one any time.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::repaint::Repaint;
use crate::sync::{OrderedMutex, level};

pub struct Watch<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for Watch<T> {
    fn clone(&self) -> Self {
        Watch {
            inner: self.inner.clone(),
        }
    }
}

struct Inner<T> {
    /// The value and its version, changed together.
    val: OrderedMutex<(Arc<T>, u64), { level::LEAF }>,
    /// The version, readable without the lock (equal to `val.1` outside a
    /// change).
    version: AtomicU64,
    repaint: Option<Repaint>,
}

/// A value published for the GUI (the job table, a phone's view).
pub type Snapshot<T> = Watch<T>;

impl<T: Send + Sync> Watch<T> {
    /// Version 0 is `v`; `repaint` is asked after every change.
    pub fn new(v: T, repaint: Option<Repaint>) -> Self {
        Watch {
            inner: Arc::new(Inner {
                val: OrderedMutex::new((Arc::new(v), 0)),
                version: AtomicU64::new(0),
                repaint,
            }),
        }
    }

    /// Replaces the value; returns its version.
    pub fn set(&self, v: T) -> u64 {
        self.set_arc(Arc::new(v))
    }

    fn set_arc(&self, v: Arc<T>) -> u64 {
        let (old, version) = {
            let mut g = self.inner.val.lock();
            let version = g.1 + 1;
            let old = std::mem::replace(&mut *g, (v, version));
            self.inner.version.store(version, Ordering::Release);
            (old, version)
        };
        // (the old value is let go outside the lock)
        drop(old);
        if let Some(r) = &self.inner.repaint {
            r.request();
        }
        version
    }

    /// A new value made from the current one. `f` runs outside the lock;
    /// when another change came first, it runs again on that one.
    pub fn update(&self, mut f: impl FnMut(&T) -> T) -> u64 {
        loop {
            let (cur, seen) = self.get_versioned();
            let next = Arc::new(f(&cur));
            let old = {
                let mut g = self.inner.val.lock();
                if g.1 != seen {
                    continue;
                }
                let version = seen + 1;
                let old = std::mem::replace(&mut *g, (next, version));
                self.inner.version.store(version, Ordering::Release);
                old
            };
            drop(old);
            if let Some(r) = &self.inner.repaint {
                r.request();
            }
            return seen + 1;
        }
    }

    pub fn get(&self) -> Arc<T> {
        self.inner.val.lock().0.clone()
    }

    /// The value and its version, read together.
    pub fn get_versioned(&self) -> (Arc<T>, u64) {
        let g = self.inner.val.lock();
        (g.0.clone(), g.1)
    }

    pub fn version(&self) -> u64 {
        self.inner.version.load(Ordering::Acquire)
    }

    /// A reader whose first [`WatchReader::changed`] gives the current value.
    pub fn reader(&self) -> WatchReader<T> {
        WatchReader {
            watch: self.clone(),
            seen: None,
        }
    }
}

/// Sees each change at most once (the newest; earlier ones are skipped).
pub struct WatchReader<T> {
    watch: Watch<T>,
    seen: Option<u64>,
}

impl<T> Clone for WatchReader<T> {
    fn clone(&self) -> Self {
        WatchReader {
            watch: self.watch.clone(),
            seen: self.seen,
        }
    }
}

impl<T: Send + Sync> WatchReader<T> {
    /// The value when it changed since the last call: one atomic load when
    /// it did not.
    pub fn changed(&mut self) -> Option<Arc<T>> {
        let v = self.watch.version();
        if self.seen == Some(v) {
            return None;
        }
        let (val, version) = self.watch.get_versioned();
        self.seen = Some(version);
        Some(val)
    }

    /// The version last given out.
    pub fn seen(&self) -> Option<u64> {
        self.seen
    }

    pub fn get(&self) -> Arc<T> {
        self.watch.get()
    }
}

/// The newest picture of a stream: the decoder sets, the GUI takes it when
/// it is newer than the one shown (one texture upload per paint).
pub struct FrameSlot<F>(Watch<Option<Arc<F>>>);

impl<F> Clone for FrameSlot<F> {
    fn clone(&self) -> Self {
        FrameSlot(self.0.clone())
    }
}

impl<F: Send + Sync> FrameSlot<F> {
    pub fn new(repaint: Option<Repaint>) -> Self {
        FrameSlot(Watch::new(None, repaint))
    }

    /// A new picture; returns its number.
    pub fn set(&self, frame: F) -> u64 {
        self.0.set(Some(Arc::new(frame)))
    }

    /// The newest picture when its number is above `*shown` (then updated).
    pub fn take_if_newer(&self, shown: &mut u64) -> Option<Arc<F>> {
        if self.0.version() <= *shown {
            return None;
        }
        let (f, version) = self.0.get_versioned();
        *shown = version;
        (*f).clone()
    }

    /// The newest picture, whatever was shown.
    pub fn latest(&self) -> Option<Arc<F>> {
        (*self.0.get()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_see_the_newest_once() {
        let w = Watch::new(0u32, None);
        let mut r = w.reader();
        assert_eq!(*r.changed().unwrap(), 0);
        assert!(r.changed().is_none());
        w.set(1);
        w.set(2);
        assert_eq!(*r.changed().unwrap(), 2);
        assert_eq!(r.seen(), Some(2));
        assert!(r.changed().is_none());
        assert_eq!(w.update(|v| v + 10), 3);
        assert_eq!(*w.get(), 12);
        assert_eq!(*r.changed().unwrap(), 12);
    }

    #[test]
    fn changes_ask_for_a_frame() {
        let rp = Repaint::none();
        let w = Snapshot::new(String::new(), Some(rp.clone()));
        w.set("a".into());
        w.set("b".into());
        assert_eq!(rp.wakes(), 1);
        rp.frame_start();
        w.update(|s| format!("{s}c"));
        assert_eq!(rp.wakes(), 2);
        assert_eq!(*w.get(), "bc");
    }

    #[test]
    fn frame_slot_newest_wins() {
        let s = FrameSlot::new(None);
        let mut shown = 0;
        assert!(s.take_if_newer(&mut shown).is_none());
        s.set("a");
        s.set("b");
        assert_eq!(*s.take_if_newer(&mut shown).unwrap(), "b");
        assert!(s.take_if_newer(&mut shown).is_none());
        assert_eq!(*s.latest().unwrap(), "b");
        s.set("c");
        assert_eq!(*s.take_if_newer(&mut shown).unwrap(), "c");
        assert_eq!(shown, 3);
    }
}
