//! Review net-7 R7-5: the process-wide test overrides (the host's network,
//! a probe's answer) are guarded at run time, not by a scan of the sources:
//! setting one without holding the test binary's serialising lock on this
//! thread panics. (Round 6's source scan only saw one statement shape.)
use axross_android_buddy::hostnet::{self, Turn};
use axross_android_buddy::tlsprobe;

fn panics(f: impl FnOnce() + Send + 'static) -> bool {
    std::thread::spawn(f).join().is_err()
}

#[test]
fn an_override_without_the_lock_panics() {
    assert!(panics(|| hostnet::set_override(None)));
    assert!(panics(|| tlsprobe::set_override("192.0.2.1:1", None)));
    assert!(panics(|| tlsprobe::set_override_sequence(
        "192.0.2.1:1",
        vec![]
    )));
}

#[test]
fn an_override_under_the_lock_is_accepted() {
    assert!(!panics(|| {
        let _t = Turn::exclusive();
        hostnet::set_override(None);
        tlsprobe::set_override("192.0.2.1:1", None);
        tlsprobe::set_override_sequence("192.0.2.1:1", vec![]);
    }));
}

#[test]
fn the_lock_of_another_thread_does_not_count() {
    // (the token belongs to the thread that took the lock)
    let _t = Turn::exclusive();
    assert!(panics(|| hostnet::set_override(None)));
}

#[test]
fn the_turn_ends_with_its_guard() {
    assert!(!panics(|| {
        let t = Turn::exclusive();
        hostnet::set_override(None);
        drop(t);
    }));
    assert!(panics(|| {
        drop(Turn::exclusive());
        hostnet::set_override(None);
    }));
}

/// Review net-8 R8-8: a `Turn` is the lock itself, not a token: two
/// exclusive ones are never alive at once, and shared ones wait for an
/// exclusive one.
#[test]
fn a_turn_is_the_real_lock() {
    use std::sync::atomic::{AtomicU32, Ordering};
    static INSIDE: AtomicU32 = AtomicU32::new(0);
    static MAX: AtomicU32 = AtomicU32::new(0);
    static SHARED_SAW_EXCLUSIVE: AtomicU32 = AtomicU32::new(0);
    let mut hs = Vec::new();
    for i in 0..6 {
        hs.push(std::thread::spawn(move || {
            if i % 3 == 2 {
                let _t = Turn::shared();
                if INSIDE.load(Ordering::SeqCst) != 0 {
                    SHARED_SAW_EXCLUSIVE.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            } else {
                let _t = Turn::exclusive();
                let n = INSIDE.fetch_add(1, Ordering::SeqCst) + 1;
                MAX.fetch_max(n, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(30));
                INSIDE.fetch_sub(1, Ordering::SeqCst);
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(MAX.load(Ordering::SeqCst), 1, "two exclusive turns at once");
    assert_eq!(
        SHARED_SAW_EXCLUSIVE.load(Ordering::SeqCst),
        0,
        "a shared turn ran inside an exclusive one"
    );
}

/// Review net-9 R8-8: where an override is written the holder must be the
/// exclusive one; a shared holder does not pass, a shared turn nested in an
/// exclusive one does (the exclusive lock is the thread's).
#[test]
fn a_shared_holder_may_not_write_an_override() {
    assert!(panics(|| {
        let _t = Turn::shared();
        hostnet::set_override(None);
    }));
    assert!(panics(|| {
        let _t = Turn::shared();
        tlsprobe::set_override("192.0.2.1:1", None);
    }));
    assert!(panics(|| {
        let _t = Turn::shared();
        tlsprobe::set_override_sequence("192.0.2.1:1", vec![]);
    }));
    assert!(!panics(|| {
        let _x = Turn::exclusive();
        let _s = Turn::shared();
        hostnet::set_override(None);
    }));
}

#[test]
fn nested_turns_do_not_deadlock_and_release_with_the_last() {
    let a = Turn::exclusive();
    let b = Turn::shared();
    drop(a);
    hostnet::set_override(None);
    drop(b);
    assert!(panics(|| hostnet::set_override(None)));
    // (the lock is free again)
    let _t = Turn::exclusive();
}
