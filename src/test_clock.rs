//! The clock of the timing unit tests: this thread's CPU time (the wall
//! clock where there is no such clock). A busy machine's waits are not
//! the code's own cost (review net-11 R11-2; the integration tests share
//! tests/common/mod.rs).

use std::time::Duration;

pub(crate) fn thread_cpu() -> Duration {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec to write into, a clock id libc defines
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
            return Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32);
        }
    }
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}
