//! The Companion tab's reads and actions, on workers: whether the companion
//! is installed and which build (its digest against the pins), its Android
//! permissions, the services it needs (accessibility, the notification
//! listener, the battery exemption, the default SMS app), a test of the
//! connection (the handshake and `hello`), and the Settings pages opened on
//! the phone for the user. Nothing here changes a switch or a setting: the
//! phone's user does that on the phone (the program only opens the page).

use std::time::{Duration, Instant};

use buddy_adb::Ctl;
use buddy_companion::auth::Token;
use buddy_companion::session::Hello;
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_device::{Cmd, Device, SHORT};

use crate::jobs::{DeviceKey, Event, Jobs};

/// The permissions the tab shows (the ones the companion may be granted
/// from here: `messages::GRANTABLE`).
pub const PERMISSIONS: &[&str] = crate::messages::GRANTABLE;

/// The Android version (API level) a runtime permission appeared in;
/// before it the permission is granted at install, or does not exist.
pub fn runtime_since(permission: &str) -> u32 {
    match permission {
        "POST_NOTIFICATIONS" => 33,
        _ => 23,
    }
}

/// How the companion is installed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Install {
    /// Not read yet.
    #[default]
    NotRead,
    /// Not on the phone.
    Missing,
    /// A release this program knows: its APK's SHA-256 is pinned.
    Release {
        package: String,
        sha256: String,
        release: &'static str,
    },
    /// A build that is not a known release (a development build, or one
    /// newer than this program): trusted only if the user accepted its
    /// digest for this phone (`accepted`).
    Unknown {
        package: String,
        sha256: String,
        accepted: bool,
    },
}

impl Install {
    pub fn package(&self) -> Option<&str> {
        match self {
            Install::Release { package, .. } | Install::Unknown { package, .. } => Some(package),
            _ => None,
        }
    }

    pub fn sha256(&self) -> Option<&str> {
        match self {
            Install::Release { sha256, .. } | Install::Unknown { sha256, .. } => Some(sha256),
            _ => None,
        }
    }

    /// Whether the program uses it (a release, or an accepted build).
    pub fn trusted(&self) -> bool {
        matches!(
            self,
            Install::Release { .. } | Install::Unknown { accepted: true, .. }
        )
    }
}

/// A runtime permission of the companion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Perm {
    Granted,
    Denied,
    /// Not a runtime permission on this Android (granted with the install,
    /// or - POST_NOTIFICATIONS before 13 - not needed).
    NotRuntime,
    /// The companion does not ask for it.
    NotRequested,
    /// Not read (the companion is not installed, or dumpsys said nothing).
    Unknown,
}

/// What the tab shows of the phone's side, read on a worker.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    /// The phone's API level.
    pub sdk: Option<u32>,
    pub install: Install,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    /// The phone's current user (an uninstall goes for this one).
    pub current_user: Option<u32>,
    /// (short name, state), in [`PERMISSIONS`]' order.
    pub permissions: Vec<(String, Perm)>,
    /// The companion's accessibility service is on.
    pub accessibility: Option<bool>,
    /// Its notification listener is on.
    pub listener: Option<bool>,
    /// It is exempt from the battery optimisation (Doze).
    pub battery_exempt: Option<bool>,
    /// The default SMS app (a package name; None when it can't be read).
    pub sms_default: Option<String>,
    /// What could not be read (said in the tab, never guessed).
    pub notes: Vec<String>,
    /// The settings reads (accessibility, notification listeners, battery
    /// exemption, default SMS app) were left out because the connection's
    /// question is open: the tab reads again once it is answered (review
    /// net-10 R10-3).
    pub held_back: bool,
}

/// Said in the tab where the settings reads wait for the answer.
pub const HELD_BACK: &str = "the accessibility service, the notification listener, the battery exemption and the default SMS app are read from the phone's settings, and this connection is not confirmed encrypted: they are read once you answer the connection's question (the button at the top of this page) - or by cable";

impl Probe {
    /// The installed version is older than the one this program needs:
    /// a release by its pin, an accepted build by the version it says.
    pub fn older(&self) -> Option<String> {
        let v = match &self.install {
            Install::Release { release, .. } => (*release).to_owned(),
            Install::Unknown { accepted: true, .. } => self.version_name.clone()?,
            _ => return None,
        };
        older_than_needed(&v).then(|| {
            format!(
                "The companion app on the phone is {v}, older than the {} this program needs",
                setup::NEEDED_RELEASE
            )
        })
    }
}

/// Whether `version` ("0.2.0") is before [`setup::NEEDED_RELEASE`].
pub fn older_than_needed(version: &str) -> bool {
    let parse = |s: &str| -> Vec<u32> {
        s.split('.')
            .map(|p| {
                p.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0)
            })
            .collect()
    };
    // (a version that does not start with a number is not known: never
    // "older")
    if !version.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    parse(version) < parse(setup::NEEDED_RELEASE)
}

/// A Settings page the tab opens on the phone (the user changes it there).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Accessibility,
    NotificationListener,
    Battery,
    DefaultSms,
    /// The companion's App info (its permissions, "Allow restricted
    /// settings" on Android 13+).
    AppInfo,
}

impl Page {
    pub fn label(self) -> &'static str {
        match self {
            Page::Accessibility => "Accessibility",
            Page::NotificationListener => "Notification access",
            Page::Battery => "Battery optimisation",
            Page::DefaultSms => "Default apps",
            Page::AppInfo => "App info",
        }
    }
}

/// The `am start` arguments that open `page` on Android `sdk` (None: that
/// Android has no such page). Checked per version:
/// - ACCESSIBILITY_SETTINGS: every version;
/// - ACTION_NOTIFICATION_LISTENER_SETTINGS: public from 5.1 (22), there
///   since 4.3 (18);
/// - IGNORE_BATTERY_OPTIMIZATION_SETTINGS: 6.0 (23), with Doze - before
///   it there is no such exemption;
/// - MANAGE_DEFAULT_APPS_SETTINGS: 7.0 (24); on 4.4-6.0 the default SMS
///   app is chosen under Wireless & networks (WIRELESS_SETTINGS);
/// - APPLICATION_DETAILS_SETTINGS with `package:<name>`: every version.
pub fn intent(page: Page, sdk: u32, package: &str) -> Option<Vec<String>> {
    let a = |action: &str| vec!["-a".to_owned(), action.to_owned()];
    Some(match page {
        Page::Accessibility => a("android.settings.ACCESSIBILITY_SETTINGS"),
        Page::NotificationListener if sdk >= 18 => {
            a("android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS")
        }
        Page::Battery if sdk >= 23 => a("android.settings.IGNORE_BATTERY_OPTIMIZATION_SETTINGS"),
        Page::DefaultSms if sdk >= 24 => a("android.settings.MANAGE_DEFAULT_APPS_SETTINGS"),
        Page::DefaultSms if sdk >= 19 => a("android.settings.WIRELESS_SETTINGS"),
        Page::AppInfo => {
            let mut v = a("android.settings.APPLICATION_DETAILS_SETTINGS");
            v.push("-d".into());
            v.push(format!("package:{package}"));
            v
        }
        _ => return None,
    })
}

/// What a worker of the tab says back.
#[derive(Debug)]
pub enum CompanionEvent {
    Probed(Result<Probe, String>),
    /// The test of the connection: `hello`, or why there is none (the
    /// user's U1: the reason, not a bare "no companion").
    Tested(Result<Hello, String>),
    /// A page or a switch opened on the phone (what, the outcome).
    Done(String, Result<String, String>),
    /// A pairing started: the number the phone shows (to be compared), and
    /// the key's fingerprint.
    PairOffer {
        /// Which pairing (a cancelled one's late answers are not taken).
        id: u64,
        sas: String,
        fingerprint: String,
    },
    /// A pairing ended: the phone's own serial and the key to pin
    /// (`alg:hex`), or why not (with the steps, [`crate::nextstep`]).
    Paired(u64, Result<(String, String), crate::nextstep::Msg>),
    /// "Forget the key": the phone told to forget this program's key (the
    /// outcome says whether it was reached), then the pin is dropped here
    /// either way (review net-3 N6).
    Forgotten(String, Result<(), crate::nextstep::Msg>),
}

fn send(jobs: &Jobs, key: DeviceKey, ev: CompanionEvent) {
    jobs.send(Event::Companion { key, ev }, None);
}

/// Reads the tab's facts on a worker.
pub fn probe(jobs: &Jobs, key: DeviceKey, dev: Device, trust: Trust) {
    jobs.spawn("companion-probe", move |jobs| {
        let r = read(&dev, trust);
        send(jobs, key, CompanionEvent::Probed(r));
    });
}

/// A setting's value (`settings get secure <name>`; "null" is none).
// gui-worker: called by read on the probe's worker
fn secure(dev: &Device, name: &'static str) -> Option<String> {
    let out = dev
        .run(
            &Cmd::new("settings").lit("get").lit("secure").lit(name),
            &Ctl::timeout(SHORT),
        )
        .ok()?;
    if out.status != 0 {
        return None;
    }
    let t = out.stdout_text().trim().to_owned();
    Some(if t == "null" { String::new() } else { t })
}

/// Whether a component list (`a/b:c/d`) names a component of `package`.
pub fn names_package(list: &str, package: &str) -> bool {
    list.split(':')
        .filter_map(|c| c.trim().split_once('/'))
        .any(|(p, _)| p == package)
}

/// Whether `dumpsys accessibility` lists a service of `package` as enabled
/// (its "Enabled services:{{pkg/class}}" line; None without one).
pub fn accessibility_on(text: &str, package: &str) -> Option<bool> {
    let line = text.lines().find(|l| {
        l.trim_start()
            .to_ascii_lowercase()
            .starts_with("enabled services")
    })?;
    Some(line.contains(&format!("{package}/")))
}

/// Whether `dumpsys deviceidle whitelist` lists `package` (lines as
/// `user,<package>,<uid>`).
pub fn whitelisted(text: &str, package: &str) -> bool {
    text.lines()
        .any(|l| l.trim().split(',').nth(1).is_some_and(|p| p == package))
}

/// A package name as the phone said it, or None.
fn package_name(t: &str) -> Option<String> {
    let t = t.trim();
    // (`cmd role` lists one per line; the first is the holder)
    let first = t.lines().next().unwrap_or("").trim();
    buddy_device::cmd::package(first).ok().map(str::to_owned)
}

// gui-worker: called by probe's worker
fn read(dev: &Device, trust: Trust) -> Result<Probe, String> {
    let mut p = Probe {
        sdk: dev
            .text(&Cmd::new("getprop").lit("ro.build.version.sdk"))
            .ok()
            .and_then(|t| t.trim().parse().ok()),
        ..Probe::default()
    };
    p.install = match setup::find(dev, trust) {
        Ok(i) => match i.release {
            Some(release) => Install::Release {
                package: i.package,
                sha256: i.sha256,
                release,
            },
            None => Install::Unknown {
                package: i.package,
                sha256: i.sha256,
                accepted: true,
            },
        },
        Err(SetupError::NotInstalled) => Install::Missing,
        Err(SetupError::NotTrusted { sha256 }) => Install::Unknown {
            package: setup::PACKAGE.to_owned(),
            sha256,
            accepted: false,
        },
        Err(e) => return Err(e.to_string()),
    };
    let sdk = p.sdk.unwrap_or(0);
    let package = p.install.package().map(str::to_owned);
    let open = buddy_adb::gate::is_open(&dev.t.serial);
    match &package {
        Some(pkg) => match buddy_device::packages::details(dev, pkg) {
            Ok(d) => {
                p.version_name = Some(d.version_name).filter(|v| !v.is_empty());
                p.version_code = d.version_code;
                p.current_user = d.current_user;
                for short in PERMISSIONS {
                    let full = format!("android.permission.{short}");
                    let state = match d.runtime.iter().find(|(n, _)| *n == full) {
                        Some((_, true)) => Perm::Granted,
                        Some((_, false)) => Perm::Denied,
                        None if sdk != 0 && sdk < runtime_since(short) => Perm::NotRuntime,
                        None if !d.requested.is_empty() && !d.requested.contains(&full) => {
                            Perm::NotRequested
                        }
                        None => Perm::Unknown,
                    };
                    p.permissions.push(((*short).to_owned(), state));
                }
            }
            Err(e) => {
                p.notes
                    .push(format!("its permissions could not be read: {e}"));
                for short in PERMISSIONS {
                    p.permissions.push(((*short).to_owned(), Perm::Unknown));
                }
            }
        },
        None => {
            for short in PERMISSIONS {
                p.permissions.push(((*short).to_owned(), Perm::Unknown));
            }
        }
    }
    if !open {
        // (the phone's settings are private: not read over a connection
        // whose question is open - review net-10 R10-3)
        p.held_back = true;
        p.notes.push(HELD_BACK.into());
        return Ok(p);
    }
    if let Some(pkg) = &package {
        // (read from dumpsys: the accessibility setting itself is never
        // named in a command - SPEC 8.4; the companion's own hello says it
        // too, and the tab prefers that)
        p.accessibility = dev
            .run(
                &Cmd::new("dumpsys").lit("accessibility"),
                &Ctl::timeout(SHORT),
            )
            .ok()
            .filter(|o| o.status == 0)
            .and_then(|o| accessibility_on(&o.stdout_text(), pkg));
        p.listener = secure(dev, "enabled_notification_listeners").map(|l| names_package(&l, pkg));
        if sdk >= 23 {
            p.battery_exempt = dev
                .run(
                    &Cmd::new("dumpsys").lit("deviceidle").lit("whitelist"),
                    &Ctl::timeout(SHORT),
                )
                .ok()
                .filter(|o| o.status == 0)
                .map(|o| whitelisted(&o.stdout_text(), pkg));
            if p.battery_exempt.is_none() {
                p.notes
                    .push("the battery exemption could not be read (dumpsys deviceidle)".into());
            }
        }
    }
    // the default SMS app: the role's holder (Android 10+), else the setting
    // (kept in step with the role on 10+, the only place before)
    if sdk >= 29
        && let Ok(o) = dev.run(
            &Cmd::new("cmd")
                .lit("role")
                .lit("get-role-holders")
                .lit("android.app.role.SMS"),
            &Ctl::timeout(SHORT),
        )
        && o.status == 0
    {
        p.sms_default = package_name(&o.stdout_text());
    }
    if p.sms_default.is_none() && sdk >= 19 {
        p.sms_default = secure(dev, "sms_default_application").and_then(|t| package_name(&t));
    }
    Ok(p)
}

/// The test of the connection: the companion found and checked, started
/// with a new token, the handshake made, `hello` read - and the session
/// closed again (the live view's and the Messages tab's are their own).
pub fn test(jobs: &Jobs, key: DeviceKey, dev: Device, trust: Trust) {
    jobs.spawn("companion-test", move |jobs| {
        let t = Instant::now();
        let r = (|| -> Result<Hello, String> {
            let inst = setup::find(&dev, trust).map_err(|e| reason(&e))?;
            let token = Token::generate();
            setup::start(&dev, &inst, &token).map_err(|e| e.to_string())?;
            let s = setup::connect(
                &dev,
                &inst,
                &token,
                env!("CARGO_PKG_VERSION"),
                Duration::from_secs(8),
            )
            .map_err(|e| e.to_string())?;
            let h = s.hello.clone();
            s.close();
            Ok(h)
        })();
        match &r {
            Ok(h) => log::info!(
                "companion: test connected in {:.1?} (revision {}, {} capabilities)",
                t.elapsed(),
                h.revision,
                h.capabilities.len()
            ),
            Err(e) => log::info!("companion: test did not connect: {e}"),
        }
        send(jobs, key, CompanionEvent::Tested(r));
    });
}

/// The seconds the window counts down while the phone's user is asked
/// (the wait in [`buddy_companion::secure::PAIR_WAIT`]).
pub const PAIR_WAIT_SECS: u64 = buddy_companion::secure::PAIR_WAIT.as_secs();

/// Pairs this program's key with the phone's companion (review net-1 N4):
/// a session, the offer made and its number sent to the window; then
/// `answer` (the user's yes or no) decides: yes confirms (the phone's user
/// confirms there), no or silence cancels. Nothing is kept by the phone
/// until both said yes.
///
/// The session is the authenticated one when this program holds the
/// phone's key (a re-pair after a key rotation: the phone takes `pair.begin`
/// over a pin only on a sealed session - net-3 N7), and a plain one when it
/// holds none or the phone says it does not know this program's key (it
/// forgot it: net-3 N6). A phone that holds a key this program does not
/// know refuses with `denied`: the steps say how to forget it there.
pub fn pair(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    trust: Trust,
    id: u64,
    buddy: std::sync::Arc<buddy_companion::secure::BuddyKey>,
    answer: crossbeam_channel::Receiver<bool>,
) {
    use crate::nextstep::Msg;
    jobs.spawn("companion-pair", move |jobs| {
        let r = (|| -> Result<(String, String), Msg> {
            let phone = buddy_device::info::props(&dev, &["ro.serialno"])
                .map_err(|e| Msg::PairFailed(e.to_string()))?
                .remove(0)
                .1
                .trim()
                .to_owned();
            if !buddy_adb::devices::valid_serial(&phone)
                || buddy_adb::devices::placeholder_serial(&phone)
            {
                return Err(Msg::PairFailed(
                    "this phone has no serial number of its own to pin the key to".into(),
                ));
            }
            let inst = setup::find(&dev, trust).map_err(|e| Msg::PairFailed(reason(&e)))?;
            let token = Token::generate();
            setup::start(&dev, &inst, &token).map_err(|e| Msg::PairFailed(e.to_string()))?;
            let wait = Duration::from_secs(8);
            let ver = env!("CARGO_PKG_VERSION");
            let pinned = buddy_companion::secure::policy_for(&key.serial).is_some_and(|p| {
                p.expect
                    .as_ref()
                    .is_some_and(|ph| p.pins.iter().any(|x| &x.phone == ph))
            });
            let opened = if pinned {
                match setup::connect(&dev, &inst, &token, ver, wait) {
                    Ok(s) => Ok(s),
                    // (the phone forgot this program's key: nothing holds
                    // the pairing there - a plain session pairs again)
                    Err(setup::SetupError::Companion(
                        buddy_companion::Error::NotAuthenticated(_),
                    )) => {
                        setup::start(&dev, &inst, &token)
                            .map_err(|e| Msg::PairFailed(e.to_string()))?;
                        setup::connect_unauthenticated(&dev, &inst, &token, ver, wait)
                    }
                    Err(e) => Err(e),
                }
            } else {
                setup::connect_unauthenticated(&dev, &inst, &token, ver, wait)
            };
            let s = opened.map_err(|e| Msg::PairFailed(e.to_string()))?;
            if !s.hello.has(buddy_companion::secure::CAPABILITY) {
                return Err(Msg::PairFailed(
                    "this companion has no key to pair (update it to 0.5.0 or newer: Companion updates)".into(),
                ));
            }
            let offer =
                buddy_companion::secure::pair_begin(&s, &buddy).map_err(|e| pair_error(&e))?;
            send(
                jobs,
                key.clone(),
                CompanionEvent::PairOffer {
                    id,
                    sas: offer.sas.clone(),
                    fingerprint: offer.companion.fingerprint(),
                },
            );
            match answer.recv_timeout(Duration::from_secs(120)) {
                Ok(true) => {
                    // (a cancel from the window while the phone waits: the
                    // phone's pairing is ended too, which also frees this
                    // wait)
                    let caller = s.caller();
                    let rx = answer.clone();
                    std::thread::spawn(move || {
                        if let Ok(false) = rx.recv_timeout(
                            buddy_companion::secure::PAIR_WAIT + Duration::from_secs(5),
                        ) {
                            let _ = caller.call(
                                "pair.cancel",
                                serde_json::json!({}),
                                Duration::from_secs(5),
                            );
                        }
                    });
                    match buddy_companion::secure::pair_confirm(&s, &offer) {
                        Ok(pin) => Ok((phone, pin.to_pin_string())),
                        Err(buddy_companion::Error::Timeout) => {
                            buddy_companion::secure::pair_cancel(&s);
                            Err(Msg::PairTimedOut)
                        }
                        Err(e) if e.code() == Some("denied") => Err(Msg::PairPhoneSaidNo),
                        Err(e) => Err(Msg::PairFailed(e.to_string())),
                    }
                }
                _ => {
                    buddy_companion::secure::pair_cancel(&s);
                    Err(Msg::PairNumbersDiffer)
                }
            }
        })();
        match &r {
            Ok(_) => log::info!("companion: key paired"),
            Err(e) => log::info!("companion: key not paired: {}", e.text()),
        }
        send(jobs, key, CompanionEvent::Paired(id, r));
    });
}

/// "Forget the key": the phone is told to forget this program's key over
/// the sealed channel (only a computer whose key it holds can say so), so
/// that nothing is left half-forgotten: the next pairing then runs from a
/// clean state on both sides (review net-3 N6). When the phone cannot be
/// reached or no longer knows this program's key, the pin here goes all
/// the same and the steps say what is left to do on the phone.
pub fn forget(jobs: &Jobs, key: DeviceKey, dev: Device, trust: Trust) {
    use crate::nextstep::Msg;
    jobs.spawn("companion-forget", move |jobs| {
        let phone = buddy_device::info::props(&dev, &["ro.serialno"])
            .ok()
            .and_then(|mut v| v.pop())
            .map(|(_, v)| v.trim().to_owned())
            .unwrap_or_default();
        let r = (|| -> Result<(), Msg> {
            let inst = setup::find(&dev, trust).map_err(|e| Msg::CompanionFailed(reason(&e)))?;
            let token = Token::generate();
            setup::start(&dev, &inst, &token).map_err(|e| Msg::CompanionFailed(e.to_string()))?;
            let s = setup::connect(
                &dev,
                &inst,
                &token,
                env!("CARGO_PKG_VERSION"),
                Duration::from_secs(8),
            )
            .map_err(|e| match e {
                // (the phone does not know this program's key any more: it
                // forgot already - nothing is left there)
                setup::SetupError::Companion(buddy_companion::Error::NotAuthenticated(m))
                    if m.contains("does not know") =>
                {
                    Msg::PhoneForgotKey
                }
                e => Msg::CompanionFailed(e.to_string()),
            })?;
            if s.authenticated().is_none() {
                return Err(Msg::PhoneHoldsKey);
            }
            s.call(
                "pair.forget",
                serde_json::json!({}),
                Duration::from_secs(10),
            )
            .map_err(|e| Msg::CompanionFailed(e.to_string()))?;
            s.close();
            Ok(())
        })();
        match &r {
            Ok(()) => log::info!("companion: key forgotten on the phone and here"),
            Err(e) => log::info!("companion: key forgotten here only: {}", e.text()),
        }
        send(jobs, key, CompanionEvent::Forgotten(phone, r));
    });
}

/// A pairing's error in words, each with what to do next (no dead end).
pub fn pair_error(e: &buddy_companion::Error) -> crate::nextstep::Msg {
    crate::nextstep::pair_refusal(e.code(), &e.to_string())
}

/// Why there is no session, as the tab says it (the user's U1).
pub fn reason(e: &SetupError) -> String {
    match e {
        SetupError::NotInstalled => "the companion app is not installed - install it here".into(),
        SetupError::NotTrusted { .. } => "the companion on the phone is not a release this buddy knows - install the companion this buddy carries, or accept this build for this phone".into(),
        e => e.to_string(),
    }
}

/// The companion's screen opened at `switch` on the phone, for its user to
/// tap (`setup::show_optin`: nothing is switched from here).
pub fn open_switch(jobs: &Jobs, key: DeviceKey, dev: Device, trust: Trust, switch: &'static str) {
    jobs.spawn("companion-switch", move |jobs| {
        let r = setup::find(&dev, trust)
            .map_err(|e| reason(&e))
            .and_then(|inst| setup::show_optin(&dev, &inst, switch).map_err(|e| e.to_string()))
            .map(|_| {
                "opened in the companion app on the phone: turn it on (or off) there".to_owned()
            });
        let what = format!("\"{}\"", crate::ui::screen::switch_card::names(switch).1);
        send(jobs, key, CompanionEvent::Done(what, r));
    });
}

/// A Settings page opened on the phone (`am start`; the user changes it).
pub fn open_page(jobs: &Jobs, key: DeviceKey, dev: Device, page: Page, sdk: u32, package: String) {
    jobs.spawn("companion-page", move |jobs| {
        let r = (|| -> Result<String, String> {
            let args = intent(page, sdk, &package)
                .ok_or_else(|| "this Android has no such page".to_owned())?;
            let mut c = Cmd::new("am").lit("start");
            for a in &args {
                c = c.arg(a).map_err(|e| e.to_string())?;
            }
            let out = dev
                .run(&c, &Ctl::timeout(SHORT))
                .map_err(|e| e.to_string())?;
            let text = out.stdout_text() + &String::from_utf8_lossy(&out.stderr);
            if out.status != 0 || text.contains("Error") {
                return Err(format!(
                    "the phone did not open it ({})",
                    buddy_adb::text::clean_line(text.trim(), 160)
                ));
            }
            Ok("opened on the phone".into())
        })();
        send(
            jobs,
            key,
            CompanionEvent::Done(format!("Settings → {}", page.label()), r),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_lists_and_intents() {
        assert!(older_than_needed("0.1.3"));
        assert!(older_than_needed("0.2.0"));
        assert!(!older_than_needed(setup::NEEDED_RELEASE));
        assert!(older_than_needed("0.3.0"));
        assert!(older_than_needed("0.3.2"));
        assert!(older_than_needed("0.4.1"));
        assert!(!older_than_needed("1.0"));
        assert!(!older_than_needed(""));
        assert!(older_than_needed("0.2.0-debug"));
        let pkg = setup::PACKAGE;
        assert!(names_package(&format!("com.x/.A:{pkg}/{pkg}.Access"), pkg));
        assert!(!names_package("com.x/.A", pkg));
        assert!(!names_package("", pkg));
        assert!(!names_package(&format!("{pkg}.evil/.A"), pkg));
        assert_eq!(
            accessibility_on(
                &format!("User state[\n    Enabled services:{{{{{pkg}/{pkg}.Access}}}}\n"),
                pkg
            ),
            Some(true)
        );
        assert_eq!(
            accessibility_on("  Enabled services:{}\n", pkg),
            Some(false)
        );
        assert_eq!(accessibility_on("nothing", pkg), None);
        assert!(whitelisted(
            &format!("system,com.android.x,1000\nuser,{pkg},10200\n"),
            pkg
        ));
        assert!(!whitelisted(&format!("user,{pkg}.other,10200\n"), pkg));
        // the pages per Android version
        assert_eq!(intent(Page::Battery, 22, pkg), None);
        assert!(intent(Page::Battery, 23, pkg).is_some());
        assert_eq!(
            intent(Page::DefaultSms, 23, pkg).unwrap()[1],
            "android.settings.WIRELESS_SETTINGS"
        );
        assert_eq!(
            intent(Page::DefaultSms, 34, pkg).unwrap()[1],
            "android.settings.MANAGE_DEFAULT_APPS_SETTINGS"
        );
        assert_eq!(intent(Page::DefaultSms, 18, pkg), None);
        assert_eq!(
            intent(Page::AppInfo, 35, pkg).unwrap(),
            vec![
                "-a".to_owned(),
                "android.settings.APPLICATION_DETAILS_SETTINGS".into(),
                "-d".into(),
                format!("package:{pkg}")
            ]
        );
        assert_eq!(
            package_name("com.google.android.apps.messaging\n").as_deref(),
            Some("com.google.android.apps.messaging")
        );
        assert_eq!(package_name(""), None);
        assert_eq!(package_name("rm -rf /"), None);
    }
}
