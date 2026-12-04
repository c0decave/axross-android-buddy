//! Waking, locking and unlocking the phone's screen over ADB (`adb shell
//! input`), on workers. The lock screen is out of the companion's reach
//! (its accessibility service sees no keyguard), so this goes through
//! ADB, whatever the companion's switches say: a strong capability that
//! USB debugging gives, said so in the window.
//!
//! - Wake: `KEYCODE_WAKEUP`.
//! - Lock: `KEYCODE_SLEEP`; POWER only if the screen is still on after it
//!   (`dumpsys power`: never a POWER that would turn a dark screen on).
//! - Unlock: woken, the lock screen read (`dumpsys window policy`: showing,
//!   secure; `dumpsys lock_settings`: PIN, password or pattern). Without a
//!   secure lock it is dismissed (`wm dismiss-keyguard`, a swipe up on
//!   older Androids). With one the user gives the PIN or password, typed
//!   with `input text` and Enter, or draws the pattern, sent as one gesture
//!   (`input motionevent`, Android 10+) at the pattern view's place as
//!   `uiautomator dump` reads it - never a guessed place. Fingerprint and
//!   face can't be given from a computer.
//!
//! The secret is never logged, saved or printed (crate::secret): one
//! attempt, then it is gone. An attempt is never repeated by itself; the
//! window stops after two wrong ones (Android's lockout and wipe policies
//! count them too).

use std::time::Duration;

use buddy_adb::Ctl;
use buddy_device::{Cmd, Device, SHORT};

use crate::jobs::{DeviceKey, Event, Jobs};
use crate::secret::Secret;

/// Wrong attempts after which the window stops offering more.
pub const MAX_TRIES: u8 = 2;

/// The kind of lock the phone has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKind {
    /// No lock screen at all.
    None,
    /// A lock screen without a secret (swipe).
    Swipe,
    Pin,
    Password,
    Pattern,
    /// Secure, but which kind could not be read.
    Unknown,
}

impl LockKind {
    pub fn label(self) -> &'static str {
        match self {
            LockKind::None => "no lock screen",
            LockKind::Swipe => "swipe",
            LockKind::Pin => "PIN",
            LockKind::Password => "password",
            LockKind::Pattern => "pattern",
            LockKind::Unknown => "a lock of an unknown kind",
        }
    }
}

/// The lock screen as read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keyguard {
    pub sdk: u32,
    /// The screen is on (None: not read).
    pub screen_on: Option<bool>,
    pub showing: bool,
    pub secure: bool,
    pub kind: LockKind,
}

/// What an unlock worker says back.
#[derive(Debug)]
pub enum UnlockEvent {
    /// The phone woken and its lock screen read (Unlock…'s first step).
    Inspected(Result<Keyguard, String>),
    /// Wake, Lock or a lock screen without a secret dismissed: (what, outcome).
    Done(String, Result<String, String>),
    /// An attempt with a secret: Ok(true) unlocked, Ok(false) still locked
    /// (a wrong one), Err - not tried, and why (not counted).
    Attempt(Result<bool, String>),
}

fn send(jobs: &Jobs, key: DeviceKey, ev: UnlockEvent) {
    jobs.send(Event::Unlock { key, ev }, None);
}

/// `mWakefulness=` of `dumpsys power`: the screen is on (Awake, or a
/// screen saver), off (Asleep, Dozing - the always-on display is "off").
pub fn parse_wakefulness(text: &str) -> Option<bool> {
    text.lines().find_map(|l| {
        let v = l.trim().strip_prefix("mWakefulness=")?;
        Some(matches!(v.trim(), "Awake" | "Dreaming"))
    })
}

/// `key=value` words of a text (the first of each key wins).
fn words<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<(&'a str, &'a str)> {
    lines
        .flat_map(|l| l.split_whitespace())
        .filter_map(|w| w.split_once('='))
        .collect()
}

fn first_bool(pairs: &[(&str, &str)], keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| {
        pairs
            .iter()
            .find(|(n, _)| n == k)
            .and_then(|(_, v)| match v.trim_end_matches(',') {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            })
    })
}

/// (showing, secure) of the lock screen from `dumpsys window policy`: the
/// KeyguardServiceDelegate's block (Android 5 on) first, the older and
/// newer names after (`mShowingLockscreen`, `mKeyguardShowing`).
pub fn parse_keyguard(text: &str) -> Option<(bool, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let block: Vec<&str> = match lines
        .iter()
        .position(|l| l.contains("KeyguardServiceDelegate"))
    {
        Some(i) => {
            let ind = lines[i].len() - lines[i].trim_start().len();
            lines[i + 1..]
                .iter()
                .take_while(|l| l.trim().is_empty() || l.len() - l.trim_start().len() > ind)
                .copied()
                .collect()
        }
        None => Vec::new(),
    };
    let inner = words(block.iter().copied());
    let all = words(lines.iter().copied());
    let showing = first_bool(&inner, &["showing"]).or_else(|| {
        first_bool(
            &all,
            &[
                "mShowingLockscreen",
                "mKeyguardShowing",
                "isKeyguardShowing",
            ],
        )
    })?;
    let secure = first_bool(&inner, &["secure"])
        .or_else(|| first_bool(&all, &["mIsSecure", "isKeyguardSecure"]))
        .unwrap_or(false);
    Some((showing, secure))
}

/// The credential's kind from `dumpsys lock_settings`: `CredentialType:`
/// (Android 11 on), else the password quality (`Quality:`, numbers as
/// DevicePolicyManager's PASSWORD_QUALITY_*).
pub fn parse_credential(text: &str) -> Option<LockKind> {
    for l in text.lines() {
        let t = l.trim();
        if let Some(v) = t.strip_prefix("CredentialType:") {
            let v = v.trim().to_ascii_uppercase();
            return Some(if v.contains("PATTERN") {
                LockKind::Pattern
            } else if v.contains("PIN") {
                LockKind::Pin
            } else if v.contains("PASSWORD") {
                LockKind::Password
            } else if v.contains("NONE") {
                LockKind::Swipe
            } else {
                LockKind::Unknown
            });
        }
    }
    for l in text.lines() {
        if let Some(v) = l.trim().strip_prefix("Quality:")
            && let Ok(q) = v.trim().parse::<u32>()
        {
            return Some(match q {
                0 => LockKind::Swipe,
                0x10000 => LockKind::Pattern,
                0x20000 | 0x30000 => LockKind::Pin,
                0x40000 | 0x50000 | 0x60000 => LockKind::Password,
                _ => LockKind::Unknown,
            });
        }
    }
    None
}

/// The pattern view's place on the screen, from `uiautomator dump`'s XML:
/// the node of `com.android.systemui:id/lockPatternView` and its `bounds`.
pub fn pattern_bounds(xml: &str) -> Option<(i32, i32, i32, i32)> {
    let at = xml.find("id/lockPatternView\"")?;
    // (the node's attributes: from its "<node" to its end)
    let start = xml[..at].rfind("<node")?;
    let end = at + xml[at..].find('>')?;
    let node = &xml[start..end];
    let b = node.split("bounds=\"").nth(1)?.split('"').next()?;
    let nums: Vec<i32> = b
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect();
    let [l, t, r, bt] = nums.as_slice() else {
        return None;
    };
    (r - l >= 90 && bt - t >= 90).then_some((*l, *t, *r, *bt))
}

/// A pattern as the dots' numbers 1..9 (left to right, top to bottom):
/// at least four, each once.
pub fn valid_pattern(dots: &[u8]) -> bool {
    dots.len() >= 4
        && dots.iter().all(|d| (1..=9).contains(d))
        && (1..=9u8).all(|d| dots.iter().filter(|x| **x == d).count() <= 1)
}

/// The dot halfway between two (1..9), when there is one: Android takes
/// it into the pattern when a line passes over it.
pub fn between(a: u8, b: u8) -> Option<u8> {
    let (ar, ac) = ((a - 1) / 3, (a - 1) % 3);
    let (br, bc) = ((b - 1) / 3, (b - 1) % 3);
    ((ar + br) % 2 == 0 && (ac + bc) % 2 == 0 && a != b)
        .then(|| (ar + br) / 2 * 3 + (ac + bc) / 2 + 1)
}

/// The gesture of a pattern: (x, y) points, the dots' centres in the view
/// and steps between them.
pub fn pattern_points(dots: &[u8], bounds: (i32, i32, i32, i32)) -> Vec<(i32, i32)> {
    let (l, t, r, b) = bounds;
    let centre = |d: u8| {
        let (row, col) = (i32::from((d - 1) / 3), i32::from((d - 1) % 3));
        (
            l + (r - l) * (2 * col + 1) / 6,
            t + (b - t) * (2 * row + 1) / 6,
        )
    };
    let mut out = Vec::new();
    for (k, d) in dots.iter().enumerate() {
        let (x, y) = centre(*d);
        if k > 0 {
            let (px, py) = centre(dots[k - 1]);
            for s in 1..4 {
                out.push((px + (x - px) * s / 4, py + (y - py) * s / 4));
            }
        }
        out.push((x, y));
    }
    out
}

/// What a text-typing secret may hold: printable ASCII (`input text`
/// types nothing else), 1 to 64 characters.
pub fn typable(s: &str) -> Result<(), &'static str> {
    if s.is_empty() {
        return Err("nothing typed");
    }
    if s.len() > 64 {
        return Err("too long (64 characters at most)");
    }
    if !s.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        return Err(
            "only plain ASCII letters, digits, symbols and spaces can be typed over ADB - unlock on the phone",
        );
    }
    Ok(())
}

// gui-worker: the unlock jobs' helpers below
fn sdk(dev: &Device) -> u32 {
    dev.text(&Cmd::new("getprop").lit("ro.build.version.sdk"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

// gui-worker: the unlock jobs
fn shell(dev: &Device, c: &Cmd) -> Result<String, String> {
    let out = dev
        .run(c, &Ctl::timeout(SHORT))
        .map_err(|e| e.to_string())?;
    if out.status != 0 {
        let t = String::from_utf8_lossy(if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        })
        .into_owned();
        return Err(buddy_adb::text::clean_line(t.trim(), 200));
    }
    Ok(out.stdout_text())
}

// gui-worker: the unlock jobs
fn key_event(dev: &Device, name: &'static str) -> Result<(), String> {
    shell(dev, &Cmd::new("input").lit("keyevent").lit(name)).map(|_| ())
}

// gui-worker: the unlock jobs
fn screen_on(dev: &Device) -> Option<bool> {
    shell(dev, &Cmd::new("dumpsys").lit("power"))
        .ok()
        .and_then(|t| parse_wakefulness(&t))
}

// gui-worker: the unlock jobs
fn wake(dev: &Device, sdk: u32) -> Result<(), String> {
    if sdk >= 20 || sdk == 0 {
        return key_event(dev, "KEYCODE_WAKEUP");
    }
    // (before KEYCODE_WAKEUP: POWER, only when the screen is off)
    if screen_on(dev) == Some(false) {
        key_event(dev, "KEYCODE_POWER")?;
    }
    Ok(())
}

// gui-worker: the unlock jobs
fn read(dev: &Device, sdk: u32) -> Result<Keyguard, String> {
    let policy = shell(dev, &Cmd::new("dumpsys").lit("window").lit("policy"))?;
    let (showing, secure) = match parse_keyguard(&policy) {
        Some(x) => x,
        None => {
            let all = shell(dev, &Cmd::new("dumpsys").lit("window"))?;
            parse_keyguard(&all)
                .ok_or("the lock screen's state could not be read (dumpsys window)")?
        }
    };
    let kind = if !showing && !secure {
        LockKind::None
    } else if !secure {
        LockKind::Swipe
    } else {
        shell(dev, &Cmd::new("dumpsys").lit("lock_settings"))
            .ok()
            .and_then(|t| parse_credential(&t))
            .filter(|k| !matches!(k, LockKind::Swipe | LockKind::None))
            .unwrap_or(LockKind::Unknown)
    };
    Ok(Keyguard {
        sdk,
        screen_on: screen_on(dev),
        showing,
        secure,
        kind,
    })
}

// gui-worker: the unlock jobs' waits for the phone
fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Wake.
pub fn wake_up(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("unlock", move |jobs| {
        let r = wake(&dev, sdk(&dev)).map(|_| "the screen is on".to_owned());
        send(jobs, key, UnlockEvent::Done("Wake".into(), r));
    });
}

/// Lock: SLEEP, then POWER only if the screen is still on.
pub fn lock(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("unlock", move |jobs| {
        let r = (|| -> Result<String, String> {
            let sdk = sdk(&dev);
            if sdk >= 20 || sdk == 0 {
                key_event(&dev, "KEYCODE_SLEEP")?;
                pause(400);
            }
            match screen_on(&dev) {
                Some(true) => {
                    key_event(&dev, "KEYCODE_POWER")?;
                    Ok("locked (with the power key)".into())
                }
                Some(false) => Ok("locked".into()),
                None => Ok("the lock key was sent (the screen's state could not be read)".into()),
            }
        })();
        send(jobs, key, UnlockEvent::Done("Lock".into(), r));
    });
}

/// Unlock's first step: woken, the lock screen read; one without a secret
/// is dismissed at once.
pub fn inspect(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("unlock", move |jobs| {
        let sdk = sdk(&dev);
        let r = (|| -> Result<Keyguard, String> {
            wake(&dev, sdk)?;
            pause(400);
            read(&dev, sdk)
        })();
        let swipe = matches!(&r, Ok(k) if k.showing && !k.secure);
        log::info!(
            "unlock: the lock screen read: {}",
            match &r {
                Ok(k) if !k.showing => "not showing".to_owned(),
                Ok(k) => format!("showing, {}", k.kind.label()),
                Err(e) => format!("not read ({e})"),
            }
        );
        send(jobs, key.clone(), UnlockEvent::Inspected(r));
        if swipe {
            let r = dismiss(&dev, sdk).and_then(|_| {
                pause(500);
                match read(&dev, sdk)? {
                    k if !k.showing => Ok("unlocked (no secret needed)".to_owned()),
                    _ => Err("the lock screen is still there: unlock on the phone".to_owned()),
                }
            });
            send(jobs, key, UnlockEvent::Done("Unlock".into(), r));
        }
    });
}

/// The lock screen asked to go (a swipe lock goes; a secure one shows its
/// PIN, password or pattern entry).
// gui-worker: the unlock jobs
fn dismiss(dev: &Device, sdk: u32) -> Result<(), String> {
    if sdk >= 26 {
        shell(dev, &Cmd::new("wm").lit("dismiss-keyguard")).map(|_| ())
    } else {
        // (older: a swipe up from the bottom)
        let (w, h) = shell(dev, &Cmd::new("wm").lit("size"))
            .ok()
            .and_then(|t| {
                let s = t.lines().last()?.rsplit(' ').next()?.to_owned();
                let (w, h) = s.trim().split_once('x')?;
                Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?))
            })
            .unwrap_or((1080, 1920));
        shell(
            dev,
            &Cmd::new("input")
                .lit("swipe")
                .arg(&(w / 2).to_string())
                .map_err(|e| e.to_string())?
                .arg(&(h * 4 / 5).to_string())
                .map_err(|e| e.to_string())?
                .arg(&(w / 2).to_string())
                .map_err(|e| e.to_string())?
                .arg(&(h / 4).to_string())
                .map_err(|e| e.to_string())?
                .lit("250"),
        )
        .map(|_| ())
    }
}

/// What an attempt gives: a PIN or password typed, or a pattern drawn.
pub enum Given {
    Text(Secret),
    /// The dots 1..9 as digits ("1478").
    Pattern(Secret),
}

/// One attempt - never repeated by itself. The secret goes into one
/// command and is dropped (overwritten) with the job.
pub fn attempt(jobs: &Jobs, key: DeviceKey, dev: Device, given: Given) {
    jobs.spawn("unlock", move |jobs| {
        let secret = match &given {
            Given::Text(s) | Given::Pattern(s) => s,
        };
        let r = try_once(&dev, &given).map_err(|e| secret.redact(&e));
        log::info!(
            "unlock: an attempt ({}): {}",
            if matches!(given, Given::Text(_)) {
                "typed"
            } else {
                "pattern"
            },
            match &r {
                Ok(true) => "unlocked",
                Ok(false) => "still locked",
                Err(_) => "not tried",
            }
        );
        drop(given);
        send(jobs, key, UnlockEvent::Attempt(r));
    });
}

// gui-worker: attempt's job
fn try_once(dev: &Device, given: &Given) -> Result<bool, String> {
    let sdk = sdk(dev);
    if matches!(given, Given::Pattern(_)) && sdk != 0 && sdk < 29 {
        return Err("drawing a pattern needs Android 10 or later (input motionevent): unlock on the phone - nothing was sent".into());
    }
    wake(dev, sdk)?;
    pause(300);
    let k = read(dev, sdk)?;
    if !k.showing {
        return Ok(true);
    }
    // the entry of the PIN, password or pattern up
    dismiss(dev, sdk)?;
    pause(700);
    let mut c = match given {
        Given::Text(s) => {
            typable(s.expose()).map_err(str::to_owned)?;
            let mut c: Option<Cmd> = None;
            for part in crate::link::input_text_args(s.expose()) {
                let one = Cmd::new("input")
                    .lit("text")
                    .arg(&part)
                    .map_err(|_| "a character that can't be typed".to_owned())?;
                // (`&&`: no Enter after a part that failed - a half PIN is
                // never submitted - and the failure is this command's)
                c = Some(match c {
                    Some(c) => c.and(one),
                    None => one,
                });
            }
            c.ok_or("nothing typed")?
                .and(Cmd::new("input").lit("keyevent").lit("KEYCODE_ENTER"))
        }
        Given::Pattern(s) => {
            let dots: Vec<u8> = s.expose().bytes().map(|b| b.wrapping_sub(b'0')).collect();
            if !valid_pattern(&dots) {
                return Err("a pattern joins at least four dots, each once".into());
            }
            let path = "/data/local/tmp/buddy-keyguard.xml";
            let xml = shell(
                dev,
                &Cmd::new("uiautomator")
                    .lit("dump")
                    .lit(path)
                    .then(Cmd::new("cat").lit(path))
                    .then(Cmd::new("rm").lit("-f").lit(path)),
            )
            .unwrap_or_default();
            let bounds = pattern_bounds(&xml).ok_or(
                "the pattern's place on the screen could not be read (uiautomator found no pattern view): unlock on the phone - nothing was drawn",
            )?;
            let pts = pattern_points(&dots, bounds);
            let n = pts.len();
            let mut c: Option<Cmd> = None;
            for (k, (x, y)) in pts.into_iter().enumerate() {
                let action = if k == 0 {
                    "DOWN"
                } else if k + 1 == n {
                    "UP"
                } else {
                    "MOVE"
                };
                let one = Cmd::new("input")
                    .lit("motionevent")
                    .arg(action)
                    .and_then(|c| c.arg(&x.to_string()))
                    .and_then(|c| c.arg(&y.to_string()))
                    .map_err(|e| e.to_string())?;
                c = Some(match c {
                    Some(c) => c.and(one),
                    None => one,
                });
            }
            c.ok_or("no pattern")?
        }
    };
    let typed = dev
        .run(&c, &Ctl::timeout(Duration::from_secs(20)))
        .map_err(|e| e.to_string());
    c.wipe();
    let out = typed?;
    if out.status != 0 {
        return Err(format!(
            "the phone refused the input ({})",
            buddy_adb::text::clean_line(String::from_utf8_lossy(&out.stderr).trim(), 160)
        ));
    }
    // the lock screen checks it, and goes - or stays
    pause(1500);
    Ok(!read(dev, sdk)?.showing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_screen_read() {
        let p = "WINDOW MANAGER POLICY STATE (dumpsys window policy)\n    mShowingDream=false\n    KeyguardServiceDelegate\n      showing=true\n      showingAndNotOccluded=true\n      secure=true\n    KeyguardStateMonitor\n      mIsShowing=true\n";
        assert_eq!(parse_keyguard(p), Some((true, true)));
        let p = "  KeyguardServiceDelegate\n    showing=false\n    secure=false\n";
        assert_eq!(parse_keyguard(p), Some((false, false)));
        assert_eq!(
            parse_keyguard("mShowingLockscreen=true mShowingDream=false"),
            Some((true, false))
        );
        assert_eq!(parse_keyguard("nothing here"), None);
        assert_eq!(
            parse_wakefulness("Power Manager State:\n  mWakefulness=Asleep\n"),
            Some(false)
        );
        assert_eq!(parse_wakefulness("  mWakefulness=Awake\n"), Some(true));
        assert_eq!(
            parse_credential("User 0\n  CredentialType: PIN\n"),
            Some(LockKind::Pin)
        );
        assert_eq!(
            parse_credential("  CredentialType: Pattern"),
            Some(LockKind::Pattern)
        );
        assert_eq!(
            parse_credential("  CredentialType: PASSWORD"),
            Some(LockKind::Password)
        );
        assert_eq!(
            parse_credential("  Quality: 65536"),
            Some(LockKind::Pattern)
        );
        assert_eq!(parse_credential("  Quality: 131072"), Some(LockKind::Pin));
        assert_eq!(parse_credential(""), None);
    }

    #[test]
    fn patterns() {
        assert!(valid_pattern(&[1, 2, 3, 6]));
        assert!(!valid_pattern(&[1, 2, 3]));
        assert!(!valid_pattern(&[1, 2, 3, 2]));
        assert!(!valid_pattern(&[0, 1, 2, 3]));
        assert_eq!(between(1, 3), Some(2));
        assert_eq!(between(1, 9), Some(5));
        assert_eq!(between(3, 7), Some(5));
        assert_eq!(between(1, 7), Some(4));
        assert_eq!(between(1, 2), None);
        assert_eq!(between(1, 6), None);
        let xml = r#"<node index="0" text="" resource-id="com.android.systemui:id/lockPatternView" class="android.view.View" bounds="[90,1200][990,2100]" /><node bounds="[0,0][1,1]"/>"#;
        assert_eq!(pattern_bounds(xml), Some((90, 1200, 990, 2100)));
        assert_eq!(pattern_bounds("<node bounds=\"[0,0][9,9]\"/>"), None);
        let pts = pattern_points(&[1, 5], (0, 0, 600, 600));
        assert_eq!(pts.first(), Some(&(100, 100)));
        assert_eq!(pts.last(), Some(&(300, 300)));
        assert_eq!(pts.len(), 5);
        assert!(typable("1234").is_ok());
        assert!(typable("pässwort").is_err());
        assert!(typable("").is_err());
    }
}
