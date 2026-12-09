//! The phone's switches, its display helper and its bug reports, faked:
//! what the buddy's quick switches (src/switches.rs), screen-off
//! (src/display.rs, axross-android-companion's docs/ADB-DISPLAY.md) and
//! bug report (src/bugreport.rs) run.
//!
//! - `settings get|put|delete <namespace> <key>` for the switches' keys
//!   ([`SWITCH_KEYS`]); a key never set reads "null", as on a phone;
//! - `cmd uimode night [yes|no|auto]`, `wm density [<dpi>|reset]`,
//!   `setprop`/`service call activity 1599295570` (the developer
//!   shortcuts' properties), `svc wifi|data|bluetooth`, `cmd wifi
//!   set-wifi-enabled`, `cmd bluetooth_manager`, `cmd connectivity
//!   airplane-mode`, `am start -a android.settings.*` - each switch can be
//!   refused ([`FakeTools::refuse`]: the command fails or changes nothing,
//!   as on a phone that does not let the shell);
//! - `CLASSPATH=<jar> app_process / ...display.Main version=<v>
//!   cleanup=<jar>`: the screen-off helper - the display's power in
//!   [`FakeTools::display_off`], restored at the end of its stdin, as the
//!   helper and its guard do;
//! - `bugreportz -v` and `bugreportz -p`: BEGIN, PROGRESS lines paced by
//!   [`FakeBugreport::step_ms`], then a ZIP written into the phone's files
//!   and OK - or FAIL; a client that goes away stops it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use crate::Slot;
use crate::phone::{Node, normalize};
use crate::shell::Sink;

/// The settings the switches read and write (namespace, key).
pub const SWITCH_KEYS: &[(&str, &str)] = &[
    ("global", "window_animation_scale"),
    ("global", "transition_animation_scale"),
    ("global", "animator_duration_scale"),
    ("system", "font_scale"),
    ("system", "screen_off_timeout"),
    ("system", "show_touches"),
    ("system", "pointer_location"),
    ("global", "wifi_on"),
    ("global", "bluetooth_on"),
    ("global", "mobile_data"),
    ("global", "airplane_mode_on"),
    ("global", "development_settings_enabled"),
    ("global", "stay_on_while_plugged_in"),
];

/// The screen-off helper's main class and its fake jar (what the tests pin).
pub const DISPLAY_MAIN: &str = "io.github.c0decave.axross.display.Main";
pub const DISPLAY_JAR: &[u8] = b"PK\x03\x04 the fake axross-adb-display helper (classes.dex)";

#[derive(Clone, Debug)]
pub struct FakeBugreport {
    /// PROGRESS lines (0..=steps of 100).
    pub steps: u32,
    /// The pause between two.
    pub step_ms: u64,
    /// FAIL:<this> instead of OK, after the progress.
    pub fail: Option<String>,
    /// The ZIP's size (at least a real ZIP's empty archive).
    pub zip_size: usize,
    /// `bugreportz` is not on the phone (Android 6 and older).
    pub missing: bool,
    /// Runs started, and ones whose client went away before the end.
    pub started: u32,
    pub cancelled: u32,
    /// Earlier reports in the phone's folder (`ls -l` lists them).
    pub earlier: Vec<(String, u64)>,
}

impl Default for FakeBugreport {
    fn default() -> Self {
        FakeBugreport {
            steps: 5,
            step_ms: 20,
            fail: None,
            zip_size: 4096,
            missing: false,
            started: 0,
            cancelled: 0,
            earlier: Vec::new(),
        }
    }
}

/// The folder dumpstate writes into (Android 11+: /bugreports links here).
pub const BUGREPORT_DIR: &str = "/data/user_de/0/com.android.shell/files/bugreports";

#[derive(Clone, Debug)]
pub struct FakeTools {
    /// (namespace, key) -> value; missing reads "null".
    pub settings: BTreeMap<(String, String), String>,
    /// `cmd uimode night`: "no", "yes", "auto" or a custom schedule's word.
    pub night: String,
    pub density_physical: u32,
    pub density_override: Option<u32>,
    /// Switches the shell may not change on this phone ("wifi",
    /// "bluetooth", "data", "airplane", "night", "density", "settings",
    /// "setprop").
    pub refuse: BTreeSet<String>,
    /// The display's power as the helper set it (true: off).
    pub display_off: bool,
    /// Times the display went off, and was restored by the helper's end
    /// (stdin closed - the computer gone, or the guard).
    pub display_offs: u32,
    pub display_restores: u32,
    /// The helper's version (its `version=`).
    pub display_version: String,
    /// The helper answers `off` with this ERROR.
    pub display_fails: Option<String>,
    /// The phone's user presses the power button twice: the helper says
    /// EVENT woke (set by a test; taken by the helper).
    pub display_wake: bool,
    /// Helpers started, and the ones running now.
    pub display_starts: u32,
    pub display_running: u32,
    /// The arguments of the helper's last start.
    pub display_args: String,
    /// Activities opened with `am start -a <action>`.
    pub opened: Vec<String>,
    pub bugreport: FakeBugreport,
}

impl Default for FakeTools {
    fn default() -> Self {
        FakeTools {
            settings: BTreeMap::new(),
            night: "no".into(),
            density_physical: 420,
            density_override: None,
            refuse: BTreeSet::new(),
            display_off: false,
            display_offs: 0,
            display_restores: 0,
            display_version: "0.4.0".into(),
            display_fails: None,
            display_wake: false,
            display_starts: 0,
            display_running: 0,
            display_args: String::new(),
            opened: Vec::new(),
            bugreport: FakeBugreport::default(),
        }
    }
}

impl FakeTools {
    /// A setting's value as the phone has it ("null" when never set).
    pub fn get(&self, ns: &str, key: &str) -> String {
        self.settings
            .get(&(ns.to_owned(), key.to_owned()))
            .cloned()
            .unwrap_or_else(|| "null".into())
    }

    pub fn set(&mut self, ns: &str, key: &str, v: &str) {
        self.settings
            .insert((ns.to_owned(), key.to_owned()), v.to_owned());
    }
}

fn s(w: &[u8]) -> String {
    String::from_utf8_lossy(w).into_owned()
}

/// The commands this module fakes; None: not one of them.
pub(crate) fn run(
    slot: &Slot,
    name: &str,
    args: &[Vec<u8>],
    sink: &mut dyn Sink,
) -> Option<io::Result<i32>> {
    let a: Vec<String> = args.iter().map(|x| s(x)).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let ph = &slot.phone;
    if let Some(cp) = name.strip_prefix("CLASSPATH=")
        && a.first() == Some(&"app_process")
        && a.get(2) == Some(&DISPLAY_MAIN)
    {
        return Some(display_helper(slot, cp, &a[3..], sink));
    }
    match (name, a.as_slice()) {
        ("settings", ["get", ns, key]) if is_switch_key(ns, key) => {
            let v = {
                let p = ph.lock().unwrap();
                if *key == "stay_on_while_plugged_in" {
                    p.stay_on.clone()
                } else {
                    p.tools.get(ns, key)
                }
            };
            Some(sink.out(format!("{v}\n").as_bytes()).map(|_| 0))
        }
        ("settings", ["put", ns, key, value]) if is_switch_key(ns, key) => {
            let mut p = ph.lock().unwrap();
            if p.tools.refuse.contains("settings") {
                drop(p);
                return Some(
                    sink.err(b"java.lang.SecurityException: Permission denial\n")
                        .map(|_| 255),
                );
            }
            if *key == "stay_on_while_plugged_in" {
                p.stay_on = (*value).to_owned();
            } else {
                p.tools.set(ns, key, value);
            }
            Some(Ok(0))
        }
        ("settings", ["delete", ns, key]) if is_switch_key(ns, key) => {
            let mut p = ph.lock().unwrap();
            if *key == "stay_on_while_plugged_in" {
                p.stay_on = "0".into();
            } else {
                p.tools
                    .settings
                    .remove(&((*ns).to_owned(), (*key).to_owned()));
            }
            drop(p);
            Some(sink.out(b"Deleted 1 rows\n").map(|_| 0))
        }
        ("cmd", ["uimode", "night", rest @ ..]) => {
            let mut p = ph.lock().unwrap();
            if let Some(v) = rest.first() {
                if p.tools.refuse.contains("night") {
                    drop(p);
                    return Some(sink.err(b"Security exception\n").map(|_| 255));
                }
                // (Android 13+ names a custom schedule custom_schedule or
                // custom_bedtime; 11-12 say custom)
                if !matches!(
                    *v,
                    "yes" | "no" | "auto" | "custom" | "custom_schedule" | "custom_bedtime"
                ) {
                    drop(p);
                    return Some(
                        sink.err(b"Error: mode must be 'yes', 'no', or 'auto'\n")
                            .map(|_| 255),
                    );
                }
                p.tools.night = (*v).to_owned();
            }
            let v = p.tools.night.clone();
            drop(p);
            Some(sink.out(format!("Night mode: {v}\n").as_bytes()).map(|_| 0))
        }
        ("wm", ["density", rest @ ..]) => {
            let mut p = ph.lock().unwrap();
            match rest.first() {
                None => {
                    let mut out = format!("Physical density: {}\n", p.tools.density_physical);
                    if let Some(o) = p.tools.density_override {
                        out.push_str(&format!("Override density: {o}\n"));
                    }
                    drop(p);
                    Some(sink.out(out.as_bytes()).map(|_| 0))
                }
                Some(_) if p.tools.refuse.contains("density") => {
                    drop(p);
                    Some(sink.err(b"Security exception\n").map(|_| 255))
                }
                Some(&"reset") => {
                    p.tools.density_override = None;
                    Some(Ok(0))
                }
                Some(v) => match v.parse::<u32>() {
                    Ok(d) if (72..=1000).contains(&d) => {
                        p.tools.density_override = Some(d);
                        Some(Ok(0))
                    }
                    _ => {
                        drop(p);
                        Some(sink.err(b"Error: wrong density\n").map(|_| 255))
                    }
                },
            }
        }
        ("setprop", [key, value]) if key.starts_with("debug.") => {
            let mut p = ph.lock().unwrap();
            if p.tools.refuse.contains("setprop") {
                drop(p);
                return Some(sink.err(b"Failed to set property\n").map(|_| 1));
            }
            p.props.insert((*key).to_owned(), (*value).to_owned());
            Some(Ok(0))
        }
        // (SYSPROPS_TRANSACTION: the apps read the debug properties again)
        ("service", ["call", "activity", "1599295570"]) => {
            Some(sink.out(b"Result: Parcel(00000000    '....')\n").map(|_| 0))
        }
        ("svc", ["wifi", on @ ("enable" | "disable")]) => {
            Some(radio(slot, "wifi", "wifi_on", *on == "enable", sink))
        }
        ("cmd", ["wifi", "set-wifi-enabled", on @ ("enabled" | "disabled")]) => {
            Some(radio(slot, "wifi", "wifi_on", *on == "enabled", sink))
        }
        ("svc", ["data", on @ ("enable" | "disable")]) => {
            Some(radio(slot, "data", "mobile_data", *on == "enable", sink))
        }
        ("svc", ["bluetooth", on @ ("enable" | "disable")])
        | ("cmd", ["bluetooth_manager", on @ ("enable" | "disable")]) => Some(radio(
            slot,
            "bluetooth",
            "bluetooth_on",
            *on == "enable",
            sink,
        )),
        ("cmd", ["connectivity", "airplane-mode", rest @ ..]) => match rest.first() {
            None => {
                let v = ph.lock().unwrap().tools.get("global", "airplane_mode_on");
                Some(
                    sink.out(if v == "1" {
                        b"enabled\n"
                    } else {
                        b"disabled\n"
                    })
                    .map(|_| 0),
                )
            }
            Some(on @ (&"enable" | &"disable")) => Some(radio(
                slot,
                "airplane",
                "airplane_mode_on",
                *on == "enable",
                sink,
            )),
            Some(_) => Some(Ok(255)),
        },
        ("am", ["start", "-a", action]) if action.starts_with("android.settings.") => {
            ph.lock().unwrap().tools.opened.push((*action).to_owned());
            Some(
                sink.out(format!("Starting: Intent {{ act={action} }}\n").as_bytes())
                    .map(|_| 0),
            )
        }
        ("bugreportz", ["-v"]) => {
            if ph.lock().unwrap().tools.bugreport.missing {
                return None;
            }
            Some(sink.err(b"1.2\n").map(|_| 0))
        }
        ("bugreportz", ["-p"]) => {
            if ph.lock().unwrap().tools.bugreport.missing {
                return None;
            }
            Some(bugreportz(slot, sink))
        }
        ("ls", ["-l", dir]) if dir.trim_end_matches('/') == "/bugreports" => {
            let earlier = ph.lock().unwrap().tools.bugreport.earlier.clone();
            let mut out = format!("total {}\n", earlier.len());
            for (name, size) in earlier {
                out.push_str(&format!(
                    "-rw------- 1 shell shell {size} 2026-12-01 10:00 {name}\n"
                ));
            }
            Some(sink.out(out.as_bytes()).map(|_| 0))
        }
        _ => None,
    }
}

fn is_switch_key(ns: &str, key: &str) -> bool {
    SWITCH_KEYS.iter().any(|(n, k)| *n == ns && *k == key)
        // (a multi-SIM phone: the default data subscription, and mobile
        // data per subscription - telephony's GlobalSettingsHelper)
        || (ns == "global"
            && (key == "multi_sim_data_call"
                || key
                    .strip_prefix("mobile_data")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))))
}

/// A radio switch: changes its setting unless refused (then the command
/// says nothing, ends with 0 and changes nothing - as `svc` does on a
/// phone that does not let the shell: only the read back tells).
fn radio(slot: &Slot, what: &str, key: &str, on: bool, _sink: &mut dyn Sink) -> io::Result<i32> {
    let mut p = slot.phone.lock().unwrap();
    if p.tools.refuse.contains(what) {
        return Ok(0);
    }
    // (mobile data on a multi-SIM phone: `svc data` changes the default
    // data subscription's own key, never the legacy one)
    let key = match p.tools.get("global", "multi_sim_data_call") {
        sub if key == "mobile_data" && sub.parse::<u32>().is_ok() => format!("mobile_data{sub}"),
        _ => key.to_owned(),
    };
    p.tools.set("global", &key, if on { "1" } else { "0" });
    Ok(0)
}

/// The screen-off helper (axross-android-companion's docs/ADB-DISPLAY.md).
fn display_helper(slot: &Slot, jar: &str, args: &[&str], sink: &mut dyn Sink) -> io::Result<i32> {
    let ph = &slot.phone;
    let kv: BTreeMap<&str, &str> = args.iter().filter_map(|x| x.split_once('=')).collect();
    {
        let mut p = ph.lock().unwrap();
        // (its own jar, or a companion APK with the helpers inside - then
        // its version is the APK's)
        let code = match p.files.get(&normalize(jar.as_bytes())) {
            Some(Node::File { data, .. }) => crate::companion::helper_code(data, DISPLAY_JAR),
            _ => None,
        };
        if let Some(c) = kv.get("cleanup") {
            p.files.remove(&normalize(c.as_bytes()));
        }
        let Some(apk_version) = code else {
            drop(p);
            sink.err(b"Error: Could not find or load main class\n")?;
            return Ok(1);
        };
        p.helper_runs
            .push((DISPLAY_MAIN.to_owned(), jar.to_owned()));
        p.tools.display_args = args.join(" ");
        let own = apk_version.unwrap_or_else(|| p.tools.display_version.clone());
        if kv.get("version") != Some(&own.as_str()) {
            let v = own;
            drop(p);
            sink.out(format!("ERROR version {v}\n").as_bytes())?;
            return Ok(2);
        }
        // (run from the companion's APK: its digest checked again before
        // the guard starts from it)
        if let Some(want) = kv.get("apk_sha256") {
            let have = match p.files.get(&normalize(jar.as_bytes())) {
                Some(Node::File { data, .. }) => crate::companion::sha256_hex(data),
                _ => String::new(),
            };
            if have != *want {
                drop(p);
                sink.out(b"ERROR companion-apk\n")?;
                return Ok(1);
            }
        }
        p.tools.display_starts += 1;
        p.tools.display_running += 1;
    }
    let way = match ph
        .lock()
        .unwrap()
        .props
        .get("ro.build.version.sdk")
        .and_then(|v| v.parse::<u32>().ok())
    {
        Some(v) if v < 29 => "built-in",
        Some(v) if v >= 34 => "display-control",
        _ => "surface-control",
    };
    let protocol = if kv.contains_key("cleanup") {
        1
    } else {
        ph.lock().unwrap().apk_helper_protocol
    };
    let r = display_loop(slot, way, protocol, sink);
    // the end, however it came: the helper (or its guard) turns the display on
    let mut p = ph.lock().unwrap();
    p.tools.display_running -= 1;
    if p.tools.display_off {
        p.tools.display_off = false;
        p.tools.display_restores += 1;
    }
    r
}

fn display_loop(slot: &Slot, way: &str, protocol: u16, sink: &mut dyn Sink) -> io::Result<i32> {
    let ph = &slot.phone;
    sink.out(format!("READY {protocol} {way}\n").as_bytes())?;
    let mut line = Vec::new();
    let mut b = [0u8; 64];
    loop {
        // the user's power button (a test sets it)
        {
            let mut p = ph.lock().unwrap();
            if p.tools.display_wake {
                p.tools.display_wake = false;
                if p.tools.display_off {
                    p.tools.display_off = false;
                    drop(p);
                    sink.out(b"EVENT woke\n")?;
                }
            }
        }
        let n = match sink.input_some(&mut b, Duration::from_millis(50))? {
            None => continue,
            Some(0) => return Ok(0),
            Some(n) => n,
        };
        for &c in &b[..n] {
            if c != b'\n' {
                line.push(c);
                continue;
            }
            let cmd = String::from_utf8_lossy(&line).trim().to_owned();
            line.clear();
            let answer = {
                let mut p = ph.lock().unwrap();
                match cmd.as_str() {
                    "off" => match p.tools.display_fails.clone() {
                        Some(why) => format!("ERROR off {why}"),
                        None => {
                            p.tools.display_off = true;
                            p.tools.display_offs += 1;
                            "OK off 1".into()
                        }
                    },
                    "on" => {
                        p.tools.display_off = false;
                        "OK on".into()
                    }
                    "state" => format!("STATE {}", if p.tools.display_off { "off" } else { "on" }),
                    "quit" => {
                        if p.tools.display_off {
                            p.tools.display_off = false;
                        }
                        "BYE".into()
                    }
                    _ => "ERROR command".into(),
                }
            };
            sink.out(format!("{answer}\n").as_bytes())?;
            if answer == "BYE" {
                return Ok(0);
            }
        }
    }
}

/// A ZIP of `size` bytes or more: one stored entry, the rest its data.
pub fn fake_zip(size: usize) -> Vec<u8> {
    let name = b"bugreport.txt";
    let body_len = size.saturating_sub(30 + name.len() + 46 + name.len() + 22);
    let body = vec![b'x'; body_len];
    let mut z = Vec::new();
    // local header
    z.extend_from_slice(b"PK\x03\x04");
    z.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    z.extend_from_slice(&0u32.to_le_bytes()); // crc (not checked)
    z.extend_from_slice(&(body.len() as u32).to_le_bytes());
    z.extend_from_slice(&(body.len() as u32).to_le_bytes());
    z.extend_from_slice(&(name.len() as u16).to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z.extend_from_slice(name);
    z.extend_from_slice(&body);
    let cd = z.len() as u32;
    z.extend_from_slice(b"PK\x01\x02");
    z.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    z.extend_from_slice(&0u32.to_le_bytes());
    z.extend_from_slice(&(body.len() as u32).to_le_bytes());
    z.extend_from_slice(&(body.len() as u32).to_le_bytes());
    z.extend_from_slice(&(name.len() as u16).to_le_bytes());
    z.extend_from_slice(&[0; 12]);
    z.extend_from_slice(&0u32.to_le_bytes());
    z.extend_from_slice(name);
    let cd_len = z.len() as u32 - cd;
    z.extend_from_slice(b"PK\x05\x06");
    z.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]);
    z.extend_from_slice(&cd_len.to_le_bytes());
    z.extend_from_slice(&cd.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    z
}

fn bugreportz(slot: &Slot, sink: &mut dyn Sink) -> io::Result<i32> {
    let ph = &slot.phone;
    let (steps, step_ms, fail, size) = {
        let mut p = ph.lock().unwrap();
        p.tools.bugreport.started += 1;
        let b = &p.tools.bugreport;
        (b.steps.max(1), b.step_ms, b.fail.clone(), b.zip_size)
    };
    let n = ph.lock().unwrap().tools.bugreport.started;
    let path = format!("{BUGREPORT_DIR}/bugreport-fake-2026-12-04-10-00-{n:02}.zip");
    let gone = |slot: &Slot| {
        slot.phone.lock().unwrap().tools.bugreport.cancelled += 1;
    };
    if sink.out(format!("BEGIN:{path}\n").as_bytes()).is_err() {
        gone(slot);
        return Ok(1);
    }
    for i in 0..=steps {
        std::thread::sleep(Duration::from_millis(step_ms));
        let line = format!("PROGRESS:{}/100\n", i * 100 / steps);
        if sink.out(line.as_bytes()).is_err() {
            gone(slot);
            return Ok(1);
        }
    }
    if let Some(why) = fail {
        sink.out(format!("FAIL:{why}\n").as_bytes())?;
        return Ok(0);
    }
    ph.lock()
        .unwrap()
        .files
        .insert(path.clone().into_bytes(), Node::file(&fake_zip(size)));
    if sink.out(format!("OK:{path}\n").as_bytes()).is_err() {
        gone(slot);
    }
    Ok(0)
}
