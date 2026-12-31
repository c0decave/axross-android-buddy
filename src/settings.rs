//! Settings kept between runs: a small JSON file in the user's config
//! folder (`BUDDY_CONFIG_DIR` overrides it), 0600, written whole (a part
//! file renamed). Read before the window opens; written by a worker a
//! second after a change. A file that cannot be read is set aside
//! (`.corrupt`) and the defaults used; a field of the wrong type costs
//! that field only.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // (no "accept a development build": that is per phone and per run,
    // never saved - buddy review 1, M3; an old file's field is ignored)
    pub use_companion: bool,
    /// Messages: numbers and texts hidden.
    pub privacy: bool,
    /// The encrypted local cache of messages, contacts and the call log
    /// (docs/CACHE.md): on unless turned off; never used in privacy mode.
    pub cache: bool,
    pub preview: bool,
    /// "skip", "overwrite" or "newer".
    pub conflict: String,
    /// The PC side's folder.
    pub pc_folder: Option<PathBuf>,
    pub fastboot: Option<PathBuf>,
    /// Start the ADB server when none runs (src/adbstart.rs): on unless
    /// turned off.
    pub adb_autostart: bool,
    /// The user's own adb program (absolute), else it is looked for.
    pub adb: Option<PathBuf>,
    pub window: Option<[f32; 2]>,
    /// The theme: "system", a built-in id, or "custom:<id>" (crate::theme).
    /// A value of the wrong kind is kept as an invalid one, never a reset
    /// of the whole file: the window falls back to Follow system and says so.
    #[serde(deserialize_with = "lenient_string")]
    pub theme: String,
    /// The UI's scale, 0.9 ..= 1.5.
    #[serde(deserialize_with = "lenient_f32")]
    pub ui_scale: f32,
    /// "comfortable" or "compact".
    #[serde(deserialize_with = "lenient_string")]
    pub density: String,
    /// Corner rounding in points, 0 ..= 12.
    #[serde(deserialize_with = "lenient_u8")]
    pub rounding: u8,
    /// Messenger apps in the live view: whether Enter sends, per app
    /// (package names only - never anything typed or read).
    pub enter_sends: std::collections::BTreeMap<String, bool>,
    /// A right click on the live view is a long press.
    pub right_click_long_press: bool,
    /// The phone's screen stays on while the live view runs (restored after).
    pub keep_awake: bool,
    /// Phone audio (src/audio): the output device's id (None: the
    /// default), the volume (0.0 ..= 2.0) and whether the phone plays on.
    /// Never whether it is on: it is off at every start.
    pub audio_device: Option<String>,
    #[serde(deserialize_with = "lenient_f32")]
    pub audio_volume: f32,
    pub audio_keep_playing: bool,
    /// The phone's own display off when the live view starts (crate::display;
    /// the view's toggle turns it on or off at any time). Off by default.
    pub screen_off: bool,
    /// The bug report's folder on this computer (the Files tab's when unset).
    pub bugreport_folder: Option<PathBuf>,
    /// The phone's copy of a bug report deleted once it is here.
    pub bugreport_delete_copy: bool,
    /// The check for a new version once a day, at the start (src/update.rs):
    /// None until the user answered the question at the first start - no
    /// check without that yes.
    pub update_check: Option<bool>,
    /// When the last automatic check began (seconds since 1970).
    pub update_checked: Option<u64>,
    /// A version the user skipped: not offered by the automatic check.
    pub update_skip: Option<String>,
    /// "Also offer pre-releases": the check reads the list of releases and
    /// offers the highest version, a pre-release (`-preview.N`, `-rc.N`)
    /// too - checked as a release is. Off: the latest release only.
    pub update_prereleases: bool,
    /// Companion updates from this computer (src/companion_update.rs): a
    /// verified newer companion is put on a phone when it connects, without
    /// a click (never during a live session). Off unless the user turns it
    /// on.
    pub companion_auto_update: bool,
    /// When the last automatic check for a newer companion began.
    pub companion_checked: Option<u64>,
    /// Files: hidden files (a dot first) shown.
    pub show_hidden: bool,
    /// Files: a ".." row at the top of each pane's list (on by default; a
    /// file from before 0.2.0 has none - it is on then too).
    pub show_up_row: bool,
    /// Apps' "Install APK…": the last folder on this computer ...
    pub apk_pc_folder: Option<PathBuf>,
    /// ... and on the phone (as text; a path that is not UTF-8 is not kept).
    pub apk_phone_folder: Option<String>,
    /// The folders APKs were installed from lately (0.2.1: the browser's
    /// "Recent"), newest first, at most [`MAX_RECENT`] each.
    #[serde(deserialize_with = "lenient_strings")]
    pub apk_recent_pc: Vec<String>,
    #[serde(deserialize_with = "lenient_strings")]
    pub apk_recent_phone: Vec<String>,
    /// Phones connected over Wi-Fi before (src/wifi.rs): by GUID or serial,
    /// never a pairing code or password. One that is not valid is left out
    /// when read (crate::wifi::KnownPhone::valid).
    #[serde(deserialize_with = "lenient_known")]
    pub wifi_phones: Vec<crate::wifi::KnownPhone>,
    /// The companion keys pinned at pairing (docs/COMPANION.md): a phone's
    /// own serial -> `alg:hex` of the public key its companion signs with.
    /// Public keys only; this program's own key is a file beside the
    /// settings (companion-key.pk8, 0600).
    #[serde(deserialize_with = "lenient_pins")]
    pub companion_pins: std::collections::BTreeMap<String, String>,
    /// The paired phones (their own serial) whose encrypted connection the
    /// user turned off here.
    #[serde(deserialize_with = "lenient_strings")]
    pub relay_off: Vec<String>,
    /// The paired phones the encrypted connection has been up for: only for
    /// these is it started without being asked for.
    #[serde(deserialize_with = "lenient_strings")]
    pub relay_ready: Vec<String>,
    /// The phone's "not now" (stopped, switched off, forgotten), per phone:
    /// no automatic reconnect until the user acts here, over restarts too
    /// (PROTOCOL.md section 14).
    #[serde(deserialize_with = "lenient_words")]
    pub relay_held: std::collections::BTreeMap<String, String>,
    /// H.264 through Cisco's OpenH264, once the user downloaded it (the
    /// switch Cisco's licence asks for: on, off, on again).
    pub h264: bool,
    /// The phones the user allowed the ADB fast mode on, each by a
    /// consent key (`consent_key`: a salted HMAC-SHA-256, 256 bits - never
    /// a serial, never the 32-bit log id): the live view then uses it by
    /// itself where the companion cannot stream (docs/PHONES.md). One
    /// allowed here is withdrawn in the Screen tab. Entries of the older
    /// kind (the log id) are dropped when read: no consent, the safe side.
    #[serde(deserialize_with = "lenient_phones")]
    pub fast_consent: Vec<String>,
    /// The per-install random salt (64 hex digits) of the consent keys.
    /// A missing or malformed one is made new: every consent is then gone.
    #[serde(deserialize_with = "lenient_salt")]
    pub consent_salt: String,
    /// Where the user left off (the start page): the last phone, as the
    /// log names it (a hash of its serial, never the serial), and its page
    /// ("messages", "files", ... - ui::Tab::id).
    pub last_phone: Option<String>,
    pub last_page: Option<String>,
    /// Messages: ask before every send (the default). Off: a reply in a
    /// known one-to-one conversation goes on Enter without the check -
    /// groups and new numbers always ask (0.2.0).
    pub send_check_known: bool,
    /// Modem tab: connect the AT channel by itself when the phone has root.
    pub at_autoconnect: bool,
    /// Per phone (consent keys, `scoped_key("at-auto", serial)`): the user
    /// allowed / refused the automatic AT connect (su may ask on the phone)
    /// after the one-time notice. A phone in neither list is asked.
    #[serde(deserialize_with = "lenient_phones")]
    pub at_auto_yes: Vec<String>,
    #[serde(deserialize_with = "lenient_phones")]
    pub at_auto_no: Vec<String>,
    /// Messages: Enter sends (after the check); off: Ctrl+Enter sends and
    /// Enter is a new line.
    pub enter_sends_sms: bool,
    /// Messages: the conversations pinned on top, per phone (its hash):
    /// thread ids only.
    pub pinned: std::collections::BTreeMap<String, Vec<u64>>,
    /// Messages: the SIM a conversation sends from (its subscription id),
    /// per phone and conversation ("<phone hash>:<thread id>"; "<phone
    /// hash>:" is the phone's default) - ids only.
    pub sims: std::collections::BTreeMap<String, i64>,
    /// Reduce motion (no animations): None follows the system where it
    /// says (read once at start, off the GUI thread).
    pub reduce_motion: Option<bool>,
    /// The terminal's defaults (0.3.0, docs/SHELL.md 3.8; a tab may
    /// override each for itself): the font ("atkinson" or "hack"), its
    /// size (8 ..= 32), the colour scheme ("theme": the window's, a
    /// built-in theme's id, or "xterm"), the cursor ("block", "underline",
    /// "bar") and whether it blinks, and the scrollback's lines.
    #[serde(deserialize_with = "lenient_string")]
    pub shell_font: String,
    #[serde(deserialize_with = "lenient_f32")]
    pub shell_font_size: f32,
    #[serde(deserialize_with = "lenient_string")]
    pub shell_scheme: String,
    #[serde(deserialize_with = "lenient_string")]
    pub shell_cursor: String,
    pub shell_cursor_blink: bool,
    #[serde(deserialize_with = "lenient_u32")]
    pub shell_scrollback: u32,
    /// The shell's commands kept per phone between runs (shell-history.json
    /// beside this file, by the phone's hash): off unless the user turns it
    /// on; privacy mode keeps none, whatever this says.
    pub shell_history: bool,
    /// Saved commands, inserted into a terminal without Enter.
    #[serde(deserialize_with = "lenient_snippets")]
    pub shell_snippets: Vec<Snippet>,
    /// Where a file dropped on a terminal goes on the phone.
    #[serde(deserialize_with = "lenient_string")]
    pub shell_drop_folder: String,
    /// This installation's random salt for the history's phone keys
    /// (made at the first use; review L1).
    #[serde(deserialize_with = "lenient_string")]
    pub shell_history_salt: String,
    /// Ctrl+V sends ^V to the phone (vim's block selection, the shell's
    /// quoted insert) - Ctrl+Shift+V and Shift+Insert paste then. Off: it
    /// pastes.
    pub shell_ctrl_v_literal: bool,
    /// macOS: Option is Meta in a terminal (ESC and the key, as Alt on
    /// Linux and Windows); off, Option types its own characters.
    pub shell_option_meta: bool,
    /// The HMAC key made from the salt, kept (not saved, not compared).
    #[serde(skip)]
    #[doc(hidden)]
    pub salt_key: SaltKey,
}

/// The consent HMAC key of the salt it was made from: built once per
/// phone-independent salt, not per frame.
#[derive(Clone, Debug, Default)]
pub struct SaltKey(std::sync::Arc<std::sync::Mutex<Option<(String, ring::hmac::Key)>>>);

impl PartialEq for SaltKey {
    fn eq(&self, _: &SaltKey) -> bool {
        true
    }
}

/// A saved command of the shell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    pub text: String,
}

/// The most snippets kept, and the longest one.
pub const MAX_SNIPPETS: usize = 100;
pub const MAX_SNIPPET: usize = 16 * 1024;

/// Snippets: entries of the wrong kind or too long are left out.
fn lenient_snippets<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Snippet>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| serde_json::from_value::<Snippet>(x.clone()).ok())
                .filter(|s| s.name.len() <= 200 && s.text.len() <= MAX_SNIPPET)
                .take(MAX_SNIPPETS)
                .collect()
        })
        .unwrap_or_default())
}

fn lenient_u32<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_u64()
        .map(|n| n.min(u32::MAX as u64) as u32)
        .unwrap_or(0))
}

/// How many recent folders are kept.
pub const MAX_RECENT: usize = 6;

/// A list of texts: entries that are not text are left out, at most
/// [`MAX_RECENT`] kept - never the whole file lost.
fn lenient_strings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .take(MAX_RECENT)
                .collect()
        })
        .unwrap_or_default())
}

/// A consent key: "fc1-" and 64 hex digits; at most 64 of them.
fn valid_consent(h: &str) -> bool {
    h.len() == 68 && h.starts_with("fc1-") && h[4..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn lenient_phones<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .filter(|h| valid_consent(h))
                .take(64)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default())
}

/// 32 random bytes as 64 hex digits (all zeros if the system has no
/// random source: then no key is made, see [`Settings::consent_key`]).
fn new_salt() -> String {
    let mut b = [0u8; 32];
    if ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).is_err() {
        return String::new();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn lenient_salt<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v.as_str() {
        Some(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => s.to_owned(),
        _ => new_salt(),
    })
}

impl Settings {
    /// The answer to the automatic-AT notice for a phone: Some(true/false),
    /// None when not asked yet.
    pub fn at_auto_answer(&self, serial: &str) -> Option<bool> {
        let k = self.scoped_key("at-auto", serial)?;
        if self.at_auto_no.contains(&k) {
            Some(false)
        } else if self.at_auto_yes.contains(&k) {
            Some(true)
        } else {
            None
        }
    }

    /// Records the answer (at most 64 phones per list).
    pub fn set_at_auto_answer(&mut self, serial: &str, yes: bool) {
        let Some(k) = self.scoped_key("at-auto", serial) else {
            return;
        };
        self.at_auto_yes.retain(|h| *h != k);
        self.at_auto_no.retain(|h| *h != k);
        let list = if yes {
            &mut self.at_auto_yes
        } else {
            &mut self.at_auto_no
        };
        if list.len() < 64 {
            list.push(k);
        }
    }

    /// The consent key of a phone: HMAC-SHA-256 of its serial under this
    /// install's salt. `None` with no usable salt (no consent then).
    pub fn consent_key(&self, serial: &str) -> Option<String> {
        self.scoped_key("fast-consent", serial)
    }

    /// The same for another purpose (its own key per scope).
    pub fn scoped_key(&self, scope: &str, serial: &str) -> Option<String> {
        let mut slot = self.salt_key.0.lock().ok()?; // gui-ok: no worker takes it; held for one HMAC key
        if slot.as_ref().is_none_or(|(s, _)| *s != self.consent_salt) {
            let salt: Vec<u8> = (0..self.consent_salt.len() / 2)
                .map(|i| u8::from_str_radix(self.consent_salt.get(2 * i..2 * i + 2)?, 16).ok())
                .collect::<Option<_>>()?;
            if salt.len() != 32 {
                return None;
            }
            *slot = Some((
                self.consent_salt.clone(),
                ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &salt),
            ));
        }
        let key = &slot.as_ref()?.1;
        let tag = ring::hmac::sign(key, format!("axross-buddy {scope}:{serial}").as_bytes());
        let mut out = String::from("fc1-");
        for b in tag.as_ref() {
            out.push_str(&format!("{b:02x}"));
        }
        Some(out)
    }
}

/// The known Wi-Fi phones: entries of the wrong kind, or not valid, are
/// left out - never the whole list or the file.
fn lenient_known<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<crate::wifi::KnownPhone>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .take(64)
                .filter_map(|x| serde_json::from_value::<crate::wifi::KnownPhone>(x.clone()).ok())
                .filter(crate::wifi::KnownPhone::valid)
                .collect()
        })
        .unwrap_or_default())
}

fn lenient_pins<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<std::collections::BTreeMap<String, String>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_object()
        .map(|m| {
            m.iter()
                .take(64)
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .filter(|(k, v)| {
                    buddy_adb::devices::valid_serial(k)
                        && buddy_companion::secure::PublicKey::from_pin_string(v).is_some()
                })
                .collect()
        })
        .unwrap_or_default())
}

fn lenient_words<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<std::collections::BTreeMap<String, String>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_object()
        .map(|m| {
            m.iter()
                .take(64)
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default())
}

/// A value read whatever it is: a string as it is, anything else as an
/// invalid mark the checks name (crate::theme::resolve, design_of).
fn lenient_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::String(s) => s,
        other => format!(
            "(not a text: {})",
            buddy_adb::text::clean_line(&other.to_string(), 30)
        ),
    })
}

fn lenient_f32<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_f64().map(|f| f as f32).unwrap_or(f32::NAN))
}

fn lenient_u8<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_u64().map(|n| n.min(255) as u8).unwrap_or(255))
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            use_companion: true,
            privacy: false,
            cache: true,
            preview: true,
            conflict: "skip".into(),
            pc_folder: None,
            fastboot: None,
            adb_autostart: true,
            adb: None,
            window: None,
            theme: "system".into(),
            ui_scale: 1.0,
            density: "comfortable".into(),
            rounding: crate::theme::DEFAULT_ROUNDING,
            enter_sends: std::collections::BTreeMap::new(),
            right_click_long_press: false,
            keep_awake: false,
            audio_device: None,
            audio_volume: 1.0,
            audio_keep_playing: true,
            screen_off: false,
            bugreport_folder: None,
            bugreport_delete_copy: true,
            update_check: None,
            update_checked: None,
            update_skip: None,
            update_prereleases: false,
            companion_auto_update: false,
            companion_checked: None,
            show_hidden: false,
            show_up_row: true,
            apk_pc_folder: None,
            apk_phone_folder: None,
            apk_recent_pc: Vec::new(),
            apk_recent_phone: Vec::new(),
            wifi_phones: Vec::new(),
            companion_pins: std::collections::BTreeMap::new(),
            relay_off: Vec::new(),
            relay_ready: Vec::new(),
            relay_held: std::collections::BTreeMap::new(),
            h264: true,
            fast_consent: Vec::new(),
            consent_salt: new_salt(),
            last_phone: None,
            last_page: None,
            send_check_known: true,
            at_autoconnect: true,
            at_auto_yes: Vec::new(),
            at_auto_no: Vec::new(),
            enter_sends_sms: true,
            pinned: std::collections::BTreeMap::new(),
            sims: std::collections::BTreeMap::new(),
            reduce_motion: None,
            shell_font: "atkinson".into(),
            shell_font_size: 14.0,
            shell_scheme: "theme".into(),
            shell_cursor: "block".into(),
            shell_cursor_blink: true,
            shell_scrollback: 10_000,
            shell_history: false,
            shell_snippets: Vec::new(),
            shell_drop_folder: "/sdcard/Download".into(),
            shell_history_salt: String::new(),
            shell_ctrl_v_literal: false,
            shell_option_meta: false,
            salt_key: SaltKey::default(),
        }
    }
}

/// Where state goes when the user has no home folder (a service account,
/// a sandbox): on Unix a folder of this run's own - a new name, made 0700,
/// never a shared `/tmp/axross-android-buddy` that another local user
/// could have made first and read or redirect (012-security I4,
/// 012-privacy L6); its content lasts this run. On Windows the temporary
/// folder is the user's own.
pub fn fallback_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let tmp = std::env::temp_dir();
        if !cfg!(unix) {
            return tmp;
        }
        for _ in 0..16 {
            let tag = {
                use std::hash::{BuildHasher, Hasher};
                let mut h = std::collections::hash_map::RandomState::new().build_hasher();
                h.write_u128(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0),
                );
                h.finish()
            };
            let d = tmp.join(format!("axross-android-buddy-run-{tag:016x}"));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut b = std::fs::DirBuilder::new(); // gui-ok: as above, once, before the window
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            if b.create(&d).is_ok() {
                return d;
            }
        }
        // (no folder of its own: nothing is written - the opens fail)
        PathBuf::from("/nonexistent/axross-android-buddy")
    })
    .clone()
}

pub fn path() -> PathBuf {
    std::env::var_os("BUDDY_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(dirs::config_dir)
        .unwrap_or_else(fallback_dir)
        .join("axross-android-buddy")
        .join("settings.json")
}

/// The most bytes of the settings file read.
pub const MAX_SETTINGS: usize = 1024 * 1024;

/// A small file read safely: opened without waiting (O_NONBLOCK: a FIFO
/// does not block the open), taken only when the opened handle is a
/// regular file (no FIFO, device, `/dev/zero`), at most `max` bytes
/// (review 3, N3-L6: a special themes file hung the start). Ok(None) when
/// there is no such file.
// gui-worker: main() before the window, and the themes' reload worker
pub fn read_regular(p: &std::path::Path, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut o = fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK);
    }
    let f = match o.open(p) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut b = Vec::new();
    f.take(max as u64 + 1).read_to_end(&mut b)?;
    if b.len() > max {
        return Err(std::io::Error::other(format!(
            "larger than {} KiB",
            max / 1024
        )));
    }
    Ok(Some(b))
}

/// The settings from a JSON object field by field: each field that reads
/// on its own is taken, the others keep their defaults. None when it is
/// not a JSON object.
pub fn lenient(bytes: &[u8]) -> Option<Settings> {
    let serde_json::Value::Object(file) = serde_json::from_slice(bytes).ok()? else {
        return None;
    };
    let serde_json::Value::Object(mut good) = serde_json::to_value(Settings::default()).ok()?
    else {
        return None;
    };
    for (k, v) in file {
        let mut one = good.clone();
        one.insert(k.clone(), v.clone());
        if serde_json::from_value::<Settings>(serde_json::Value::Object(one)).is_ok() {
            good.insert(k, v);
        }
    }
    serde_json::from_value(serde_json::Value::Object(good)).ok()
}

// gui-worker: read once in main(), before the window opens - never in a frame
pub fn load() -> Settings {
    load_from(&path())
}

/// [`load`] from this file.
// gui-worker: as load
pub fn load_from(p: &std::path::Path) -> Settings {
    let bytes = match read_regular(p, MAX_SETTINGS) {
        Ok(Some(b)) => b,
        Ok(None) => return Settings::default(),
        // (a special file, or too large: the defaults, the file left alone)
        Err(_) => return Settings::default(),
    };
    match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        // (a field of the wrong type costs that field only - its default -
        // never the whole file: the others are kept; a file that is not a
        // JSON object at all is set aside - 012-correctness Info 7)
        Err(_) => match lenient(&bytes) {
            Some(s) => s,
            None => {
                let _ = fs::rename(p, p.with_extension("json.corrupt"));
                Settings::default()
            }
        },
    }
}

static SAVE_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Notes the outcome of a save: a failure is logged once (until a save
/// works again), and [`save_failed`] says so for the pages.
pub fn note_save(r: &std::io::Result<()>) {
    use std::sync::atomic::Ordering::SeqCst;
    match r {
        Ok(()) => SAVE_FAILED.store(false, SeqCst),
        Err(e) => {
            if !SAVE_FAILED.swap(true, SeqCst) {
                log::warn!("settings could not be saved: {e}");
            }
        }
    }
}

/// The last save failed (a read-only settings folder): choices such as
/// the fast mode's consent are not kept for the next start.
pub fn save_failed() -> bool {
    SAVE_FAILED.load(std::sync::atomic::Ordering::SeqCst)
}

// gui-worker: the settings saver's thread (ui/mod.rs keep_settings)
pub fn save(s: &Settings) -> std::io::Result<()> {
    save_to(&path(), s)
}

/// [`save`] to this file (an App's own: `App::settings_file`).
// gui-worker: the settings saver's thread (ui/mod.rs keep_settings)
pub fn save_to(p: &std::path::Path, s: &Settings) -> std::io::Result<()> {
    let dir = p
        .parent()
        .ok_or_else(|| std::io::Error::other("no folder"))?;
    fs::create_dir_all(dir)?;
    // a part file of its own per save: two saves in flight never write
    // into one file (buddy review 1, L8)
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let part = p.with_extension(format!(
        "json.part-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&part)?;
    f.write_all(&serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?)?;
    f.sync_all()?;
    drop(f);
    let r = fs::rename(&part, p);
    if r.is_err() {
        let _ = fs::remove_file(&part);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Themes: a wrong kind of value is kept as invalid (the window falls
    /// back and says so), the other settings stay.
    #[test]
    fn theme_values_of_the_wrong_kind_spoil_nothing_else() {
        let s: Settings = serde_json::from_str(
            r#"{"privacy": true, "theme": 7, "ui_scale": "big", "rounding": -1, "density": "dense"}"#,
        )
        .unwrap();
        assert!(s.privacy);
        assert!(s.theme.starts_with("(not a text"));
        assert!(s.ui_scale.is_nan());
        assert_eq!(s.rounding, 255);
        let (choice, note) = crate::theme::resolve(&s.theme, &[]);
        assert_eq!(choice, crate::theme::Choice::System);
        assert!(note.is_some());
        let (d, notes) = crate::theme::design_of(s.ui_scale, &s.density, s.rounding);
        assert_eq!(d, crate::theme::Design::default());
        assert_eq!(notes.len(), 3);
    }

    /// Review 012-correctness Info 7: a field of the wrong type costs that
    /// field only - the others are kept, nothing is set aside.
    #[test]
    fn a_field_of_the_wrong_type_spoils_nothing_else() {
        let s = lenient(br#"{"privacy": "yes", "show_hidden": true, "pc_folder": 5}"#).unwrap();
        assert!(!s.privacy, "the bad field's default");
        assert!(s.show_hidden, "a good field kept");
        assert!(s.pc_folder.is_none());
        assert!(lenient(b"[1, 2]").is_none());
        assert!(lenient(b"not json").is_none());
    }

    /// Review 1, L8: saves at the same time never mix their texts.
    #[test]
    fn concurrent_saves_stay_whole() {
        let dir = buddy_fake::scratch::shared(format!("buddy-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // (BUDDY_CONFIG_DIR is the process's: this test is the only one here
        // that sets it)
        unsafe { std::env::set_var("BUDDY_CONFIG_DIR", &dir) };
        let handles: Vec<_> = (0..8)
            .map(|i| {
                std::thread::spawn(move || {
                    for k in 0..20 {
                        let s = Settings {
                            conflict: "x".repeat(1000 + i * 100 + k),
                            ..Settings::default()
                        };
                        save(&s).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let text = fs::read(path()).unwrap();
        let s: Settings = serde_json::from_slice(&text).expect("a whole file");
        assert!(s.conflict.starts_with('x'));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "part files left");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Review 1, M3: an old file's "allow_unpinned" trusts nothing now.
    #[test]
    fn development_builds_are_never_saved() {
        let s: Settings = serde_json::from_str(r#"{"allow_unpinned": true}"#).unwrap();
        let text = String::from_utf8(serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(!text.contains("unpinned"), "{text}");
    }

    #[test]
    fn round_trip_and_unknown_fields() {
        let s: Settings = serde_json::from_str(r#"{"privacy": true, "something_new": 1}"#).unwrap();
        assert!(s.privacy && s.use_companion && s.preview);
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn consent_keys_are_salted_long_and_old_entries_are_dropped() {
        let a = Settings::default();
        let b = Settings::default();
        let ka = a.consent_key("SERIAL1").unwrap();
        assert_eq!(ka.len(), 68, "256 bits as hex plus the prefix");
        assert!(ka.starts_with("fc1-") && !ka.contains("SERIAL1"));
        assert_eq!(ka, a.consent_key("SERIAL1").unwrap(), "stable");
        assert_ne!(ka, a.consent_key("SERIAL2").unwrap());
        assert_ne!(ka, b.consent_key("SERIAL1").unwrap(), "per install");
        assert_ne!(ka, a.scoped_key("at-auto", "SERIAL1").unwrap(), "per scope");
        // the salt survives a round trip; the 32-bit log ids are dropped
        let txt = serde_json::json!({
            "consent_salt": a.consent_salt,
            "fast_phones": ["phone-0badf00d"],
            "fast_consent": ["phone-0badf00d", ka, "fc1-zz"],
        });
        let back: Settings = serde_json::from_value(txt).unwrap();
        assert_eq!(back.consent_salt, a.consent_salt);
        assert_eq!(back.fast_consent, vec![ka]);
        // a bad salt is made new: the old keys no longer fit
        let bad: Settings = serde_json::from_str(r#"{"consent_salt": "short"}"#).unwrap();
        assert_eq!(bad.consent_salt.len(), 64);
        assert_ne!(bad.consent_salt, a.consent_salt);
    }

    #[test]
    fn the_at_auto_answer_is_kept_per_phone() {
        let mut s = Settings::default();
        assert_eq!(s.at_auto_answer("P1"), None);
        s.set_at_auto_answer("P1", true);
        s.set_at_auto_answer("P2", false);
        assert_eq!(s.at_auto_answer("P1"), Some(true));
        assert_eq!(s.at_auto_answer("P2"), Some(false));
        s.set_at_auto_answer("P1", false);
        assert_eq!(s.at_auto_answer("P1"), Some(false));
        assert!(!format!("{:?}", (&s.at_auto_yes, &s.at_auto_no)).contains("P1"));
    }
}
