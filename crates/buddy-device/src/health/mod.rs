//! Device health (0.2.0): the battery, the storage, CPU load and
//! frequencies, memory, processes, thermal zones and the radio's signal -
//! read through ADB as the shell user, without root.
//!
//! A tick is ONE shell command (two only when an old phone's command
//! limit makes it so) that joins the reads it needs between random
//! markers: little work for the phone, one round trip. The parsers take
//! what each Android version prints, tolerate localised numbers and
//! vendor lines, and say what could not be read instead of guessing.
//!
//! Privacy: the services read here print more than is taken (the
//! telephony registry has the last caller's number and the cell's
//! identity, batterystats the apps' wake locks): only numbers and the
//! fields named in each parser are kept, nothing is logged.

pub mod battery;
pub mod radio;
pub mod storage;
pub mod system;
pub mod thermal;

use std::collections::BTreeMap;
use std::time::Duration;

use buddy_adb::{AdbError, Ctl, Result, ShellOutput};

use crate::{Cmd, Device};

/// A tick's deadline.
pub const TICK_TIMEOUT: Duration = Duration::from_secs(20);
/// The most output a tick takes (a phone with a thousand processes and
/// every service answering stays far below).
pub const MAX_TICK: usize = 4 * 1024 * 1024;
/// How many thermal zones are read where the thermal service is missing
/// (Android 9 and older).
pub const ZONES: u16 = 16;

/// What a tick reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The phone's SDK level once known (it picks `ps` or `top`, the
    /// thermal service or the zones); None: read it in this tick.
    pub sdk: Option<u32>,
    /// `/proc/stat` and the cores' current frequencies.
    pub cpu: bool,
    /// The cores (`/sys/devices/system/cpu/possible`); empty: read them
    /// in this tick.
    pub cores: Vec<u16>,
    /// The cores' highest frequencies (once).
    pub max_freq: bool,
    pub mem: bool,
    pub procs: bool,
    pub thermal: bool,
    pub battery: bool,
    pub radio: bool,
    pub volumes: bool,
}

/// What a tick read (each part None when it was not asked for or the
/// phone gave nothing readable).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tick {
    pub sdk: Option<u32>,
    pub cores: Option<Vec<u16>>,
    pub stat: Option<system::Stat>,
    /// (core, kHz)
    pub freqs: Vec<(u16, u32)>,
    pub max_freqs: Vec<(u16, u32)>,
    pub mem: Option<system::MemInfo>,
    pub procs: Option<system::Procs>,
    pub thermal: Option<thermal::Thermal>,
    pub battery: Option<battery::Battery>,
    pub radio: Option<Vec<radio::Signal>>,
    pub volumes: Option<Vec<storage::Volume>>,
}

fn cat(path: &str) -> Result<Cmd> {
    Ok(Cmd::new("cat").arg(path)?.quiet())
}

/// The reads of a plan: (tag, command).
pub fn parts(plan: &Plan) -> Result<Vec<(String, Cmd)>> {
    let mut v: Vec<(String, Cmd)> = Vec::new();
    if plan.sdk.is_none() {
        v.push((
            "sdk".into(),
            Cmd::new("getprop").lit("ro.build.version.sdk"),
        ));
    }
    if plan.cpu || plan.max_freq {
        if plan.cores.is_empty() {
            v.push(("possible".into(), cat("/sys/devices/system/cpu/possible")?));
        }
        if plan.cpu {
            v.push(("stat".into(), cat("/proc/stat")?));
        }
        for &c in &plan.cores {
            if plan.cpu {
                v.push((
                    format!("f{c}"),
                    cat(&format!(
                        "/sys/devices/system/cpu/cpu{c}/cpufreq/scaling_cur_freq"
                    ))?,
                ));
            }
            if plan.max_freq {
                v.push((
                    format!("m{c}"),
                    cat(&format!(
                        "/sys/devices/system/cpu/cpu{c}/cpufreq/cpuinfo_max_freq"
                    ))?,
                ));
            }
        }
    }
    if plan.mem {
        v.push(("mem".into(), cat("/proc/meminfo")?));
    }
    if plan.procs {
        match plan.sdk {
            // toybox ps (Android 8 and later): cumulative CPU time in
            // hundredths - the load is the difference between two ticks
            Some(s) if s >= 26 => v.push((
                "ps".into(),
                Cmd::new("ps")
                    .lit("-A")
                    .lit("-o")
                    .lit("PID,USER,RSS,TIME+,NAME")
                    .quiet(),
            )),
            // toolbox top: its own CPU% over one second
            Some(_) => v.push((
                "top".into(),
                Cmd::new("top")
                    .lit("-n")
                    .lit("1")
                    .lit("-d")
                    .lit("1")
                    .lit("-m")
                    .lit("40")
                    .quiet(),
            )),
            None => {}
        }
    }
    if plan.thermal {
        if plan.sdk.is_none_or(|s| s >= 29) {
            v.push((
                "thermal".into(),
                Cmd::new("dumpsys").lit("thermalservice").quiet(),
            ));
        } else {
            for z in 0..ZONES {
                v.push((
                    format!("tz{z}t"),
                    cat(&format!("/sys/class/thermal/thermal_zone{z}/type"))?,
                ));
                v.push((
                    format!("tz{z}v"),
                    cat(&format!("/sys/class/thermal/thermal_zone{z}/temp"))?,
                ));
            }
        }
    }
    if plan.battery {
        v.push(("battery".into(), Cmd::new("dumpsys").lit("battery")));
        for (dir, field) in battery::POWER_SUPPLY {
            v.push((
                format!("pw:{dir}/{field}"),
                cat(&format!("/sys/class/power_supply/{dir}/{field}"))?,
            ));
        }
    }
    if plan.radio {
        v.push((
            "radio".into(),
            Cmd::new("dumpsys").lit("telephony.registry").quiet(),
        ));
    }
    if plan.volumes {
        v.push(("df".into(), Cmd::new("df").lit("-k").quiet()));
    }
    Ok(v)
}

/// Runs `cmd` with at most `max` bytes of output (the length checked as
/// [`Device::run`] does).
pub fn run_capped(dev: &Device, cmd: &Cmd, ctl: &Ctl, max: usize) -> Result<ShellOutput> {
    let n = dev.cost(cmd);
    if n > dev.max_cmd() {
        return Err(AdbError::Refused(format!(
            "the command is too long for this phone ({n} bytes as sent, at most {})",
            dev.max_cmd()
        )));
    }
    buddy_adb::shell::run(&dev.adb, &dev.t, &dev.features, cmd.bytes(), ctl, max)
}

/// Splits output at `mark`: each part's tag (the rest of the marker's
/// line) and its text. What comes before the first marker is dropped.
pub fn split_parts(text: &str, mark: &str, into: &mut BTreeMap<String, String>) {
    for piece in text.split(mark).skip(1) {
        let (tag, body) = piece.split_once('\n').unwrap_or((piece, ""));
        into.insert(tag.trim().to_owned(), body.to_owned());
    }
}

/// Runs the reads, each after its marker, joined into as few commands as
/// the phone takes (usually one): each tag's text.
pub fn run_parts(
    dev: &Device,
    parts: Vec<(String, Cmd)>,
    ctl: &Ctl,
    max: usize,
) -> Result<BTreeMap<String, String>> {
    let mark = format!("BH{}", &buddy_adb::shell::marker()[..12]);
    let mut cmds = Vec::new();
    for (tag, c) in parts {
        cmds.push(Cmd::new("echo").arg(&format!("{mark}{tag}"))?.then(c));
    }
    let mut out = BTreeMap::new();
    let mut err = Vec::new();
    for c in dev.joined(cmds) {
        let o = run_capped(dev, &c, ctl, max)?;
        split_parts(&o.stdout_text(), &mark, &mut out);
        err.extend_from_slice(&o.stderr);
    }
    if out.is_empty() {
        return Err(AdbError::Fail(buddy_adb::text::clean_line(
            String::from_utf8_lossy(&err).trim(),
            200,
        )));
    }
    Ok(out)
}

/// The text of a part, when it has more than white space.
fn text<'a>(m: &'a BTreeMap<String, String>, tag: &str) -> Option<&'a str> {
    m.get(tag)
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty())
}

/// One tick: the plan's reads in one command, parsed.
pub fn tick(dev: &Device, plan: &Plan, ctl: &Ctl) -> Result<Tick> {
    let m = run_parts(dev, parts(plan)?, ctl, MAX_TICK)?;
    Ok(parse_tick(plan, &m))
}

/// A tick's parts parsed (apart from the phone: the tests feed it).
pub fn parse_tick(plan: &Plan, m: &BTreeMap<String, String>) -> Tick {
    let mut t = Tick {
        sdk: plan
            .sdk
            .or_else(|| text(m, "sdk").and_then(|s| s.trim().parse().ok())),
        ..Tick::default()
    };
    let cores = if plan.cores.is_empty() {
        text(m, "possible").and_then(system::parse_cores)
    } else {
        Some(plan.cores.clone())
    };
    if plan.cpu || plan.max_freq {
        t.cores = cores.clone();
    }
    if plan.cpu {
        t.stat = text(m, "stat").and_then(system::parse_stat);
    }
    for c in plan.cores.iter() {
        if let Some(k) = text(m, &format!("f{c}")).and_then(system::parse_khz) {
            t.freqs.push((*c, k));
        }
        if let Some(k) = text(m, &format!("m{c}")).and_then(system::parse_khz) {
            t.max_freqs.push((*c, k));
        }
    }
    if plan.mem {
        t.mem = text(m, "mem").and_then(system::parse_meminfo);
    }
    if let Some(ps) = text(m, "ps") {
        t.procs = system::parse_ps(ps).map(|list| system::Procs {
            list,
            source: system::ProcSource::Ps,
        });
    } else if let Some(top) = text(m, "top") {
        t.procs = system::parse_top_old(top).map(|list| system::Procs {
            list,
            source: system::ProcSource::Top,
        });
    }
    if plan.thermal {
        t.thermal = text(m, "thermal")
            .and_then(thermal::parse_service)
            .or_else(|| {
                let zones: Vec<(u16, &str, &str)> = (0..ZONES)
                    .filter_map(|z| {
                        Some((
                            z,
                            text(m, &format!("tz{z}t"))?,
                            text(m, &format!("tz{z}v"))?,
                        ))
                    })
                    .collect();
                thermal::from_zones(&zones)
            });
    }
    if plan.battery {
        t.battery = text(m, "battery").map(|b| {
            let mut bat = battery::parse_dumpsys(b);
            let files: Vec<(&str, &str, &str)> = battery::POWER_SUPPLY
                .iter()
                .filter_map(|(d, f)| Some((*d, *f, text(m, &format!("pw:{d}/{f}"))?)))
                .collect();
            battery::apply_sysfs(&mut bat, &files);
            bat
        });
    }
    if plan.radio {
        t.radio = text(m, "radio").map(radio::parse_registry);
    }
    if plan.volumes {
        t.volumes = text(m, "df").map(storage::parse_df);
    }
    t
}

/// A number with grouping marks dropped (`7,864,320`, `7.864.320`,
/// `7 864 320`): digits only, an optional sign first.
pub fn grouped(s: &str) -> Option<i64> {
    let s = s.trim();
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let digits: String = rest
        .chars()
        .filter(|c| !matches!(c, ',' | '.' | ' ' | '\'' | '\u{a0}' | '\u{202f}'))
        .collect();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || digits.len() > 18 {
        return None;
    }
    let v: i64 = digits.parse().ok()?;
    Some(if neg { -v } else { v })
}

/// The integer right after `key` in `text` (white space skipped; a sign
/// allowed), e.g. `cycle count: 412`.
pub fn num_after(text: &str, key: &str) -> Option<i64> {
    let at = text.find(key)? + key.len();
    let rest = text[at..].trim_start();
    let end = rest
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && c == '-')))
        .map_or(rest.len(), |(i, _)| i);
    rest[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_split_at_the_marker() {
        let mut m = BTreeMap::new();
        split_parts("noise\nMKa\none\ntwo\nMKb\nMKc\nthree\n", "MK", &mut m);
        assert_eq!(m["a"], "one\ntwo\n");
        assert_eq!(m["b"], "");
        assert_eq!(m["c"], "three\n");
        assert!(!m.contains_key("noise"));
    }

    #[test]
    fn numbers() {
        assert_eq!(grouped("7,864,320"), Some(7_864_320));
        assert_eq!(grouped("7.864.320"), Some(7_864_320));
        assert_eq!(grouped("7\u{a0}864\u{a0}320"), Some(7_864_320));
        assert_eq!(grouped("-1,234"), Some(-1234));
        assert_eq!(grouped("12a"), None);
        assert_eq!(grouped(""), None);
        assert_eq!(grouped("99999999999999999999"), None);
        assert_eq!(
            num_after("current now: -342 mA", "current now:"),
            Some(-342)
        );
        assert_eq!(num_after("level: 87 voltage: 4123", "voltage:"), Some(4123));
        assert_eq!(num_after("x:", "x:"), None);
        assert_eq!(num_after("nothing", "y:"), None);
    }

    #[test]
    fn a_plan_names_its_reads() {
        let p = Plan {
            sdk: Some(34),
            cpu: true,
            cores: vec![0, 1],
            procs: true,
            thermal: true,
            battery: true,
            ..Plan::default()
        };
        let tags: Vec<String> = parts(&p).unwrap().into_iter().map(|(t, _)| t).collect();
        assert!(tags.contains(&"stat".to_owned()));
        assert!(tags.contains(&"f1".to_owned()));
        assert!(tags.contains(&"ps".to_owned()));
        assert!(tags.contains(&"thermal".to_owned()));
        assert!(tags.contains(&"pw:battery/cycle_count".to_owned()));
        assert!(!tags.contains(&"sdk".to_owned()));
        assert!(!tags.contains(&"possible".to_owned()));
        // Android 7: toolbox top and the thermal zones
        let old = Plan {
            sdk: Some(24),
            procs: true,
            thermal: true,
            ..Plan::default()
        };
        let tags: Vec<String> = parts(&old).unwrap().into_iter().map(|(t, _)| t).collect();
        assert!(tags.contains(&"top".to_owned()));
        assert!(tags.contains(&"tz0t".to_owned()));
        assert!(!tags.contains(&"thermal".to_owned()));
        // the SDK not known yet: read first, no processes this time
        let first = Plan {
            procs: true,
            ..Plan::default()
        };
        let tags: Vec<String> = parts(&first).unwrap().into_iter().map(|(t, _)| t).collect();
        assert_eq!(tags, vec!["sdk".to_owned()]);
    }
}
