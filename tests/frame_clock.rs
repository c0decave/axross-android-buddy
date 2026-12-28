//! Review net-11 R11-2: the frame clock of the freeze tests tells a busy
//! machine from a frozen window. A frame that sleeps (blocked) or burns
//! CPU fails; the same frame on a machine with every CPU taken does not.
#![cfg(unix)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::{FrameClock, frame};

const CPU_MAX: Duration = Duration::from_millis(50);

fn panics_with(f: impl FnOnce() + Send + 'static, word: &str) -> bool {
    match std::thread::spawn(f).join() {
        Ok(()) => false,
        Err(e) => {
            let m = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            m.contains(word)
        }
    }
}

/// CPU time of work worth `ms` of this thread's CPU.
fn burn(ms: u64) {
    let c = common::thread_cpu();
    let mut x = 0u64;
    while common::thread_cpu() - c < Duration::from_millis(ms) {
        x = x.wrapping_add(std::hint::black_box(1));
    }
    std::hint::black_box(x);
}

#[test]
fn a_sleeping_frame_is_blocked() {
    assert!(panics_with(
        || {
            frame("sleep", CPU_MAX, || {
                std::thread::sleep(Duration::from_millis(300))
            });
        },
        "was blocked"
    ));
}

#[test]
fn a_computing_frame_uses_too_much_cpu() {
    assert!(panics_with(
        || {
            frame("busy", CPU_MAX, || burn(300));
        },
        "too much CPU"
    ));
}

#[test]
fn a_quiet_frame_passes() {
    frame("quiet", CPU_MAX, || burn(5));
}

/// Load alone: far more busy threads than CPUs. The frame's wall time
/// grows (it waits for a CPU); its CPU and blocked time do not.
#[test]
fn a_loaded_machine_alone_does_not_fail_a_frame() {
    let stop = Arc::new(AtomicBool::new(false));
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()) * 12;
    let busy: Vec<_> = (0..n)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut x = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    x = x.wrapping_add(std::hint::black_box(1));
                }
                x
            })
        })
        .collect();
    let mut worst_wall = Duration::ZERO;
    let t = Instant::now();
    let mut frames = 0;
    while t.elapsed() < Duration::from_secs(3) {
        let (_, f) = frame("under load", CPU_MAX, || burn(5));
        worst_wall = worst_wall.max(f.wall);
        frames += 1;
    }
    stop.store(true, Ordering::Relaxed);
    for b in busy {
        let _ = b.join();
    }
    assert!(frames > 3);
    eprintln!("worst wall under load: {worst_wall:?}");
}

#[test]
fn a_stall_under_load_is_still_blocked() {
    let stop = Arc::new(AtomicBool::new(false));
    let busy: Vec<_> = (0..16)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::black_box(0);
                }
            })
        })
        .collect();
    let blocked = panics_with(
        || {
            frame("sleep under load", CPU_MAX, || {
                std::thread::sleep(Duration::from_millis(400))
            });
        },
        "was blocked",
    );
    stop.store(true, Ordering::Relaxed);
    for b in busy {
        let _ = b.join();
    }
    assert!(blocked);
}

#[test]
fn schedstat_is_read_and_the_fallback_scales() {
    assert_eq!(
        common::parse_schedstat("1500 2500000 7\n"),
        Some((
            Duration::from_nanos(1500),
            Duration::from_millis(2) + Duration::from_micros(500)
        ))
    );
    assert_eq!(common::parse_schedstat("x y"), None);
    // where the system gives no run queue time, a frame's CPU is allowed
    // its machine factor of wall time and no more
    let (w, c) = common::unloaded(Duration::from_millis(80), Duration::from_millis(10), None);
    assert_eq!(c, Duration::from_millis(10));
    assert!(w <= Duration::from_millis(80));
    let c = FrameClock::start();
    let fr = c.stop();
    assert!(fr.blocked <= fr.wall);
}
