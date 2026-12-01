//! The cancel token (`buddy_adb::ctl`, std only) seen from this runtime,
//! plus a waiter that takes part in `select!`.

use crossbeam_channel::{Receiver, bounded};

pub use buddy_adb::ctl::{
    Cancel as CancelToken, CancelReason, HookGuard, Scope, current_scope, with_scope,
};

use buddy_adb::Cancel;

/// A receiver that becomes ready (disconnected) when the token is
/// cancelled: `recv(w.rx())` in a `select!` wakes at once.
pub struct Waiter {
    rx: Receiver<()>,
    _hook: HookGuard,
}

impl Waiter {
    pub fn rx(&self) -> &Receiver<()> {
        &self.rx
    }
}

/// A waiter for `cancel` (ready at once when it already is cancelled).
pub fn waiter(cancel: &Cancel) -> Waiter {
    let (tx, rx) = bounded::<()>(0);
    let hook = cancel.on_cancel(move || drop(tx));
    Waiter { rx, _hook: hook }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_waiter_wakes_on_cancel() {
        let c = Cancel::new();
        let w = waiter(&c);
        assert!(matches!(
            w.rx().recv_timeout(Duration::from_millis(20)),
            Err(crossbeam_channel::RecvTimeoutError::Timeout)
        ));
        let c2 = c.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            c2.cancel();
        });
        crossbeam_channel::select! {
            recv(w.rx()) -> r => assert!(r.is_err()),
            default(Duration::from_secs(10)) => panic!("not woken"),
        }
        t.join().unwrap();
        // (already cancelled: ready at once)
        let late = waiter(&c);
        assert!(late.rx().try_recv().is_err());
        assert!(matches!(
            late.rx().try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        ));
    }
}
