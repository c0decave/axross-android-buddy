//! The update in the window (src/update.rs): the question at the first
//! start, the notice of a new version with its notes (Update / Later /
//! Skip this version), the download's progress with Cancel, Restart now -
//! and the app menu → Check for updates…. The checks and the download run on
//! workers; a frame only reads their messages.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{Receiver, Sender};
use egui::{RichText, Ui};

use crate::update::{self, Install, Installed, Offer, Progress};

/// A worker's word.
pub enum Msg {
    /// A check's outcome: a newer release (and why it cannot be put in
    /// place here, if it cannot), none, or why the check failed.
    Checked {
        manual: bool,
        result: Result<Option<(Offer, Option<String>)>, String>,
    },
    Done(Result<Installed, String>),
}

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    Checking {
        manual: bool,
    },
    /// A check by hand found nothing newer.
    UpToDate,
    /// A newer release; Some: why it is not put in place here (the link
    /// instead).
    Offer(Offer, Option<String>),
    Downloading {
        offer: Offer,
        progress: Arc<Progress>,
        cancel: Arc<AtomicBool>,
    },
    Installed(Installed),
    Failed(String, Option<String>),
}

pub struct UpdateUi {
    /// This program, as main found it (None: no update here - the tests'
    /// windows).
    pub install: Option<Install>,
    /// The question at the first start is shown.
    pub ask: bool,
    pub state: State,
    /// The release notes' window.
    pub notes_open: bool,
    /// "Restart now" was clicked: the new program, started once the window
    /// really closes (`Window::on_exit` arms it for main). "Keep waiting"
    /// at the question a busy window's close asks takes it back (review 9,
    /// L2).
    pub restart: Option<PathBuf>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for UpdateUi {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        UpdateUi {
            install: None,
            ask: false,
            state: State::Idle,
            notes_open: false,
            restart: None,
            tx,
            rx,
        }
    }
}

impl UpdateUi {
    /// A check or a download runs.
    pub fn busy(&self) -> bool {
        matches!(
            self.state,
            State::Checking { .. } | State::Downloading { .. }
        )
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// At the start (main, once the window is made): the question when it was
/// never answered, else the daily check when it is due and allowed.
/// Nothing reaches the network here without the user's yes.
pub fn at_start(app: &mut super::App, install: Install) {
    let may = install.may_check();
    app.update.install = Some(install);
    if !may {
        return;
    }
    match app.settings.update_check {
        None => app.update.ask = true,
        Some(true) if update::check_due(app.settings.update_checked, now()) => {
            start_check(app, false)
        }
        Some(_) => {}
    }
}

/// A check on a worker (`manual`: the app menu → Check for updates…).
pub fn start_check(app: &mut super::App, manual: bool) {
    let Some(install) = app.update.install.clone() else {
        return;
    };
    if app.update.busy() || !install.may_check() {
        return;
    }
    if !manual {
        app.settings.update_checked = Some(now());
    }
    app.update.state = State::Checking { manual };
    let prereleases = app.settings.update_prereleases;
    let tx = app.update.tx.clone();
    let ctx = app.ctx.clone();
    log::info!(
        "update: checking GitHub for a new version ({}{})",
        if manual { "asked" } else { "daily" },
        if prereleases {
            ", pre-releases too"
        } else {
            ""
        }
    );
    app.jobs.spawn("update-check", move |_| {
        let result = update::check_github(&install, prereleases).map(|found| {
            found.map(|offer| {
                let why = install.why_not().or_else(|| install.unwritable());
                (offer, why)
            })
        });
        let _ = tx.send(Msg::Checked { manual, result });
        ctx.request_repaint();
    });
}

/// Update: the archive fetched, checked and put in place on a worker.
fn start_install(app: &mut super::App, offer: Offer) {
    let Some(install) = app.update.install.clone() else {
        return;
    };
    let progress = Arc::new(Progress::default());
    let cancel = Arc::new(AtomicBool::new(false));
    app.update.state = State::Downloading {
        offer: offer.clone(),
        progress: progress.clone(),
        cancel: cancel.clone(),
    };
    let tx = app.update.tx.clone();
    let ctx = app.ctx.clone();
    app.jobs.spawn("update-install", move |_| {
        let result = install_now(&offer, &install, &progress, &cancel);
        let _ = tx.send(Msg::Done(result));
        ctx.request_repaint();
    });
}

#[cfg(feature = "updater")]
// gui-worker: the update-install job only
fn install_now(
    offer: &Offer,
    install: &Install,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<Installed, String> {
    // (no data for 30 s ends it; overall a limit that grows with the
    // archive's size, so a slow link can update - review 9, L4)
    let limit = update::archive_time_limit(update::STALL, offer.asset.size);
    update::install(
        offer,
        install,
        &crate::companion_get::Web::with_limits(true, update::STALL, limit),
        &update::Source::github(),
        progress,
        cancel,
        &update::version_test,
    )
}

#[cfg(not(feature = "updater"))]
fn install_now(
    _offer: &Offer,
    _install: &Install,
    _progress: &Progress,
    _cancel: &AtomicBool,
) -> Result<Installed, String> {
    Err("this build has no updater".into())
}

/// The workers' words (each frame).
pub fn poll(app: &mut super::App) {
    while let Ok(m) = app.update.rx.try_recv() {
        match m {
            Msg::Checked { manual, result } => {
                app.update.state = match result {
                    Ok(Some((offer, why))) => {
                        let v = offer.release.version.to_string();
                        if !manual && app.settings.update_skip.as_deref() == Some(v.as_str()) {
                            log::info!("update: {v} is out (skipped by the user)");
                            State::Idle
                        } else {
                            log::info!("update: {} is out", offer.release.label());
                            State::Offer(offer, why)
                        }
                    }
                    Ok(None) if manual => State::UpToDate,
                    Ok(None) => State::Idle,
                    Err(e) => {
                        log::warn!("update: the check failed: {e}");
                        if manual {
                            State::Failed(format!("The check failed: {e}"), None)
                        } else {
                            State::Idle
                        }
                    }
                };
            }
            Msg::Done(Ok(i)) => app.update.state = State::Installed(i),
            Msg::Done(Err(e)) => {
                log::warn!("update: not installed: {e}");
                let page = match &app.update.state {
                    State::Downloading { offer, .. } => Some(offer.release.page()),
                    _ => None,
                };
                app.update.state = State::Failed(format!("The update failed: {e}"), page);
            }
        }
    }
    if matches!(app.update.state, State::Downloading { .. }) {
        app.ctx
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// The update's line in the top bar (nothing when there is nothing to say).
pub fn bar(ui: &mut Ui, app: &mut super::App) {
    let pal = crate::theme::palette(ui.ctx());
    if app.update.ask {
        notice(ui, false, |ui| {
            ui.label(
                RichText::new(
                    "Check GitHub for new axross-android-buddy versions - and for new releases \
                     of the phone's companion app - once a day? Only the requests are sent - \
                     nothing about you or your phones.",
                )
                .color(pal.ink),
            );
            if ui.small_button("Yes, once a day").clicked() {
                app.settings.update_check = Some(true);
                app.update.ask = false;
                start_check(app, false);
            }
            if ui.small_button("No").clicked() {
                app.settings.update_check = Some(false);
                app.update.ask = false;
            }
        });
    }
    let mut next: Option<State> = None;
    let mut restart = None;
    match &app.update.state {
        State::Idle => {}
        State::Checking { manual } => {
            if *manual {
                notice(ui, false, |ui| {
                    ui.spinner();
                    ui.label(RichText::new("Looking for a new version…").color(pal.ink));
                });
            }
        }
        State::UpToDate => notice(ui, false, |ui| {
            ui.label(
                RichText::new(format!(
                    "axross-android-buddy {} is the newest version.",
                    env!("CARGO_PKG_VERSION")
                ))
                .color(pal.ink),
            );
            if ui.small_button("OK").clicked() {
                next = Some(State::Idle);
            }
        }),
        State::Offer(offer, why) => {
            let offer = offer.clone();
            let why = why.clone();
            notice(ui, false, |ui| {
                ui.label(
                    RichText::new(format!(
                        "axross-android-buddy {} is available.",
                        offer.release.label()
                    ))
                    .color(pal.ink)
                    .strong(),
                );
                if ui.small_button("Release notes…").clicked() {
                    app.update.notes_open = true;
                }
                match &why {
                    None => {
                        if ui
                            .small_button("Update")
                            .on_hover_text(
                                "Downloads the release, checks its signature and SHA-256, \
                                 and puts the new program in place",
                            )
                            .clicked()
                        {
                            start_install(app, offer.clone());
                        }
                    }
                    Some(why) => {
                        ui.label(RichText::new(why.as_str()).color(pal.ink));
                        ui.hyperlink_to("Download page", offer.release.page());
                    }
                }
                if ui.small_button("Later").clicked() {
                    next = Some(State::Idle);
                }
                if ui
                    .small_button("Skip this version")
                    .on_hover_text("The daily check does not offer it again")
                    .clicked()
                {
                    app.settings.update_skip = Some(offer.release.version.to_string());
                    next = Some(State::Idle);
                }
            });
        }
        State::Downloading {
            offer,
            progress,
            cancel,
        } => {
            let (done, total) = (
                progress.done.load(Ordering::Relaxed),
                progress.total.load(Ordering::Relaxed),
            );
            let cancel = cancel.clone();
            let version = offer.release.label();
            notice(ui, false, |ui| {
                ui.label(RichText::new(format!("Updating to {version}…")).color(pal.ink));
                let f = if total > 0 {
                    done as f32 / total as f32
                } else {
                    0.0
                };
                ui.add(
                    egui::ProgressBar::new(f.clamp(0.0, 1.0))
                        .desired_width(160.0)
                        .text(format!("{} of {} MB", done >> 20, total >> 20)),
                );
                let cancelling = cancel.load(Ordering::Relaxed);
                if ui
                    .add_enabled(!cancelling, egui::Button::new("Cancel").small())
                    .clicked()
                {
                    cancel.store(true, Ordering::Relaxed);
                }
            });
        }
        State::Installed(i) => {
            let i = i.clone();
            notice(ui, false, |ui| {
                ui.label(
                    RichText::new(format!(
                        "axross-android-buddy {} is in place; it runs from the next start.",
                        i.version
                    ))
                    .color(pal.ink),
                );
                if let Some(n) = &i.note {
                    ui.label(RichText::new(n.as_str()).color(pal.ink));
                }
                if ui
                    .small_button("Restart now")
                    .on_hover_text("Closes this window and starts the new version")
                    .clicked()
                {
                    restart = Some(i.exe.clone());
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if ui.small_button("Later").clicked() {
                    next = Some(State::Idle);
                }
            });
        }
        State::Failed(e, page) => {
            let (e, page) = (e.clone(), page.clone());
            notice(ui, true, |ui| {
                ui.label(RichText::new(e).color(pal.ink));
                if let Some(p) = page {
                    ui.hyperlink_to("Download page", p);
                }
                if ui.small_button("OK").clicked() {
                    next = Some(State::Idle);
                }
            });
        }
    }
    if let Some(n) = next {
        app.update.state = n;
        app.update.notes_open = false;
    }
    // (armed for main only when the window closes: Window::on_exit)
    if restart.is_some() {
        app.update.restart = restart;
    }
}

/// One line of the bar on the notice's surface (`alert`: the alert's).
fn notice(ui: &mut Ui, alert: bool, add: impl FnOnce(&mut Ui)) {
    let pal = crate::theme::palette(ui.ctx());
    // (a banner of the design: an update is the program's news - cool;
    // a failure stays as an error - bad)
    egui::Frame::new()
        .fill(if alert { pal.bad_soft } else { pal.cool_soft })
        .corner_radius(super::kit::radius(ui))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                super::kit::icon(
                    ui,
                    if alert {
                        super::kit::Icon::Alert
                    } else {
                        super::kit::Icon::Download
                    },
                    if alert { pal.bad } else { pal.cool },
                );
                add(ui)
            });
        });
    ui.add_space(4.0);
}

/// The update's part of the app menu (the `…` beside the wordmark): the
/// version, the check by hand and the daily check's switch.
pub fn help_items(ui: &mut Ui, app: &mut super::App) {
    {
        ui.label(
            RichText::new(format!(
                "axross-android-buddy {}",
                env!("CARGO_PKG_VERSION")
            ))
            .monospace(),
        );
        let install = app.update.install.clone();
        match install {
            _ if !update::BUILT_IN => {
                ui.label("This build has no updater.");
            }
            Some(i) if i.kind == update::Kind::Packaged => {
                ui.label("Updates come from your package manager.");
            }
            Some(_) => {
                if ui
                    .add_enabled(!app.update.busy(), egui::Button::new("Check for updates…"))
                    .on_hover_text("Asks GitHub for the latest release (nothing else is sent)")
                    .clicked()
                {
                    start_check(app, true);
                    ui.close();
                }
                let mut daily = app.settings.update_check == Some(true);
                if ui
                    .checkbox(&mut daily, "Check once a day")
                    .on_hover_text("At the start, at most once a day, in the background: this program's releases and the companion app's")
                    .changed()
                {
                    app.settings.update_check = Some(daily);
                    app.update.ask = false;
                }
                // (which releases a check offers; when it checks is the
                // consent above, unchanged)
                ui.checkbox(
                    &mut app.settings.update_prereleases,
                    "Also offer pre-releases",
                )
                .on_hover_text(
                    "Previews and release candidates (0.2.0-preview.2, 0.3.0-rc.1) are offered too, \
                     checked as releases are (the signed SHA256SUMS). Off: the latest release only.",
                );
            }
            None => {
                ui.label("Updates: not set up in this window.");
            }
        }
        ui.hyperlink_to("Releases on GitHub", update::RELEASES_PAGE);
    }
}

/// The release notes of the offered version (plain text).
pub fn notes_window(ctx: &egui::Context, app: &mut super::App) {
    if !app.update.notes_open {
        return;
    }
    let offer = match &app.update.state {
        State::Offer(o, _) | State::Downloading { offer: o, .. } => o.clone(),
        _ => {
            app.update.notes_open = false;
            return;
        }
    };
    let mut open = true;
    egui::Window::new(format!(
        "axross-android-buddy {} - release notes",
        offer.release.label()
    ))
    .open(&mut open)
    .default_size([520.0, 420.0])
    .show(ctx, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("update-notes")
            .show(ui, |ui| {
                let notes = if offer.release.notes.trim().is_empty() {
                    "(no notes)"
                } else {
                    offer.release.notes.as_str()
                };
                ui.label(notes);
            });
        ui.separator();
        ui.hyperlink_to("The release on GitHub", offer.release.page());
    });
    app.update.notes_open = open;
}
