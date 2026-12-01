//! Incremental output (shell, logcat): a bounded queue with a byte budget
//! and a policy for when it is full, chosen per stream.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use buddy_adb::Cancel;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};

use crate::repaint::Repaint;

/// What a full pipe does with the next item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// The sender waits, in slices that watch its cancel (logcat, shell).
    Block,
    /// The oldest waiting items are let go (notices).
    DropOldest,
    /// The new item is let go.
    DropNewest,
    /// The pipe ends: the receiver sees it closed after what is queued.
    Close,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PipeError {
    /// The receiver is gone, or the pipe was closed (by [`Overflow::Close`]).
    Closed,
    /// The sender's cancel was set while it waited.
    Cancelled,
}

struct Shared {
    bytes: AtomicUsize,
    cap_items: usize,
    cap_bytes: usize,
    policy: Overflow,
    dropped: AtomicU64,
    closed: AtomicBool,
    repaint: Option<Repaint>,
}

impl Shared {
    /// Whether `n` more bytes would not fit (a single item larger than the
    /// budget fits an empty pipe: else it could never pass).
    fn full(&self, len: usize, n: usize) -> bool {
        let b = self.bytes.load(Ordering::Acquire);
        len >= self.cap_items || (b > 0 && b + n > self.cap_bytes)
    }
}

pub struct PipeTx<T> {
    tx: Sender<(T, usize)>,
    /// (for DropOldest: the sender takes the oldest out itself)
    rx: Receiver<(T, usize)>,
    sh: Arc<Shared>,
}

impl<T> Clone for PipeTx<T> {
    fn clone(&self) -> Self {
        PipeTx {
            tx: self.tx.clone(),
            rx: self.rx.clone(),
            sh: self.sh.clone(),
        }
    }
}

pub struct PipeRx<T> {
    rx: Receiver<(T, usize)>,
    sh: Arc<Shared>,
}

impl<T> Drop for PipeRx<T> {
    fn drop(&mut self) {
        self.sh.closed.store(true, Ordering::Release);
    }
}

/// A pipe of at most `cap_items` items and `cap_bytes` bytes.
pub fn pipe<T>(
    cap_items: usize,
    cap_bytes: usize,
    policy: Overflow,
    repaint: Option<Repaint>,
) -> (PipeTx<T>, PipeRx<T>) {
    let cap_items = cap_items.max(1);
    let (tx, rx) = bounded(cap_items);
    let sh = Arc::new(Shared {
        bytes: AtomicUsize::new(0),
        cap_items,
        cap_bytes,
        policy,
        dropped: AtomicU64::new(0),
        closed: AtomicBool::new(false),
        repaint,
    });
    (
        PipeTx {
            tx,
            rx: rx.clone(),
            sh: sh.clone(),
        },
        PipeRx { rx, sh },
    )
}

/// The slice a blocked sender waits before it looks at its cancel again.
const SLICE: Duration = Duration::from_millis(20);

impl<T> PipeTx<T> {
    /// Sends `v` (weighing `bytes`) by the pipe's policy: Ok(true) queued,
    /// Ok(false) let go (DropNewest). A `Block` pipe waits for room and
    /// must not be used on the GUI thread.
    pub fn send(&self, v: T, bytes: usize, cancel: &Cancel) -> Result<bool, PipeError> {
        let sh = &self.sh;
        let mut item = (v, bytes);
        loop {
            if sh.closed.load(Ordering::Acquire) {
                return Err(PipeError::Closed);
            }
            if sh.full(self.tx.len(), bytes) {
                match sh.policy {
                    Overflow::Block => {
                        buddy_adb::guard::assert_worker();
                        if cancel.is_cancelled() {
                            return Err(PipeError::Cancelled);
                        }
                        std::thread::sleep(SLICE);
                        continue;
                    }
                    Overflow::DropNewest => {
                        sh.dropped.fetch_add(1, Ordering::Relaxed);
                        return Ok(false);
                    }
                    Overflow::DropOldest => {
                        // (none: the receiver took it meanwhile)
                        if let Ok((_, b)) = self.rx.try_recv() {
                            sh.bytes.fetch_sub(b, Ordering::AcqRel);
                            sh.dropped.fetch_add(1, Ordering::Relaxed);
                        }
                        continue;
                    }
                    Overflow::Close => {
                        sh.closed.store(true, Ordering::Release);
                        return Err(PipeError::Closed);
                    }
                }
            }
            sh.bytes.fetch_add(bytes, Ordering::AcqRel);
            match self.tx.try_send(item) {
                Ok(()) => {
                    if let Some(r) = &sh.repaint {
                        r.request();
                    }
                    return Ok(true);
                }
                Err(TrySendError::Full(back)) => {
                    // (another sender filled it first: try again)
                    sh.bytes.fetch_sub(bytes, Ordering::AcqRel);
                    item = back;
                    if sh.policy == Overflow::Block {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Err(TrySendError::Disconnected(_)) => {
                    sh.bytes.fetch_sub(bytes, Ordering::AcqRel);
                    return Err(PipeError::Closed);
                }
            }
        }
    }

    /// Items let go so far.
    pub fn dropped(&self) -> u64 {
        self.sh.dropped.load(Ordering::Relaxed)
    }

    /// Ends the pipe: the receiver sees it closed after what is queued.
    pub fn close(&self) {
        self.sh.closed.store(true, Ordering::Release);
    }
}

impl<T> PipeRx<T> {
    /// The next item, never waiting (GUI-safe).
    pub fn try_recv(&self) -> Option<T> {
        let (v, b) = self.rx.try_recv().ok()?;
        self.sh.bytes.fetch_sub(b, Ordering::AcqRel);
        Some(v)
    }

    /// The next item within `d` (a worker's call).
    pub fn recv_timeout(&self, d: Duration) -> Option<T> {
        buddy_adb::guard::assert_worker();
        match self.rx.recv_timeout(d) {
            Ok((v, b)) => {
                self.sh.bytes.fetch_sub(b, Ordering::AcqRel);
                Some(v)
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }

    /// Closed and drained: nothing more will come.
    pub fn is_finished(&self) -> bool {
        self.rx.is_empty() && self.sh.closed.load(Ordering::Acquire)
    }

    pub fn len(&self) -> usize {
        self.rx.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rx.is_empty()
    }

    /// Bytes waiting.
    pub fn bytes(&self) -> usize {
        self.sh.bytes.load(Ordering::Acquire)
    }

    pub fn dropped(&self) -> u64 {
        self.sh.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_oldest_keeps_the_newest() {
        let (tx, rx) = pipe(3, usize::MAX, Overflow::DropOldest, None);
        let c = Cancel::new();
        for i in 0..10 {
            assert_eq!(tx.send(i, 1, &c), Ok(true));
        }
        assert_eq!(tx.dropped(), 7);
        let got: Vec<_> = std::iter::from_fn(|| rx.try_recv()).collect();
        assert_eq!(got, vec![7, 8, 9]);
        assert_eq!(rx.bytes(), 0);
    }

    #[test]
    fn drop_newest_and_the_byte_budget() {
        let (tx, rx) = pipe(100, 10, Overflow::DropNewest, None);
        let c = Cancel::new();
        assert_eq!(tx.send("a", 6, &c), Ok(true));
        assert_eq!(tx.send("b", 6, &c), Ok(false));
        assert_eq!(tx.send("c", 4, &c), Ok(true));
        assert_eq!(rx.bytes(), 10);
        assert_eq!(rx.try_recv(), Some("a"));
        assert_eq!(tx.send("d", 6, &c), Ok(true));
        assert_eq!(rx.dropped(), 1);
        // (one item over the whole budget passes an empty pipe)
        let (tx, rx) = pipe(4, 10, Overflow::DropNewest, None);
        assert_eq!(tx.send("big", 100, &c), Ok(true));
        assert_eq!(rx.try_recv(), Some("big"));
    }

    #[test]
    fn close_on_overflow_ends_after_the_queue() {
        let (tx, rx) = pipe(2, usize::MAX, Overflow::Close, None);
        let c = Cancel::new();
        tx.send(1, 0, &c).unwrap();
        tx.send(2, 0, &c).unwrap();
        assert_eq!(tx.send(3, 0, &c), Err(PipeError::Closed));
        assert!(!rx.is_finished());
        assert_eq!(rx.try_recv(), Some(1));
        assert_eq!(rx.try_recv(), Some(2));
        assert!(rx.is_finished());
    }

    #[test]
    fn block_waits_for_room_and_watches_its_cancel() {
        let (tx, rx) = pipe(1, usize::MAX, Overflow::Block, None);
        let c = Cancel::new();
        tx.send(1, 0, &c).unwrap();
        let tx2 = tx.clone();
        let c2 = c.clone();
        let t = std::thread::spawn(move || tx2.send(2, 0, &c2));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(rx.try_recv(), Some(1));
        assert_eq!(t.join().unwrap(), Ok(true));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Some(2));
        // full, then cancelled: the sender gives up
        tx.send(3, 0, &c).unwrap();
        let c3 = c.clone();
        let t = std::thread::spawn(move || tx.send(4, 0, &c3));
        std::thread::sleep(Duration::from_millis(50));
        c.cancel();
        assert_eq!(t.join().unwrap(), Err(PipeError::Cancelled));
        // the receiver gone: closed
        drop(rx);
    }

    #[test]
    fn a_gone_receiver_closes_the_pipe() {
        let (tx, rx) = pipe::<u8>(4, usize::MAX, Overflow::DropOldest, None);
        drop(rx);
        assert_eq!(tx.send(1, 0, &Cancel::new()), Err(PipeError::Closed));
    }
}
