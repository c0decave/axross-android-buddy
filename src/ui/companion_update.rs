//! Companion updates in the window (src/companion_update.rs): per phone
//! "Update available: X → Y" with an **Update** button, "Check now", the
//! automatic mode (off unless turned on), and what happened. A small
//! module of its own: the Companion tab draws [`section`] at its top.
//!
//! Every check, download, read of the phone and install runs on a worker;
//! a frame only reads this module's messages. The automatic check runs at
//! most once a day and only with the user's yes to update checks
//! (`Settings::update_check`, asked at the first start). The automatic
//! update takes only a release kept and verified on this computer, never
//! interrupts a live session (the live view, Messages): it waits until the
//! phone is idle - once per connection.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use buddy_adb::Cancel;
use buddy_device::Device;
use crossbeam_channel::{Receiver, Sender};
use egui::{RichText, Ui};

use crate::companion_get::Fetch;
use crate::companion_update::{self as cu, Decision, OnPhone, Source, Verified};
use crate::jobs::{DeviceKey, Jobs};
use crate::update::Version;

/// A worker's word.
pub enum Msg {
    /// The newest release (signed), none, or why the check failed.
    Checked {
        manual: bool,
        result: Result<Option<cu::Offer>, String>,
    },
    /// The newest release kept and verified on this computer.
    Cached(Option<Version>),
    Phone {
        key: DeviceKey,
        generation: u64,
        result: Result<Option<OnPhone>, String>,
    },
    Installed {
        key: DeviceKey,
        auto: bool,
        /// A release the download verified and kept.
        cached: Option<Version>,
        result: Result<String, String>,
    },
}

/// One phone's state.
#[derive(Default)]
pub struct PhoneState {
    /// The connection it belongs to (a new one reads again).
    pub generation: u64,
    pub reading: bool,
    /// The release the last read was made against.
    pub read_for: Option<Version>,
    pub info: Option<Result<Option<OnPhone>, String>>,
    pub installing: bool,
    pub result: Option<Result<String, String>>,
    /// The automatic update was tried for this release on this connection.
    pub auto_tried: Option<Version>,
}

/// The tests' stand-ins for GitHub, the keys and the cache folder.
#[derive(Clone)]
pub struct Testing {
    pub fetch: Arc<dyn Fetch + Send + Sync>,
    pub source: Source,
    pub root: PathBuf,
}

pub struct Updater {
    /// Set by the tests only: everything else uses GitHub, the pinned key
    /// and certificate, and the cache folder.
    pub testing: Option<Testing>,
    pub checking: bool,
    /// The last check: the newest release's version (None: none), or why
    /// it failed.
    pub last_check: Option<Result<Option<Version>, String>>,
    pub offer: Option<cu::Offer>,
    /// The newest release kept and verified on this computer.
    pub cached: Option<Version>,
    pub phones: BTreeMap<DeviceKey, PhoneState>,
    /// The last automatic update's word (text, is an error).
    pub notice: Option<(String, bool)>,
    started: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for Updater {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Updater {
            testing: None,
            checking: false,
            last_check: None,
            offer: None,
            cached: None,
            phones: BTreeMap::new(),
            notice: None,
            started: false,
            tx,
            rx,
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What a worker uses: GitHub (or a test's), the keys, the cache folder.
struct Env {
    fetch: Option<Arc<dyn Fetch + Send + Sync>>,
    source: Source,
    root: Option<PathBuf>,
}

impl Env {
    // gui-worker: built on the workers only (Source::github, the cache folder's name)
    fn of(testing: Option<Testing>) -> Env {
        match testing {
            Some(t) => Env {
                fetch: Some(t.fetch),
                source: t.source,
                root: Some(t.root),
            },
            None => Env {
                fetch: None,
                source: Source::github(),
                root: cu::releases_dir(),
            },
        }
    }

    // gui-worker: the companion update's workers only
    fn check(&self) -> Result<Option<cu::Offer>, String> {
        match &self.fetch {
            Some(f) => cu::check(f.as_ref(), &self.source),
            None => cu::check_github(),
        }
    }

    // gui-worker: the companion update's workers only
    fn download(&self, offer: &cu::Offer) -> Result<Verified, String> {
        let cancel = AtomicBool::new(false);
        match &self.fetch {
            Some(f) => cu::download(
                f.as_ref(),
                &self.source,
                offer,
                self.root.as_deref(),
                &cancel,
            ),
            #[cfg(feature = "net")]
            None => cu::download(
                &crate::companion_get::Web::with_limits(
                    true,
                    std::time::Duration::from_secs(30),
                    std::time::Duration::from_secs(600),
                ),
                &self.source,
                offer,
                self.root.as_deref(),
                &cancel,
            ),
            #[cfg(not(feature = "net"))]
            None => Err("this build has no network access".into()),
        }
    }

    // gui-worker: the companion update's workers only
    fn cached(&self) -> Option<Verified> {
        cu::newest_cached(self.root.as_deref()?, &self.source.keys, &self.source.cert)
    }
}

impl Updater {
    /// The newest release known: checked on GitHub, or kept here.
    pub fn newest(&self) -> Option<Version> {
        self.offer.as_ref().map(|o| o.version).max(self.cached)
    }

    /// Whether the automatic check may run at all: the user's yes to
    /// update checks, a build with network access and a pinned key.
    pub fn may_check_daily(&self, settings: &crate::settings::Settings) -> bool {
        settings.update_check == Some(true)
            && crate::companion_get::CAN_DOWNLOAD
            && match &self.testing {
                Some(t) => !t.source.keys.is_empty(),
                None => cu::key_pinned(),
            }
    }

    /// The phone's state against the newest release (None: nothing to say
    /// yet).
    pub fn decision(&self, key: &DeviceKey) -> Option<Decision> {
        let newest = self.newest()?;
        let p = self.phones.get(key)?;
        let info = p.info.as_ref()?.as_ref().ok()?;
        let cert = match &self.testing {
            Some(t) => t.source.cert,
            None => cu::pinned_cert(),
        };
        Some(cu::decide(info.as_ref(), newest, &cert))
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Checked { manual, result } => {
                self.checking = false;
                match result {
                    Ok(o) => {
                        self.last_check = Some(Ok(o.as_ref().map(|o| o.version)));
                        if o.is_some() {
                            self.offer = o;
                        }
                    }
                    Err(e) => {
                        if !manual {
                            log::info!("companion update: the daily check failed: {e}");
                        }
                        self.last_check = Some(Err(e));
                    }
                }
            }
            Msg::Cached(v) => self.cached = self.cached.max(v),
            Msg::Phone {
                key,
                generation,
                result,
            } => {
                if let Some(p) = self.phones.get_mut(&key)
                    && p.generation == generation
                {
                    p.reading = false;
                    p.info = Some(result);
                }
            }
            Msg::Installed {
                key,
                auto,
                cached,
                result,
            } => {
                self.cached = self.cached.max(cached);
                if auto {
                    self.notice = Some(match &result {
                        Ok(t) => (
                            format!("{} ({}): {t}", key.serial, "automatic update"),
                            false,
                        ),
                        Err(e) => (
                            format!("{}: the automatic companion update failed: {e}", key.serial),
                            true,
                        ),
                    });
                }
                if let Some(p) = self.phones.get_mut(&key) {
                    p.installing = false;
                    p.result = Some(result);
                    // (read again: the new version, or what stopped it)
                    p.read_for = None;
                }
            }
        }
    }
}

/// A check on a worker (`manual`: "Check now"). With the automatic mode on,
/// a newer release than the one kept is downloaded, verified and kept.
pub fn start_check(
    u: &mut Updater,
    jobs: &Jobs,
    settings: &mut crate::settings::Settings,
    manual: bool,
) {
    if u.checking {
        return;
    }
    if !manual {
        settings.companion_checked = Some(now());
    }
    u.checking = true;
    let (tx, testing, auto, kept) = (
        u.tx.clone(),
        u.testing.clone(),
        settings.companion_auto_update,
        u.cached,
    );
    log::info!(
        "companion update: checking the companion's GitHub releases ({})",
        if manual { "asked" } else { "daily" }
    );
    jobs.spawn("companion-check", move |jobs| {
        let env = Env::of(testing);
        let result = env.check();
        let mut cached = None;
        if auto
            && let Ok(Some(o)) = &result
            && kept.is_none_or(|k| k < o.version)
        {
            match env.download(o) {
                Ok(v) => cached = Some(v.version),
                Err(e) => log::warn!("companion update: the newer release is not kept: {e}"),
            }
        }
        let _ = tx.send(Msg::Checked { manual, result });
        if cached.is_some() {
            let _ = tx.send(Msg::Cached(cached));
        }
        jobs.repaint();
    });
}

/// Installs the newest verified release on a phone: the one kept here when
/// it is the newest, else the offer downloaded and verified first.
pub fn start_install(u: &mut Updater, jobs: &Jobs, key: &DeviceKey, dev: &Device, auto: bool) {
    let p = u.phones.entry(key.clone()).or_default();
    if p.installing {
        return;
    }
    p.installing = true;
    p.result = None;
    let (tx, testing, offer, kept) = (u.tx.clone(), u.testing.clone(), u.offer.clone(), u.cached);
    let (key, dev) = (key.clone(), dev.clone());
    jobs.spawn("companion-update", move |jobs| {
        let env = Env::of(testing);
        let mut cached = None;
        let result = (|| -> Result<String, String> {
            if !crate::linkgate::private_adb_ok(&dev.t.serial) {
                return Err(crate::linkgate::INSTALL_REFUSED.to_owned());
            }
            let want = offer.as_ref().map(|o| o.version).max(kept);
            let from_cache = env.cached().filter(|v| Some(v.version) >= want);
            let v = match (from_cache, &offer) {
                (Some(v), _) => v,
                (None, Some(o)) if !auto => {
                    let v = env.download(o)?;
                    cached = Some(v.version);
                    v
                }
                _ => return Err("no verified companion release is kept on this computer".into()),
            };
            cu::install(&dev, &v, &env.source.cert, &Cancel::new())
        })();
        if let Err(e) = &result {
            log::warn!("companion update: not installed: {e}");
        }
        let _ = tx.send(Msg::Installed {
            key,
            auto,
            cached,
            result,
        });
        jobs.repaint();
    });
}

/// Reads a phone's companion on a worker (its certificate too when it is
/// older than *newest*).
fn start_read(u: &mut Updater, jobs: &Jobs, key: &DeviceKey, dev: &Device, newest: Version) {
    let p = u.phones.entry(key.clone()).or_default();
    p.reading = true;
    p.read_for = Some(newest);
    let (tx, generation) = (u.tx.clone(), p.generation);
    let (key, dev) = (key.clone(), dev.clone());
    jobs.spawn("companion-read", move |jobs| {
        let cancel = Cancel::new();
        let result = cu::read_phone(&dev, false, &cancel).and_then(|p| match p {
            Some(p) if p.version.is_none_or(|v| v < newest) => cu::read_phone(&dev, true, &cancel),
            other => Ok(other),
        });
        let _ = tx.send(Msg::Phone {
            key,
            generation,
            result,
        });
        jobs.repaint();
    });
}

/// Whether a phone runs nothing the companion serves: no live view, no
/// Messages session, no install of the companion.
pub fn idle(s: &super::Session, busy: bool) -> bool {
    !busy && s.screen.link.is_none() && s.messages.handle.is_none()
}

/// Every frame (App::logic): the cache read and the daily check once, the
/// workers' words, each open phone read, and the automatic update where it
/// is on and the phone is idle.
pub fn tick(app: &mut super::App) {
    let relayed: std::collections::HashSet<DeviceKey> = app
        .sessions
        .keys()
        .filter(|k| {
            buddy_adb::gate::relay(&k.serial).is_some() || super::relay::up_for(app, &k.serial)
        })
        .cloned()
        .collect();
    let u = &mut app.companion_update;
    if !u.started {
        u.started = true;
        let (tx, testing) = (u.tx.clone(), u.testing.clone());
        app.jobs.spawn("companion-cache", move |jobs| {
            let v = Env::of(testing).cached().map(|v| v.version);
            let _ = tx.send(Msg::Cached(v));
            jobs.repaint();
        });
        if u.may_check_daily(&app.settings)
            && crate::update::check_due(app.settings.companion_checked, now())
        {
            start_check(u, &app.jobs, &mut app.settings, false);
        }
    }
    while let Ok(m) = u.rx.try_recv() {
        // (the Companion tab reads the phone again after an update)
        if let Msg::Installed { key, .. } = &m
            && let Some(s) = app.sessions.get_mut(key)
        {
            s.companion.stale = true;
        }
        if let Msg::Installed {
            key,
            auto: true,
            result,
            ..
        } = &m
            && let Some(s) = app.sessions.get_mut(key)
        {
            s.notice = Some(match result {
                Ok(t) => (format!("Companion: {t} (automatic update)"), false),
                Err(e) => (format!("Companion: the automatic update failed: {e}"), true),
            });
        }
        u.handle(m);
    }
    let Some(newest) = u.newest() else {
        return;
    };
    for (key, s) in &app.sessions {
        let Some(dev) = s.acting() else {
            continue;
        };
        let p = u.phones.entry(key.clone()).or_default();
        if p.generation != s.generation {
            *p = PhoneState {
                generation: s.generation,
                ..Default::default()
            };
        }
        if !p.reading && !p.installing && p.read_for != Some(newest) {
            start_read(u, &app.jobs, key, dev, newest);
            continue;
        }
        // (never by itself while the phone's encrypted connection is up: it
        // runs through the companion, and an update cuts what is on it)
        if app.settings.companion_auto_update
            && !relayed.contains(key)
            && u.cached.is_some_and(|c| c >= newest)
            && matches!(u.decision(key), Some(Decision::Update { .. }))
            && idle(s, app.companion_busy.contains(key))
        {
            let p = u.phones.entry(key.clone()).or_default();
            if p.reading || p.installing || p.auto_tried == Some(newest) {
                continue;
            }
            p.auto_tried = Some(newest);
            log::info!("companion update: the automatic update starts (the phone is idle)");
            start_install(u, &app.jobs, key, dev, true);
        }
    }
}

/// What the section asks the window to do.
pub enum Out {
    Check,
    Update,
}

/// The section: this phone's companion against the newest release, Update,
/// Check now, the automatic mode. *idle*: nothing on the phone uses the
/// companion now. The Update button does not wait for that: the click is
/// the user's yes (as the Companion tab's install), the live view and
/// Messages connect again to the updated companion by themselves - a
/// button that waited for them (Messages has no "stop") left only the
/// carried, older release's install beside it (the user's report: "the
/// update says 0.4.0, but it installs 0.3.1"). The automatic update still
/// waits for an idle phone.
pub fn section(
    ui: &mut Ui,
    u: &Updater,
    settings: &mut crate::settings::Settings,
    key: &DeviceKey,
    idle: bool,
) -> Option<Out> {
    let mut out = None;
    let pal = crate::theme::palette(ui.ctx());
    ui.strong("Companion updates");
    let p = u.phones.get(key);
    match u.decision(key) {
        Some(Decision::Update { from, to }) => {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(pal.warn, format!("Update available: {from} → {to}"));
                let installing = p.is_some_and(|p| p.installing);
                let r = ui
                    .add_enabled(!installing, egui::Button::new("Update"))
                    .on_hover_text(format!(
                        "Installs the companion {to} over ADB: its SHA256SUMS signed with the companion release key, the APK's SHA-256 and signing certificate checked first{}",
                        if idle {
                            ""
                        } else {
                            ". The update restarts the companion: the live view, Messages and the encrypted connection (with what runs over it) lose it for a moment and connect again"
                        }
                    ))
                    .on_disabled_hover_text("Installing…");
                if r.clicked() {
                    out = Some(Out::Update);
                }
                if installing {
                    ui.spinner();
                    ui.label("Updating…");
                }
            });
        }
        Some(Decision::UpToDate(v)) => {
            ui.label(format!("The companion on this phone is up to date ({v})."));
        }
        Some(Decision::NotInstalled) => {
            ui.label(RichText::new("The companion is not installed on this phone.").weak());
        }
        Some(Decision::Refused(t)) | Some(Decision::Reinstall(t)) => {
            ui.colored_label(pal.warn, t);
        }
        None => {
            if p.is_some_and(|p| p.reading) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading the companion on the phone…");
                });
            } else if let Some(Err(e)) = p.and_then(|p| p.info.as_ref()) {
                super::error_label(
                    ui,
                    &format!(
                        "Reading the companion: {e}. Next: check that the phone is connected and unlocked and press Check now; the Companion tab says what is wrong."
                    ),
                );
            }
        }
    }
    match p.and_then(|p| p.result.as_ref()) {
        Some(Ok(t)) => {
            ui.colored_label(pal.ok, t);
        }
        Some(Err(e)) => super::error_label(
            ui,
            &format!(
                "Not updated: {e}. Next: check that the phone is connected and unlocked, then press Update again; Install in the Companion tab does the same from the release this program carries."
            ),
        ),
        None => {}
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(!u.checking, egui::Button::new("Check now"))
            .on_hover_text(
                "Asks the companion's GitHub releases for a newer one (one request, nothing sent but the request); its SHA256SUMS must be signed with the companion release key",
            )
            .clicked()
        {
            out = Some(Out::Check);
        }
        if u.checking {
            ui.spinner();
        }
        match &u.last_check {
            Some(Ok(Some(v))) => {
                ui.label(format!("The newest companion release is {v} (signed)."));
            }
            Some(Ok(None)) => {
                ui.label("No companion release found.");
            }
            Some(Err(e)) => super::error_label(
                ui,
                &format!("{e}. Next: check this computer's internet connection and press Check now again; the carried release can be installed without it (Companion tab)."),
            ),
            None => {}
        }
    });
    ui.checkbox(
        &mut settings.companion_auto_update,
        "Update the companion automatically when a phone connects",
    )
    .on_hover_text(
        "A newer companion that was downloaded and verified on this computer is installed without a click - never while the live view or Messages runs: then it waits until they stop",
    );
    if let Some((t, err)) = &u.notice {
        if *err {
            super::error_label(
                ui,
                &format!(
                    "{t} Next: press Check now to try again, or install the release this program carries (Companion tab)."
                ),
            );
        } else {
            ui.label(RichText::new(t).weak());
        }
    }
    out
}
