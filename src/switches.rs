//! Quick switches (the Tools tab): the phone's dark mode, animations,
//! display size, font size, "stay awake while charging", "show taps",
//! "pointer location", two developer shortcuts (layout bounds, GPU
//! overdraw), the screen timeout and the radios - each read on a worker
//! with the shell's own commands (`settings`, `cmd uimode`, `wm density`,
//! `setprop debug.*`, `svc`, `cmd wifi|bluetooth_manager|connectivity`),
//! changed with a click, and read back: a change the phone did not take is
//! said as such ("not allowed from ADB on this phone"), never shown as
//! done.
//!
//! **The journal.** Before the first change of a switch on a phone, its
//! value as it was is written to `switch-journal.json` beside the settings
//! (0600), per phone (its android_id, else its hashed serial): "Restore
//! what buddy changed" puts every one back - also after a restart of the
//! program, or a crash - and forgets the ones put back. A change made on
//! the phone in between is overwritten by the restore (the journal can't
//! know it); the button says which switches it will touch.
//!
//! Commands are built from argv ([`Cmd`]) with fixed keys and values
//! checked here: nothing typed by the user reaches the shell but a number.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use buddy_adb::Ctl;
use buddy_device::{Cmd, Device};
use serde::{Deserialize, Serialize};

/// What a switch's control looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// On or off.
    Toggle,
    /// One of a few values (label, raw value).
    Choice(&'static [(&'static str, &'static str)]),
    /// The display size: steps of the phone's own density, and reset.
    Density,
    /// Shown only (the developer options' state): a button opens them.
    Info,
}

/// One switch.
#[derive(Clone, Copy, Debug)]
pub struct Switch {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    /// The oldest Android (API level) where the shell can change it.
    pub min_sdk: u32,
}

pub const FONT_SCALES: &[(&str, &str)] = &[
    ("Small (85 %)", "0.85"),
    ("Default", "1.0"),
    ("Large (115 %)", "1.15"),
    ("Larger (130 %)", "1.3"),
];

pub const TIMEOUTS: &[(&str, &str)] = &[
    ("15 s", "15000"),
    ("30 s", "30000"),
    ("1 min", "60000"),
    ("2 min", "120000"),
    ("5 min", "300000"),
    ("10 min", "600000"),
    ("30 min", "1800000"),
];

/// The display-size steps, as Android's own Settings offers them (of the
/// phone's physical density).
pub const DENSITY_STEPS: &[(&str, f32)] = &[
    ("Small", 0.85),
    ("Default", 1.0),
    ("Large", 1.1),
    ("Larger", 1.2),
    ("Largest", 1.3),
];

pub const SWITCHES: &[Switch] = &[
    Switch {
        id: "dark",
        label: "Dark theme",
        group: "Display",
        help: "cmd uimode night yes/no",
        kind: Kind::Toggle,
        min_sdk: 29,
    },
    Switch {
        id: "density",
        label: "Display size",
        group: "Display",
        help: "wm density <dpi> / wm density reset",
        kind: Kind::Density,
        min_sdk: 24,
    },
    Switch {
        id: "font",
        label: "Font size",
        group: "Display",
        help: "settings put system font_scale",
        kind: Kind::Choice(FONT_SCALES),
        min_sdk: 17,
    },
    Switch {
        id: "timeout",
        label: "Screen timeout",
        group: "Display",
        help: "settings put system screen_off_timeout",
        kind: Kind::Choice(TIMEOUTS),
        min_sdk: 17,
    },
    Switch {
        id: "animations",
        label: "Animations",
        group: "Developer",
        help: "the three animation scales (window, transition, animator): 1 or 0",
        kind: Kind::Toggle,
        min_sdk: 17,
    },
    Switch {
        id: "stay_awake",
        label: "Stay awake while charging",
        group: "Developer",
        help: "settings put global stay_on_while_plugged_in 7 (AC, USB, wireless)",
        kind: Kind::Toggle,
        min_sdk: 17,
    },
    Switch {
        id: "show_taps",
        label: "Show taps",
        group: "Developer",
        help: "settings put system show_touches",
        kind: Kind::Toggle,
        min_sdk: 17,
    },
    Switch {
        id: "pointer",
        label: "Pointer location",
        group: "Developer",
        help: "settings put system pointer_location",
        kind: Kind::Toggle,
        min_sdk: 17,
    },
    Switch {
        id: "layout_bounds",
        label: "Show layout bounds",
        group: "Developer",
        help: "setprop debug.layout (apps redraw at once)",
        kind: Kind::Toggle,
        min_sdk: 17,
    },
    Switch {
        id: "overdraw",
        label: "Debug GPU overdraw",
        group: "Developer",
        help: "setprop debug.hwui.overdraw show",
        kind: Kind::Toggle,
        min_sdk: 19,
    },
    Switch {
        id: "devopts",
        label: "Developer options",
        group: "Developer",
        help: "settings get global development_settings_enabled - shown only: turning them off could end USB debugging",
        kind: Kind::Info,
        min_sdk: 17,
    },
    Switch {
        id: "wifi",
        label: "Wi-Fi",
        group: "Radios",
        help: "cmd wifi set-wifi-enabled (Android 11+), svc wifi before",
        kind: Kind::Toggle,
        min_sdk: 17,
    },
    Switch {
        id: "bluetooth",
        label: "Bluetooth",
        group: "Radios",
        help: "cmd bluetooth_manager (Android 13+), svc bluetooth before",
        kind: Kind::Toggle,
        min_sdk: 26,
    },
    Switch {
        id: "data",
        label: "Mobile data",
        group: "Radios",
        help: "svc data enable/disable",
        kind: Kind::Toggle,
        min_sdk: 17,
    },
    Switch {
        id: "airplane",
        label: "Airplane mode",
        group: "Radios",
        help: "cmd connectivity airplane-mode (Android 11+)",
        kind: Kind::Toggle,
        min_sdk: 30,
    },
];

pub fn find(id: &str) -> Option<&'static Switch> {
    SWITCHES.iter().find(|s| s.id == id)
}

/// A switch as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    /// The value as the phone keeps it (what the journal stores).
    pub raw: String,
    /// For people.
    pub shown: String,
    /// A toggle's state.
    pub on: Option<bool>,
    /// Why it can't be changed here (None: it can).
    pub locked: Option<String>,
}

/// Everything read on a phone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub sdk: u32,
    /// The physical density (the size steps are of it).
    pub density_physical: Option<u32>,
    pub values: BTreeMap<&'static str, Result<Current, String>>,
    /// The switches the journal holds an original value of, for this phone.
    pub journal: Vec<String>,
    /// The journal could not be read (said; changes are refused then).
    pub journal_error: Option<String>,
}

/// A restore's outcome per switch (its id, put back or why not).
pub type Restored = Vec<(String, Result<(), String>)>;

/// A change asked for: the switch and its new raw value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub id: &'static str,
    pub value: String,
}

/// The phone's connection runs over the network (wireless debugging):
/// Wi-Fi and airplane mode would cut it.
pub fn over_network(serial: &str) -> bool {
    // (a serial with a colon that is no address is a USB serial)
    buddy_adb::wifi::is_wireless_serial(serial)
}

/// The transports that run over the phone's Bluetooth tethering (set by
/// ui::netlink from what it knows): there Bluetooth and airplane mode would
/// cut the connection too.
static BLUETOOTH_LINKS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn set_bluetooth_links(serials: Vec<String>) {
    *BLUETOOTH_LINKS.lock().unwrap_or_else(|e| e.into_inner()) = serials; // gui-ok: a short lock, nothing held across a call
}

fn over_bluetooth(serial: &str) -> bool {
    BLUETOOTH_LINKS
        .lock() // gui-ok: a short lock, nothing held across a call
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|s| s == serial)
}

// ---------------------------------------------------------------- parsing

/// `cmd uimode night`'s answer: "Night mode: yes" -> "yes". Android 13+
/// names a custom schedule `custom_schedule` or `custom_bedtime`, 11-12
/// `custom` (review 0.2.0 correctness F3).
pub fn parse_night(out: &str) -> Option<String> {
    let v = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("Night mode:"))?
        .trim();
    (!v.is_empty() && v.len() < 24 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then(|| v.to_owned())
}

/// A night mode that is a custom schedule (its times are kept by Android
/// apart from the mode).
pub fn custom_night(v: &str) -> bool {
    matches!(v, "custom" | "custom_schedule" | "custom_bedtime")
}

/// Wi-Fi is on by `wifi_on`'s meaning (WifiSettingsStore): 1 on, 2 on in
/// airplane mode; 0 off, 3 off because airplane mode is on.
fn wifi_on(v: &str) -> bool {
    matches!(v, "1" | "2")
}

/// Bluetooth is on by `bluetooth_on`'s meaning (BluetoothManagerService):
/// 1 on; 0 off, 2 off now because airplane mode is on (it comes back with
/// airplane mode off).
fn bluetooth_on(v: &str) -> bool {
    v == "1"
}

/// A radio's value read as on or off by its own meaning.
fn radio_on(id: &str, v: &str) -> bool {
    match id {
        "wifi" => wifi_on(v),
        "bluetooth" => bluetooth_on(v),
        _ => v != "0" && v != "null" && !v.is_empty(),
    }
}

/// `wm density`'s answer: (physical, override).
pub fn parse_density(out: &str) -> Option<(u32, Option<u32>)> {
    let num = |prefix: &str| {
        out.lines()
            .find_map(|l| l.trim().strip_prefix(prefix))
            .and_then(|v| v.trim().parse::<u32>().ok())
    };
    Some((num("Physical density:")?, num("Override density:")))
}

/// A setting as `settings get` gives it: "null" (never set) or its text.
pub fn parse_setting(out: &str) -> String {
    let v = out.trim();
    if v.is_empty() {
        "null".into()
    } else {
        v.to_owned()
    }
}

/// The density of a size step (rounded as Android's Settings does, to an
/// even number).
pub fn density_step(physical: u32, factor: f32) -> u32 {
    let d = (physical as f32 * factor).round() as u32;
    (d / 2 * 2).clamp(72, 1000)
}

/// A number a setting may take: digits and one dot, short.
fn is_number(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 12
        && v.chars().all(|c| c.is_ascii_digit() || c == '.')
        && v.chars().filter(|&c| c == '.').count() <= 1
}

/// A raw value is one this switch can be given (what the GUI or the
/// journal asks for is checked before it reaches the shell).
pub fn valid(id: &str, v: &str) -> bool {
    match id {
        "dark" => matches!(v, "yes" | "no" | "auto") || custom_night(v),
        "animations" => {
            let parts: Vec<&str> = v.split(',').collect();
            parts.len() == 3 && parts.iter().all(|p| *p == "null" || is_number(p))
        }
        "density" => v == "reset" || v.parse::<u32>().is_ok_and(|d| (72..=1000).contains(&d)),
        "font" | "timeout" | "stay_awake" | "show_taps" | "pointer" | "wifi" | "bluetooth"
        | "data" | "airplane" => v == "null" || is_number(v),
        "layout_bounds" => matches!(v, "" | "true" | "false"),
        "overdraw" => matches!(v, "" | "show" | "false"),
        _ => false,
    }
}

fn shown_scale(v: &str) -> String {
    match v {
        "null" => "default".into(),
        v => match v.parse::<f32>() {
            Ok(f) => format!("{:.0} %", f * 100.0),
            Err(_) => v.to_owned(),
        },
    }
}

fn shown_timeout(v: &str) -> String {
    match v.parse::<u64>() {
        Ok(ms) if ms >= 60_000 && ms % 60_000 == 0 => format!("{} min", ms / 60_000),
        Ok(ms) => format!("{} s", ms / 1000),
        Err(_) => v.to_owned(),
    }
}

/// A switch's value read into what is shown.
pub fn current(id: &str, raw: &str) -> Current {
    let flag = |v: &str| v != "null" && v != "0" && !v.is_empty();
    let (shown, on) = match id {
        "dark" => (
            match raw {
                "yes" => "on".to_owned(),
                "no" => "off".to_owned(),
                "auto" => "automatic (by the time of day)".to_owned(),
                "custom" | "custom_schedule" => "on a custom schedule".to_owned(),
                "custom_bedtime" => "at bedtime".to_owned(),
                o => o.to_owned(),
            },
            Some(raw == "yes"),
        ),
        "animations" => {
            let on = raw
                .split(',')
                .any(|p| p == "null" || p.parse::<f32>().is_ok_and(|f| f > 0.0));
            (
                if on {
                    format!("on ({})", raw.replace("null", "1"))
                } else {
                    "off".to_owned()
                },
                Some(on),
            )
        }
        "density" => (
            if raw == "reset" {
                "default".to_owned()
            } else {
                format!("{raw} dpi")
            },
            None,
        ),
        "font" => (shown_scale(raw), None),
        "timeout" => (shown_timeout(raw), None),
        "stay_awake" => {
            let on = raw.parse::<u32>().is_ok_and(|v| v != 0);
            (if on { "on".into() } else { "off".into() }, Some(on))
        }
        "layout_bounds" => (
            if raw == "true" {
                "on".into()
            } else {
                "off".into()
            },
            Some(raw == "true"),
        ),
        "overdraw" => (
            if raw == "show" {
                "on".into()
            } else {
                "off".into()
            },
            Some(raw == "show"),
        ),
        "devopts" => (
            if flag(raw) { "on".into() } else { "off".into() },
            Some(flag(raw)),
        ),
        "wifi" => (
            match raw {
                "1" => "on".to_owned(),
                "2" => "on (in airplane mode)".to_owned(),
                "3" => "off (airplane mode)".to_owned(),
                _ => "off".to_owned(),
            },
            Some(wifi_on(raw)),
        ),
        "bluetooth" => (
            match raw {
                "1" => "on".to_owned(),
                "2" => "off (airplane mode; on again after it)".to_owned(),
                _ => "off".to_owned(),
            },
            Some(bluetooth_on(raw)),
        ),
        _ => (
            if flag(raw) { "on".into() } else { "off".into() },
            Some(flag(raw)),
        ),
    };
    Current {
        raw: raw.to_owned(),
        shown,
        on,
        locked: None,
    }
}

/// The raw value a toggle is set to (on or off); `was` is what it is now.
pub fn toggle_value(id: &str, on: bool) -> String {
    match id {
        "dark" => if on { "yes" } else { "no" }.into(),
        "animations" => if on { "1,1,1" } else { "0,0,0" }.into(),
        "stay_awake" => if on { "7" } else { "0" }.into(),
        "layout_bounds" => if on { "true" } else { "false" }.into(),
        "overdraw" => if on { "show" } else { "false" }.into(),
        _ => if on { "1" } else { "0" }.into(),
    }
}

// ---------------------------------------------------------------- commands

fn get_setting(dev: &Device, ns: &'static str, key: &'static str) -> Result<String, String> {
    get_setting_raw(dev, ns, key)
}

/// A per-subscription setting: `key` (a literal) followed by the
/// subscription's number - never text from elsewhere.
// gui-worker: the switches' worker
fn get_setting_of_sub(
    dev: &Device,
    ns: &'static str,
    key: &'static str,
    sub: u32,
) -> Result<String, String> {
    get_setting_raw(dev, ns, &format!("{key}{sub}"))
}

// gui-worker: the switches' worker
fn get_setting_raw(dev: &Device, ns: &'static str, key: &str) -> Result<String, String> {
    let cmd = Cmd::new("settings")
        .lit("get")
        .lit(ns)
        .arg(key)
        .map_err(|e| e.to_string())?;
    let out = dev
        .run(&cmd, &Ctl::timeout(buddy_device::SHORT))
        .map_err(|e| e.to_string())?;
    if out.status != 0 {
        return Err(text_of(&out));
    }
    Ok(parse_setting(&out.stdout_text()))
}

fn text_of(out: &buddy_adb::ShellOutput) -> String {
    let e = if out.stderr.is_empty() {
        &out.stdout
    } else {
        &out.stderr
    };
    buddy_adb::text::clean_line(&String::from_utf8_lossy(e), 160)
}

/// Runs a change; an error when the phone refused it outright.
fn run(dev: &Device, cmd: Cmd) -> Result<(), String> {
    let out = dev
        .run(&cmd, &Ctl::timeout(buddy_device::SHORT))
        .map_err(|e| e.to_string())?;
    let err = String::from_utf8_lossy(&out.stderr).to_lowercase();
    if out.status != 0 || err.contains("exception") || err.contains("denied") {
        return Err(format!("the phone refused it: {}", text_of(&out)));
    }
    Ok(())
}

fn put_setting(dev: &Device, ns: &'static str, key: &'static str, v: &str) -> Result<(), String> {
    if v == "null" {
        run(dev, Cmd::new("settings").lit("delete").lit(ns).lit(key))
    } else {
        let cmd = Cmd::new("settings")
            .lit("put")
            .lit(ns)
            .lit(key)
            .arg(v)
            .map_err(|e| e.to_string())?;
        run(dev, cmd)
    }
}

const ANIMATION_KEYS: [&str; 3] = [
    "window_animation_scale",
    "transition_animation_scale",
    "animator_duration_scale",
];

fn setting_of(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "font" => ("system", "font_scale"),
        "timeout" => ("system", "screen_off_timeout"),
        "stay_awake" => ("global", "stay_on_while_plugged_in"),
        "show_taps" => ("system", "show_touches"),
        "pointer" => ("system", "pointer_location"),
        "devopts" => ("global", "development_settings_enabled"),
        "wifi" => ("global", "wifi_on"),
        "bluetooth" => ("global", "bluetooth_on"),
        "data" => ("global", "mobile_data"),
        "airplane" => ("global", "airplane_mode_on"),
        _ => return None,
    })
}

fn prop_of(id: &str) -> Option<&'static str> {
    match id {
        "layout_bounds" => Some("debug.layout"),
        "overdraw" => Some("debug.hwui.overdraw"),
        _ => None,
    }
}

/// The phone's API level.
// gui-worker: the switches' worker
pub fn sdk(dev: &Device) -> Result<u32, String> {
    dev.text(&Cmd::new("getprop").lit("ro.build.version.sdk"))
        .map_err(|e| e.to_string())?
        .trim()
        .parse()
        .map_err(|_| "the phone's Android version could not be read".into())
}

/// One switch's raw value.
// gui-worker: the switches' worker
pub fn read_raw(dev: &Device, id: &str) -> Result<String, String> {
    if id == "data" {
        return read_mobile_data(dev);
    }
    if let Some((ns, key)) = setting_of(id) {
        return get_setting(dev, ns, key);
    }
    if let Some(p) = prop_of(id) {
        return dev
            .text(&Cmd::new("getprop").lit(p))
            .map(|v| v.trim().to_owned())
            .map_err(|e| e.to_string());
    }
    match id {
        "dark" => {
            let out = dev
                .run(
                    &Cmd::new("cmd").lit("uimode").lit("night"),
                    &Ctl::timeout(buddy_device::SHORT),
                )
                .map_err(|e| e.to_string())?;
            parse_night(&out.stdout_text())
                .ok_or_else(|| "the phone did not say its night mode".into())
        }
        "animations" => {
            let mut parts = Vec::new();
            for k in ANIMATION_KEYS {
                parts.push(get_setting(dev, "global", k)?);
            }
            Ok(parts.join(","))
        }
        "density" => {
            let (_, over) = read_density(dev)?;
            Ok(over.map_or_else(|| "reset".to_owned(), |d| d.to_string()))
        }
        _ => Err(format!("no such switch: {id}")),
    }
}

/// Mobile data as `svc data` changes it: on a phone with more than one SIM
/// (a physical SIM and an eSIM - every Pixel since the 3) telephony keeps
/// it per subscription, `mobile_data<subId>` of the default data
/// subscription (`multi_sim_data_call`); the legacy `mobile_data` is the
/// one-SIM phone's (review 0.2.0 correctness L5).
// gui-worker: the switches' worker
fn read_mobile_data(dev: &Device) -> Result<String, String> {
    let sub = get_setting(dev, "global", "multi_sim_data_call")?;
    if let Some(sub) = data_subscription(&sub) {
        let v = get_setting_of_sub(dev, "global", "mobile_data", sub)?;
        if v != "null" {
            return Ok(v);
        }
    }
    get_setting(dev, "global", "mobile_data")
}

/// The default data subscription `multi_sim_data_call` names (a positive
/// number; "null", -1 or anything else: none).
pub fn data_subscription(v: &str) -> Option<u32> {
    v.trim()
        .parse::<u32>()
        .ok()
        .filter(|&n| n > 0 && n < 1_000_000)
}

// gui-worker: the switches' worker
fn read_density(dev: &Device) -> Result<(u32, Option<u32>), String> {
    let out = dev
        .text(&Cmd::new("wm").lit("density"))
        .map_err(|e| e.to_string())?;
    parse_density(&out).ok_or_else(|| "the phone did not say its density".into())
}

/// Why this switch can't be changed on this phone, or None.
pub fn locked(sw: &Switch, sdk: u32, serial: &str) -> Option<String> {
    if sw.kind == Kind::Info {
        return Some("shown only".into());
    }
    if sdk < sw.min_sdk {
        return Some(match sw.id {
            "airplane" => "Android 10 and older let only the system switch airplane mode (the shell's broadcast is refused)".into(),
            "dark" => "Android 10 or newer has a dark theme to switch".into(),
            _ => format!("needs a newer Android (API {} or later)", sw.min_sdk),
        });
    }
    if matches!(sw.id, "wifi" | "airplane") && over_network(serial) {
        return Some(
            "not over wireless debugging: it would cut this very connection - use a cable for this switch"
                .into(),
        );
    }
    if matches!(sw.id, "bluetooth" | "airplane") && over_bluetooth(serial) {
        return Some(
            "not over the Bluetooth network: it would cut this very connection - use a cable for this switch"
                .into(),
        );
    }
    None
}

/// How many switches are read at once.
const READ_PARALLEL: usize = 5;

/// Every switch read (each on its own: one that fails is said, the others
/// shown), the journal's entries for this phone too.
// gui-worker: the switches' worker
pub fn read_all(dev: &Device, serial: &str, journal: &Path) -> Result<Snapshot, String> {
    let sdk = sdk(dev)?;
    let mut snap = Snapshot {
        sdk,
        ..Default::default()
    };
    snap.density_physical = read_density(dev).ok().map(|(p, _)| p);
    // (each switch is a round trip to the phone: about twenty in a row were
    // seconds on a Bluetooth link. They are independent, so several go at
    // once - the latency is paid together, not one after another - review
    // net-1, the Tools tab over a slow link)
    let scope = buddy_adb::ctl::current_scope();
    let results: Vec<(&'static str, Result<Current, String>)> = std::thread::scope(|sc| {
        let handles: Vec<_> = (0..READ_PARALLEL)
            .map(|lane| {
                let scope = scope.clone();
                sc.spawn(move || {
                    let mut out = Vec::new();
                    let mut work = || {
                        for sw in SWITCHES.iter().skip(lane).step_by(READ_PARALLEL) {
                            let v = read_raw(dev, sw.id).map(|raw| {
                                let mut c = current(sw.id, &raw);
                                c.locked = locked(sw, sdk, serial);
                                c
                            });
                            out.push((sw.id, v));
                        }
                    };
                    match scope {
                        Some(s) => buddy_adb::ctl::with_scope(s, work),
                        None => work(),
                    }
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    for (id, v) in results {
        snap.values.insert(id, v);
    }
    match Journal::load(journal) {
        Ok(j) => {
            snap.journal = j
                .originals(&phone_id(dev, serial))
                .keys()
                .cloned()
                .collect()
        }
        Err(e) => snap.journal_error = Some(e),
    }
    Ok(snap)
}

/// Writes a raw value (no journal: see [`change`]).
// gui-worker: the switches' worker
pub fn write_raw(dev: &Device, sdk: u32, id: &str, v: &str) -> Result<(), String> {
    if !valid(id, v) {
        return Err(format!("not a value for this switch: {v:?}"));
    }
    if let Some(p) = prop_of(id) {
        let cmd = Cmd::new("setprop")
            .lit(p)
            .arg(v)
            .map_err(|e| e.to_string())?;
        run(dev, cmd)?;
        // (SYSPROPS_TRANSACTION: running apps read the debug properties
        // again and redraw - what the developer options' tile does)
        let _ = dev.run(
            &Cmd::new("service")
                .lit("call")
                .lit("activity")
                .lit("1599295570"),
            &Ctl::timeout(buddy_device::SHORT),
        );
        return Ok(());
    }
    match id {
        "dark" => run(
            dev,
            Cmd::new("cmd")
                .lit("uimode")
                .lit("night")
                .arg(v)
                .map_err(|e| e.to_string())?,
        ),
        "animations" => {
            for (k, part) in ANIMATION_KEYS.iter().zip(v.split(',')) {
                put_setting(dev, "global", k, part)?;
            }
            Ok(())
        }
        "density" => run(
            dev,
            Cmd::new("wm")
                .lit("density")
                .arg(v)
                .map_err(|e| e.to_string())?,
        ),
        "wifi" | "bluetooth" | "data" | "airplane" => {
            // (by the value's meaning: wifi_on 3 and bluetooth_on 2 are off)
            let on = radio_on(id, v);
            let word = |a: &'static str, b: &'static str| if on { a } else { b };
            let cmd = match id {
                "wifi" if sdk >= 30 => Cmd::new("cmd")
                    .lit("wifi")
                    .lit("set-wifi-enabled")
                    .lit(word("enabled", "disabled")),
                "wifi" => Cmd::new("svc").lit("wifi").lit(word("enable", "disable")),
                "bluetooth" if sdk >= 33 => Cmd::new("cmd")
                    .lit("bluetooth_manager")
                    .lit(word("enable", "disable")),
                "bluetooth" => Cmd::new("svc")
                    .lit("bluetooth")
                    .lit(word("enable", "disable")),
                "data" => Cmd::new("svc").lit("data").lit(word("enable", "disable")),
                _ => Cmd::new("cmd")
                    .lit("connectivity")
                    .lit("airplane-mode")
                    .lit(word("enable", "disable")),
            };
            run(dev, cmd)
        }
        _ => match setting_of(id) {
            Some((ns, key)) => put_setting(dev, ns, key, v),
            None => Err(format!("no such switch: {id}")),
        },
    }
}

/// Whether a value read back is the one asked for.
pub fn took(id: &str, asked: &str, now: &str) -> bool {
    match id {
        // (by meaning: Wi-Fi 1 and 2 are on, 0 and 3 off; Bluetooth 2 is
        // off now - review 0.2.0 correctness F3)
        "wifi" | "bluetooth" => radio_on(id, asked) == radio_on(id, now),
        "data" | "airplane" | "stay_awake" | "show_taps" | "pointer" => {
            let on = |v: &str| radio_on(id, v);
            on(asked) == on(now) && (asked == "null" || asked == now || id == "stay_awake")
        }
        "font" => match (asked.parse::<f32>(), now.parse::<f32>()) {
            (Ok(a), Ok(b)) => (a - b).abs() < 0.001,
            _ => asked == now,
        },
        "layout_bounds" | "overdraw" => asked == now || (asked.is_empty() && now == "false"),
        _ => asked == now,
    }
}

/// Reads back until the phone shows the value (radios switch in the
/// background: up to 5 s), or why not.
// gui-worker: the switches' worker
fn verify(dev: &Device, id: &str, asked: &str, sdk: u32) -> Result<String, String> {
    let radio = matches!(id, "wifi" | "bluetooth" | "data" | "airplane");
    let until = Instant::now() + if radio { RADIO_WAIT } else { Duration::ZERO };
    loop {
        let now = read_raw(dev, id)?;
        if took(id, asked, &now) {
            return Ok(now);
        }
        if Instant::now() >= until {
            return Err(format!(
                "not allowed from ADB on this phone (Android API {sdk}): it still says {}",
                current(id, &now).shown
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// How long a radio may take to switch.
pub const RADIO_WAIT: Duration = Duration::from_secs(5);

/// The phone as the journal names it: its android_id, else its hashed
/// serial (never the serial itself).
pub fn phone_id(dev: &Device, serial: &str) -> String {
    match &dev.android_id {
        Some(id) => format!("android_id:{id}"),
        None => crate::logfile::serial(serial),
    }
}

/// Why a switch can't be changed from the value it has now, because the
/// restore could not put that value back: a custom dark-theme schedule on
/// Android 11-12 (`custom`: its shell takes only yes, no and auto there).
pub fn no_way_back(id: &str, before: &str, sdk: u32) -> Option<String> {
    (id == "dark" && custom_night(before) && sdk < 33).then(|| {
        "the dark theme runs on a custom schedule, which Android 11 and 12 can't be given back from ADB - change it on the phone".into()
    })
}

/// A change: the original into the journal first (its first change only),
/// then the value, then read back.
// gui-worker: the switches' worker
pub fn change(
    dev: &Device,
    serial: &str,
    journal: &Path,
    sdk: u32,
    c: &Change,
) -> Result<String, String> {
    let sw = find(c.id).ok_or("no such switch")?;
    if let Some(why) = locked(sw, sdk, serial) {
        return Err(why);
    }
    if !valid(c.id, &c.value) {
        return Err(format!("not a value for this switch: {:?}", c.value));
    }
    let before = read_raw(dev, c.id)?;
    if let Some(why) = no_way_back(c.id, &before, sdk) {
        return Err(why);
    }
    let id = phone_id(dev, serial);
    Journal::update(journal, |j| {
        j.phones
            .entry(id.clone())
            .or_default()
            .entry(c.id.to_owned())
            .or_insert(before.clone());
    })?;
    write_raw(dev, sdk, c.id, &c.value)?;
    let now = verify(dev, c.id, &c.value, sdk)?;
    Ok(format!("{}: {}", sw.label, current(c.id, &now).shown))
}

/// Every switch the journal holds put back as it was; the ones put back
/// are forgotten. The outcome per switch.
// gui-worker: the switches' worker
pub fn restore(dev: &Device, serial: &str, journal: &Path, sdk: u32) -> Result<Restored, String> {
    let id = phone_id(dev, serial);
    let originals = Journal::load(journal)?.originals(&id);
    let mut out = Vec::new();
    let mut done = Vec::new();
    for (sw, v) in &originals {
        let r = if find(sw).is_some_and(|s| locked(s, sdk, serial).is_some()) {
            Err(locked(find(sw).unwrap(), sdk, serial).unwrap_or_default())
        } else {
            write_raw(dev, sdk, sw, v).and_then(|_| verify(dev, sw, v, sdk).map(|_| ()))
        };
        if r.is_ok() {
            done.push(sw.clone());
        }
        out.push((sw.clone(), r));
    }
    Journal::update(journal, |j| {
        if let Some(p) = j.phones.get_mut(&id) {
            for sw in &done {
                p.remove(sw);
            }
            if p.is_empty() {
                j.phones.remove(&id);
            }
        }
    })?;
    Ok(out)
}

// ---------------------------------------------------------------- the journal

/// The originals of the switches buddy changed, per phone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Journal {
    /// Phone id -> switch id -> the value before buddy's first change.
    pub phones: BTreeMap<String, BTreeMap<String, String>>,
}

/// The journal's file, beside the settings.
pub fn journal_path(settings_file: &Path) -> PathBuf {
    settings_file.parent().map_or_else(
        || PathBuf::from("switch-journal.json"),
        |d| d.join("switch-journal.json"),
    )
}

/// One read-modify-write of the journal at a time (two phones' workers).
static JOURNAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

const MAX_JOURNAL: usize = 1024 * 1024;

impl Journal {
    /// The journal (empty when there is none).
    // gui-worker: the switches' worker
    pub fn load(p: &Path) -> Result<Journal, String> {
        match crate::settings::read_regular(p, MAX_JOURNAL) {
            Ok(None) => Ok(Journal::default()),
            Ok(Some(b)) => serde_json::from_slice(&b)
                .map_err(|e| format!("the switches' journal {} can't be read: {e}", p.display())),
            Err(e) => Err(format!("the switches' journal {}: {e}", p.display())),
        }
    }

    pub fn originals(&self, phone: &str) -> BTreeMap<String, String> {
        self.phones.get(phone).cloned().unwrap_or_default()
    }

    /// Reads, changes and writes the journal back whole (0600, a part
    /// file renamed). A journal that can't be read is never overwritten.
    // gui-worker: the switches' worker
    pub fn update(p: &Path, f: impl FnOnce(&mut Journal)) -> Result<(), String> {
        let _one = JOURNAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut j = Journal::load(p)?;
        let before = j.clone();
        f(&mut j);
        if j == before {
            return Ok(());
        }
        save(p, &j).map_err(|e| format!("the switches' journal {}: {e}", p.display()))
    }
}

// gui-worker: the switches' worker
fn save(p: &Path, j: &Journal) -> std::io::Result<()> {
    use std::io::Write;
    let dir = p
        .parent()
        .ok_or_else(|| std::io::Error::other("no folder"))?;
    std::fs::create_dir_all(dir)?;
    let part = p.with_extension(format!("json.part-{}", std::process::id()));
    let _ = std::fs::remove_file(&part);
    let mut f = crate::ops::private_create_new(&part)?;
    f.write_all(&serde_json::to_vec_pretty(j).map_err(std::io::Error::other)?)?;
    f.sync_all()?;
    drop(f);
    let r = std::fs::rename(&part, p);
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_phones_say() {
        assert_eq!(parse_night("Night mode: yes\n").as_deref(), Some("yes"));
        assert_eq!(parse_night("Night mode: auto").as_deref(), Some("auto"));
        assert_eq!(parse_night("nothing"), None);
        assert_eq!(
            parse_density("Physical density: 420\nOverride density: 380\n"),
            Some((420, Some(380)))
        );
        assert_eq!(parse_density("Physical density: 560\n"), Some((560, None)));
        assert_eq!(parse_setting("null\n"), "null");
        assert_eq!(parse_setting(""), "null");
        assert_eq!(parse_setting("1.15\n"), "1.15");
    }

    #[test]
    fn density_steps_are_even() {
        assert_eq!(density_step(420, 1.0), 420);
        assert_eq!(density_step(420, 0.85), 356);
        assert_eq!(density_step(420, 1.3), 546);
        assert_eq!(density_step(10, 1.0), 72);
    }

    /// Nothing but known words and numbers reaches the shell.
    #[test]
    fn values_are_checked() {
        assert!(valid("dark", "yes") && !valid("dark", "yes; reboot"));
        assert!(valid("animations", "0,0,0") && valid("animations", "null,1,0.5"));
        assert!(!valid("animations", "0,0") && !valid("animations", "a,b,c"));
        assert!(valid("density", "reset") && valid("density", "420") && !valid("density", "5"));
        assert!(valid("font", "1.15") && valid("font", "null") && !valid("font", "1.1.1"));
        assert!(!valid("font", "1 2") && !valid("timeout", "$(id)"));
        assert!(valid("layout_bounds", "") && !valid("layout_bounds", "yes"));
        assert!(!valid("devopts", "0"), "shown only");
        assert!(!valid("nope", "1"));
    }

    #[test]
    fn bluetooth_and_airplane_are_locked_over_the_bluetooth_network() {
        let bt = find("bluetooth").unwrap();
        let air = find("airplane").unwrap();
        // (a serial of this test's own: the list is the process's)
        set_bluetooth_links(vec!["192.168.44.201:5555".into()]);
        assert!(
            locked(bt, 34, "192.168.44.201:5555")
                .unwrap()
                .contains("Bluetooth network")
        );
        assert!(locked(air, 34, "192.168.44.201:5555").is_some());
        // a Wi-Fi phone may switch its Bluetooth, a cable phone too
        assert!(locked(bt, 34, "192.168.1.5:5555").is_none());
        assert!(locked(bt, 34, "S1").is_none());
        set_bluetooth_links(vec![]);
        assert!(locked(bt, 34, "192.168.44.201:5555").is_none());
    }

    #[test]
    fn what_is_shown() {
        assert_eq!(current("dark", "yes").on, Some(true));
        assert_eq!(current("animations", "null,null,null").on, Some(true));
        assert_eq!(current("animations", "0,0,0").on, Some(false));
        assert_eq!(current("font", "1.15").shown, "115 %");
        assert_eq!(current("font", "null").shown, "default");
        assert_eq!(current("timeout", "120000").shown, "2 min");
        assert_eq!(current("timeout", "15000").shown, "15 s");
        assert_eq!(current("stay_awake", "7").on, Some(true));
        assert_eq!(current("wifi", "2").on, Some(true));
        assert_eq!(current("show_taps", "null").on, Some(false));
    }

    #[test]
    fn read_back() {
        assert!(took("wifi", "1", "2"));
        assert!(!took("wifi", "1", "0"));
        assert!(took("font", "1.0", "1"));
        assert!(took("stay_awake", "7", "3"));
        assert!(took("layout_bounds", "", "false"));
        assert!(!took("bluetooth", "1", "0"));
    }

    #[test]
    fn locks() {
        let air = find("airplane").unwrap();
        assert!(locked(air, 29, "S1").unwrap().contains("Android 10"));
        assert!(locked(air, 34, "S1").is_none());
        assert!(locked(find("wifi").unwrap(), 34, "192.168.1.5:5555").is_some());
        assert!(
            locked(
                find("wifi").unwrap(),
                34,
                "adb-R58M-abc._adb-tls-connect._tcp"
            )
            .is_some()
        );
        assert!(locked(find("data").unwrap(), 34, "192.168.1.5:5555").is_none());
        assert!(locked(find("devopts").unwrap(), 34, "S1").is_some());
        assert!(locked(find("dark").unwrap(), 28, "S1").is_some());
    }

    #[test]
    fn every_switch_has_a_reader() {
        for sw in SWITCHES {
            assert!(
                setting_of(sw.id).is_some()
                    || prop_of(sw.id).is_some()
                    || matches!(sw.id, "dark" | "animations" | "density"),
                "{}",
                sw.id
            );
        }
    }
}
