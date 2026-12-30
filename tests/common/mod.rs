//! The frame clock the GUI-freeze tests share (review net-11 R11-2).
//!
//! A frame of the window must never block or burn: that is the freeze
//! rule. Its wall time says nothing of that on a busy machine - the thread
//! may wait in the run queue for a CPU while another agent's build runs.
//! So a frame is measured as
//!
//! * `cpu`: the thread's own CPU time (what the frame computed),
//! * `runq`: the time the thread waited for a CPU (load: not the frame's),
//! * `blocked`: wall - cpu - runq (it slept, waited for a lock, did I/O).
//!
//! The rule is `cpu < limit` and `blocked < BLOCKED_MAX`; the wall time is
//! printed, and only a very generous catch-all ([`WALL_CATCH_ALL`]) uses
//! it. Linux reads the run queue wait from `/proc/thread-self/schedstat`;
//! elsewhere the wall time a CPU-bound thread takes per CPU second is
//! measured once (a short spin) and the frame's CPU is allowed that much
//! wall time before the rest counts as blocked.
#![allow(dead_code)]

#[allow(dead_code)]
pub mod reach;

use std::time::{Duration, Instant};

/// The most a frame may be blocked (sleeping, waiting for a lock, I/O).
/// (the harness itself waits up to about 100 ms in some frames, and a machine
/// with a dozen CPU-bound processes per CPU adds up to 100 ms more by waking
/// the threads the frame waits for late.)
pub const BLOCKED_MAX: Duration = Duration::from_millis(300);
/// Wall time that is a stall on any machine.
pub const WALL_CATCH_ALL: Duration = Duration::from_secs(10);

/// CPU time of this thread (the wall clock where there is no such clock).
pub fn thread_cpu() -> Duration {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec to write into, a clock id libc defines
        let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        if r == 0 {
            return Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32);
        }
    }
    wall_clock()
}

fn wall_clock() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

/// This thread's wait for a CPU so far (`/proc/thread-self/schedstat`,
/// second field), when the system says it.
pub fn thread_runq() -> Option<Duration> {
    let s = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    parse_schedstat(&s).map(|(_, q)| q)
}

/// (CPU ns, run queue wait ns) of a schedstat line.
pub fn parse_schedstat(s: &str) -> Option<(Duration, Duration)> {
    let mut f = s.split_whitespace();
    let cpu: u64 = f.next()?.parse().ok()?;
    let runq: u64 = f.next()?.parse().ok()?;
    Some((Duration::from_nanos(cpu), Duration::from_nanos(runq)))
}

/// Wall time per CPU second of a CPU-bound thread right now (1 on an idle
/// machine, 4 with three others competing), measured once per process.
fn spin_factor() -> f64 {
    static F: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *F.get_or_init(|| {
        let (w, c) = (Instant::now(), thread_cpu());
        let mut x = 0u64;
        while w.elapsed() < Duration::from_millis(20) {
            x = x.wrapping_add(std::hint::black_box(1));
        }
        std::hint::black_box(x);
        let cpu = thread_cpu().saturating_sub(c).as_secs_f64();
        let wall = w.elapsed().as_secs_f64();
        if cpu <= 0.0 {
            1.0
        } else {
            (wall / cpu).clamp(1.0, 20.0)
        }
    })
}

/// How long the thread waited for a CPU since `rq0` was read: from the
/// system where it says, else what the frame's CPU would wait on this
/// machine (the spin's factor).
fn queued(rq0: Option<Duration>, cpu: Duration) -> Duration {
    match (rq0, thread_runq()) {
        (Some(a), Some(b)) => b.saturating_sub(a),
        _ => cpu.mul_f64(spin_factor() - 1.0),
    }
}

/// The wall time of a frame without the time it waited for a CPU (what a
/// loaded machine adds and the frame is not at fault for), and its CPU.
/// `rq0` is [`thread_runq`] from the frame's start.
pub fn unloaded(wall: Duration, cpu: Duration, rq0: Option<Duration>) -> (Duration, Duration) {
    (wall.saturating_sub(queued(rq0, cpu)), cpu)
}

/// [`unloaded`] with the pair the other way round: (cpu, wall).
pub fn unloaded_swapped(
    wall: Duration,
    cpu: Duration,
    rq0: Option<Duration>,
) -> (Duration, Duration) {
    let (w, c) = unloaded(wall, cpu, rq0);
    (c, w)
}

/// A frame being measured.
pub struct FrameClock {
    wall: Instant,
    cpu: Duration,
    runq: Option<Duration>,
}

/// What a frame took.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub wall: Duration,
    pub cpu: Duration,
    /// The wait for a CPU.
    pub runq: Duration,
    /// Slept, waited for a lock or I/O: the freeze.
    pub blocked: Duration,
}

impl FrameClock {
    pub fn start() -> FrameClock {
        FrameClock {
            runq: thread_runq(),
            cpu: thread_cpu(),
            wall: Instant::now(),
        }
    }

    pub fn stop(self) -> Frame {
        let wall = self.wall.elapsed();
        let cpu = thread_cpu().saturating_sub(self.cpu);
        let runq = queued(self.runq, cpu);
        Frame {
            wall,
            cpu,
            runq,
            blocked: wall.saturating_sub(cpu).saturating_sub(runq),
        }
    }
}

impl Frame {
    /// The freeze rule: the CPU first (so a failure shows every number),
    /// then the blocked time, then the catch-all wall time.
    pub fn check(&self, what: &str, cpu_max: Duration) {
        let all = format!(
            "{what}: wall {:?} = cpu {:?} + run queue {:?} + blocked {:?}",
            self.wall, self.cpu, self.runq, self.blocked
        );
        assert!(
            self.cpu < cpu_max,
            "a frame used too much CPU ({cpu_max:?} allowed): {all}"
        );
        assert!(
            self.blocked < BLOCKED_MAX,
            "a frame was blocked ({BLOCKED_MAX:?} allowed): {all}"
        );
        assert!(self.wall < WALL_CATCH_ALL, "a frame stalled: {all}");
    }
}

/// Runs `f` as one frame and checks it.
pub fn frame<R>(what: &str, cpu_max: Duration, f: impl FnOnce() -> R) -> (R, Frame) {
    let c = FrameClock::start();
    let r = f();
    let fr = c.stop();
    fr.check(what, cpu_max);
    (r, fr)
}

/// A drop-in for `Instant` where a test times one frame against a wall
/// budget: `elapsed()` is the wall time without the time this thread
/// waited for a CPU (a busy machine's, not the frame's).
pub struct Wall {
    at: Instant,
    cpu: Duration,
    runq: Option<Duration>,
}

impl Wall {
    pub fn now() -> Wall {
        Wall {
            runq: thread_runq(),
            cpu: thread_cpu(),
            at: Instant::now(),
        }
    }

    pub fn elapsed(&self) -> Duration {
        let wall = self.at.elapsed();
        unloaded(wall, thread_cpu().saturating_sub(self.cpu), self.runq).0
    }
}
