//! The release gate (review 2, N-M4): the companion release the live view
//! needs must have a pinned digest before the buddy is released. With the
//! `release` feature (a release build) this test fails while it has none,
//! as does the build itself (src/lib.rs); without it, it says so.

use buddy_companion::setup::{NEEDED_RELEASE, PINNED, pinned};

#[test]
fn the_gate_reads_the_pins() {
    assert!(pinned("0.1.3"));
    assert!(!pinned("9.9.9"));
    assert!(
        PINNED
            .iter()
            .all(|(_, d)| d.len() == 64 && d.bytes().all(|c| c.is_ascii_hexdigit()))
    );
}

#[test]
fn the_companion_the_live_view_needs_is_pinned_for_a_release() {
    let ok = pinned(NEEDED_RELEASE);
    if cfg!(feature = "release") || std::env::var("BUDDY_RELEASE_GATE").as_deref() == Ok("1") {
        assert!(ok, "companion {NEEDED_RELEASE} is not pinned: no release");
    } else if !ok {
        eprintln!(
            "release gate: companion {NEEDED_RELEASE} is not pinned yet - a release is refused"
        );
    }
}

/// Review 2, N-L9: the tests' "any companion" switch is off in a release.
#[test]
fn the_tests_trust_switch_is_debug_only() {
    // SAFETY: this test binary reads the variable nowhere else
    unsafe { std::env::set_var("BUDDY_COMPANION_UNPINNED", "1") };
    assert_eq!(
        buddy_companion::setup::test_unpinned(),
        cfg!(debug_assertions)
    );
}
