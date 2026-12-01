//! The repaint throttle: however many workers ask, the GUI's context is
//! woken at most once per frame (each wake takes egui's context lock).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone)]
pub struct Repaint(Arc<Inner>);

struct Inner {
    pending: AtomicBool,
    wakes: AtomicU64,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for Repaint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repaint")
            .field("pending", &self.0.pending.load(Ordering::Relaxed))
            .field("wakes", &self.wakes())
            .finish()
    }
}

impl Repaint {
    /// `wake` is the GUI's `ctx.request_repaint()`: it must not block.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Repaint {
        Repaint(Arc::new(Inner {
            pending: AtomicBool::new(false),
            wakes: AtomicU64::new(0),
            wake: Box::new(wake),
        }))
    }

    /// One that wakes nothing (tests, headless use).
    pub fn none() -> Repaint {
        Repaint::new(|| {})
    }

    /// Asks for a frame: wakes the GUI only when no wake is pending.
    pub fn request(&self) {
        if !self.0.pending.swap(true, Ordering::AcqRel) {
            self.0.wakes.fetch_add(1, Ordering::Relaxed);
            (self.0.wake)();
        }
    }

    /// The GUI, at the start of each frame: later requests wake again.
    pub fn frame_start(&self) {
        self.0.pending.store(false, Ordering::Release);
    }

    /// How often the GUI was woken.
    pub fn wakes(&self) -> u64 {
        self.0.wakes.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_wake_per_frame() {
        let n = Arc::new(AtomicU64::new(0));
        let k = n.clone();
        let r = Repaint::new(move || {
            k.fetch_add(1, Ordering::SeqCst);
        });
        for _ in 0..100 {
            r.request();
        }
        assert_eq!(n.load(Ordering::SeqCst), 1);
        r.frame_start();
        r.clone().request();
        r.request();
        assert_eq!(n.load(Ordering::SeqCst), 2);
        assert_eq!(r.wakes(), 2);
    }
}
