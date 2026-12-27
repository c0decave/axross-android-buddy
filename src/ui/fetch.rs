//! Apps tab, "Fetch APK…": the window of src/fetchapk.rs - a package name
//! or Play link per line (validated as typed), the folder the export goes
//! to, the `.apks` option, what will happen on the phone, the job's rows,
//! its log, Cancel - and, at the start of a phone's session, the question
//! about what an interrupted earlier run left on it.
//!
//! Everything that touches the phone or a file runs on a worker
//! (fetchapk::start*); this file draws and keeps the events.

use std::path::{Path, PathBuf};

use buddy_adb::Cancel;
use buddy_device::Device;
use egui::RichText;

use crate::appbatch::RowState;
use crate::fetchapk::{self, FetchEv, Pending, Request, Timing};
use crate::jobs::{DeviceKey, Jobs};
use crate::playstore;

/// The window's title: a visible Beta label.
pub const TITLE: &str = "Fetch APK (Beta)";

/// The one sentence under the title.
pub const BETA_NOTE: &str = "BETA: the Play Store page rules are unverified on real phones; buddy asks you to tap Install yourself whenever it is unsure.";

/// A job as the window shows it.
pub struct Run {
    pub id: u64,
    pub rows: Vec<(String, RowState)>,
    pub log: Vec<String>,
    pub progress: Option<u8>,
    pub cancel: Cancel,
    pub summary: Option<String>,
    /// The user is asked to tap Install on the phone (why).
    pub manual: Option<String>,
    /// Apps that are on the phone already: "Export APK" is offered.
    pub installed: Vec<String>,
    /// Apps whose job ended on a screen buddy would not press: "continue
    /// anyway, I tap myself" is offered (buddy taps nothing then).
    pub can_continue: Vec<String>,
    /// Packages the store installed during the fetch besides the requested
    /// one: kept on the phone; Remove / Keep is offered for each.
    pub strays: Vec<Pending>,
    pub export_only: bool,
}

impl Run {
    pub fn running(&self) -> bool {
        self.summary.is_none()
    }
}

#[derive(Default)]
pub struct FetchPane {
    /// The pending journal's file (set when the phone opens).
    pub journal: Option<PathBuf>,
    pub open: bool,
    input: String,
    dest: String,
    zip: bool,
    /// Debug: save the screen dumps, redacted, below the export folder.
    debug: bool,
    pub run: Option<Run>,
    /// What an earlier run left on this phone.
    pub leftovers: Vec<Pending>,
    /// The answer to the last leftover question: (text, is an error).
    pub leftover_note: Option<(String, bool)>,
    /// Leftover questions being answered (a worker is on them).
    busy: Vec<String>,
    /// Leftovers the phone says look like a different install (package ->
    /// why): removing them takes the second, separate question.
    different: Vec<(String, String)>,
}

/// The packages the field names, or the first line's problem.
pub fn parse_input(text: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for (n, l) in text.lines().enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        let p = playstore::parse_target(l).map_err(|e| format!("Line {}: {e}", n + 1))?;
        if !out.contains(&p) {
            out.push(p);
        }
        if out.len() > 50 {
            return Err("At most 50 apps at once.".into());
        }
    }
    if out.is_empty() {
        return Err("Enter a package name (com.example.app) or a Play Store link.".into());
    }
    Ok(out)
}

impl FetchPane {
    /// Opens the window (the folder it exports to: `folder` at first).
    pub fn open(&mut self, folder: &Path) {
        if self.dest.is_empty() {
            self.dest = folder.display().to_string();
        }
        self.open = true;
    }

    /// The fields as typed (the tests).
    pub fn set_fields(&mut self, input: &str, dest: &str, zip: bool) {
        self.input = input.to_owned();
        self.dest = dest.to_owned();
        self.zip = zip;
    }

    /// A job's event.
    pub fn event(&mut self, id: u64, ev: FetchEv) {
        let Some(r) = self.run.as_mut().filter(|r| r.id == id) else {
            return;
        };
        match ev {
            FetchEv::Rows(names) => {
                r.rows = names.into_iter().map(|n| (n, RowState::Waiting)).collect();
            }
            FetchEv::Row(i, st) => {
                if let Some(x) = r.rows.get_mut(i) {
                    x.1 = st;
                }
                // (the user's own tap is over once the row moves on)
                if r.rows
                    .iter()
                    .all(|x| !matches!(&x.1, RowState::Running(w) if w.contains("your tap")))
                {
                    r.manual = None;
                }
            }
            FetchEv::Log(l) => {
                if r.log.len() >= 500 {
                    r.log.remove(0);
                }
                r.log.push(l);
            }
            FetchEv::Progress(p) => r.progress = p,
            FetchEv::Manual(why) => r.manual = Some(why),
            FetchEv::Installed(p) => {
                if !r.installed.contains(&p) {
                    r.installed.push(p);
                }
            }
            FetchEv::CanContinue(p) => {
                if !r.can_continue.contains(&p) {
                    r.can_continue.push(p);
                }
            }
            FetchEv::Stray(p) => {
                if !r.strays.iter().any(|q| q.package == p.package) {
                    r.strays.push(p);
                }
            }
            FetchEv::Done(s) => {
                r.summary = Some(s);
                r.manual = None;
                r.progress = None;
            }
        }
    }

    pub fn leftovers_found(&mut self, found: Vec<Pending>, warning: Option<String>) {
        if let Some(w) = warning {
            self.leftover_note = Some((w, true));
        }
        for p in found {
            if !self.leftovers.iter().any(|q| {
                q.package == p.package && q.serial == p.serial && q.android_id == p.android_id
            }) {
                self.leftovers.push(p);
            }
        }
    }

    pub fn leftover_done(&mut self, package: &str, result: Result<String, String>) {
        self.busy.retain(|b| b != package);
        self.different.retain(|(p, _)| p != package);
        if result.is_ok() {
            self.leftovers.retain(|p| p.package != package);
            if let Some(r) = self.run.as_mut() {
                r.strays.retain(|p| p.package != package);
            }
        } else if let Err(e) = &result
            && (e.starts_with(fetchapk::DIFFERENT_INSTALL)
                || e.starts_with(fetchapk::IDENTITY_UNCONFIRMED))
        {
            self.different.push((package.to_owned(), e.clone()));
        }
        self.leftover_note = Some(match result {
            Ok(t) => (t, false),
            Err(e) => (e, true),
        });
    }

    /// Stops a running job (the window's Cancel; the tests).
    pub fn cancel(&self) {
        if let Some(r) = self.run.as_ref().filter(|r| r.running()) {
            r.cancel.cancel();
        }
    }

    fn start(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        pkgs: Vec<String>,
        export_only: bool,
        manual_only: bool,
    ) {
        let Some(journal) = self.journal.clone() else {
            return;
        };
        let id = crate::jobs::worker_id();
        let cancel = Cancel::new();
        self.run = Some(Run {
            id,
            rows: pkgs
                .iter()
                .map(|p| (p.clone(), RowState::Waiting))
                .collect(),
            log: Vec::new(),
            progress: None,
            cancel: cancel.clone(),
            summary: None,
            manual: None,
            installed: Vec::new(),
            can_continue: Vec::new(),
            strays: Vec::new(),
            export_only,
        });
        let req = Request {
            serial: key.serial.clone(),
            packages: pkgs,
            dest: PathBuf::from(self.dest.trim()),
            zip: self.zip,
            journal,
            timing: Timing::default().for_link(buddy_adb::ctl::link_factor(&key.serial)),
            manual_fallback: true,
            manual_only,
            debug_dumps: self
                .debug
                .then(|| PathBuf::from(self.dest.trim()).join("buddy-fetch-debug")),
        };
        fetchapk::start(jobs, key.clone(), dev.clone(), id, req, cancel, export_only);
    }

    /// The window, and the leftover question.
    pub fn ui(&mut self, ctx: &egui::Context, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if !self.open {
            return;
        }
        let pal = crate::theme::palette(ctx);
        let mut open = true;
        let mut go: Option<(Vec<String>, bool, bool)> = None;
        let mut settle: Option<(Pending, fetchapk::Settle)> = None;
        egui::Window::new(TITLE)
            .id(egui::Id::unique("fetch-apk"))
            .open(&mut open)
            .default_size([640.0, 560.0])
            .collapsible(false)
            .show(ctx, |ui| {
              egui::ScrollArea::vertical().id_salt("fetch-window").auto_shrink([false, true]).show(ui, |ui| {
                let busy = self.run.as_ref().is_some_and(Run::running);
                ui.add(
                    egui::Label::new(
                        RichText::new(BETA_NOTE).small().strong().color(pal.warn),
                    )
                    .wrap(),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Takes an app that is NOT on the phone from Google Play through the connected phone and saves its APK files on this computer. The app is never started and does not stay on the phone.",
                        )
                        .color(pal.ink_2),
                    )
                    .wrap(),
                );
                // (closed: the results below must stay in view; the Beta note and
                // the one-line description above are always shown)
                egui::CollapsingHeader::new("What happens on the phone (read this first)")
                    .default_open(false)
                    .show(ui, |ui| {
                        for l in [
                            "1. Buddy checks that the phone is unlocked (it never unlocks it), the Play Store is there and the app is not installed.",
                            "2. The Play Store opens on the app's page; buddy proves it is that app's page and presses its free Install button, only when it can prove it - never a price, update, sign-in, age or payment button.",
                            "3. The download is waited for, even if the screen locks meanwhile. If the page is not recognised you tap Install yourself and buddy goes on.",
                            "4. The APKs (base and splits) are copied here and checked, then the app is uninstalled and the phone goes back to the home screen.",
                            "Buddy never launches the app (Android keeps a freshly installed app in the stopped state until something starts it). Free or already-owned apps only.",
                            "On your Google account the install shows up in the library and the install history, and Play Protect may scan the app. If you Cancel, or something goes wrong, buddy force-stops the Play Store - that also ends any other download or update running in it. You are responsible for the store's terms.",
                            "The screen tables (button words, ids) are NOT verified against real phones yet. Buddy taps only a button it can prove is the requested app's own Install; whenever it cannot, it taps nothing and asks you to tap Install yourself.",
                        ] {
                            ui.add(egui::Label::new(RichText::new(l).small().color(pal.muted)).wrap());
                        }
                    });
                ui.add_space(4.0);
                let l = ui.label("Package names or Play links (one per line):");
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::multiline(&mut self.input)
                        .hint_text("com.example.app\nhttps://play.google.com/store/apps/details?id=com.example.other")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(l.id);
                let parsed = parse_input(&self.input);
                match (&parsed, self.input.trim().is_empty()) {
                    (Err(e), false) => super::error_label(ui, &format!("{e} Next: fix the list above - one package name or Play link per line.")),
                    (Ok(p), _) => {
                        ui.label(
                            RichText::new(if p.len() == 1 {
                                format!("Will fetch {}", p[0])
                            } else {
                                format!("Will fetch {} apps, one after another", p.len())
                            })
                            .small()
                            .color(pal.ok),
                        );
                    }
                    _ => {}
                }
                ui.horizontal(|ui| {
                    let l = ui.label("Save to folder:");
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.dest).desired_width(360.0),
                    )
                    .labelled_by(l.id);
                });
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.zip, "Also one .apks file (a ZIP of all parts)"));
                ui.add_enabled(
                    !busy,
                    egui::Checkbox::new(&mut self.debug, "Debug: save the structure of the store's screens in the folder (every text is replaced by <redacted>, except the store's button words; the home screen is never saved) - read the files before sending them"),
                );
                let dest_ok = !self.dest.trim().is_empty() && Path::new(self.dest.trim()).is_absolute();
                if !dest_ok && !self.dest.trim().is_empty() {
                    super::error_label(
                        ui,
                        "The folder must be a full path. Next: type one that starts at the root (/home/you/apks, or C:\\apks on Windows).",
                    );
                }
                ui.horizontal(|ui| {
                    let ready = parsed.is_ok() && dest_ok && !busy && self.journal.is_some();
                    if ui
                        .add_enabled(ready, egui::Button::new("Fetch"))
                        .on_hover_text("Install through the Play Store on the phone, copy the APKs here, uninstall")
                        .clicked()
                        && let Ok(p) = &parsed
                    {
                        go = Some((p.clone(), false, false));
                    }
                    if busy {
                        let stopping = self.run.as_ref().is_some_and(|r| r.cancel.is_cancelled());
                        if ui
                            .add_enabled(!stopping, egui::Button::new("Cancel"))
                            .on_hover_text("Stops, presses back to the home screen and removes the app if it got installed")
                            .clicked()
                        {
                            self.cancel();
                        }
                        if stopping {
                            ui.label(RichText::new("cancelling - cleaning up the phone…").small().color(pal.muted));
                        }
                    }
                });
                if let Some(r) = &self.run {
                    ui.separator();
                    if let Some(why) = &r.manual {
                        super::kit::group_frame(ui).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "Please tap Install on the phone yourself: {why}. Buddy taps nothing now and goes on when the app appears."
                                    ))
                                    .color(pal.warn),
                                )
                                .wrap(),
                            );
                        });
                    }
                    for (name, st) in &r.rows {
                        let (word, c) = match st {
                            RowState::Waiting => ("waiting".to_owned(), pal.muted),
                            RowState::Running(w) => (format!("{w}…"), pal.ink_2),
                            RowState::Done(t) => (t.clone(), pal.ok),
                            RowState::Asked => ("installed already: Export APK is offered".to_owned(), pal.warn),
                            RowState::Failed(t) | RowState::LinkLost(t) => {
                                (format!("failed: {t}"), pal.bad)
                            }
                            RowState::Skipped(t) => (t.clone(), pal.muted),
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(name).color(pal.ink));
                            ui.label(RichText::new(word).small().color(c));
                        });
                    }
                    // (no dead end: a failed or refused row says what to do next -
                    // on a network phone a lost link has its own words, review net-3)
                    if !r.running() {
                        let failed: Vec<String> = r
                            .rows
                            .iter()
                            .filter(|(_, s)| matches!(s, RowState::Failed(_) | RowState::LinkLost(_)))
                            .map(|(n, _)| n.clone())
                            .collect();
                        let refused = r
                            .rows
                            .iter()
                            .any(|(_, s)| matches!(s, RowState::Skipped(t) if t != "cancelled"));
                        let cancelled: Vec<String> = r
                            .rows
                            .iter()
                            .filter(|(_, s)| matches!(s, RowState::Skipped(t) if t == "cancelled"))
                            .map(|(n, _)| n.clone())
                            .collect();
                        let again = if failed.is_empty() {
                            cancelled.clone()
                        } else {
                            failed.clone()
                        };
                        let m = if !failed.is_empty() {
                            // (the words of "the connection dropped" only where
                            // a row's own failure says the link was lost: a page
                            // that is not recognised is not a dropped link)
                            let lost = r
                                .rows
                                .iter()
                                .any(|(_, s)| matches!(s, RowState::LinkLost(_)));
                            Some(if lost && crate::wifi::is_wireless(&key.serial) {
                                crate::nextstep::Msg::FetchLinkLost(String::new())
                            } else {
                                crate::nextstep::Msg::FetchFailed(String::new())
                            })
                        } else if refused {
                            Some(crate::nextstep::Msg::FetchRefused(String::new()))
                        } else if !cancelled.is_empty() {
                            Some(crate::nextstep::Msg::FetchCancelled)
                        } else {
                            None
                        };
                        if let Some(m) = m {
                            for st in m.steps() {
                                match st {
                                    crate::nextstep::Step::Say(t) => {
                                        ui.add(egui::Label::new(RichText::new(t).small().color(pal.warn)).wrap());
                                    }
                                    crate::nextstep::Step::Do(crate::nextstep::Act::FetchAgain)
                                        if !again.is_empty() =>
                                    {
                                        if ui
                                            .add_enabled(!busy && dest_ok, egui::Button::new("Fetch again"))
                                            .clicked()
                                        {
                                            go = Some((again.clone(), r.export_only, false));
                                        }
                                    }
                                    crate::nextstep::Step::Do(_) => {}
                                }
                            }
                        }
                    }
                    if let Some(p) = r.progress {
                        ui.add(egui::ProgressBar::new(f32::from(p) / 100.0).text(format!("download {p}%")));
                    }
                    for p in r.installed.clone() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{p} is on the phone already."));
                            if ui
                                .add_enabled(!busy && dest_ok, egui::Button::new("Export APK"))
                                .on_hover_text("A plain copy of its APKs: nothing is installed or uninstalled")
                                .clicked()
                            {
                                go = Some((vec![p.clone()], true, false));
                            }
                        });
                    }
                    for p in r.can_continue.clone() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{p}: buddy would not press anything on this screen."));
                            if ui
                                .add_enabled(!busy && dest_ok, egui::Button::new("Continue anyway - I tap Install myself"))
                                .on_hover_text("Buddy opens the page and taps nothing; you tap Install on the phone. If the app costs money, do not. Buddy goes on when the app appears, copies its APKs and removes it.")
                                .clicked()
                            {
                                go = Some((vec![p.clone()], false, true));
                            }
                        });
                    }
                    if let Some(s) = &r.summary {
                        ui.add(egui::Label::new(RichText::new(s).color(pal.ink)).wrap());
                    }
                    for p in &r.strays {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "Also installed during this fetch: {} (installed by the Play Store). Buddy kept it on the phone: it may be a dependency of the app or a download you queued.",
                                    p.package
                                ))
                                .color(pal.warn),
                            )
                            .wrap(),
                        );
                        if let Some(how) = settle_buttons(
                            ui,
                            &pal,
                            p,
                            &self.different,
                            self.busy.contains(&p.package),
                            "Remove it from the phone",
                        ) {
                            settle = Some((p.clone(), how));
                        }
                        ui.separator();
                    }
                    ui.label(RichText::new("Job log").small().color(pal.muted));
                    egui::ScrollArea::vertical()
                        .id_salt("fetch-log")
                        .max_height(180.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for l in &r.log {
                                ui.add(egui::Label::new(RichText::new(l).small().monospace().color(pal.ink_2)).wrap());
                            }
                        });
                }
              });
            });
        if let Some((p, export, manual)) = go {
            self.start(jobs, key, dev, p, export, manual);
        }
        if let (Some((p, how)), Some(journal)) = (settle, self.journal.clone()) {
            self.busy.push(p.package.clone());
            fetchapk::start_leftover(jobs, key.clone(), dev.clone(), journal, p, how);
        }
        if !open && !self.run.as_ref().is_some_and(Run::running) {
            self.open = false;
        }
    }

    /// The question about a run that never ended (any tab).
    pub fn leftovers_ui(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
    ) {
        if self.leftovers.is_empty() && self.leftover_note.is_none() {
            return;
        }
        let pal = crate::theme::palette(ctx);
        let mut act: Option<(Pending, fetchapk::Settle)> = None;
        let mut close_note = false;
        egui::Window::new("Fetch APK: left on the phone")
            .id(egui::Id::unique("fetch-leftover"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                for p in &self.leftovers {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "A fetch of {} on this phone began {} and did not end: the app may still be installed.",
                                p.package,
                                fetchapk::iso_utc(p.started)
                            ))
                            .color(pal.ink),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new("Buddy removes it only if it is the app its own tap installed (installed by the store after that tap, on this phone). Nothing else is touched.")
                                .small()
                                .color(pal.muted),
                        )
                        .wrap(),
                    );
                    if let Some(how) = settle_buttons(
                        ui,
                        &pal,
                        p,
                        &self.different,
                        self.busy.contains(&p.package),
                        "Remove it from the phone",
                    ) {
                        act = Some((p.clone(), how));
                    }
                    ui.separator();
                }
                if let Some((t, bad)) = &self.leftover_note {
                    ui.add(
                        egui::Label::new(RichText::new(t).color(if *bad { pal.bad } else { pal.ok })).wrap(),
                    );
                    if self.leftovers.is_empty() && ui.button("Close").clicked() {
                        close_note = true;
                    }
                }
            });
        if close_note {
            self.leftover_note = None;
        }
        if let (Some((p, how)), Some(journal)) = (act, self.journal.clone()) {
            self.busy.push(p.package.clone());
            fetchapk::start_leftover(jobs, key.clone(), dev.clone(), journal, p, how);
        }
    }
}

/// The Remove / Keep buttons of one package the phone may still have - and,
/// after a refusal, the reasons and the second (different install) or third
/// (phone identity unconfirmed) question.
fn settle_buttons(
    ui: &mut egui::Ui,
    pal: &crate::theme::Palette,
    p: &Pending,
    different: &[(String, String)],
    busy: bool,
    remove_label: &str,
) -> Option<fetchapk::Settle> {
    use fetchapk::Settle;
    let why = different
        .iter()
        .find(|(q, _)| *q == p.package)
        .map(|(_, why)| why.clone());
    let third = why
        .as_deref()
        .is_some_and(|w| w.starts_with(fetchapk::IDENTITY_UNCONFIRMED));
    if let Some(why) = &why {
        ui.add(egui::Label::new(RichText::new(why).color(pal.bad)).wrap());
        ui.add(
            egui::Label::new(
                RichText::new(if third {
                    "The phone's identity is NOT confirmed: buddy cannot tell this is the phone the note was made on. Only if you are sure, remove it anyway:"
                } else {
                    "Only if you are sure this app is not one you installed yourself, and you want it gone anyway:"
                })
                .small()
                .color(pal.muted),
            )
            .wrap(),
        );
    }
    let mut out = None;
    ui.horizontal(|ui| {
        let (label, how) = if third {
            (
                "I understand the phone's identity is unconfirmed - remove it anyway",
                Settle::RemoveUnconfirmedPhone,
            )
        } else if why.is_some() {
            (
                "Remove it anyway - it is not mine",
                Settle::RemoveEvenIfDifferent,
            )
        } else {
            (remove_label, Settle::Remove)
        };
        let mut b = ui.add_enabled(!busy, egui::Button::new(label));
        if why.is_none() {
            b = b.on_hover_text("Buddy checks first that it is the app its own tap installed");
        }
        if b.clicked() {
            out = Some(how);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Keep it (forget this note)"))
            .clicked()
        {
            out = Some(Settle::Forget);
        }
    });
    out
}
