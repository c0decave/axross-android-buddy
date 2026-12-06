//! (review 020-robustness I4) Jobs::spawn_or: a job that panics, or is
//! never run, runs its abort callback - a feature's busy flag is never left
//! set for the rest of the run; a job that ends normally does not.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axross_android_buddy::jobs::Jobs;

/// How many times the expected time a wait may take before it fails (as
/// tests/gui.rs's WAIT_SLACK: a busy runner - macOS CI, release run
/// 47712681013 - is slow, the program at fault nowhere).
const WAIT_SLACK: u32 = 4;

fn until(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    let limit = Duration::from_secs(10) * WAIT_SLACK;
    while !f() {
        assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_panicking_job_runs_its_abort_and_a_normal_one_does_not() {
    let ctx = egui::Context::default();
    let (jobs, _events) = Jobs::new(&ctx);
    let (ran, aborted) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    // a job that panics in its own code
    {
        let a = aborted.clone();
        jobs.spawn_or(
            "rcs",
            |_| panic!("a bug in the job"),
            move |_| {
                a.fetch_add(1, Ordering::SeqCst);
            },
        );
    }
    until("the abort ran", || aborted.load(Ordering::SeqCst) == 1);
    // a job that the runtime stops before it runs (its fault hook)
    jobs.panic_next_spawn("backup");
    {
        let (r, a) = (ran.clone(), aborted.clone());
        jobs.spawn_or(
            "backup",
            move |_| {
                r.fetch_add(1, Ordering::SeqCst);
            },
            move |_| {
                a.fetch_add(1, Ordering::SeqCst);
            },
        );
    }
    until("the second abort ran", || {
        aborted.load(Ordering::SeqCst) == 2
    });
    // a job that ends normally
    {
        let (r, a) = (ran.clone(), aborted.clone());
        jobs.spawn_or(
            "wifi-reconnect",
            move |_| {
                r.fetch_add(1, Ordering::SeqCst);
            },
            move |_| {
                a.fetch_add(10, Ordering::SeqCst);
            },
        );
    }
    until("the normal job ran", || ran.load(Ordering::SeqCst) >= 1);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        aborted.load(Ordering::SeqCst),
        2,
        "no abort for a normal end"
    );
    jobs.begin_shutdown();
}
