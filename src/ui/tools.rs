//! The Tools tab: quick switches (crate::switches) and the one-click bug
//! report (crate::bugreport). Everything is read and done on workers; the
//! results come back over the pane's own channel, taken each frame.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_adb::Cancel;
use buddy_device::Device;
use crossbeam_channel::{Receiver, Sender};
use egui::{RichText, Ui};

use super::{delayed_spinner, error_label};
use crate::bugreport::{self, BugEvent};
use crate::jobs::{DeviceKey, Jobs};
use crate::switches::{self, Change, Kind, Snapshot};

/// What the workers tell the pane.
#[derive(Debug)]
pub enum ToolsEvent {
    Read(Result<Snapshot, String>),
    Changed(&'static str, Result<String, String>),
    Restored(Result<switches::Restored, String>),
    Bug(u64, BugEvent),
    Estimate(Result<(u64, u64, String), String>),
}

/// A bug report running.
pub struct BugRun {
    pub id: u64,
    cancel: Cancel,
    pub since: Instant,
    /// Gathering on the phone: done of total.
    pub gathering: Option<(u64, u64)>,
    /// Coming over: bytes of the size.
    pub pulling: Option<(u64, u64)>,
}

impl Drop for BugRun {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub struct ToolsPane {
    tx: Sender<ToolsEvent>,
    rx: Receiver<ToolsEvent>,
    pub snapshot: Option<Snapshot>,
    reading: Option<Instant>,
    pub read_error: Option<String>,
    /// The switches being changed now.
    pub busy: BTreeSet<&'static str>,
    pub restoring: bool,
    pub notice: Option<(String, bool)>,
    started: bool,
    /// A display size typed (dpi).
    density_text: String,
    // --- the bug report ---
    /// The folder the report goes to (as typed).
    pub folder: String,
    pub delete_phone_copy: bool,
    pub estimate: Option<Result<(u64, u64, String), String>>,
    estimating: bool,
    pub bug: Option<BugRun>,
    pub bug_result: Option<BugEvent>,
}

impl ToolsPane {
    /// The switches are being read now (a read after a change included).
    pub fn is_reading(&self) -> bool {
        self.reading.is_some()
    }
}

impl Default for ToolsPane {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        ToolsPane {
            tx,
            rx,
            snapshot: None,
            reading: None,
            read_error: None,
            busy: BTreeSet::new(),
            restoring: false,
            notice: None,
            started: false,
            density_text: String::new(),
            folder: String::new(),
            delete_phone_copy: true,
            estimate: None,
            estimating: false,
            bug: None,
            bug_result: None,
        }
    }
}

impl ToolsPane {
    /// The phone went: a bug report running is cancelled.
    pub fn stop(&mut self) {
        if self.bug.take().is_some() {
            self.bug_result = Some(BugEvent::Cancelled(
                "The phone went: nothing was saved on this computer.".into(),
            ));
        }
    }

    /// Reads every switch again.
    pub fn read(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, journal: &Path) {
        if self.reading.is_some() {
            return;
        }
        self.reading = Some(Instant::now());
        let (tx, dev, serial, journal) = (
            self.tx.clone(),
            dev.clone(),
            key.serial.clone(),
            journal.to_path_buf(),
        );
        jobs.spawn("switches", move |jobs| {
            let r = switches::read_all(&dev, &serial, &journal);
            let _ = tx.send(ToolsEvent::Read(r));
            jobs.repaint();
        });
    }

    /// Changes one switch (its original into the journal first).
    pub fn change(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        journal: &Path,
        c: Change,
    ) {
        let Some(sdk) = self.snapshot.as_ref().map(|s| s.sdk) else {
            return;
        };
        if !self.busy.insert(c.id) {
            return;
        }
        let (tx, dev, serial, journal) = (
            self.tx.clone(),
            dev.clone(),
            key.serial.clone(),
            journal.to_path_buf(),
        );
        jobs.spawn("change", move |jobs| {
            let r = switches::change(&dev, &serial, &journal, sdk, &c);
            let _ = tx.send(ToolsEvent::Changed(c.id, r));
            jobs.repaint();
        });
    }

    /// Puts back every switch buddy changed on this phone.
    pub fn restore(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, journal: &Path) {
        let Some(sdk) = self.snapshot.as_ref().map(|s| s.sdk) else {
            return;
        };
        if self.restoring {
            return;
        }
        self.restoring = true;
        let (tx, dev, serial, journal) = (
            self.tx.clone(),
            dev.clone(),
            key.serial.clone(),
            journal.to_path_buf(),
        );
        jobs.spawn("change", move |jobs| {
            let r = switches::restore(&dev, &serial, &journal, sdk);
            let _ = tx.send(ToolsEvent::Restored(r));
            jobs.repaint();
        });
    }

    /// Starts a bug report into the folder typed.
    pub fn start_bugreport(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.bug.is_some() {
            return;
        }
        let dir = PathBuf::from(self.folder.trim());
        if !dir.is_absolute() {
            self.bug_result = Some(BugEvent::Failed(
                "choose a folder on this computer (a full path) first".into(),
            ));
            return;
        }
        let id = crate::jobs::worker_id();
        let cancel = Cancel::new();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let params = bugreport::Params {
            dir,
            stem: bugreport::stem(&key.serial, now),
            delete_phone_copy: self.delete_phone_copy,
        };
        self.bug_result = None;
        self.bug = Some(BugRun {
            id,
            cancel: cancel.clone(),
            since: Instant::now(),
            gathering: None,
            pulling: None,
        });
        let (tx, dev) = (self.tx.clone(), dev.clone());
        jobs.spawn("bugreport", move |jobs| {
            bugreport::run(&dev, &params, &cancel, &mut |ev| {
                let _ = tx.send(ToolsEvent::Bug(id, ev));
                jobs.repaint();
            });
        });
    }

    /// Cancels the bug report running (the worker says when it is done).
    pub fn cancel_bugreport(&mut self) {
        if let Some(b) = &self.bug {
            b.cancel.cancel();
        }
    }

    fn take_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                ToolsEvent::Read(r) => {
                    self.reading = None;
                    match r {
                        Ok(s) => {
                            self.read_error = None;
                            self.snapshot = Some(s);
                        }
                        Err(e) => self.read_error = Some(e),
                    }
                }
                ToolsEvent::Changed(id, r) => {
                    self.busy.remove(id);
                    self.notice = Some(match r {
                        Ok(t) => (t, false),
                        Err(e) => (
                            format!("{}: {e}", switches::find(id).map_or(id, |s| s.label)),
                            true,
                        ),
                    });
                    // (read again: the shown value is what the phone says)
                    self.started = false;
                }
                ToolsEvent::Restored(r) => {
                    self.restoring = false;
                    self.notice = Some(match r {
                        Ok(list) if list.is_empty() => (
                            "Nothing to restore: buddy changed no switch on this phone.".into(),
                            false,
                        ),
                        Ok(list) => {
                            let bad: Vec<String> = list
                                .iter()
                                .filter_map(|(id, r)| {
                                    r.as_ref().err().map(|e| {
                                        format!(
                                            "{}: {e}",
                                            switches::find(id).map_or(id.as_str(), |s| s.label)
                                        )
                                    })
                                })
                                .collect();
                            if bad.is_empty() {
                                (
                                    format!("Restored {} switch(es) as they were.", list.len()),
                                    false,
                                )
                            } else {
                                (
                                    format!(
                                        "Restored {} of {}; not: {}",
                                        list.len() - bad.len(),
                                        list.len(),
                                        bad.join("; ")
                                    ),
                                    true,
                                )
                            }
                        }
                        Err(e) => (format!("Restore: {e}"), true),
                    });
                    self.started = false;
                }
                ToolsEvent::Estimate(r) => {
                    self.estimating = false;
                    self.estimate = Some(r);
                }
                ToolsEvent::Bug(id, ev) => {
                    let Some(b) = self.bug.as_mut().filter(|b| b.id == id) else {
                        continue;
                    };
                    match ev {
                        BugEvent::Gathering(a, t) => b.gathering = Some((a, t)),
                        BugEvent::Pulling(a, t) => b.pulling = Some((a, t)),
                        BugEvent::Estimate(_) => {}
                        end => {
                            self.bug = None;
                            self.bug_result = Some(end);
                        }
                    }
                }
            }
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        journal: &Path,
        pc: &Path,
    ) {
        self.take_events();
        if !self.started {
            self.started = true;
            self.read(jobs, key, dev, journal);
        }
        if self.folder.is_empty() {
            self.folder = pc.display().to_string();
        }
        if self.estimate.is_none() && !self.estimating {
            self.estimating = true;
            let (tx, dev) = (self.tx.clone(), dev.clone());
            jobs.spawn("bugreport-estimate", move |jobs| {
                let _ = tx.send(ToolsEvent::Estimate(bugreport::estimate(&dev)));
                jobs.repaint();
            });
        }
        if self.bug.is_some() || !self.busy.is_empty() || self.restoring {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        // (no scroll area of its own: the window's central one scrolls a
        // tall tab, so every control stays in reach - nested ones don't)
        self.switches_ui(ui, jobs, key, dev, journal);
        ui.add_space(12.0);
        ui.separator();
        self.bugreport_ui(ui, jobs, key, dev, pc);
    }

    fn switches_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        journal: &Path,
    ) {
        ui.horizontal_wrapped(|ui| {
            crate::ui::kit::section(ui, "Quick switches");
            if ui.button("Refresh").clicked() {
                self.read(jobs, key, dev, journal);
            }
            delayed_spinner(ui, self.reading);
            let held = self
                .snapshot
                .as_ref()
                .map(|s| s.journal.clone())
                .unwrap_or_default();
            let names: Vec<&str> = held
                .iter()
                .map(|id| switches::find(id).map_or(id.as_str(), |s| s.label))
                .collect();
            let tip = if names.is_empty() {
                "buddy changed nothing on this phone (or put it back already)".to_owned()
            } else {
                format!(
                    "Puts back what buddy changed on this phone, as it was before buddy's first change: {}. A change made on the phone since then is overwritten.",
                    names.join(", ")
                )
            };
            if ui
                .add_enabled(
                    !held.is_empty() && !self.restoring,
                    egui::Button::new(format!("↺ Restore what buddy changed ({})", held.len())),
                )
                .on_hover_text(&tip)
                .on_disabled_hover_text(&tip)
                .clicked()
            {
                self.restore(jobs, key, dev, journal);
            }
            if self.restoring {
                ui.spinner();
            }
        });
        ui.label(
            RichText::new(
                "Each switch shows what the phone says now; a change is read back, and one the phone does not allow from ADB is said so. buddy keeps the original values per phone, to restore them - also after a restart.",
            )
            .small()
            .weak(),
        );
        if let Some(e) = &self.read_error {
            error_label(ui, e);
        }
        if let Some(e) = self.snapshot.as_ref().and_then(|s| s.journal_error.clone()) {
            error_label(ui, &e);
        }
        if let Some((t, err)) = &self.notice {
            if *err {
                error_label(ui, t);
            } else {
                ui.label(t);
            }
        }
        let Some(snap) = self.snapshot.clone() else {
            return;
        };
        let mut change: Option<Change> = None;
        let mut open: Option<&'static str> = None;
        let mut group = "";
        egui::Grid::new("switches")
            .num_columns(3)
            .striped(true)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for sw in switches::SWITCHES {
                    if sw.group != group {
                        group = sw.group;
                        ui.label(RichText::new(group).strong());
                        ui.end_row();
                    }
                    ui.label(sw.label).on_hover_text(sw.help);
                    let busy = self.busy.contains(sw.id);
                    match snap.values.get(sw.id) {
                        Some(Err(e)) => {
                            ui.label(RichText::new("can't be read").weak())
                                .on_hover_text(e);
                            ui.label("");
                        }
                        None => {
                            ui.label("");
                            ui.label("");
                        }
                        Some(Ok(cur)) => {
                            ui.label(&cur.shown);
                            ui.horizontal_wrapped(|ui| {
                                let enabled =
                                    cur.locked.is_none() && !busy && snap.journal_error.is_none();
                                ui.add_enabled_ui(enabled, |ui| match sw.kind {
                                    Kind::Toggle => {
                                        let on = cur.on.unwrap_or(false);
                                        let label = if on { "Turn off" } else { "Turn on" };
                                        if ui.button(label).clicked() {
                                            change = Some(Change {
                                                id: sw.id,
                                                value: switches::toggle_value(sw.id, !on),
                                            });
                                        }
                                    }
                                    Kind::Choice(list) => {
                                        for (label, v) in list {
                                            let now = switches::took(sw.id, v, &cur.raw);
                                            if ui.selectable_label(now, *label).clicked() && !now {
                                                change = Some(Change {
                                                    id: sw.id,
                                                    value: (*v).to_owned(),
                                                });
                                            }
                                        }
                                    }
                                    Kind::Density => {
                                        if let Some(phys) = snap.density_physical {
                                            for (label, f) in switches::DENSITY_STEPS {
                                                let d = switches::density_step(phys, *f);
                                                let now = if (*f - 1.0).abs() < 0.001 {
                                                    cur.raw == "reset"
                                                        || cur.raw == phys.to_string()
                                                } else {
                                                    cur.raw == d.to_string()
                                                };
                                                if ui
                                                    .selectable_label(now, *label)
                                                    .on_hover_text(format!("{d} dpi"))
                                                    .clicked()
                                                    && !now
                                                {
                                                    change = Some(Change {
                                                        id: sw.id,
                                                        value: if (*f - 1.0).abs() < 0.001 {
                                                            "reset".into()
                                                        } else {
                                                            d.to_string()
                                                        },
                                                    });
                                                }
                                            }
                                        }
                                        let l = ui.label("dpi:");
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.density_text)
                                                .desired_width(48.0)
                                                .hint_text("420"),
                                        )
                                        .labelled_by(l.id);
                                        let typed = self.density_text.trim().to_owned();
                                        if ui
                                            .add_enabled(
                                                switches::valid("density", &typed)
                                                    && typed != "reset",
                                                egui::Button::new("Set"),
                                            )
                                            .clicked()
                                        {
                                            change = Some(Change {
                                                id: sw.id,
                                                value: typed,
                                            });
                                        }
                                        if ui.button("Reset").clicked() && cur.raw != "reset" {
                                            change = Some(Change {
                                                id: sw.id,
                                                value: "reset".into(),
                                            });
                                        }
                                    }
                                    Kind::Info => {}
                                });
                                if sw.id == "devopts"
                                    && ui.button("Open developer options").clicked()
                                {
                                    open =
                                        Some("android.settings.APPLICATION_DEVELOPMENT_SETTINGS");
                                }
                                if matches!(sw.id, "wifi" | "bluetooth" | "data" | "airplane")
                                    && cur.locked.is_some()
                                    && ui.small_button("Open on the phone").clicked()
                                {
                                    open = Some(match sw.id {
                                        "wifi" => "android.settings.WIFI_SETTINGS",
                                        "bluetooth" => "android.settings.BLUETOOTH_SETTINGS",
                                        "data" => "android.settings.DATA_ROAMING_SETTINGS",
                                        _ => "android.settings.AIRPLANE_MODE_SETTINGS",
                                    });
                                }
                                if busy {
                                    ui.spinner();
                                }
                                if let Some(why) = &cur.locked
                                    && sw.kind != Kind::Info
                                {
                                    ui.label(RichText::new(why).small().weak());
                                }
                            });
                        }
                    }
                    ui.end_row();
                }
            });
        if let Some(c) = change {
            self.change(jobs, key, dev, journal, c);
        }
        if let Some(action) = open {
            let (tx, dev) = (self.tx.clone(), dev.clone());
            jobs.spawn("change", move |jobs| {
                let r = buddy_device::Cmd::new("am")
                    .lit("start")
                    .lit("-a")
                    .arg(action)
                    .map_err(|e| e.to_string())
                    .and_then(|c| {
                        dev.run_ok(&c, &buddy_adb::Ctl::timeout(buddy_device::SHORT))
                            .map_err(|e| e.to_string())
                    })
                    .map(|_| "Opened on the phone.".to_owned());
                let _ = tx.send(ToolsEvent::Changed("devopts", r));
                jobs.repaint();
            });
        }
    }

    fn bugreport_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, pc: &Path) {
        crate::ui::kit::section(ui, "Bug report");
        let pal = crate::theme::palette(ui.ctx());
        crate::ui::kit::group_frame(ui)
            .stroke(egui::Stroke::new(1.0, pal.warn))
            .show(ui, |ui| {
                ui.label(RichText::new("⚠ Personal data").strong().color(pal.warn));
                ui.label(bugreport::PRIVACY);
            });
        ui.add_space(4.0);
        let running = self.bug.is_some();
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                let l = ui.label("Save into:");
                ui.add(egui::TextEdit::singleline(&mut self.folder).desired_width(360.0))
                    .labelled_by(l.id);
                if ui
                    .button("The Files tab's folder")
                    .on_hover_text(pc.display().to_string())
                    .clicked()
                {
                    self.folder = pc.display().to_string();
                }
            });
            ui.checkbox(
                &mut self.delete_phone_copy,
                "Delete the phone's copy afterwards (Android keeps its last reports otherwise)",
            );
        });
        match &self.estimate {
            Some(Ok((lo, hi, from))) => {
                ui.label(format!(
                    "Size: about {} to {} ({from}); gathering takes one to several minutes.",
                    bugreport::mb(*lo),
                    bugreport::mb(*hi)
                ));
            }
            Some(Err(e)) => error_label(ui, e),
            None => {
                ui.label(RichText::new("Size: …").weak());
            }
        }
        let can = matches!(self.estimate, Some(Ok(_)));
        crate::ui::netlink::slow_banner(ui, "a bug report is tens of megabytes");
        ui.horizontal(|ui| {
            if !running {
                if ui
                    .add_enabled(can, egui::Button::new("🐞 Make a bug report"))
                    .on_hover_text("adb bugreport: the phone gathers its report (bugreportz), then it is copied here as a ZIP - nowhere else")
                    .clicked()
                {
                    self.start_bugreport(jobs, key, dev);
                }
            } else if ui.button("Cancel").clicked() {
                self.cancel_bugreport();
            }
        });
        if let Some(b) = &self.bug {
            let secs = b.since.elapsed().as_secs();
            match (b.gathering, b.pulling) {
                (_, Some((a, t))) => {
                    let f = if t > 0 { a as f32 / t as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(f).text(format!(
                        "Copying to this computer: {} of {}",
                        bugreport::mb(a),
                        bugreport::mb(t)
                    )));
                }
                (Some((a, t)), None) => {
                    let f = if t > 0 {
                        (a as f32 / t as f32).min(1.0)
                    } else {
                        0.0
                    };
                    ui.add(egui::ProgressBar::new(f).text(format!(
                        "The phone gathers its report: {:.0} % ({secs} s)",
                        f * 100.0
                    )));
                }
                (None, None) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Starting… ({secs} s)"));
                    });
                }
            }
        }
        match &self.bug_result {
            Some(BugEvent::Done { path, size, note }) => {
                ui.label(
                    RichText::new(format!(
                        "Saved {} ({}), readable by you only.",
                        path.display(),
                        bugreport::mb(*size)
                    ))
                    .color(pal.ok),
                );
                if let Some(n) = note {
                    ui.label(RichText::new(n).small().weak());
                }
            }
            Some(BugEvent::Failed(e)) => error_label(ui, &format!("Bug report: {e}")),
            Some(BugEvent::Cancelled(t)) => {
                ui.label(t);
            }
            _ => {}
        }
    }
}
