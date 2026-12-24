//! Device info: properties (read with random separators, so a value cannot
//! imitate the next one), battery, storage, memory, display, uptime - and
//! the screenshot.

use std::time::Duration;

use buddy_adb::text::clean_line;
use buddy_adb::{AdbError, Ctl, Result};

use crate::{Cmd, Device, SHORT, cmd};

/// The properties the Info pane shows.
pub const INFO_PROPS: &[&str] = &[
    "ro.product.manufacturer",
    "ro.product.model",
    "ro.product.device",
    "ro.serialno",
    "ro.build.version.release",
    "ro.build.version.sdk",
    "ro.build.version.security_patch",
    "ro.build.fingerprint",
    "ro.product.cpu.abi",
    "ro.boot.verifiedbootstate",
    "ro.boot.flash.locked",
    "ro.crypto.state",
    "persist.sys.timezone",
];

/// The values of `keys`, one `getprop` each, separated by a random marker.
pub fn props(dev: &Device, keys: &[&str]) -> Result<Vec<(String, String)>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let mark = format!("BUDDY{}", buddy_adb::shell::marker());
    let mut c: Option<Cmd> = None;
    for k in keys {
        if !cmd::is_property(k) {
            return Err(AdbError::Refused("not a property name".into()));
        }
        let one = Cmd::new("getprop")
            .arg(k)?
            .then(Cmd::new("echo").arg(&mark)?);
        c = Some(match c {
            None => one,
            Some(c) => c.then(one),
        });
    }
    let out = dev.run_ok(&c.unwrap(), &Ctl::timeout(SHORT))?.stdout_text();
    let parts: Vec<&str> = out.split(&format!("{mark}\n")).collect();
    // exactly one part per key, and nothing after the last marker
    if parts.len() != keys.len() + 1 || !parts[keys.len()].is_empty() {
        return Err(AdbError::Protocol(
            "the properties did not come back in order".into(),
        ));
    }
    Ok(keys
        .iter()
        .zip(parts)
        .map(|(k, v)| ((*k).to_owned(), clean_line(v.trim_end_matches('\n'), 500)))
        .collect())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub props: Vec<(String, String)>,
    /// Lines of (label, value), already cleaned.
    pub facts: Vec<(String, String)>,
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':').map(str::trim))
}

/// Everything the Info pane shows. Each fact is optional: one that fails is
/// shown as such, the rest still come.
pub fn read(dev: &Device) -> Result<Info> {
    // (the facts are separate commands - `dumpsys` and `wm` start a
    // runtime on the phone - asked together: adbd serves several shells
    // at once, so the pane waits for the slowest, not the sum. The
    // properties come first, as one cheap command: a phone that cannot
    // answer that is not asked six more times (review F8).)
    type Fact = Result<String>;
    let props = props(dev, INFO_PROPS)?;
    let results: Vec<Fact> = std::thread::scope(|s| {
        let facts: [std::thread::ScopedJoinHandle<'_, Fact>; 6] = [
            s.spawn(|| retried(|| shell_user(dev))),
            s.spawn(|| retried(|| battery(dev))),
            s.spawn(|| retried(|| storage(dev))),
            s.spawn(|| retried(|| memory(dev))),
            s.spawn(|| retried(|| display(dev))),
            s.spawn(|| retried(|| uptime(dev))),
        ];
        facts
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    let labels = [
        "Shell user",
        "Battery",
        "Storage (/data)",
        "Memory",
        "Display",
        "Up for",
    ];
    let facts = labels
        .iter()
        .zip(results)
        .map(|(label, v)| {
            (
                (*label).to_owned(),
                match v {
                    Ok(v) => clean_line(&v, 300),
                    Err(e) => format!("({e})"),
                },
            )
        })
        .collect();
    Ok(Info { props, facts })
}

/// A fact that failed on a busy phone (adbd with too many shells open,
/// a service restarting) is asked once more; a cancel, a timeout or a lost
/// connection is not (review F7).
fn retried(f: impl Fn() -> Result<String>) -> Result<String> {
    match f() {
        Err(e)
            if !e.is_connection()
                && e != buddy_adb::AdbError::Cancelled
                && e != buddy_adb::AdbError::Timeout =>
        {
            f()
        }
        r => r,
    }
}

fn shell_user(dev: &Device) -> Result<String> {
    dev.text(&Cmd::new("id").lit("-u")).map(|u| match u.trim() {
        "0" => "root (uid 0)".to_owned(),
        "2000" => "shell (uid 2000)".to_owned(),
        u => format!("uid {u}"),
    })
}

fn battery(dev: &Device) -> Result<String> {
    let b = dev.text(&Cmd::new("dumpsys").lit("battery"))?;
    let level = field(&b, "level").unwrap_or("?");
    let temp = field(&b, "temperature")
        .and_then(|t| t.parse::<f32>().ok())
        .map(|t| format!(", {:.1} °C", t / 10.0))
        .unwrap_or_default();
    let status = match field(&b, "status") {
        Some("2") => ", charging",
        Some("3") => ", discharging",
        Some("4") => ", not charging",
        Some("5") => ", full",
        _ => "",
    };
    Ok(format!("{level} %{status}{temp}"))
}

fn storage(dev: &Device) -> Result<String> {
    dev.text(&Cmd::new("df").lit("-k").lit("/data")).map(|t| {
        t.lines()
            .nth(1)
            .map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                match (
                    w.get(1).and_then(|t| df_kib(t)),
                    w.get(3).and_then(|f| df_kib(f)),
                ) {
                    (Some(total), Some(free)) => {
                        format!("{} free of {}", human_kib(free), human_kib(total))
                    }
                    _ => l.to_owned(),
                }
            })
            .unwrap_or_default()
    })
}

fn memory(dev: &Device) -> Result<String> {
    dev.text(&Cmd::new("cat").lit("/proc/meminfo")).map(|m| {
        let kib = |k: &str| {
            field(&m, k)
                .and_then(|v| v.trim_end_matches("kB").trim().parse::<u64>().ok())
                .unwrap_or(0)
        };
        format!(
            "{} available of {}",
            human_kib(kib("MemAvailable")),
            human_kib(kib("MemTotal"))
        )
    })
}

fn display(dev: &Device) -> Result<String> {
    dev.text(&Cmd::new("wm").lit("size")).and_then(|s| {
        let d = dev.text(&Cmd::new("wm").lit("density"))?;
        Ok(format!(
            "{} px, {} dpi",
            s.rsplit(':').next().unwrap_or("").trim(),
            d.rsplit(':').next().unwrap_or("").trim()
        ))
    })
}

fn uptime(dev: &Device) -> Result<String> {
    dev.text(&Cmd::new("cat").lit("/proc/uptime")).map(|u| {
        let secs = u
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0) as u64;
        format!("{} h {} min", secs / 3600, secs / 60 % 60)
    })
}

pub fn human_kib(kib: u64) -> String {
    human_bytes(kib.saturating_mul(1024))
}

/// A size as `df` prints it, in KiB: a number of 1K blocks (toybox's
/// `df -k`), or Android 5 toolbox's own sizes, which ignore `-k`
/// (`12.5G`, `512M`, `980K`: 012-correctness Info 8).
pub fn df_kib(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mul) = match s.chars().last()? {
        'K' | 'k' => (&s[..s.len() - 1], 1.0),
        'M' | 'm' => (&s[..s.len() - 1], 1024.0),
        'G' | 'g' => (&s[..s.len() - 1], 1024.0 * 1024.0),
        'T' | 't' => (&s[..s.len() - 1], 1024.0 * 1024.0 * 1024.0),
        c if c.is_ascii_digit() => return s.parse().ok(),
        _ => return None,
    };
    let v: f64 = num.parse().ok()?;
    (v.is_finite() && v >= 0.0).then_some((v * mul) as u64)
}

pub fn human_bytes(b: u64) -> String {
    const U: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < U.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[u])
    }
}

/// The largest screenshot taken.
pub const MAX_SCREENSHOT: usize = 32 * 1024 * 1024;

/// A screenshot as PNG (`screencap -p` through exec:, binary-clean), its
/// signature and IHDR checked.
pub fn screenshot(dev: &Device) -> Result<Vec<u8>> {
    let png = dev.exec(
        &Cmd::new("screencap").lit("-p"),
        &Ctl::timeout(Duration::from_secs(20)),
        MAX_SCREENSHOT,
    )?;
    if png.len() < 33 || !png.starts_with(b"\x89PNG\r\n\x1a\n") || &png[12..16] != b"IHDR" {
        return Err(AdbError::Protocol("screencap did not give a PNG".into()));
    }
    Ok(png)
}

/// `screencap` without `-p`: its raw pixels (width, height, format,
/// Android 9+ a colour space, then RGBA) - no PNG made on the phone, which
/// is what made the screenshot loop slow.
pub fn screenshot_raw(dev: &Device, ctl: &Ctl) -> Result<Vec<u8>> {
    // (read as it comes, the buffer sized once from the header: one 10 MB
    // picture is one allocation, not a doubling run)
    let mut out: Vec<u8> = Vec::new();
    let mut sized = false;
    let mut too_large = false;
    buddy_adb::shell::exec_streaming(&dev.adb, &dev.t, b"screencap", ctl, &mut |d| {
        if out.len() + d.len() > MAX_SCREENSHOT {
            too_large = true;
            return false;
        }
        out.extend_from_slice(d);
        if !sized && out.len() >= 12 {
            sized = true;
            let le = |i: usize| u32::from_le_bytes(out[i..i + 4].try_into().unwrap()) as usize;
            let want = (le(0).saturating_mul(le(4)).saturating_mul(4)).saturating_add(16);
            if want <= MAX_SCREENSHOT {
                out.reserve_exact(want.saturating_sub(out.len()));
            }
        }
        true
    })
    .map_err(|e| {
        if too_large {
            AdbError::TooLarge("the screenshot")
        } else {
            e
        }
    })?;
    if out.len() < 12 {
        return Err(AdbError::Protocol("screencap gave no picture".into()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_kib(1024 * 1024), "1.0 GiB");
        // (toybox's df -k, and Android 5 toolbox's own sizes)
        assert_eq!(df_kib("123456"), Some(123_456));
        assert_eq!(df_kib("12.5G"), Some(13_107_200));
        assert_eq!(df_kib("512M"), Some(524_288));
        assert_eq!(df_kib("980K"), Some(980));
        assert_eq!(df_kib("x"), None);
    }
}
