//! The Companion tab: everything about the axross companion on this phone
//! in one place (the user: "there's no tab of its own for the companion").
//!
//! - Status: installed or not, the build (a pinned release, or an unknown
//!   build and whether it was accepted), the version against the one this
//!   program needs, the protocol revision and capabilities from `hello`,
//!   connected or why not (the U1 reasons), the last error.
//! - Install, update, reinstall (the pinned download or the APK beside the
//!   program, crate::companion_get) and uninstall (asked first, gate B).
//! - The switches, each with "Open the switch on the phone" - the phone's
//!   user turns it on there; nothing is switched from here (remote control
//!   stays off until then: one tap on the phone).
//! - Its Android permissions, granted over ADB on a click only.
//! - The services: accessibility, the notification listener, the battery
//!   exemption, the default SMS app - each with its Settings page opened on
//!   the phone.
//! - Diagnostics: a test of the connection, the sessions, a copy of the
//!   facts without anything personal.
//!
//! Every read and action runs on a worker (crate::companion_status): the
//! window never waits for the phone.

use std::time::{Duration, Instant};

use buddy_companion::session::Hello;
use buddy_companion::setup::{self, Trust};
use buddy_device::Device;
use egui::{RichText, Ui};

use super::screen::switch_card;
use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::companion_status::{self as status, CompanionEvent, Install, Page, Perm, Probe};
use crate::jobs::{DeviceKey, Jobs};
use crate::link::{LinkInfo, LinkState};
use crate::ops::CompanionFrom;

#[derive(Default)]
pub struct CompanionPane {
    pub probe: Option<Probe>,
    pub probing_since: Option<Instant>,
    /// The last test of the connection: `hello`, or why not.
    pub hello: Option<Result<Hello, String>>,
    pub testing_since: Option<Instant>,
    /// The last error of anything in the tab (shown until the next one
    /// works).
    pub last_error: Option<String>,
    /// The last outcome (a page opened, a permission granted).
    pub note: Option<(String, bool)>,
    /// The pairing of the companion's key: where it is.
    pub pair: Pairing,
    /// Permissions asked for and not answered yet.
    pub granting: Vec<String>,
    /// Read again at the next frame (an install or uninstall ended).
    pub stale: bool,
    /// The answer's channel of a pairing just started.
    pair_answer: Option<crossbeam_channel::Sender<bool>>,
    /// Which pairing runs: a cancelled one's late answers are not taken.
    pair_id: u64,
    /// Why the last pairing or forgetting failed, with its steps.
    pub pair_msg: Option<crate::nextstep::Msg>,
    /// The phone is being told to forget this program's key.
    forgetting: bool,
    /// The pin is to be dropped (the phone was told, or could not be): the
    /// phone's own serial.
    forget_now: Option<String>,
    /// A pairing that ended well, until the window has pinned it.
    paired_now: Option<(String, String)>,
    started: bool,
}

/// Said above the pairing button, before anything is paired: what pairing
/// takes away.
pub const PAIR_SHUTS_OTHERS: &str = "Before you pair: a paired companion answers this computer only. axross, buddy 0.4 and older, and buddy on another computer are refused until you tap \"Forget the paired computer\" in the companion app.";

/// A pairing of the companion's key (docs/COMPANION.md): a number shown
/// here and on the phone, compared by the user, confirmed on both.
#[derive(Default)]
pub enum Pairing {
    #[default]
    Idle,
    /// Started: the phone is asked.
    Starting(Instant),
    /// Both said yes: the phone's user taps Yes there (up to a minute).
    AwaitingPhone {
        since: Instant,
        answer: crossbeam_channel::Sender<bool>,
    },
    /// The phone shows this number: do both match?
    Compare {
        sas: String,
        fingerprint: String,
        answer: crossbeam_channel::Sender<bool>,
    },
}

/// What the window gives the tab of its own state.
pub struct View<'a> {
    /// This connection is the encrypted one, which the companion itself
    /// carries.
    pub over_relay: bool,
    /// The APK beside the program, the phone's install running, its last
    /// outcome, a second device with this serial (nothing is installed).
    pub bundled: Option<&'a std::path::Path>,
    pub busy: bool,
    pub result: Option<&'a Result<String, String>>,
    pub twin: bool,
    pub trust: Trust,
    /// The live view: running, its state and detail, what its companion
    /// session said (the switches, live).
    pub link: Option<(LinkState, &'a str, Option<&'a LinkInfo>)>,
    /// The Messages tab: running, connected, its detail.
    pub messages: Option<(bool, &'a str)>,
    /// The verified release "Companion updates" offers this phone (its
    /// Update), if any: the carried release's button then steps aside.
    pub update_to: Option<crate::update::Version>,
    /// The fingerprint of the key pinned for this phone, if any.
    pub pinned: Option<String>,
    /// The companion proved that key in its session now.
    pub authenticated: bool,
    /// The connection is plaintext (a pairing is for a cable or TLS).
    pub plain: bool,
    /// The link's question is answered (a cable, or the user's answer):
    /// adb may carry the install, the update, the uninstall and the grants.
    /// Closed, the tab says why and where the next step is (review net-9
    /// R9-4).
    pub adb_open: bool,
    /// This program's key is loaded.
    pub key: Option<std::sync::Arc<buddy_companion::secure::BuddyKey>>,
}

/// A change of the pinned keys an event brought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinChange {
    /// Pin this key (`alg:hex`) for the phone with this serial.
    Pin(String, String),
    /// Forget the pinned key of the phone with this serial.
    Unpin(String),
}

/// What the tab asks the window to do.
pub enum Out {
    Install(CompanionFrom),
    /// "Go on over this link anyway": the user's answer to the link's
    /// question, asked for the install.
    AllowAdb,
    /// Accept this unknown build (its SHA-256) for this phone, this run.
    Accept([u8; 32]),
}

/// The uninstall question for `pkg` of `user`.
fn uninstall_ask(pkg: &str, user: u32) -> (String, String, String, AskAction) {
    (
        "Uninstall the companion".into(),
        format!(
            "Removes {pkg} for user {user}: its switches, its send journal and its permissions go with it. The live view and the Messages tab work over ADB only until it is installed again."
        ),
        "Uninstall".into(),
        AskAction::UninstallCompanion(pkg.to_owned(), user),
    )
}

/// Why the install of the release this program carries
/// (`setup::NEEDED_RELEASE`) is not offered for the phone *p* (None: it
/// is): the phone's companion is newer than it (a downgrade - a verified
/// release a companion update put on is kept), or a newer verified
/// release (*update_to*) is offered by "Companion updates" - then that
/// Update is the one install button, never the older carried one beside it.
pub fn carried_steps_aside(p: &Probe, update_to: Option<crate::update::Version>) -> Option<String> {
    use crate::update::Version;
    let needed = Version::parse(setup::NEEDED_RELEASE)?;
    let on_phone = match &p.install {
        Install::Release { release, .. } => Version::parse(release),
        Install::Unknown { .. } => p.version_name.as_deref().and_then(Version::parse),
        Install::Missing | Install::NotRead => return None,
    };
    if let Some(v) = on_phone.filter(|v| *v > needed) {
        return Some(format!(
            "The companion {v} on the phone is newer than the {needed} this program carries: it is kept. Newer releases come from \"Companion updates\" above."
        ));
    }
    let to = update_to.filter(|t| *t > needed)?;
    Some(format!(
        "The companion {to} is available: \"Update\" under \"Companion updates\" above installs it (the {needed} this program carries is older)."
    ))
}

fn perm_word(p: Perm) -> &'static str {
    match p {
        Perm::Granted => "granted",
        Perm::Denied => "not granted",
        Perm::NotRuntime => "not needed on this Android",
        Perm::NotRequested => "not asked for",
        Perm::Unknown => "not known",
    }
}

fn on_off(b: Option<bool>, on: &'static str, off: &'static str) -> &'static str {
    match b {
        Some(true) => on,
        Some(false) => off,
        None => "not known",
    }
}

/// What a permission is for (the tab's line).
fn perm_use(p: &str) -> &'static str {
    match p {
        "READ_SMS" => "Messages: read the SMS",
        "SEND_SMS" => "Messages: send SMS",
        "RECEIVE_SMS" => "Messages: see new SMS",
        "READ_CONTACTS" => "Messages: contact names",
        "READ_PHONE_STATE" => "Messages: tell the SIMs apart",
        "POST_NOTIFICATIONS" => "its own notification while connected",
        _ => "",
    }
}

impl CompanionPane {
    pub fn event(&mut self, ev: CompanionEvent) {
        match ev {
            CompanionEvent::Probed(r) => {
                self.probing_since = None;
                match r {
                    Ok(p) => self.probe = Some(p),
                    Err(e) => self.last_error = Some(format!("Reading the companion: {e}")),
                }
            }
            CompanionEvent::Tested(r) => {
                self.testing_since = None;
                if let Err(e) = &r {
                    self.last_error = Some(format!("Test of the connection: {e}"));
                }
                self.hello = Some(r);
            }
            CompanionEvent::PairOffer {
                id,
                sas,
                fingerprint,
            } => {
                // (the answer's channel was made when the pairing started)
                if id == self.pair_id
                    && let Pairing::Starting(_) = self.pair
                    && let Some(tx) = self.pair_answer.take()
                {
                    self.pair = Pairing::Compare {
                        sas,
                        fingerprint,
                        answer: tx,
                    };
                }
            }
            CompanionEvent::Paired(id, r) => {
                // (a pairing that was cancelled here ends by itself later:
                // its word is not the current one's)
                if id != self.pair_id {
                    return;
                }
                self.pair = Pairing::Idle;
                self.pair_answer = None;
                match r {
                    Ok((phone, pin)) => {
                        self.paired_now = Some((phone, pin));
                        self.pair_msg = None;
                        self.note = Some((
                            "Paired: this phone's companion is now held to its key.".into(),
                            false,
                        ));
                    }
                    Err(m) => {
                        self.note = Some((format!("Not paired: {}", m.text()), true));
                        self.pair_msg = Some(m);
                    }
                }
            }
            CompanionEvent::Forgotten(phone, r) => {
                self.forgetting = false;
                self.forget_now = Some(phone);
                match r {
                    Ok(()) => {
                        self.pair_msg = None;
                        self.note = Some((
                            "The key is forgotten on the phone and here: pair again to use the companion's encrypted channel.".into(),
                            false,
                        ));
                    }
                    Err(m) => {
                        self.note = Some((
                            format!("Forgotten here; the phone could not be told: {}", m.text()),
                            true,
                        ));
                        self.pair_msg = Some(m);
                    }
                }
            }
            CompanionEvent::Done(what, r) => match r {
                Ok(t) => self.note = Some((format!("{what}: {t}"), false)),
                Err(e) => {
                    let t = format!("{what}: {e}");
                    self.last_error = Some(t.clone());
                    self.note = Some((t, true));
                }
            },
        }
    }

    /// Reads the facts again (once at a time).
    pub fn refresh(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, trust: Trust) {
        self.started = true;
        self.stale = false;
        if self.probing_since.is_none() {
            self.probing_since = Some(Instant::now());
            status::probe(jobs, key.clone(), dev.clone(), trust);
        }
    }

    /// The first read, when the tab (or the Device info's line) is shown.
    pub fn ensure(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, trust: Trust) {
        // (the settings reads that waited for the connection's answer: now)
        let held = self.probe.as_ref().is_some_and(|p| p.held_back)
            && buddy_adb::gate::is_open(&key.serial);
        if !self.started || self.stale || held {
            self.refresh(jobs, key, dev, trust);
        }
    }

    /// What the last event changed in the pins, once: the window applies
    /// it to the settings.
    pub fn take_pin_change(&mut self) -> Option<PinChange> {
        if let Some((phone, pin)) = self.paired_now.take() {
            return Some(PinChange::Pin(phone, pin));
        }
        self.forget_now.take().map(PinChange::Unpin)
    }

    /// Starts a pairing: a number comes back to compare.
    pub fn start_pairing(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        trust: Trust,
        buddy: std::sync::Arc<buddy_companion::secure::BuddyKey>,
    ) {
        let (tx, rx) = crossbeam_channel::bounded(2);
        self.pair_id += 1;
        self.pair_answer = Some(tx);
        self.pair = Pairing::Starting(Instant::now());
        self.note = None;
        self.pair_msg = None;
        status::pair(
            jobs,
            key.clone(),
            dev.clone(),
            trust,
            self.pair_id,
            buddy,
            rx,
        );
    }

    /// Stops a pairing the user no longer wants: the phone's side is ended
    /// too where it can be reached (a "no" through the channel), and the
    /// answers of this one are not taken any more.
    pub fn cancel_pairing(&mut self, answer: Option<crossbeam_channel::Sender<bool>>) {
        if let Some(a) = answer.or_else(|| self.pair_answer.take()) {
            let _ = a.send(false);
        }
        self.pair_id += 1;
        self.pair = Pairing::Idle;
        self.pair_answer = None;
        self.note = Some((
            "Cancelled. If the phone still asks, tap No there (it stops by itself within two minutes).".into(),
            false,
        ));
        self.pair_msg = None;
    }

    /// The test of the connection (once at a time).
    pub fn test(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, trust: Trust) {
        if self.testing_since.is_none() {
            self.testing_since = Some(Instant::now());
            status::test(jobs, key.clone(), dev.clone(), trust);
        }
    }

    /// An action of the tab ended (a grant, an uninstall): said, and the
    /// facts read again.
    pub fn after(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
        trust: Trust,
        what: &str,
        result: &Result<String, String>,
    ) {
        if let Some(p) = what.strip_prefix("Grant ") {
            self.granting.retain(|g| g != p);
        }
        match result {
            Ok(t) => self.note = Some((format!("{what}: {t}"), false)),
            Err(e) => {
                let t = format!("{what}: {e}");
                self.last_error = Some(t.clone());
                self.note = Some((t, true));
            }
        }
        if what.starts_with("Uninstall") {
            self.hello = None;
        }
        if let Some(d) = dev {
            self.refresh(jobs, key, d, trust);
        }
    }

    /// The accessibility service as the companion says it: the live view's
    /// session, else the last test.
    fn accessibility(&self, v: &View<'_>) -> Option<bool> {
        if let Some((_, _, Some(i))) = v.link
            && i.companion
        {
            return Some(i.accessibility);
        }
        self.hello_ok().map(|h| h.accessibility)
    }

    fn hello_ok(&self) -> Option<&Hello> {
        self.hello.as_ref().and_then(|r| r.as_ref().ok())
    }

    /// The switches as known: the live view's session (it hears every
    /// change), else the last test.
    fn switches(&self, v: &View<'_>) -> Option<(Vec<(&'static str, bool)>, &'static str)> {
        if let Some((_, _, Some(i))) = v.link
            && i.companion
        {
            let list = setup::SWITCHES
                .iter()
                .map(|s| (*s, switch_card::is_on(i, s)))
                .collect();
            return Some((list, "as the live view's session says now"));
        }
        let h = self.hello_ok()?;
        let o = &h.optins;
        let list = setup::SWITCHES
            .iter()
            .map(|s| {
                let on = match *s {
                    "screen" => o.screen,
                    "control" => o.control,
                    "clipboard" => o.clipboard,
                    "clipboard_read" => o.clipboard_read,
                    "share" => o.share,
                    "notifications" => o.notifications,
                    "keep_awake" => o.keep_awake,
                    "chat_copy" => o.chat_copy,
                    _ => false,
                };
                (*s, on)
            })
            .collect();
        Some((list, "as the last test of the connection read them"))
    }

    /// Connected, or why not - the reason, never a bare "no companion"
    /// (the user's U1).
    pub fn connection(&self, v: &View<'_>) -> (bool, String) {
        if let Some((LinkState::Streaming, _, Some(i))) = v.link
            && i.companion
        {
            return (true, "connected (the live view's session)".into());
        }
        if let Some((true, _)) = v.messages {
            return (true, "connected (the Messages tab's session)".into());
        }
        match (&self.hello, &self.probe) {
            (Some(Ok(_)), _) => (true, "connected (the last test)".into()),
            (Some(Err(e)), _) => (false, e.clone()),
            (None, Some(p)) => match &p.install {
                Install::Missing => (
                    false,
                    "the companion app is not installed - install it here".into(),
                ),
                Install::Unknown {
                    accepted: false, ..
                } => (
                    false,
                    "not a release this buddy knows - install the companion this buddy carries, or accept this build for this phone".into(),
                ),
                _ => match p.older() {
                    Some(o) => (false, format!("{o} - update it here")),
                    None => (
                        false,
                        "not tested yet - \"Test the connection\", or start the live view".into(),
                    ),
                },
            },
            (None, None) => (false, "not read yet".into()),
        }
    }

    /// One line for the Device info tab.
    pub fn summary(&self, v: &View<'_>) -> (String, bool) {
        let Some(p) = &self.probe else {
            return (
                if self.probing_since.is_some() {
                    "Companion: reading…".into()
                } else {
                    "Companion: not read yet".into()
                },
                false,
            );
        };
        let version = p
            .version_name
            .clone()
            .unwrap_or_else(|| "an unknown version".into());
        let (connected, why) = self.connection(v);
        let mut t = match &p.install {
            Install::Missing => return ("Companion: not installed".into(), true),
            Install::Unknown {
                accepted: false, ..
            } => format!("Companion: {version}, not a known release"),
            Install::Unknown { accepted: true, .. } => {
                format!("Companion: {version}, an accepted build")
            }
            Install::Release { release, .. } => format!("Companion: {release}"),
            Install::NotRead => return ("Companion: not read yet".into(), false),
        };
        let mut warn = !p.install.trusted();
        if p.older().is_some() {
            t.push_str(&format!(
                ", older than the {} needed",
                setup::NEEDED_RELEASE
            ));
            warn = true;
        }
        t.push_str(if connected {
            " · connected"
        } else {
            " · not connected"
        });
        if !connected && self.hello.is_some() {
            t.push_str(&format!(" ({why})"));
        }
        if let Some((list, _)) = self.switches(v) {
            let off = list.iter().filter(|(_, on)| !on).count();
            if off > 0 {
                t.push_str(&format!(" · {off} switch(es) off"));
            }
        }
        let denied = p
            .permissions
            .iter()
            .filter(|(_, s)| *s == Perm::Denied)
            .count();
        if denied > 0 {
            t.push_str(&format!(" · {denied} permission(s) missing"));
            warn = true;
        }
        (t, warn)
    }

    /// The facts for a bug report: versions, revision, switches and
    /// permissions - no serial, no number, no name, no other app.
    pub fn diagnostics(&self, v: &View<'_>) -> String {
        let mut out = vec![format!(
            "axross-android-buddy {} (needs the companion {})",
            env!("CARGO_PKG_VERSION"),
            setup::NEEDED_RELEASE
        )];
        let Some(p) = &self.probe else {
            out.push("companion: not read".into());
            return out.join("\n");
        };
        out.push(format!(
            "Android API: {}",
            p.sdk.map_or("not known".into(), |s| s.to_string())
        ));
        let version = format!(
            "{} (versionCode {})",
            p.version_name.as_deref().unwrap_or("?"),
            p.version_code.map_or("?".into(), |c| c.to_string())
        );
        out.push(match &p.install {
            Install::Unknown {
                accepted, sha256, ..
            } if !sha256.is_empty() => format!(
                "companion: installed {version}, not a known release ({}), SHA-256 {sha256}",
                if *accepted {
                    "accepted"
                } else {
                    "not accepted"
                }
            ),
            Install::Release {
                release, sha256, ..
            } => format!(
                "companion: installed {version}, release {release} (pinned SHA-256 {sha256})"
            ),
            Install::Missing => "companion: not installed".into(),
            _ => "companion: not known".into(),
        });
        if let Some(o) = p.older() {
            out.push(format!("older than needed: {o}"));
        }
        if let Some(h) = self.hello_ok() {
            out.push(format!(
                "protocol revision: {} (app {}); capabilities: {}",
                h.revision,
                h.app_version,
                h.capabilities.join(", ")
            ));
        }
        let (connected, why) = self.connection(v);
        out.push(if connected {
            format!("connection: {why}")
        } else {
            format!("connection: not connected - {why}")
        });
        if let Some((list, _)) = self.switches(v) {
            out.push(format!(
                "switches: {}",
                list.iter()
                    .map(|(s, on)| format!("{s}={}", if *on { "on" } else { "off" }))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
        out.push(format!(
            "permissions: {}",
            p.permissions
                .iter()
                .map(|(n, s)| format!("{n}={}", perm_word(*s)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let pkg = p.install.package().unwrap_or(setup::PACKAGE);
        out.push(format!(
            "accessibility service: {}; notification listener: {}; battery exemption: {}; default SMS app: {}",
            on_off(self.accessibility(v).or(p.accessibility), "on", "off"),
            on_off(p.listener, "on", "off"),
            on_off(p.battery_exempt, "yes", "no"),
            match &p.sms_default {
                Some(s) if s == pkg => "the companion",
                Some(_) => "another app",
                None => "not known",
            }
        ));
        if let Some(e) = &self.last_error {
            out.push(format!("last error: {e}"));
        }
        out.join("\n")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        v: &View<'_>,
        ask: &mut AskOut,
    ) -> Option<Out> {
        self.ensure(jobs, key, dev, v.trust);
        let mut out = None;
        let pal = crate::theme::palette(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(self.probing_since.is_none(), egui::Button::new("Refresh"))
                .on_hover_text("Reads the companion's state on the phone again")
                .clicked()
            {
                self.refresh(jobs, key, dev, v.trust);
            }
            delayed_spinner(ui, self.probing_since);
            let can_test = self
                .probe
                .as_ref()
                .is_some_and(|p| p.install.package().is_some());
            if ui
                .add_enabled(
                    can_test && self.testing_since.is_none(),
                    egui::Button::new("Test the connection"),
                )
                .on_hover_text(
                    "Starts the companion with a new token, makes the handshake, reads what it says (hello) and closes again",
                )
                .clicked()
            {
                self.test(jobs, key, dev, v.trust);
            }
            delayed_spinner(ui, self.testing_since);
            if ui
                .button("Copy diagnostics")
                .on_hover_text(
                    "Versions, revision, switches and permissions to the clipboard - no serial, number, name or other app",
                )
                .clicked()
            {
                ui.ctx().copy_text(self.diagnostics(v));
                self.note = Some(("The diagnostics are on the clipboard.".into(), false));
            }
        });
        if let Some((t, err)) = &self.note {
            if *err {
                error_label(ui, t);
            } else {
                ui.label(RichText::new(t).weak());
            }
        }
        // (a failed read or test: the same - no bare "last error")
        if self.last_error.is_some() {
            let m = crate::nextstep::Msg::CompanionFailed(String::new());
            if let Some(crate::nextstep::Act::Recheck) =
                crate::ui::wifi::draw_steps(ui, &m, &[crate::nextstep::Act::Recheck])
            {
                self.last_error = None;
                self.refresh(jobs, key, dev, v.trust);
            }
        }
        // (a failed pairing or forgetting: what to do next - net-3 N7, N9)
        if let Some(m) = self.pair_msg.clone()
            && let Some(crate::nextstep::Act::PairKey) =
                crate::ui::wifi::draw_steps(ui, &m, &[crate::nextstep::Act::PairKey])
            && let Some(k) = v.key.clone()
        {
            self.start_pairing(jobs, key, dev, v.trust, k);
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("companion-tab")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let Some(p) = self.probe.clone() else {
                    ui.label(RichText::new("Reading the companion on the phone…").weak());
                    return;
                };
                // --- status
                crate::ui::kit::section(ui, "Status");
                egui::Grid::new("companion-status")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("Installed");
                        ui.label(match &p.install {
                            Install::Missing => "no".to_owned(),
                            Install::Unknown { .. } | Install::Release { .. } => format!(
                                "yes - {}{}",
                                p.version_name.as_deref().unwrap_or("its version is not known"),
                                p.version_code
                                    .map(|c| format!(" (versionCode {c})"))
                                    .unwrap_or_default()
                            ),
                            Install::NotRead => "not known".into(),
                        });
                        ui.end_row();
                        ui.strong("Build");
                        match &p.install {
                            Install::Release {
                                release, sha256, ..
                            } => {
                                ui.label(format!("the release {release}: its SHA-256 is pinned (trusted)"))
                                    .on_hover_text(format!("SHA-256 {sha256}"));
                            }
                            Install::Unknown {
                                sha256, accepted, ..
                            } => {
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "not a release this program knows - an unknown build ({})",
                                            if *accepted {
                                                "accepted for this phone until the program ends"
                                            } else {
                                                "not used"
                                            }
                                        ))
                                        .color(pal.warn),
                                    );
                                    ui.label(RichText::new(format!("SHA-256 {sha256}")).monospace().small());
                                    if !accepted {
                                        ui.label(RichText::new(
                                            "Accept it only if you built it yourself or know who did: whoever made it sees this phone's screen, what you type, the clipboard and the messages it handles.",
                                        ).weak());
                                        if ui
                                            .button("Accept this build for this phone until the program ends")
                                            .clicked()
                                            && let Some(d) = setup::digest_bytes(sha256)
                                        {
                                            out = Some(Out::Accept(d));
                                        }
                                    }
                                });
                            }
                            _ => {
                                ui.label("-");
                            }
                        }
                        ui.end_row();
                        ui.strong("Needed");
                        match p.older() {
                            Some(o) => {
                                ui.colored_label(pal.warn, format!("{o}: update it below"));
                            }
                            None => {
                                ui.label(format!("{} or newer", setup::NEEDED_RELEASE));
                            }
                        }
                        ui.end_row();
                        ui.strong("Protocol");
                        match self.hello_ok() {
                            Some(h) => {
                                ui.label(format!(
                                    "revision {} - {} capabilities",
                                    h.revision,
                                    h.capabilities.len()
                                ))
                                .on_hover_text(h.capabilities.join(", "));
                            }
                            None => {
                                ui.label(RichText::new("not known: test the connection").weak());
                            }
                        }
                        ui.end_row();
                        ui.strong("Connection");
                        let (ok, why) = self.connection(v);
                        if ok {
                            ui.colored_label(pal.ok, why);
                        } else {
                            ui.label(format!("not connected: {why}"));
                        }
                        ui.end_row();
                        ui.strong("Last error");
                        match &self.last_error {
                            Some(e) => {
                                ui.colored_label(pal.bad, e);
                            }
                            None => {
                                ui.label("-");
                            }
                        }
                        ui.end_row();
                    });
                for n in &p.notes {
                    ui.label(RichText::new(format!("Not read: {n}.")).weak());
                }
                ui.add_space(6.0);
                // --- install
                crate::ui::kit::section(ui, "Install");
                self.install_ui(ui, &p, v, ask, &mut out);
                ui.add_space(6.0);
                // --- switches
                crate::ui::kit::section(ui, "Switches");
                ui.label(
                    RichText::new(
                        "The phone's user turns these on in the companion app - never this computer. Remote control stays off until it is turned on there: \"Open the switch on the phone\" shows it, one tap.",
                    )
                    .weak(),
                );
                let can_open = self.hello_ok().is_some_and(|h| h.has("optins.show"))
                    || v.link.is_some_and(|(_, _, i)| i.is_some_and(|i| i.show_optin));
                match self.switches(v) {
                    Some((list, from)) => {
                        egui::Grid::new("companion-switches")
                            .num_columns(3)
                            .striped(true)
                            .show(ui, |ui| {
                                for (sw, on) in list {
                                    let (what, _) = switch_card::names(sw);
                                    ui.label(what);
                                    if on {
                                        ui.colored_label(pal.ok, "on");
                                    } else {
                                        ui.label("off");
                                    }
                                    if ui
                                        .add_enabled(
                                            can_open && p.install.trusted(),
                                            egui::Button::new("Open the switch on the phone"),
                                        )
                                        .on_hover_text(format!(
                                            "Opens the companion app on the phone at \"{}\": you turn it on or off there. Nothing is switched from here.",
                                            switch_card::names(sw).1
                                        ))
                                        .clicked()
                                    {
                                        self.note = None;
                                        status::open_switch(jobs, key.clone(), dev.clone(), v.trust, sw);
                                    }
                                    ui.end_row();
                                }
                            });
                        ui.label(RichText::new(format!("({from})")).weak().small());
                        if !can_open {
                            ui.label(RichText::new("This companion can't open its switches from here: open the companion app on the phone.").weak());
                        }
                    }
                    None => {
                        ui.label(RichText::new("Not known yet: test the connection.").weak());
                    }
                }
                ui.add_space(6.0);
                // --- permissions
                crate::ui::kit::section(ui, "Android permissions");
                self.permissions_ui(ui, jobs, key, dev, &p);
                ui.add_space(6.0);
                // --- services
                crate::ui::kit::section(ui, "Services");
                self.services_ui(ui, jobs, key, dev, &p, v);
                ui.add_space(6.0);
                // --- the key
                crate::ui::kit::section(ui, "Authenticated channel");
                self.key_ui(ui, jobs, key, dev, v);
                ui.add_space(6.0);
                // --- diagnostics
                crate::ui::kit::section(ui, "Sessions");
                egui::Grid::new("companion-sessions")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("Live view");
                        ui.label(match v.link {
                            None => "not running".to_owned(),
                            Some((state, detail, info)) => format!(
                                "{state:?}{}{}",
                                if info.is_some_and(|i| i.companion) {
                                    ", through the companion"
                                } else {
                                    ", without the companion"
                                },
                                if detail.is_empty() {
                                    String::new()
                                } else {
                                    format!(" - {detail}")
                                }
                            ),
                        });
                        ui.end_row();
                        ui.strong("Messages");
                        ui.label(match v.messages {
                            None => "not running".to_owned(),
                            Some((true, _)) => "connected".into(),
                            Some((false, d)) => format!("not connected{}", if d.is_empty() { String::new() } else { format!(" - {d}") }),
                        });
                        ui.end_row();
                        ui.strong("Last test");
                        ui.label(match &self.hello {
                            None => "none".to_owned(),
                            Some(Ok(h)) => format!(
                                "connected{} (closed again)",
                                h.session.as_ref().map(|s| format!(" as session {s}")).unwrap_or_default()
                            ),
                            Some(Err(e)) => format!("did not connect: {e}"),
                        });
                        ui.end_row();
                    });
            });
        out
    }

    /// The companion's key: pinned or not, proven now or not, and the
    /// pairing (the numbers on both screens).
    fn key_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, v: &View<'_>) {
        let pal = crate::theme::palette(ui.ctx());
        // (a pairing's pin and a forgetting's unpin are taken by the window
        // when the event arrives - [`CompanionPane::take_pin_change`] - not
        // when this tab is drawn: a tab that cannot read the companion
        // still forgets)
        match (&v.pinned, v.authenticated) {
            (Some(fp), true) => {
                ui.label(
                    RichText::new(format!(
                        "Authenticated: this session's companion proved its key {fp}; everything between buddy and the companion is encrypted."
                    ))
                    .color(pal.ok),
                );
            }
            (Some(fp), false) => {
                ui.label(format!(
                    "Key {fp} is pinned for this phone. A companion that cannot prove it is refused - never talked to in the clear."
                ));
            }
            (None, _) => {
                ui.label(
                    "Not paired. Without a pinned key, the companion's session is not authenticated and, over a connection that is not encrypted, readable by anyone on the network: its messages, the picture it streams, what you type through it. Pairing pins the companion's key and this program's, shows a number on both screens, and encrypts the session.",
                );
            }
        }
        match &self.pair {
            Pairing::Idle => {
                // (the number cannot be forged by a relay: the pairing commits
                // before it reveals - so it is safe on any connection)
                let can = v.key.is_some();
                if v.pinned.is_none() {
                    ui.label(PAIR_SHUTS_OTHERS);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(can, egui::Button::new(if v.pinned.is_some() {
                            "Pair again"
                        } else {
                            "Pair the companion's key"
                        }))
                        .on_hover_text("Shows a number here and on the phone: you compare them, then confirm here and on the phone")
                        .clicked()
                        && let Some(k) = v.key.clone()
                    {
                        self.start_pairing(jobs, key, dev, v.trust, k);
                    }
                    if v.pinned.is_some()
                        && ui
                            .add_enabled(!self.forgetting, egui::Button::new("Forget the key"))
                            .on_hover_text("Tells the phone to forget this program's key, then drops the phone's key here: the next pairing starts clean on both sides")
                            .clicked()
                    {
                        self.forgetting = true;
                        self.note = None;
                        self.pair_msg = None;
                        status::forget(jobs, key.clone(), dev.clone(), v.trust);
                    }
                    if self.forgetting {
                        ui.spinner();
                        ui.label("Telling the phone…");
                    }
                });
                if v.pinned.is_some() {
                    ui.label(
                        RichText::new("Forgetting the key tells the phone to forget this program's key too (over the sealed channel), then drops the phone's key here. Then pair again - over a cable, or on this link, where the number on both screens protects the pairing - and compare it on both screens. If the phone cannot be reached it keeps this program's key and refuses this computer until you tap \"Forget the paired computer\" in its companion app.")
                            .weak(),
                    );
                }
                if v.plain {
                    ui.label(
                        RichText::new("This connection is not encrypted. Pairing is protected by the number you compare on both screens (say no if they differ), once the companion on the phone is one you installed from a source you trust - not one put there over this link. Afterwards the companion's own channel (messages, the live view, typed text through the companion) is authenticated and encrypted. What goes over ADB itself (files, the shell, backups, installs) stays readable on this link and is marked \"over adb\": use a cable for those (a cable needs no encryption), or put the phone on Wi-Fi and use Wireless debugging (designed to be encrypted; buddy cannot confirm it).")
                            .color(pal.warn),
                    );
                }
                match crate::companion_key::status() {
                    crate::companion_key::Status::Failed { what, kind } => {
                        // (no dead end: what is wrong, and two ways out)
                        ui.label(
                            RichText::new(crate::companion_key::failure_text(&what, kind))
                                .color(pal.bad),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Try again").clicked() {
                                crate::companion_key::retry(jobs);
                            }
                            if kind != crate::companion_key::Kind::NotWritable
                                && ui
                                    .button("Make a new key (keeps the old file aside)")
                                    .on_hover_text("Every phone paired with the old key refuses this program until it is paired again")
                                    .clicked()
                            {
                                crate::companion_key::replace(jobs);
                            }
                        });
                    }
                    _ if v.key.is_none() => {
                        ui.label(RichText::new("This program's key is being made…").weak());
                    }
                    _ => {}
                }
            }
            Pairing::Starting(since) => {
                let mut cancel = false;
                ui.horizontal(|ui| {
                    delayed_spinner(ui, Some(*since));
                    ui.label("Asking the phone for its number…");
                    cancel = ui.button("Cancel").clicked();
                });
                ui.add(
                    egui::Label::new(
                        RichText::new("The phone must be unlocked and the companion app installed; a cable, Wireless debugging or any connection works - the number is what protects the pairing.")
                            .weak(),
                    )
                    .wrap(),
                );
                if cancel {
                    self.cancel_pairing(None);
                }
            }
            Pairing::AwaitingPhone { since, answer } => {
                let (since, answer) = (*since, answer.clone());
                let left = status::PAIR_WAIT_SECS.saturating_sub(since.elapsed().as_secs());
                let mut cancel = false;
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Now tap Yes on the phone ({left} s left)…"));
                    cancel = ui.button("Cancel pairing").clicked();
                });
                ui.add(
                    egui::Label::new(
                        RichText::new("On the phone: the Axross companion app shows the same number and a Yes / No (the notification is private on a locked screen: unlock the phone, or open the app). Compare the number first. If nothing asks, cancel and pair again.")
                            .weak(),
                    )
                    .wrap(),
                );
                ui.ctx().request_repaint_after(Duration::from_millis(500));
                if cancel {
                    self.cancel_pairing(Some(answer));
                }
            }
            Pairing::Compare {
                sas,
                fingerprint,
                answer,
            } => {
                ui.label(RichText::new(sas.as_str()).heading().strong());
                ui.label(format!(
                    "Is this the number the phone shows now? (Companion key {fingerprint}.) If the numbers differ, someone is between this computer and the phone: say no."
                ));
                let mut decided = None;
                ui.horizontal(|ui| {
                    if ui.button("They match: pair").clicked() {
                        decided = Some(true);
                    } else if ui.button("They differ: stop").clicked() {
                        decided = Some(false);
                    }
                });
                if let Some(yes) = decided {
                    let _ = answer.send(yes);
                    let answer = answer.clone();
                    self.pair = if yes {
                        // (the phone's user confirms there)
                        Pairing::AwaitingPhone {
                            since: Instant::now(),
                            answer,
                        }
                    } else {
                        self.note = Some((
                            "You said the numbers differ: nothing was paired.".into(),
                            true,
                        ));
                        self.pair_msg = Some(crate::nextstep::Msg::PairNumbersDiffer);
                        Pairing::Idle
                    };
                }
            }
        }
    }

    fn install_ui(
        &mut self,
        ui: &mut Ui,
        p: &Probe,
        v: &View<'_>,
        ask: &mut AskOut,
        out: &mut Option<Out>,
    ) {
        let needed = setup::NEEDED_RELEASE;
        // (over a link whose question is open an install, an update, an
        // uninstall and a grant would cross it unprotected: an attacker on
        // it could swap the app - review net-9 R9-4. The next step is the
        // cable or the phone itself; the explicit button is the second way)
        if !v.adb_open {
            ui.label(
                RichText::new(crate::linksec::COMPANION_ADB_TEXT)
                    .color(crate::theme::palette(ui.ctx()).warn),
            );
            if ui
                .button("Install or change over this link anyway (in the clear)")
                .on_hover_text("Answers this connection's question for this phone and this session: everything over adb on it, this install included, then goes in the clear")
                .clicked()
            {
                *out = Some(Out::AllowAdb);
            }
            return;
        }
        // (never the carried release over a newer companion - one a
        // companion update put on - and never beside the update's own
        // button as if it were the update: the user's report, "the update
        // says 0.4.0, but it installs 0.3.1")
        if let Some(why) = carried_steps_aside(p, v.update_to) {
            ui.label(RichText::new(why).weak());
            if let Some(pkg) = p.install.package()
                && ui
                    .add_enabled(
                        !v.busy && !v.twin && !v.over_relay,
                        egui::Button::new("Uninstall…"),
                    )
                    .on_disabled_hover_text(if v.over_relay {
                        crate::companion_update::UNINSTALL_OVER_RELAY
                    } else {
                        "Not now"
                    })
                    .on_hover_text("Removes the companion from the phone (asked first)")
                    .clicked()
            {
                *ask = Some(uninstall_ask(pkg, p.current_user.unwrap_or(0)));
            }
            return;
        }
        let verb = match (&p.install, p.older()) {
            (Install::Missing, _) => "Install",
            (_, Some(_)) => "Update",
            _ => "Reinstall",
        };
        if let Some(o) = p.older() {
            ui.colored_label(
                crate::theme::palette(ui.ctx()).warn,
                format!("{o}: the live view, input and the messenger apps need {needed}."),
            );
        }
        ui.horizontal_wrapped(|ui| {
            let can = !v.busy && !v.twin;
            if let Some(path) = v.bundled {
                if ui
                    .add_enabled(can, egui::Button::new(format!("{verb} {needed} from this download")))
                    .on_hover_text(format!(
                        "The companion {needed} beside this program ({}), checked against its pinned SHA-256",
                        path.display()
                    ))
                    .clicked()
                {
                    *out = Some(Out::Install(CompanionFrom::Bundled(path.to_path_buf())));
                }
            } else if crate::companion_get::CAN_DOWNLOAD {
                if ui
                    .add_enabled(can, egui::Button::new(format!("{verb} {needed}: download from GitHub")))
                    .on_hover_text(format!(
                        "{} - the companion's release by its tag, checked against its pinned SHA-256 before it is installed. The program's only network access, and only on this click.",
                        crate::companion_get::download_url(needed)
                    ))
                    .clicked()
                {
                    *out = Some(Out::Install(CompanionFrom::Download));
                }
            } else {
                ui.label(
                    RichText::new("No companion APK beside this program, and this build does not download.")
                        .weak(),
                );
            }
            if let Some(pkg) = p.install.package()
                && ui
                    .add_enabled(
                        !v.busy && !v.twin && !v.over_relay,
                        egui::Button::new("Uninstall…"),
                    )
                    .on_disabled_hover_text(if v.over_relay {
                        crate::companion_update::UNINSTALL_OVER_RELAY
                    } else {
                        "Not now"
                    })
                    .on_hover_text("Removes the companion from the phone (asked first)")
                    .clicked()
            {
                *ask = Some(uninstall_ask(pkg, p.current_user.unwrap_or(0)));
            }
            if v.busy {
                ui.spinner();
                ui.label("Installing…");
            }
        });
        if v.twin {
            ui.label(
                RichText::new("Another device has this phone's serial: nothing is installed or removed until only one is attached.")
                    .weak(),
            );
        }
        if matches!(p.install, Install::Unknown { .. }) {
            ui.label(
                RichText::new("An unknown build signed with another key can't be replaced in place: uninstall it first.")
                    .weak()
                    .small(),
            );
        }
        match v.result {
            Some(Ok(t)) => {
                ui.label(format!(
                    "{t}. On the phone, open axross companion and turn on its switches - and, for remote control, its accessibility service."
                ));
            }
            Some(Err(e)) => error_label(
                ui,
                &format!(
                    "{e} Next: check that the phone is connected and unlocked (and, over the network, that its connection is up), then press Install again."
                ),
            ),
            None => {}
        }
    }

    fn permissions_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        p: &Probe,
    ) {
        let pal = crate::theme::palette(ui.ctx());
        let Some(pkg) = p.install.package().map(str::to_owned) else {
            ui.label(RichText::new("The companion is not installed.").weak());
            return;
        };
        let mut grant = None;
        egui::Grid::new("companion-perms")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for (name, state) in &p.permissions {
                    ui.label(RichText::new(name).monospace());
                    match state {
                        Perm::Granted => ui.colored_label(pal.ok, perm_word(*state)),
                        Perm::Denied => ui.colored_label(pal.warn, perm_word(*state)),
                        _ => ui.label(RichText::new(perm_word(*state)).weak()),
                    };
                    ui.label(RichText::new(perm_use(name)).weak());
                    if *state == Perm::Denied {
                        let busy = self.granting.contains(name);
                        if ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(if busy {
                                    format!("Granting {name}…")
                                } else {
                                    "Grant over ADB".to_owned()
                                }),
                            )
                            .on_hover_text(format!(
                                "pm grant {pkg} android.permission.{name} - on this phone, now"
                            ))
                            .clicked()
                        {
                            grant = Some(name.clone());
                        }
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });
        let sms_denied = p.permissions.iter().any(|(n, s)| {
            *s == Perm::Denied && matches!(n.as_str(), "READ_SMS" | "SEND_SMS" | "RECEIVE_SMS")
        });
        if sms_denied && p.sdk.is_some_and(|s| s >= 33) {
            ui.label(
                RichText::new(
                    "Android 13 and later restrict the SMS permissions of an app installed from a browser or a file manager: on the phone, App info → the three-dot menu → \"Allow restricted settings\" first. An install from this tab (over ADB) is not restricted.",
                )
                .weak(),
            );
        }
        if ui
            .small_button("Open App info on the phone")
            .on_hover_text(
                "The companion's App info: its permissions, and \"Allow restricted settings\"",
            )
            .clicked()
        {
            self.note = None;
            status::open_page(
                jobs,
                key.clone(),
                dev.clone(),
                Page::AppInfo,
                p.sdk.unwrap_or(0),
                pkg.clone(),
            );
        }
        if let Some(permission) = grant {
            self.granting.push(permission.clone());
            self.note = None;
            crate::ops::change(
                jobs,
                key.clone(),
                dev.clone(),
                crate::jobs::Pane::Companion,
                crate::ops::Change::CompanionPermission {
                    package: pkg,
                    permission,
                },
            );
        }
    }

    fn services_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        p: &Probe,
        v: &View<'_>,
    ) {
        let pal = crate::theme::palette(ui.ctx());
        let accessibility = self.accessibility(v).or(p.accessibility);
        let Some(pkg) = p.install.package().map(str::to_owned) else {
            ui.label(RichText::new("The companion is not installed.").weak());
            return;
        };
        let sdk = p.sdk.unwrap_or(0);
        let sms = match &p.sms_default {
            Some(s) if *s == pkg => "the companion".to_owned(),
            Some(s) => s.clone(),
            None => "not known".into(),
        };
        let rows: [(&str, String, Option<bool>, &str, Page); 4] = [
            (
                "Accessibility service",
                on_off(accessibility, "on", "off").to_owned(),
                accessibility,
                "needed for remote control (taps, swipes, typing)",
                Page::Accessibility,
            ),
            (
                "Notification listener",
                on_off(p.listener, "on", "off").to_owned(),
                p.listener,
                "needed for the notification mirror",
                Page::NotificationListener,
            ),
            (
                "Battery optimisation",
                if sdk != 0 && sdk < 23 {
                    "none on this Android".to_owned()
                } else {
                    on_off(p.battery_exempt, "exempt", "optimised").to_owned()
                },
                p.battery_exempt,
                "exempt: the companion is not stopped in the background",
                Page::Battery,
            ),
            (
                "Default SMS app",
                sms,
                None,
                "Android lets only the default SMS app write to the SMS store; the companion sends without being it",
                Page::DefaultSms,
            ),
        ];
        egui::Grid::new("companion-services")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for (what, state, on, why, page) in rows {
                    ui.label(what);
                    match on {
                        Some(true) => ui.colored_label(pal.ok, state),
                        Some(false) => ui.colored_label(pal.warn, state),
                        None => ui.label(state),
                    };
                    let can = status::intent(page, sdk, &pkg).is_some();
                    if ui
                        .add_enabled(
                            can,
                            egui::Button::new("Open the settings page on the phone"),
                        )
                        .on_hover_text(format!(
                            "Opens Settings → {} on the phone: you change it there",
                            page.label()
                        ))
                        .clicked()
                    {
                        self.note = None;
                        status::open_page(jobs, key.clone(), dev.clone(), page, sdk, pkg.clone());
                    }
                    // (the long words last: a narrow window cuts them, not the button)
                    ui.label(RichText::new(why).weak());
                    ui.end_row();
                }
            });
    }
}
