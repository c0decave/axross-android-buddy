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
        let _t = Turn::hold();
        hostnet::set_override(None);
        tlsprobe::set_override("192.0.2.1:1", None);
        tlsprobe::set_override_sequence("192.0.2.1:1", vec![]);
    }));
}

#[test]
fn the_lock_of_another_thread_does_not_count() {
    // (the token belongs to the thread that took the lock)
    let _t = Turn::hold();
    assert!(panics(|| hostnet::set_override(None)));
}

#[test]
fn the_turn_ends_with_its_guard() {
    assert!(!panics(|| {
        let t = Turn::hold();
        hostnet::set_override(None);
        drop(t);
    }));
    assert!(panics(|| {
        drop(Turn::hold());
        hostnet::set_override(None);
    }));
}
