//! CPU load per core (`/proc/stat` between two ticks), frequencies,
//! memory (`/proc/meminfo`, and `dumpsys meminfo`'s summary on request),
//! and the processes: toybox `ps` on Android 8 and later (the CPU time
//! between two ticks gives the load), toolbox `top` before.

use std::time::Duration;

use buddy_adb::text::clean_line;
use buddy_adb::{AdbError, Ctl, Result};

use super::grouped;
use crate::{Cmd, Device};

/// A core's (or all cores') jiffies: busy and all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub all: Option<CpuTimes>,
    /// The online cores (an offline one has no line).
    pub cores: Vec<(u16, CpuTimes)>,
}

/// `/proc/stat`'s cpu lines.
pub fn parse_stat(text: &str) -> Option<Stat> {
    let mut st = Stat::default();
    for line in text.lines().take(1100) {
        let mut w = line.split_whitespace();
        let Some(name) = w.next() else { continue };
        let Some(rest) = name.strip_prefix("cpu") else {
            continue;
        };
        let v: Vec<u64> = w.take(10).map_while(|x| x.parse().ok()).collect();
        if v.len() < 4 {
            continue;
        }
        // user nice system idle iowait irq softirq steal (guest is in user)
        let total: u64 = v.iter().take(8).fold(0u64, |a, b| a.saturating_add(*b));
        let idle = v[3].saturating_add(*v.get(4).unwrap_or(&0));
        let t = CpuTimes {
            busy: total.saturating_sub(idle),
            total,
        };
        if rest.is_empty() {
            st.all = Some(t);
        } else if let Ok(n) = rest.parse::<u16>()
            && st.cores.len() < 1024
        {
            st.cores.push((n, t));
        }
    }
    (st.all.is_some() || !st.cores.is_empty()).then_some(st)
}

/// The load (%) between two reads; None when the counters did not move
/// forward (a core that went offline and back, a reboot).
pub fn load(prev: CpuTimes, now: CpuTimes) -> Option<f32> {
    let dt = now.total.checked_sub(prev.total)?;
    let db = now.busy.checked_sub(prev.busy)?;
    (dt > 0).then(|| (db as f32 * 100.0 / dt as f32).clamp(0.0, 100.0))
}

/// `/sys/devices/system/cpu/possible`: `0-7`, `0-3,4-7`, `0`.
pub fn parse_cores(text: &str) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    for r in text.trim().split(',') {
        let (a, b) = match r.split_once('-') {
            Some((a, b)) => (a.trim().parse::<u16>().ok()?, b.trim().parse::<u16>().ok()?),
            None => {
                let a = r.trim().parse::<u16>().ok()?;
                (a, a)
            }
        };
        if b < a || b > 511 {
            return None;
        }
        out.extend(a..=b);
    }
    out.sort_unstable();
    out.dedup();
    (!out.is_empty()).then_some(out)
}

/// A frequency file (kHz).
pub fn parse_khz(text: &str) -> Option<u32> {
    text.trim()
        .parse::<u32>()
        .ok()
        .filter(|&k| k > 0 && k < 100_000_000)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemInfo {
    pub total_kib: u64,
    pub free_kib: u64,
    /// MemAvailable, or (kernels before 3.14) free + buffers + cached.
    pub available_kib: u64,
    /// No MemAvailable: [`MemInfo::available_kib`] is an estimate.
    pub estimated: bool,
    pub cached_kib: u64,
    pub swap_total_kib: u64,
    pub swap_free_kib: u64,
}

/// `/proc/meminfo`.
pub fn parse_meminfo(text: &str) -> Option<MemInfo> {
    let kib = |k: &str| -> Option<u64> {
        text.lines().find_map(|l| {
            let (key, v) = l.split_once(':')?;
            (key.trim() == k).then(|| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())?
        })
    };
    let total = kib("MemTotal").filter(|&t| t > 0)?;
    let free = kib("MemFree").unwrap_or(0);
    let cached = kib("Cached").unwrap_or(0);
    let (available, estimated) = match kib("MemAvailable") {
        Some(a) => (a, false),
        None => (
            (free + kib("Buffers").unwrap_or(0) + cached).min(total),
            true,
        ),
    };
    Some(MemInfo {
        total_kib: total,
        free_kib: free,
        available_kib: available.min(total),
        estimated,
        cached_kib: cached,
        swap_total_kib: kib("SwapTotal").unwrap_or(0),
        swap_free_kib: kib("SwapFree").unwrap_or(0),
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcSource {
    /// toybox ps: cumulative CPU time; the load comes from two ticks.
    #[default]
    Ps,
    /// toolbox top: its own CPU% (over one second).
    Top,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub user: String,
    pub rss_kib: u64,
    /// Cumulative CPU time (hundredths of a second), from ps.
    pub cpu_cs: Option<u64>,
    /// CPU % (100 = one core), from top - or computed between ticks.
    pub cpu_pct: Option<f32>,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Procs {
    pub list: Vec<Proc>,
    pub source: ProcSource,
}

/// The most processes kept from one read.
pub const MAX_PROCS: usize = 5000;

/// toybox's TIME+ (`12:34.56`, `1:02:03.45`, `1-02:03:04.56`) as
/// hundredths.
pub fn parse_time_cs(s: &str) -> Option<u64> {
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let (whole, frac) = match rest.split_once('.') {
        Some((w, f)) => (w, f),
        None => (rest, "0"),
    };
    let hundredths: u64 = match frac.len() {
        1 => frac.parse::<u64>().ok()? * 10,
        2 => frac.parse().ok()?,
        _ => return None,
    };
    let mut secs: u64 = 0;
    let parts: Vec<&str> = whole.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    for p in parts {
        secs = secs.checked_mul(60)?.checked_add(p.parse().ok()?)?;
    }
    secs = secs.checked_add(days.checked_mul(86_400)?)?;
    secs.checked_mul(100)?.checked_add(hundredths)
}

/// toybox `ps -A -o PID,USER,RSS,TIME+,NAME`.
pub fn parse_ps(text: &str) -> Option<Vec<Proc>> {
    let mut lines = text.lines();
    let head = lines.find(|l| l.contains("PID") && l.contains("NAME"))?;
    if !head.contains("TIME+") {
        return None;
    }
    let mut out = Vec::new();
    for l in lines {
        if out.len() >= MAX_PROCS {
            break;
        }
        let mut w = l.split_whitespace();
        let (Some(pid), Some(user), Some(rss), Some(time)) =
            (w.next(), w.next(), w.next(), w.next())
        else {
            continue;
        };
        let (Ok(pid), Ok(rss)) = (pid.parse::<u32>(), rss.parse::<u64>()) else {
            continue;
        };
        let name: Vec<&str> = w.collect();
        if name.is_empty() {
            continue;
        }
        out.push(Proc {
            pid,
            user: clean_line(user, 32),
            rss_kib: rss,
            cpu_cs: parse_time_cs(time),
            cpu_pct: None,
            name: clean_line(&name.join(" "), 120),
        });
    }
    Some(out)
}

/// toolbox `top -n 1` (Android 7 and older): the PID first, CPU% the
/// word with `%`, VSS and RSS the two `K` words after it, the name last
/// (the PCY column is empty for some processes, so the columns move).
pub fn parse_top_old(text: &str) -> Option<Vec<Proc>> {
    let mut lines = text.lines();
    lines.find(|l| l.contains("PID") && l.contains("CPU%"))?;
    let mut out = Vec::new();
    for l in lines {
        if out.len() >= MAX_PROCS {
            break;
        }
        let w: Vec<&str> = l.split_whitespace().collect();
        if w.len() < 5 {
            continue;
        }
        let Ok(pid) = w[0].parse::<u32>() else {
            continue;
        };
        let Some(ci) = w.iter().position(|x| x.ends_with('%')) else {
            continue;
        };
        let cpu = w[ci].trim_end_matches('%').parse::<f32>().ok();
        let ks: Vec<u64> = w[ci..]
            .iter()
            .filter_map(|x| x.strip_suffix('K')?.parse().ok())
            .collect();
        let rss = ks.get(1).copied().unwrap_or(0);
        out.push(Proc {
            pid,
            user: clean_line(w[w.len() - 2], 32),
            rss_kib: rss,
            cpu_cs: None,
            cpu_pct: cpu,
            name: clean_line(w[w.len() - 1], 120),
        });
    }
    Some(out)
}

/// The app a process belongs to: its name up to a `:` when that is a
/// package name (`org.example.notes:sync` -> `org.example.notes`).
pub fn package_of(name: &str) -> Option<&str> {
    let p = name.split(':').next()?;
    crate::cmd::is_package(p).then_some(p)
}

/// `dumpsys meminfo`'s summary: what Android counts as free, used, lost,
/// and the largest processes by PSS.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemSummary {
    pub total_kib: Option<u64>,
    pub free_kib: Option<u64>,
    pub used_kib: Option<u64>,
    pub lost_kib: Option<u64>,
    /// ZRAM: (physical used, in swap, total swap).
    pub zram: Option<(u64, u64, u64)>,
    /// (process, PSS KiB), largest first, at most [`TOP_PSS`].
    pub top: Vec<(String, u64)>,
}

pub const TOP_PSS: usize = 12;

/// `1,234,567K` (grouping as the build prints it) as KiB.
fn kib(s: &str) -> Option<u64> {
    let s = s.trim().strip_suffix('K')?;
    grouped(s).and_then(|v| u64::try_from(v).ok())
}

/// The value after `key` up to the first `K`.
fn kib_after(text: &str, key: &str) -> Option<u64> {
    let at = text.find(key)? + key.len();
    let rest = &text[at..];
    let end = rest.find('K')?;
    kib(&rest[..=end])
}

pub fn parse_meminfo_summary(text: &str) -> Option<MemSummary> {
    let mut s = MemSummary {
        total_kib: kib_after(text, "Total RAM:"),
        free_kib: kib_after(text, "Free RAM:"),
        used_kib: kib_after(text, "Used RAM:"),
        lost_kib: kib_after(text, "Lost RAM:"),
        ..MemSummary::default()
    };
    if let Some(line) = text.lines().find(|l| l.trim_start().starts_with("ZRAM:")) {
        let ks: Vec<u64> = line.split([' ', '(', ')']).filter_map(kib).collect();
        if ks.len() >= 3 {
            s.zram = Some((ks[0], ks[1], ks[2]));
        }
    }
    let mut in_pss = false;
    for line in text.lines() {
        if line.starts_with("Total PSS by process") {
            in_pss = true;
            continue;
        }
        if !in_pss {
            continue;
        }
        if line.trim().is_empty() {
            break;
        }
        let Some((size, rest)) = line.trim().split_once(": ") else {
            continue;
        };
        let (Some(k), Some(name)) = (kib(size), rest.split(" (pid").next()) else {
            continue;
        };
        if s.top.len() < TOP_PSS {
            s.top.push((clean_line(name.trim(), 120), k));
        }
    }
    (s.total_kib.is_some() || !s.top.is_empty()).then_some(s)
}

/// `dumpsys meminfo` read and summarised (slow: a few seconds; on
/// request only).
pub fn mem_summary(dev: &Device, ctl: &Ctl) -> Result<MemSummary> {
    let out = super::run_capped(
        dev,
        &Cmd::new("dumpsys").lit("meminfo"),
        ctl,
        16 * 1024 * 1024,
    )?;
    parse_meminfo_summary(&out.stdout_text())
        .ok_or_else(|| AdbError::Protocol("dumpsys meminfo gave no summary".into()))
}

pub const MEM_SUMMARY_TIMEOUT: Duration = Duration::from_secs(60);

/// `am kill <package>`: the app's background processes ended (what
/// Android may end anyway; nothing the user sees is closed).
pub fn kill_background(dev: &Device, package: &str) -> Result<()> {
    dev.run_ok(
        &Cmd::new("am")
            .lit("kill")
            .arg(crate::cmd::package(package)?)?,
        &Ctl::timeout(crate::SHORT),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_and_load() {
        let a = parse_stat("cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\ncpu1 50 0 50 400 0 0 0\nintr 1 2 3\n").unwrap();
        let b = parse_stat("cpu  200 0 200 1000 0 0 0 0 0 0\ncpu0 150 0 100 450 0 0 0 0 0 0\ncpu1 50 0 50 400 0 0 0\n").unwrap();
        assert_eq!(a.cores.len(), 2);
        assert_eq!(load(a.all.unwrap(), b.all.unwrap()), Some(50.0));
        assert!((load(a.cores[0].1, b.cores[0].1).unwrap() - 75.0).abs() < 0.01);
        // a core that did not move: no load
        assert_eq!(load(a.cores[1].1, b.cores[1].1), None);
        // counters that went back (a reboot)
        assert_eq!(load(b.all.unwrap(), a.all.unwrap()), None);
        // an old kernel's four columns; nothing at all
        assert!(parse_stat("cpu 1 2 3 4\n").is_some());
        assert!(parse_stat("garbage\n").is_none());
        assert!(parse_stat("cpu x y\n").is_none());
    }

    #[test]
    fn cores_and_freqs() {
        assert_eq!(parse_cores("0-7\n"), Some((0..8).collect()));
        assert_eq!(parse_cores("0-3,4-5"), Some(vec![0, 1, 2, 3, 4, 5]));
        assert_eq!(parse_cores("0"), Some(vec![0]));
        assert_eq!(parse_cores("7-0"), None);
        assert_eq!(parse_cores("0-99999"), None);
        assert_eq!(parse_cores(""), None);
        assert_eq!(parse_khz("1804800\n"), Some(1_804_800));
        assert_eq!(parse_khz("<unknown>"), None);
    }

    #[test]
    fn meminfo_new_and_old_kernels() {
        let m = parse_meminfo("MemTotal:  7864320 kB\nMemFree: 524288 kB\nMemAvailable: 3145728 kB\nCached: 2097152 kB\nSwapTotal: 4194300 kB\nSwapFree: 2959733 kB\n").unwrap();
        assert_eq!(m.available_kib, 3_145_728);
        assert!(!m.estimated);
        assert_eq!(m.swap_total_kib, 4_194_300);
        let m = parse_meminfo(
            "MemTotal: 1923456 kB\nMemFree: 123456 kB\nBuffers: 34567 kB\nCached: 456789 kB\n",
        )
        .unwrap();
        assert!(m.estimated);
        assert_eq!(m.available_kib, 123_456 + 34_567 + 456_789);
        assert!(parse_meminfo("MemFree: 1 kB\n").is_none());
    }

    #[test]
    fn ps_and_times() {
        assert_eq!(parse_time_cs("0:12.34"), Some(1234));
        assert_eq!(parse_time_cs("1:02:03.45"), Some(372_345));
        assert_eq!(parse_time_cs("1-00:00:00.00"), Some(8_640_000));
        assert_eq!(parse_time_cs("12:34"), Some(75_400));
        assert_eq!(parse_time_cs("1:2:3:4.00"), None);
        assert_eq!(parse_time_cs("x"), None);
        let p = parse_ps("  PID USER            RSS     TIME+ NAME\n    1 root           9876   0:12.34 init\n 2210 u0_a200      301234   3:21.00 org.example.notes\n   77 root              0   0:00.10 [kworker/u16:3]\nbroken line\n").unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[1].name, "org.example.notes");
        assert_eq!(p[1].cpu_cs, Some(20_100));
        assert_eq!(p[1].rss_kib, 301_234);
        // an old ps that ignored -o: not taken as this format
        assert!(
            parse_ps(
                "USER PID PPID VSIZE RSS WCHAN PC NAME\nroot 1 0 1234 567 ffff 0000 S /init\n"
            )
            .is_none()
        );
    }

    #[test]
    fn toolbox_top() {
        let p = parse_top_old("\nUser 12%, System 5%, IOW 0%, IRQ 0%\n\n  PID PR CPU% S  #THR     VSS     RSS PCY UID      Name\n 2210  1  45% S    40 1903702K 301234K  fg u0_a200  org.example.notes\n   77  0   0% S     1      0K      0K     root     [kworker/u16:3]\n").unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].cpu_pct, Some(45.0));
        assert_eq!(p[0].rss_kib, 301_234);
        assert_eq!(p[0].user, "u0_a200");
        // (no PCY: the columns moved, the values still found)
        assert_eq!(p[1].name, "[kworker/u16:3]");
        assert_eq!(p[1].user, "root");
    }

    #[test]
    fn packages_of_processes() {
        assert_eq!(
            package_of("org.example.notes:sync"),
            Some("org.example.notes")
        );
        assert_eq!(package_of("system_server"), None);
        assert_eq!(package_of("[kworker/0:1]"), None);
        assert_eq!(package_of("/system/bin/surfaceflinger"), None);
    }

    #[test]
    fn meminfo_summary_us_and_german_grouping() {
        let s = parse_meminfo_summary("Total PSS by process:\n    412,345K: system (pid 612)\n    301,234K: org.example.notes (pid 2210 / activities)\n\nTotal RAM: 7,864,320K (status normal)\n Free RAM: 3,145,728K (  456,789K cached pss + 2,234,567K cached kernel)\n Used RAM: 4,012,345K (3,512,345K used pss)\n Lost RAM:   706,247K\n     ZRAM:   456,789K physical used for 1,234,567K in swap (4,194,300K total swap)\n").unwrap();
        assert_eq!(s.total_kib, Some(7_864_320));
        assert_eq!(s.free_kib, Some(3_145_728));
        assert_eq!(s.lost_kib, Some(706_247));
        assert_eq!(s.zram, Some((456_789, 1_234_567, 4_194_300)));
        assert_eq!(s.top[1], ("org.example.notes".to_owned(), 301_234));
        let g = parse_meminfo_summary(
            "Total RAM: 5.765.432K (status normal)\n Free RAM: 2.345.678K (x)\n",
        )
        .unwrap();
        assert_eq!(g.total_kib, Some(5_765_432));
        assert_eq!(g.free_kib, Some(2_345_678));
        assert!(parse_meminfo_summary("nothing here").is_none());
    }
}
