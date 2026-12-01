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

/// The lines of one job of ci.yml (from its "  name:" to the next job).
fn ci_job(name: &str) -> String {
    let ci = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/.github/workflows/ci.yml"
    ))
    .unwrap();
    let mut out = String::new();
    let mut inside = false;
    for l in ci.lines() {
        let job_header =
            l.starts_with("  ") && !l.starts_with("   ") && l.trim_end().ends_with(':');
        if job_header {
            inside = l.trim() == format!("{name}:");
        }
        if inside {
            out.push_str(l);
            out.push('\n');
        }
    }
    assert!(!out.is_empty(), "no job {name} in ci.yml");
    out
}

/// Review 3, N3-L1: the release gate builds (build scripts, proc macros)
/// only after the supply-chain gate passed.
#[test]
fn ci_the_release_gate_waits_for_the_supply_chain_gate() {
    let job = ci_job("release-gate");
    assert!(
        job.lines()
            .any(|l| l.trim_start().starts_with("needs:") && l.contains("supply-chain")),
        "{job}"
    );
}

/// Review 3, N3-L2: the binaries a tag publishes are built with the release
/// feature (so never unpinned), and only after the release gate.
#[test]
fn ci_tag_builds_are_release_builds_after_the_gate() {
    let job = ci_job("test");
    assert!(
        job.lines()
            .any(|l| l.trim_start().starts_with("needs:") && l.contains("release-gate")),
        "{job}"
    );
    let build = job
        .lines()
        .find(|l| l.contains("cargo build --release"))
        .expect("a release build");
    assert!(
        build.contains("--features release") && build.contains("refs/tags/"),
        "{build}"
    );
}
