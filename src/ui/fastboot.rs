//! A phone in fastboot mode: its variables, and the changes - each asked
//! first, naming the phone. Erase, format, lock/unlock, flashing outside
//! the allow-list, both slots or an image with warnings need the serial
//! typed (gate A); the question's snapshot (the phone's identity, the
//! image's stamp, the device's generation) is compared again on the worker
//! right before anything runs. Stopping a running change asks, "Keep
//! waiting" first.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use buddy_fastboot::{
    Change, Fastboot, FbDevice, Identity, ImageCheck, Lock, RebootTarget, Slot, Stamp,
    needs_typed_serial,
};
use egui::{Key, RichText, Ui};

use super::{delayed_spinner, error_label};
use crate::fb::{self, FbKey};
use crate::jobs::Jobs;

pub struct Running {
    pub what: String,
    pub since: Instant,
    stop: Arc<AtomicBool>,
    ask_stop: bool,
}

pub struct FbAsk {
    pub change: Change,
    pub body: String,
    pub warnings: Vec<String>,
    pub typed_needed: bool,
    pub typed: String,
    identity: Identity,
    generation: u64,
    stamp: Option<Stamp>,
}

pub struct FbPane {
    pub key: FbKey,
    pub generation: u64,
    pub present: bool,
    pub vars: Option<BTreeMap<String, String>>,
    vars_since: Option<Instant>,
    vars_error: Option<String>,
    pub partition: String,
    pub image: String,
    pub slot: Option<Slot>,
    pub checked: Option<(PathBuf, String, ImageCheck)>,
    /// The slot the image was checked for (its size is that slot's).
    pub checked_slot: Option<Option<Slot>>,
    check_since: Option<Instant>,
    pub erase_part: String,
    pub ask: Option<FbAsk>,
    pub running: Option<Running>,
    pub notice: Option<(String, bool)>,
    /// The last change that ended: (its description, whether it worked) -
    /// what a boot-and-root wizard waits for.
    pub last: Option<(String, bool)>,
    /// The buttons asked for a wizard (src/ui/bootroot.rs): the unlock
    /// wizard, the relock check.
    pub want_unlock: bool,
    pub want_relock: bool,
    /// The relock check passed (or its expert override was typed): the
    /// next lock question may open. Without it a lock is refused here.
    pub relock_ok: bool,
    /// How many changes other than a restart this pane ran (a relock
    /// check older than the last one no longer holds: review 0.2.0
    /// security M3).
    pub changes: u64,
}

impl FbPane {
    pub fn new(d: &FbDevice, generation: u64) -> FbPane {
        FbPane {
            key: FbKey::of(d),
            generation,
            present: true,
            vars: None,
            vars_since: None,
            vars_error: None,
            partition: "boot".into(),
            image: String::new(),
            slot: None,
            checked: None,
            checked_slot: None,
            check_since: None,
            erase_part: String::new(),
            ask: None,
            running: None,
            notice: None,
            last: None,
            want_unlock: false,
            want_relock: false,
            relock_ok: false,
            changes: 0,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn event(&mut self, ev: fb::FbEvent) {
        match ev {
            fb::FbEvent::Vars { result, .. } => {
                self.vars_since = None;
                match result {
                    Ok(v) => {
                        self.vars = Some(v);
                        self.vars_error = None;
                    }
                    Err(e) => self.vars_error = Some(e),
                }
            }
            fb::FbEvent::Checked {
                image,
                partition,
                slot,
                result,
                ..
            } => {
                self.check_since = None;
                match result {
                    Ok(c) => {
                        // (what was asked about, not what the fields say now)
                        self.checked = Some((image, partition, c));
                        self.checked_slot = Some(slot);
                        self.notice = None;
                    }
                    Err(e) => {
                        self.checked = None;
                        self.notice = Some((format!("The image: {e}"), true));
                    }
                }
            }
            fb::FbEvent::Done {
                what,
                result,
                journal,
                ..
            } => {
                self.running = None;
                let j = journal
                    .map(|p| format!(" (journal: {})", p.display()))
                    .unwrap_or_default();
                self.last = Some((what.clone(), result.is_ok()));
                self.notice = Some(match result {
                    Ok(t) => (format!("Done: {what}. {t}{j}"), false),
                    Err(e) => (format!("{what}: {e}{j}"), true),
                });
                // what the phone says now
                self.vars = None;
            }
            _ => {}
        }
    }

    /// Asks for a change: the snapshot is taken now, as the question opens.
    pub fn ask_for(&mut self, change: Change) {
        // (a lock only after the relock check: SECURITY.md "Relocking")
        if matches!(change, Change::Flashing(Lock::Lock | Lock::LockCritical))
            && !std::mem::take(&mut self.relock_ok)
        {
            self.notice = Some((
                "Locking goes through the relock check (Boot and root): it refuses unless the phone runs the maker's unchanged software.".into(),
                true,
            ));
            self.want_relock = true;
            return;
        }
        let Some(vars) = &self.vars else { return };
        let identity = Identity::of(
            &FbDevice {
                serial: self.key.serial.clone(),
                usb: self.key.usb.clone(),
            },
            vars,
        );
        let (warnings, stamp) = match (&change, &self.checked) {
            (
                Change::Flash {
                    image,
                    partition,
                    slot,
                },
                Some((p, part, c)),
            ) if p == image && part == partition && self.checked_slot == Some(*slot) => {
                (c.warnings.clone(), Some(c.stamp.clone()))
            }
            (Change::Boot(image), Some((p, _, c))) if p == image => {
                (c.warnings.clone(), Some(c.stamp.clone()))
            }
            (Change::Flash { .. } | Change::Boot(_), _) => {
                self.notice = Some(("Check the image first.".into(), true));
                return;
            }
            _ => (Vec::new(), None),
        };
        let typed_needed = needs_typed_serial(&change, !warnings.is_empty());
        self.ask = Some(FbAsk {
            body: change.describe(),
            change,
            warnings,
            typed_needed,
            typed: String::new(),
            identity,
            generation: self.generation,
            stamp,
        });
    }

    /// The question answered yes: the typed serial and the generation
    /// checked here, the identity and the image's stamp on the worker.
    pub fn confirm(&mut self, jobs: &Jobs, fbt: &Fastboot) -> Result<(), String> {
        let Some(ask) = self.ask.take() else {
            return Err("nothing was asked".into());
        };
        if ask.typed_needed && ask.typed != self.key.serial {
            self.ask = Some(ask);
            return Err("the serial typed is not this phone's".into());
        }
        if ask.generation != self.generation || !self.present {
            return Err("The phone changed while asking: nothing was done.".into());
        }
        if !matches!(ask.change, Change::Reboot(_)) {
            self.changes += 1;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.running = Some(Running {
            what: ask.change.describe(),
            since: Instant::now(),
            stop: stop.clone(),
            ask_stop: false,
        });
        self.notice = None;
        fb::change(
            jobs,
            fbt.clone(),
            self.key.clone(),
            ask.identity,
            ask.stamp,
            ask.change,
            stop,
        );
        Ok(())
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, fbt: &Fastboot) {
        if self.vars.is_none()
            && self.vars_since.is_none()
            && self.present
            && self.running.is_none()
        {
            self.vars_since = Some(Instant::now());
            fb::vars(jobs, fbt.clone(), self.key.clone());
        }
        ui.horizontal(|ui| {
            ui.strong(format!("Fastboot: {}", self.key.serial));
            if !self.key.usb.is_empty() {
                ui.label(RichText::new(format!("usb {}", self.key.usb)).weak());
            }
            if !self.present {
                error_label(
                    ui,
                    &crate::nextstep::PhoneState::Gone { wireless: false }
                        .msg()
                        .map(|m| m.with_next())
                        .unwrap_or_default(),
                );
            }
            delayed_spinner(ui, self.vars_since);
        });
        if let Some(e) = &self.vars_error {
            error_label(ui, e);
        }
        if let Some((t, err)) = &self.notice {
            if *err {
                error_label(ui, t);
            } else {
                ui.label(t);
            }
        }
        if let Some(r) = &mut self.running {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{} … {} s", r.what, r.since.elapsed().as_secs()));
                if ui.button("Stop…").clicked() {
                    r.ask_stop = true;
                }
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
        let can = self.vars.is_some() && self.running.is_none() && self.present;
        ui.add_enabled_ui(can, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Restart:");
                for (l, t) in [
                    ("system", RebootTarget::System),
                    ("bootloader", RebootTarget::Bootloader),
                    ("recovery", RebootTarget::Recovery),
                    ("fastbootd", RebootTarget::Fastbootd),
                ] {
                    if ui.small_button(l).clicked() {
                        self.ask_for(Change::Reboot(t));
                    }
                }
                ui.separator();
                ui.label("Active slot:");
                if ui.small_button("a").clicked() {
                    self.ask_for(Change::SetActive(Slot::A));
                }
                if ui.small_button("b").clicked() {
                    self.ask_for(Change::SetActive(Slot::B));
                }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("Flash partition");
                ui.add(egui::TextEdit::singleline(&mut self.partition).desired_width(110.0));
                ui.label("with image");
                ui.add(
                    egui::TextEdit::singleline(&mut self.image)
                        .desired_width(280.0)
                        .hint_text("absolute path of the .img"),
                );
                egui::ComboBox::from_id_salt("slot")
                    .selected_text(match self.slot {
                        None => "current slot",
                        Some(Slot::A) => "slot a",
                        Some(Slot::B) => "slot b",
                        Some(Slot::All) => "both slots",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.slot, None, "current slot");
                        ui.selectable_value(&mut self.slot, Some(Slot::A), "slot a");
                        ui.selectable_value(&mut self.slot, Some(Slot::B), "slot b");
                        ui.selectable_value(&mut self.slot, Some(Slot::All), "both slots");
                    });
                if ui.button("Check image").clicked() && !self.image.trim().is_empty() {
                    let part = self.partition.trim().to_owned();
                    let size = self
                        .vars
                        .as_ref()
                        .and_then(|v| fb::partition_size(v, &part, self.slot));
                    self.check_since = Some(Instant::now());
                    fb::check(
                        jobs,
                        self.key.clone(),
                        PathBuf::from(self.image.trim()),
                        part,
                        self.slot,
                        size,
                    );
                }
                delayed_spinner(ui, self.check_since);
                let matches = self.checked.as_ref().is_some_and(|(p, part, _)| {
                    p.as_path() == std::path::Path::new(self.image.trim())
                        && part == self.partition.trim()
                }) && self.checked_slot == Some(self.slot);
                if ui
                    .add_enabled(matches, egui::Button::new("Flash…"))
                    .clicked()
                {
                    self.ask_for(Change::Flash {
                        partition: self.partition.trim().to_owned(),
                        image: PathBuf::from(self.image.trim()),
                        slot: self.slot,
                    });
                }
                if ui
                    .add_enabled(matches, egui::Button::new("Boot once…"))
                    .clicked()
                {
                    self.ask_for(Change::Boot(PathBuf::from(self.image.trim())));
                }
            });
            if let Some((_, _, c)) = &self.checked {
                ui.label(
                    RichText::new(format!(
                        "{} bytes{}{}",
                        c.written_size,
                        if c.sparse { " (sparse)" } else { "" },
                        if c.warnings.is_empty() {
                            String::new()
                        } else {
                            format!(" - warnings: {}", c.warnings.join("; "))
                        }
                    ))
                    .small(),
                );
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Partition");
                ui.add(egui::TextEdit::singleline(&mut self.erase_part).desired_width(110.0));
                let p = self.erase_part.trim().to_owned();
                if ui
                    .add_enabled(!p.is_empty(), egui::Button::new("Erase…"))
                    .clicked()
                {
                    self.ask_for(Change::Erase(p.clone()));
                }
                if ui
                    .add_enabled(!p.is_empty(), egui::Button::new("Format…"))
                    .clicked()
                {
                    self.ask_for(Change::Format(p));
                }
                ui.separator();
                if ui.button("Unlock bootloader…").clicked() {
                    self.want_unlock = true;
                }
                if ui.button("Lock bootloader (stock check)…").clicked() {
                    self.want_relock = true;
                }
            });
        });
        ui.separator();
        if let Some(v) = &self.vars {
            egui::ScrollArea::vertical()
                .id_salt("fb-vars")
                .show(ui, |ui| {
                    egui::Grid::new("fbvars")
                        .num_columns(2)
                        .striped(true)
                        .show(ui, |ui| {
                            for (k, val) in v {
                                ui.label(RichText::new(k).monospace().small());
                                ui.label(val);
                                ui.end_row();
                            }
                        });
                });
        }
        self.dialogs(ui.ctx(), jobs, fbt);
    }

    /// Bootloader info (the fastboot sidebar's second page): every
    /// variable the bootloader answered, in a panel (mono values).
    pub fn info_ui(&mut self, ui: &mut Ui, jobs: &Jobs, fbt: &Fastboot) {
        if self.vars.is_none()
            && self.vars_since.is_none()
            && self.vars_error.is_none()
            && self.present
        {
            self.vars_since = Some(Instant::now());
            fb::vars(jobs, fbt.clone(), self.key.clone());
        }
        if let Some(e) = &self.vars_error {
            super::error_label(ui, e);
        }
        let Some(v) = &self.vars else {
            super::kit::spinner(ui, self.vars_since, "Asking the bootloader…");
            return;
        };
        let pal = crate::theme::palette(ui.ctx());
        super::kit::panel(
            ui,
            "Bootloader variables",
            |_| {},
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("fb-info")
                    .show(ui, |ui| {
                        egui::Grid::new("fbinfo")
                            .num_columns(2)
                            .spacing([24.0, 6.0])
                            .show(ui, |ui| {
                                for (k, val) in v {
                                    ui.label(RichText::new(k).monospace().small().color(pal.muted));
                                    ui.label(super::kit::measured(val));
                                    ui.end_row();
                                }
                            });
                    });
            },
        );
    }

    fn dialogs(&mut self, ctx: &egui::Context, jobs: &Jobs, fbt: &Fastboot) {
        if let Some(r) = &mut self.running
            && r.ask_stop
        {
            let mut answer = None;
            egui::Modal::new(egui::Id::unique(("fb-stop", &self.key))).show(ctx, |ui| {
                ui.heading("Stop the change?");
                ui.label(format!("{} is running on {}.", r.what, self.key.serial));
                ui.label("Stopping in the middle of a write can leave the partition broken.");
                ui.horizontal(|ui| {
                    let keep = ui.button("Keep waiting");
                    if ui.memory(|m| m.focused().is_none()) {
                        keep.request_focus();
                    }
                    if keep.clicked() {
                        answer = Some(false);
                    }
                    if ui
                        .button(
                            RichText::new("Stop anyway").color(crate::theme::palette(ui.ctx()).bad),
                        )
                        .clicked()
                    {
                        answer = Some(true);
                    }
                });
            });
            match answer {
                Some(true) => {
                    r.stop.store(true, Ordering::SeqCst);
                    r.ask_stop = false;
                }
                Some(false) => r.ask_stop = false,
                None => {}
            }
        }
        let Some(ask) = &mut self.ask else { return };
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::unique(("fb-ask", &self.key))).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("Change the phone in fastboot mode");
            ui.label(format!("Phone: {} (usb {})", self.key.serial, self.key.usb));
            ui.label(&ask.body);
            for w in &ask.warnings {
                ui.colored_label(
                    crate::theme::palette(ui.ctx()).warn,
                    format!("Warning: {w}"),
                );
            }
            if ask.typed_needed {
                ui.add_space(6.0);
                super::gate_banner(
                    ui,
                    "This cannot be undone. Type the phone's serial to go ahead:",
                );
                let r =
                    ui.add(egui::TextEdit::singleline(&mut ask.typed).hint_text(&self.key.serial));
                if ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel");
                if !ask.typed_needed && ui.memory(|m| m.focused().is_none()) {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    answer = Some(false);
                }
                let ok = !ask.typed_needed || ask.typed == self.key.serial;
                if ui
                    .add_enabled(
                        ok,
                        egui::Button::new(
                            RichText::new("Do it").color(crate::theme::palette(ui.ctx()).bad),
                        ),
                    )
                    .clicked()
                {
                    answer = Some(true);
                }
            });
            // (Enter never confirms: only the button does)
            let _ = ui.input(|i| i.key_pressed(Key::Enter));
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                if let Err(e) = self.confirm(jobs, fbt) {
                    self.notice = Some((e, true));
                }
            }
            Some(false) => self.ask = None,
            None => {}
        }
    }
}
