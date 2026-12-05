//! The computer's local time (Messages' times, DESIGN.md: 24 h, local,
//! the UTC one hover away). On Unix the C library's `localtime_r` gives
//! the offset of any moment (summer time included); it reads the time
//! zone's file once, so that first call is made on a worker at the start
//! ([`start`]) and the GUI asks only after it. On Windows kernel32's
//! `GetTimeZoneInformation` gives the zone's offset now (its summer time
//! as it is today: older times may be an hour off around a change; the
//! UTC time is on hover).

use std::sync::atomic::{AtomicBool, Ordering};

static READY: AtomicBool = AtomicBool::new(false);

/// The offset from UTC (seconds) at the moment `utc` (seconds since 1970):
/// 0 until the zone is read, and where it can't be.
pub fn offset(utc: i64) -> i64 {
    if !READY.load(Ordering::Acquire) {
        return 0;
    }
    zone_offset(utc).unwrap_or(0)
}

/// Whether local times are shown (else UTC).
pub fn local() -> bool {
    READY.load(Ordering::Acquire) && zone_offset(0).is_some()
}

#[cfg(unix)]
fn zone_offset(utc: i64) -> Option<i64> {
    // (time_t is 32 bits on some systems: a moment past it has no zone)
    #[allow(clippy::useless_conversion)]
    let t: libc::time_t = utc.try_into().ok()?;
    // SAFETY: localtime_r writes only the tm we own; t is a valid time_t
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() {
        return None;
    }
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "android"
    ))]
    {
        Some(tm.tm_gmtoff as i64)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "android"
    )))]
    {
        None
    }
}

#[cfg(windows)]
fn zone_offset(_utc: i64) -> Option<i64> {
    // (fields Windows writes and the program does not read)
    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SystemTime {
        w: [u16; 8],
    }
    #[allow(dead_code)]
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTimeZoneInformation(info: *mut TimeZoneInformation) -> u32;
    }
    let mut info = TimeZoneInformation {
        bias: 0,
        standard_name: [0; 32],
        standard_date: SystemTime { w: [0; 8] },
        standard_bias: 0,
        daylight_name: [0; 32],
        daylight_date: SystemTime { w: [0; 8] },
        daylight_bias: 0,
    };
    // SAFETY: a plain Win32 call writing the struct we own (its layout is
    // TIME_ZONE_INFORMATION's)
    let r = unsafe { GetTimeZoneInformation(&mut info) };
    let bias = match r {
        // (TIME_ZONE_ID_UNKNOWN, _STANDARD, _DAYLIGHT)
        0 => info.bias,
        1 => info.bias + info.standard_bias,
        2 => info.bias + info.daylight_bias,
        _ => return None,
    };
    Some(-(bias as i64) * 60)
}

#[cfg(not(any(unix, windows)))]
fn zone_offset(_utc: i64) -> Option<i64> {
    None
}

/// Reads the zone once on a worker (the C library loads its file then);
/// the window draws again when it is known.
pub fn start(jobs: &crate::jobs::Jobs) {
    if READY.load(Ordering::Acquire) {
        return;
    }
    jobs.spawn("local-time", |jobs| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let _ = zone_offset(now);
        READY.store(true, Ordering::Release);
        jobs.send(crate::jobs::Event::LocalTime, None);
    });
}

/// The tests: local time on (the zone read here, on the test's thread).
#[doc(hidden)]
pub fn ready_for_tests() {
    let _ = zone_offset(0);
    READY.store(true, Ordering::Release);
}
