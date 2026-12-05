//! The battery: `dumpsys battery` (every Android), the power supply's
//! sysfs files where the shell may read them, the health HAL's dump
//! (healthd's `cycle count`, `Full charge`), batterystats' learned
//! capacity and its charge history, and Android 14's cycle count in the
//! battery broadcast. Each value keeps where it came from; what no source
//! gave is said as not readable (most phones keep the capacity and the
//! cycle count to root).
//!
//! Units, decided per source, not per value (review 0.2.0 correctness L1:
//! a phone at its charge limit draws 4 mA = 4 000 µA, a battery at 2 %
//! holds 92 000 µAh - both are real readings of the standard's unit):
//! - the kernel's sysfs and the health HAL speak µA and µAh ([`ua_to_ma`],
//!   [`charge_counter_mah`]); Samsung's sysfs and its vendor lines in
//!   `dumpsys battery` (`current now`) speak mA ([`vendor_ma`]) - Samsung
//!   is known by its `battery_cycle` file or that vendor line;
//! - a charge counter (µAh in AOSP) is read as mAh only when the level
//!   shows µAh cannot be meant ([`charge_counter_mah`]);
//! - capacities (`charge_full`, design) are never small, so a value under
//!   100 000 is mAh ([`mah`]); voltages likewise ([`mv`]).

use std::collections::BTreeMap;
use std::time::Duration;

use buddy_adb::text::clean_line;
use buddy_adb::{Ctl, Result};

use super::num_after;
use crate::{Cmd, Device};

/// The power supply files read (folder, file): the standard's, Qualcomm's
/// `bms`, Samsung's `battery_cycle`.
pub const POWER_SUPPLY: &[(&str, &str)] = &[
    ("battery", "cycle_count"),
    ("battery", "charge_full"),
    ("battery", "charge_full_design"),
    ("battery", "current_now"),
    ("battery", "current_avg"),
    ("battery", "voltage_now"),
    ("battery", "temp"),
    ("battery", "charge_counter"),
    ("battery", "charge_type"),
    ("battery", "battery_cycle"),
    ("bms", "cycle_count"),
    ("bms", "charge_full"),
    ("bms", "charge_full_design"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    /// Percent (level of scale).
    pub level: Option<u32>,
    /// BatteryManager's BATTERY_STATUS_* (2 charging, 3 discharging, ...).
    pub status: Option<u32>,
    /// BatteryManager's BATTERY_HEALTH_* (2 good, 3 overheat, ...).
    pub health: Option<u32>,
    /// What it is plugged into: "AC", "USB", "wireless", "dock".
    pub plugged: Vec<&'static str>,
    /// Tenths of a °C.
    pub temp_dc: Option<i32>,
    pub voltage_mv: Option<i32>,
    /// mA; the sign as the phone gives it (vendors differ).
    pub current_now_ma: Option<i32>,
    pub current_avg_ma: Option<i32>,
    pub charge_counter_mah: Option<i32>,
    /// The capacity when full now (the kernel's estimate).
    pub full_mah: Option<i32>,
    /// The capacity it was built with.
    pub design_mah: Option<i32>,
    pub cycles: Option<u32>,
    pub technology: Option<String>,
    /// The charger's limit (Max charging current x voltage), mW.
    pub max_charge_mw: Option<u32>,
    /// The kernel's charge type (Fast, Standard, Trickle, Taper, ...).
    pub charge_type: Option<String>,
    /// Android 14's Charging state (1 normal, 2 too cold, 3 too hot, 4
    /// long life, 5 adaptive) and policy.
    pub charging_state: Option<i32>,
    pub charging_policy: Option<i32>,
    /// The phone speaks mA in its currents (Samsung: its `current now`
    /// line in `dumpsys battery`, its `battery_cycle` file).
    pub vendor_ma: bool,
    /// Where each value came from: (field, source).
    pub sources: BTreeMap<&'static str, String>,
}

/// The most current a phone moves, mA.
const MAX_MA: u64 = 30_000;

/// A current in mA from the standard's µA (the kernel's sysfs, the
/// health HAL).
pub fn ua_to_ma(v: i64) -> Option<i32> {
    let m = v / 1000;
    (m.unsigned_abs() <= MAX_MA).then_some(m as i32)
}

/// A current from a source that speaks mA (Samsung's): taken as it is -
/// unless it is larger than any phone's current, then it is µA after all.
pub fn vendor_ma(v: i64) -> Option<i32> {
    if v.unsigned_abs() <= MAX_MA {
        Some(v as i32)
    } else {
        ua_to_ma(v)
    }
}

/// The plausible capacities of a phone's or a tablet's battery, mAh.
const CAPACITY: std::ops::RangeInclusive<i64> = 300..=40_000;

/// A charge counter in mAh from AOSP's µAh. Read as mAh only when the
/// level shows µAh cannot be meant (the capacity it implies would not be
/// a battery's) and mAh can: 92 000 at 2 % is 92 mAh (of 4 600), 4 123 at
/// 78 % is 4 123 mAh (of 5 286), never 4 mAh.
pub fn charge_counter_mah(v: i64, level: Option<u32>) -> Option<i32> {
    if v <= 0 {
        return None;
    }
    let as_uah = v / 1000;
    let m = match level.filter(|&l| (1..=100).contains(&l)) {
        Some(l) => {
            let l = i64::from(l);
            let cap_uah = as_uah * 100 / l;
            let cap_mah = v.saturating_mul(100) / l;
            if !CAPACITY.contains(&cap_uah) && CAPACITY.contains(&cap_mah) {
                v
            } else {
                as_uah
            }
        }
        None => as_uah,
    };
    (m <= 100_000).then_some(m as i32)
}

/// A capacity in mAh from µAh - or mAh where it is too small to be µAh
/// (no battery holds less than 100 mAh, none more than 100 Ah).
pub fn mah(v: i64) -> Option<i32> {
    if v <= 0 {
        return None;
    }
    let m = if v < 100_000 { v } else { v / 1000 };
    (m <= 100_000).then_some(m as i32)
}

/// A voltage in mV from µV - or mV where it is below 100 V in µV.
pub fn mv(v: i64) -> Option<i32> {
    if v <= 0 {
        return None;
    }
    let m = if v < 100_000 { v } else { v / 1000 };
    (m <= 30_000).then_some(m as i32)
}

pub fn status_label(code: u32) -> &'static str {
    match code {
        2 => "charging",
        3 => "discharging",
        4 => "not charging",
        5 => "full",
        _ => "unknown",
    }
}

pub fn health_label(code: u32) -> &'static str {
    match code {
        2 => "good",
        3 => "overheat",
        4 => "dead",
        5 => "over voltage",
        6 => "failure",
        7 => "cold",
        _ => "unknown",
    }
}

pub fn charging_state_label(code: i32) -> Option<&'static str> {
    Some(match code {
        1 => "normal",
        2 => "too cold",
        3 => "too hot",
        4 => "long life (charge limited)",
        5 => "adaptive",
        _ => return None,
    })
}

impl Battery {
    fn set_i32(&mut self, what: &'static str, src: &str, v: Option<i32>) {
        let slot = match what {
            "temperature" => &mut self.temp_dc,
            "voltage" => &mut self.voltage_mv,
            "current now" => &mut self.current_now_ma,
            "current average" => &mut self.current_avg_ma,
            "charge counter" => &mut self.charge_counter_mah,
            "full-charge capacity" => &mut self.full_mah,
            "design capacity" => &mut self.design_mah,
            _ => return,
        };
        if slot.is_none()
            && let Some(v) = v
        {
            *slot = Some(v);
            self.sources.insert(what, src.to_owned());
        }
    }

    fn set_cycles(&mut self, src: &str, v: i64) {
        if self.cycles.is_none() && (0..=100_000).contains(&v) {
            self.cycles = Some(v as u32);
            self.sources.insert("cycle count", src.to_owned());
        }
    }

    /// The full-charge capacity as a share of the design capacity (%),
    /// when both were read and the ratio is believable.
    pub fn health_percent(&self) -> Option<f32> {
        let (f, d) = (self.full_mah?, self.design_mah?);
        let p = f as f32 * 100.0 / d as f32;
        (d > 0 && (20.0..=130.0).contains(&p)).then_some(p)
    }

    /// What was asked of every source and none gave.
    pub fn missing(&self) -> Vec<&'static str> {
        let mut m = Vec::new();
        if self.cycles.is_none() {
            m.push("cycle count");
        }
        if self.full_mah.is_none() {
            m.push("full-charge capacity");
        }
        if self.design_mah.is_none() {
            m.push("design capacity");
        }
        if self.current_now_ma.is_none() {
            m.push("current");
        }
        if self.charge_counter_mah.is_none() {
            m.push("charge counter");
        }
        m
    }

    /// The charger as words: "USB, charging (fast)".
    pub fn charging(&self) -> String {
        let mut s = String::new();
        if self.plugged.is_empty() {
            s.push_str("on battery");
        } else {
            s.push_str(&self.plugged.join(" + "));
        }
        if let Some(st) = self.status {
            s.push_str(", ");
            s.push_str(status_label(st));
        }
        if let Some(t) = &self.charge_type
            && !t.eq_ignore_ascii_case("N/A")
            && !t.eq_ignore_ascii_case("Unknown")
        {
            s.push_str(&format!(" ({})", t.to_lowercase()));
        }
        s
    }
}

/// `dumpsys battery` (Android 4 to 16: the keys are not translated).
pub fn parse_dumpsys(text: &str) -> Battery {
    let mut b = Battery::default();
    let mut level = None;
    let mut scale = None;
    let mut max_ua: Option<i64> = None;
    let mut max_uv: Option<i64> = None;
    let mut counter: Option<i64> = None;
    const SRC: &str = "dumpsys battery";
    for line in text.lines().take(500) {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let v = v.trim();
        let n = || v.parse::<i64>().ok();
        match key.as_str() {
            "ac powered" if v == "true" => b.plugged.push("AC"),
            "usb powered" if v == "true" => b.plugged.push("USB"),
            "wireless powered" if v == "true" => b.plugged.push("wireless"),
            "dock powered" if v == "true" => b.plugged.push("dock"),
            "max charging current" => max_ua = n(),
            "max charging voltage" => max_uv = n(),
            // (µAh: read once the level is known)
            "charge counter" => counter = counter.or(n()),
            "status" => b.status = n().and_then(|v| u32::try_from(v).ok()),
            "health" => b.health = n().and_then(|v| u32::try_from(v).ok()),
            "level" => level = n(),
            "scale" => scale = n(),
            "voltage" => b.set_i32("voltage", SRC, n().and_then(mv)),
            "temperature" => b.set_i32(
                "temperature",
                SRC,
                n().filter(|t| (-400..=1200).contains(t)).map(|t| t as i32),
            ),
            "technology" if !v.is_empty() => b.technology = Some(clean_line(v, 30)),
            "charging state" => b.charging_state = n().map(|v| v as i32),
            "charging policy" => b.charging_policy = n().map(|v| v as i32),
            // (vendor lines: Samsung's mA - AOSP prints no current)
            "current now" => {
                b.vendor_ma = true;
                b.set_i32("current now", SRC, n().and_then(vendor_ma))
            }
            "current avg" | "current average" => {
                b.vendor_ma = true;
                b.set_i32("current average", SRC, n().and_then(vendor_ma))
            }
            k if k.contains("cycle") => {
                if let Some(c) = n() {
                    b.set_cycles(SRC, c);
                }
            }
            _ => {}
        }
    }
    b.level = match (level, scale) {
        (Some(l), Some(s)) if s > 0 && l >= 0 => Some((l * 100 / s).min(100) as u32),
        (Some(l), None) if (0..=100).contains(&l) => Some(l as u32),
        _ => None,
    };
    b.set_i32(
        "charge counter",
        SRC,
        counter.and_then(|c| charge_counter_mah(c, b.level)),
    );
    if let Some(ua) = max_ua.filter(|&a| a > 0) {
        // (no voltage said: 5 V, as Settings assumes)
        let uv = max_uv.filter(|&v| v > 0).unwrap_or(5_000_000);
        let mw = ua as f64 * uv as f64 / 1e9;
        if mw > 0.0 && mw < 1_000_000.0 {
            b.max_charge_mw = Some(mw as u32);
        }
    }
    b
}

/// The power supply's sysfs files that were readable: (folder, file,
/// text). A value `dumpsys battery` gave is kept.
pub fn apply_sysfs(b: &mut Battery, files: &[(&str, &str, &str)]) {
    // (Samsung's sysfs currents are mA; the kernel's standard is µA)
    if files.iter().any(|(_, f, _)| *f == "battery_cycle") {
        b.vendor_ma = true;
    }
    let current = if b.vendor_ma { vendor_ma } else { ua_to_ma };
    let level = b.level;
    for (dir, field, text) in files {
        let v = text.trim();
        let src = format!("sysfs {dir}/{field}");
        let n = v.parse::<i64>().ok();
        match *field {
            "cycle_count" | "battery_cycle" => {
                if let Some(c) = n {
                    b.set_cycles(&src, c);
                }
            }
            "charge_full" => b.set_i32("full-charge capacity", &src, n.and_then(mah)),
            "charge_full_design" => b.set_i32("design capacity", &src, n.and_then(mah)),
            "current_now" => b.set_i32("current now", &src, n.and_then(current)),
            "current_avg" => b.set_i32("current average", &src, n.and_then(current)),
            "voltage_now" => b.set_i32("voltage", &src, n.and_then(mv)),
            "charge_counter" => b.set_i32(
                "charge counter",
                &src,
                n.and_then(|c| charge_counter_mah(c, level)),
            ),
            "temp" => b.set_i32(
                "temperature",
                &src,
                n.map(|t| if t.abs() > 2000 { t / 100 } else { t })
                    .filter(|t| (-400..=1200).contains(t))
                    .map(|t| t as i32),
            ),
            "charge_type" if !v.is_empty() && b.charge_type.is_none() => {
                b.charge_type = Some(clean_line(v, 30));
            }
            _ => {}
        }
    }
}

/// The health HAL's / healthd's dump (`dumpsys
/// android.hardware.health.IHealth/default`, Android 13 and later;
/// `dumpsys batteryproperties` before): its `current now`, `current avg`
/// (µA), `charge counter`, `cycle count` and `Full charge` (µAh).
pub fn apply_hal(b: &mut Battery, text: &str) {
    const SRC: &str = "health HAL dump";
    b.set_i32(
        "current now",
        SRC,
        num_after(text, "current now:").and_then(ua_to_ma),
    );
    b.set_i32(
        "current average",
        SRC,
        num_after(text, "current avg:").and_then(ua_to_ma),
    );
    b.set_i32(
        "charge counter",
        SRC,
        num_after(text, "charge counter:").and_then(|c| charge_counter_mah(c, b.level)),
    );
    if let Some(c) = num_after(text, "cycle count:") {
        b.set_cycles(SRC, c);
    }
    b.set_i32(
        "full-charge capacity",
        SRC,
        num_after(text, "Full charge:").and_then(mah),
    );
    for key in [
        "Full charge design:",
        "Full charge design capacity:",
        "design capacity:",
    ] {
        b.set_i32("design capacity", SRC, num_after(text, key).and_then(mah));
    }
}

/// Android 14's cycle count in the sticky battery broadcast
/// (`android.os.extra.CYCLE_COUNT=N` in `dumpsys activity broadcasts`).
pub fn sticky_cycles(text: &str) -> Option<i64> {
    num_after(text, "android.os.extra.CYCLE_COUNT=").filter(|&c| c >= 0)
}

/// A point of batterystats' history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistPoint {
    /// Seconds since the history began.
    pub at_s: u32,
    pub level: u8,
    pub temp_dc: Option<i32>,
    pub volt_mv: Option<i32>,
    pub charge_mah: Option<i32>,
    pub plugged: Option<bool>,
}

/// What batterystats says of the battery.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// What the system takes as the battery's capacity (the design's).
    pub estimated_mah: Option<u32>,
    /// What it learned at the last full charge, and the range.
    pub learned_mah: Option<u32>,
    pub learned_min_mah: Option<u32>,
    pub learned_max_mah: Option<u32>,
    /// The level history since the stats were reset (numbers only).
    pub history: Vec<HistPoint>,
}

impl Stats {
    /// Learned against estimated capacity (%), when both are there.
    pub fn health_percent(&self) -> Option<f32> {
        let (l, e) = (self.learned_mah?, self.estimated_mah?);
        let p = l as f32 * 100.0 / e as f32;
        (e > 0 && (20.0..=130.0).contains(&p)).then_some(p)
    }
}

/// The most history points kept (more are thinned evenly).
pub const MAX_HISTORY: usize = 3000;

/// `+1h02m03s004ms` (or `0`) as seconds.
pub fn parse_offset(s: &str) -> Option<u32> {
    if s == "0" {
        return Some(0);
    }
    let s = s.strip_prefix('+')?;
    let mut total_ms: u64 = 0;
    let mut num: u64 = 0;
    let mut have = false;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_digit() {
            num = num.checked_mul(10)?.checked_add((c - b'0') as u64)?;
            have = true;
        } else {
            if !have {
                return None;
            }
            let mul = match c {
                b'd' => 86_400_000,
                b'h' => 3_600_000,
                b'm' if b.get(i + 1) == Some(&b's') => {
                    i += 1;
                    1
                }
                b'm' => 60_000,
                b's' => 1000,
                _ => return None,
            };
            total_ms = total_ms.checked_add(num.checked_mul(mul)?)?;
            num = 0;
            have = false;
        }
        i += 1;
    }
    if have {
        return None;
    }
    u32::try_from(total_ms / 1000).ok()
}

/// `dumpsys batterystats`: the capacities and the level history. Only
/// numbers are taken (the history's wake locks and app names are not).
pub fn parse_batterystats(text: &str) -> Stats {
    let mut st = Stats::default();
    let cap = |key: &str| {
        num_after(text, key)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
    };
    st.estimated_mah = cap("Estimated battery capacity:");
    st.learned_mah = cap("Last learned battery capacity:");
    st.learned_min_mah = cap("Min learned battery capacity:");
    st.learned_max_mah = cap("Max learned battery capacity:");
    let mut in_history = false;
    let (mut temp, mut volt, mut charge, mut plugged) = (None, None, None, None);
    for line in text.lines().take(500_000) {
        if line.starts_with("Battery History") {
            in_history = true;
            continue;
        }
        if !in_history {
            continue;
        }
        if line.trim().is_empty() || !line.starts_with(' ') {
            break;
        }
        let mut w = line.split_whitespace();
        let (Some(t), Some(cmd)) = (w.next(), w.next()) else {
            continue;
        };
        let Some(at_s) = parse_offset(t) else {
            continue;
        };
        if !(cmd.starts_with('(') && cmd.ends_with(')')) {
            continue;
        }
        let Some(lv) = w.next() else { continue };
        let level = match lv.parse::<u8>() {
            Ok(l) if lv.len() == 3 && l <= 100 => l,
            _ => continue,
        };
        for tok in w {
            if let Some(v) = tok.strip_prefix("temp=") {
                temp = v.parse::<i32>().ok().filter(|t| (-400..=1200).contains(t));
            } else if let Some(v) = tok.strip_prefix("volt=") {
                volt = v.parse::<i64>().ok().and_then(mv);
            } else if let Some(v) = tok.strip_prefix("charge=") {
                charge = v.parse::<i32>().ok().filter(|&c| c > 0);
            } else if tok == "+plugged" {
                plugged = Some(true);
            } else if tok == "-plugged" {
                plugged = Some(false);
            }
        }
        st.history.push(HistPoint {
            at_s,
            level,
            temp_dc: temp,
            volt_mv: volt,
            charge_mah: charge,
            plugged,
        });
    }
    if st.history.len() > MAX_HISTORY {
        let n = st.history.len();
        st.history = (0..MAX_HISTORY)
            .map(|i| st.history[i * (n - 1) / (MAX_HISTORY - 1)])
            .collect();
    }
    st
}

/// The slow reads, on request: the health HAL's dump (or healthd's),
/// batterystats, and on Android 14+ the battery broadcast's cycle count.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Deep {
    pub battery: Battery,
    pub stats: Option<Stats>,
    /// The sources that answered nothing usable.
    pub silent: Vec<&'static str>,
}

pub const DEEP_TIMEOUT: Duration = Duration::from_secs(90);
pub const MAX_DEEP: usize = 48 * 1024 * 1024;

/// [`Deep`]: one command of several slow reads; `now` is the last tick's
/// battery (its values are kept, the deep reads fill what it lacks).
pub fn deep(dev: &Device, sdk: Option<u32>, now: &Battery, ctl: &Ctl) -> Result<Deep> {
    let mut parts = vec![
        (
            "hal".to_owned(),
            Cmd::new("dumpsys")
                .lit("android.hardware.health.IHealth/default")
                .quiet(),
        ),
        (
            "healthd".to_owned(),
            Cmd::new("dumpsys").lit("batteryproperties").quiet(),
        ),
        (
            "stats".to_owned(),
            Cmd::new("dumpsys").lit("batterystats").quiet(),
        ),
    ];
    if sdk.is_none_or(|s| s >= 34) {
        parts.push((
            "sticky".to_owned(),
            Cmd::new("dumpsys")
                .lit("activity")
                .lit("broadcasts")
                .quiet(),
        ));
    }
    let m = super::run_parts(dev, parts, ctl, MAX_DEEP)?;
    Ok(parse_deep(now, &m))
}

/// [`deep`]'s parts parsed.
pub fn parse_deep(now: &Battery, m: &BTreeMap<String, String>) -> Deep {
    let mut d = Deep {
        battery: now.clone(),
        ..Deep::default()
    };
    let before = d.battery.clone();
    for tag in ["hal", "healthd"] {
        if let Some(t) = m.get(tag) {
            apply_hal(&mut d.battery, t);
        }
    }
    if d.battery == before {
        d.silent.push("health HAL dump");
    }
    match m.get("stats").map(|t| parse_batterystats(t)) {
        Some(s) if s.estimated_mah.is_some() || !s.history.is_empty() => d.stats = Some(s),
        _ => d.silent.push("batterystats"),
    }
    if let Some(t) = m.get("sticky") {
        match sticky_cycles(t) {
            Some(c) => d.battery.set_cycles("battery broadcast (Android 14+)", c),
            None => d.silent.push("battery broadcast"),
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units() {
        assert_eq!(ua_to_ma(1_234_567), Some(1234));
        assert_eq!(ua_to_ma(4000), Some(4));
        assert_eq!(vendor_ma(-452), Some(-452)); // Samsung's mA
        assert_eq!(vendor_ma(-812_345), Some(-812));
        assert_eq!(ua_to_ma(0), Some(0));
        assert_eq!(ua_to_ma(99_000_000_000), None);
        assert_eq!(mah(4_123_000), Some(4123));
        assert_eq!(mah(4123), Some(4123));
        assert_eq!(charge_counter_mah(92_000, Some(2)), Some(92));
        assert_eq!(charge_counter_mah(4123, Some(78)), Some(4123));
        assert_eq!(charge_counter_mah(3_412_000, Some(78)), Some(3412));
        assert_eq!(charge_counter_mah(92_000, None), Some(92));
        assert_eq!(mah(-1), None);
        assert_eq!(mv(4_012_000), Some(4012));
        assert_eq!(mv(4012), Some(4012));
    }

    #[test]
    fn android_14() {
        let b = parse_dumpsys(
            "Current Battery Service state:\n  AC powered: false\n  USB powered: true\n  Max charging current: 3000000\n  Max charging voltage: 5000000\n  Charge counter: 3412000\n  status: 2\n  health: 2\n  level: 78\n  scale: 100\n  voltage: 4012\n  temperature: 312\n  technology: Li-ion\n  Charging state: 4\n  Charging policy: 1\n  Capacity level: 3\n",
        );
        assert_eq!(b.level, Some(78));
        assert_eq!(b.plugged, vec!["USB"]);
        assert_eq!(b.status, Some(2));
        assert_eq!(b.temp_dc, Some(312));
        assert_eq!(b.voltage_mv, Some(4012));
        assert_eq!(b.charge_counter_mah, Some(3412));
        assert_eq!(b.max_charge_mw, Some(15_000));
        assert_eq!(b.charging_state, Some(4));
        assert_eq!(charging_state_label(4), Some("long life (charge limited)"));
        // (Capacity level is not the level)
        assert_eq!(b.cycles, None);
        assert!(b.missing().contains(&"cycle count"));
        assert_eq!(b.charging(), "USB, charging");
    }

    #[test]
    fn sysfs_fills_what_dumpsys_lacks() {
        let mut b = parse_dumpsys("  level: 50\n  scale: 100\n  voltage: 3900\n");
        apply_sysfs(
            &mut b,
            &[
                ("battery", "cycle_count", "412\n"),
                ("battery", "charge_full", "4123000"),
                ("battery", "charge_full_design", "4614000"),
                ("battery", "voltage_now", "4100000"),
                ("battery", "current_now", "-812345"),
                ("battery", "temp", "29100"),
                ("battery", "charge_type", "Fast"),
                ("bms", "cycle_count", "999"),
            ],
        );
        assert_eq!(b.cycles, Some(412));
        assert_eq!(b.sources["cycle count"], "sysfs battery/cycle_count");
        assert_eq!(b.full_mah, Some(4123));
        assert_eq!(b.design_mah, Some(4614));
        let h = b.health_percent().unwrap();
        assert!((h - 89.36).abs() < 0.1, "{h}");
        // dumpsys's voltage kept
        assert_eq!(b.voltage_mv, Some(3900));
        assert_eq!(b.current_now_ma, Some(-812));
        // (m°C)
        assert_eq!(b.temp_dc, Some(291));
        assert!(b.charging().contains("(fast)"));
    }

    #[test]
    fn vendor_and_broken_values() {
        // Samsung: mA in "current now", a duplicate charge counter line
        let b = parse_dumpsys(
            "  level: 64\n  scale: 100\n  current now: 1450\n  charge counter: 2989000\n  LED Charging: true\n  mSecPlugTypeSummary: 1\n",
        );
        assert_eq!(b.current_now_ma, Some(1450));
        assert_eq!(b.charge_counter_mah, Some(2989));
        // garbage, a scale of 0, a cycle count of -1
        let b =
            parse_dumpsys("  level: x\n  scale: 0\n  temperature: 99999\n  cycle count: -1\n: :\n");
        assert_eq!(b.level, None);
        assert_eq!(b.temp_dc, None);
        assert_eq!(b.cycles, None);
        // a capacity ratio nobody believes
        let b = Battery {
            full_mah: Some(9000),
            design_mah: Some(3000),
            ..Battery::default()
        };
        assert_eq!(b.health_percent(), None);
    }

    #[test]
    fn hal_and_broadcast() {
        let mut b = Battery::default();
        apply_hal(
            &mut b,
            "ac: 0 usb: 1 wireless: 0 dock: 0 current_max: 500000 voltage_max: 5000000\nstatus: 2 health: 2 present: 1\nlevel: 78 voltage: 4012 temp: 312\ncurrent now: 1234567\ncurrent avg: 1100000\ncharge counter: 3412000\ncycle count: 412\nFull charge: 4123000\n",
        );
        assert_eq!(b.cycles, Some(412));
        assert_eq!(b.full_mah, Some(4123));
        assert_eq!(b.current_avg_ma, Some(1100));
        assert_eq!(b.design_mah, None);
        assert_eq!(
            sticky_cycles("Bundle[{android.os.extra.CYCLE_COUNT=17, level=80}]"),
            Some(17)
        );
        assert_eq!(sticky_cycles("nothing"), None);
    }

    #[test]
    fn offsets() {
        assert_eq!(parse_offset("0"), Some(0));
        assert_eq!(parse_offset("+1s021ms"), Some(1));
        assert_eq!(parse_offset("+12m03s004ms"), Some(723));
        assert_eq!(parse_offset("+1h00m00s000ms"), Some(3600));
        assert_eq!(parse_offset("+2d1h"), Some(2 * 86400 + 3600));
        assert_eq!(parse_offset("+1x"), None);
        assert_eq!(parse_offset("+12"), None);
        assert_eq!(parse_offset("RESET"), None);
    }

    #[test]
    fn batterystats() {
        let s = parse_batterystats(
            "Battery History (1% used):\n                    0 (15) RESET:TIME: 2026-12-01-08-00-00\n                    0 (2) 100 status=full temp=280 volt=4350 charge=4120 +plugged +wake_lock=u0a12:\"secret\"\n           +1s021ms (2) 100 -plugged\n       +12m03s004ms (2) 095 temp=301 charge=3910\n\nStatistics since last charge:\n  Estimated battery capacity: 4614 mAh\n  Last learned battery capacity: 4123 mAh\n  Min learned battery capacity: 4050 mAh\n",
        );
        assert_eq!(s.estimated_mah, Some(4614));
        assert_eq!(s.learned_mah, Some(4123));
        assert_eq!(s.learned_max_mah, None);
        assert!((s.health_percent().unwrap() - 89.36).abs() < 0.1);
        assert_eq!(s.history.len(), 3);
        assert_eq!(s.history[0].charge_mah, Some(4120));
        assert_eq!(s.history[0].plugged, Some(true));
        assert_eq!(s.history[1].plugged, Some(false));
        // (values carry on until they change)
        assert_eq!(s.history[1].volt_mv, Some(4350));
        assert_eq!(s.history[2].at_s, 723);
        assert_eq!(s.history[2].level, 95);
        assert_eq!(s.history[2].temp_dc, Some(301));
        // a long history is thinned to the bound
        let mut t = String::from("Battery History:\n");
        for i in 0..10_000 {
            t.push_str(&format!("  +{i}s000ms (2) 050 charge=2000\n"));
        }
        let s = parse_batterystats(&t);
        assert_eq!(s.history.len(), MAX_HISTORY);
        assert_eq!(s.history.last().unwrap().at_s, 9999);
    }
}
