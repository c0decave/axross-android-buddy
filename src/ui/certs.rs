//! Certificates: the phone's CA stores, and changing them the safe way.
//! The system store is read over ADB; the user store needs root. A user CA
//! is added by Android itself (the file copied to Download, Settings
//! opened: the user taps through); removed in Settings too. With root, a
//! CA can be put into the system store until the next restart - gate A
//! (the serial typed), strong warnings, the phone's identity checked.

use std::path::PathBuf;
use std::time::Instant;

use buddy_cert::Cert;
use buddy_cert::android::Entry;
use buddy_cert::x509::show_time;
use buddy_device::Device;
use egui::{RichText, Ui};

use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs};
use crate::ops::{self, CertsEvent};

#[derive(Default)]
pub struct CertsPane {
    pub store: String,
    pub system: Vec<Entry>,
    pub user: Option<Result<Vec<Entry>, String>>,
    pub error: Option<String>,
    loading: Option<Instant>,
    started: bool,
    filter: String,
    pub selected: Option<(bool, usize)>,
    pub file_path: String,
    pub file: Option<Result<(Vec<u8>, Cert), String>>,
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl CertsPane {
    pub fn event(&mut self, ev: CertsEvent) {
        match ev {
            CertsEvent::System(r) => {
                self.loading = None;
                match r {
                    Ok((store, list)) => {
                        self.store = store;
                        self.system = list;
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            CertsEvent::User(r) => self.user = Some(r),
            CertsEvent::File(r) => self.file = Some(r),
        }
    }

    /// Whether root was shown (the user store could be read).
    /// What the system store (as last read) already holds under this CA's
    /// subject hash: the same CA, or others that stay next to it.
    pub fn collision_note(&self, c: &Cert) -> String {
        let name = c.android_name();
        let hash = name.split('.').next().unwrap_or_default();
        let same: Vec<&Entry> = self
            .system
            .iter()
            .filter(|e| e.file.split('.').next() == Some(hash))
            .collect();
        if let Some(e) = same
            .iter()
            .find(|e| e.cert.as_ref().is_ok_and(|x| x.raw == c.raw))
        {
            return format!(
                "\n\nThis CA is in the system store already, as {}: nothing would change.",
                e.file
            );
        }
        if same.is_empty() {
            return String::new();
        }
        let list: Vec<String> = same
            .iter()
            .map(|e| match &e.cert {
                Ok(x) => format!("{} ({})", e.file, x.title()),
                Err(_) => e.file.clone(),
            })
            .collect();
        format!(
            "\n\nThe store already holds a CA with the same subject hash: {}. It stays as it is; the new CA is added under the next free name ({hash}.1 or later).",
            list.join(", ")
        )
    }

    pub fn has_root(&self) -> bool {
        matches!(self.user, Some(Ok(_)))
    }

    fn details(ui: &mut Ui, c: &Cert) {
        egui::Grid::new(ui.next_auto_id())
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                let now = now_secs();
                for (k, v) in [
                    ("Subject", c.subject_text()),
                    (
                        "Issuer",
                        if c.self_signed() {
                            "itself (a root)".into()
                        } else {
                            c.issuer_text()
                        },
                    ),
                    (
                        "Valid",
                        format!("{} - {}", show_time(c.not_before), show_time(c.not_after)),
                    ),
                    ("Key", c.key.clone()),
                    ("SHA-256", c.fingerprint()),
                    ("Android name", c.android_name()),
                    ("Serial", c.serial.clone()),
                ] {
                    ui.label(RichText::new(k).strong());
                    ui.label(RichText::new(v).monospace());
                    ui.end_row();
                }
                if c.not_after < now {
                    ui.label("");
                    ui.colored_label(crate::theme::palette(ui.ctx()).bad, "expired");
                    ui.end_row();
                }
            });
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        ask: &mut AskOut,
    ) {
        if !self.started {
            self.started = true;
            self.loading = Some(Instant::now());
            ops::certs_system(jobs, key.clone(), dev.clone());
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Read again").clicked() && self.loading.is_none() {
                self.loading = Some(Instant::now());
                ops::certs_system(jobs, key.clone(), dev.clone());
            }
            delayed_spinner(ui, self.loading);
            if ui
                .button("Read the user store (root)")
                .on_hover_text("Asks su; it may ask on the phone")
                .clicked()
            {
                ops::certs_user(jobs, key.clone(), dev.clone());
            }
            let l = ui.label("Filter:");
            ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(160.0))
                .labelled_by(l.id);
        });
        if let Some(e) = &self.error {
            error_label(ui, e);
        }
        // add or remove
        crate::ui::kit::group_frame(ui).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("A CA file on this computer:");
                ui.add(egui::TextEdit::singleline(&mut self.file_path).desired_width(300.0).hint_text(".crt, .pem or .der"));
                if ui.button("Read").clicked() && !self.file_path.trim().is_empty() {
                    ops::cert_file(jobs, key.clone(), PathBuf::from(self.file_path.trim()));
                }
                if ui
                    .button("Remove a user CA…")
                    .on_hover_text("Opens Settings → Trusted credentials on the phone")
                    .clicked()
                {
                    ops::cert_open_trusted(jobs, key.clone(), dev.clone());
                }
            });
            match &self.file {
                Some(Err(e)) => error_label(ui, e),
                Some(Ok((der, c))) => {
                    Self::details(ui, c);
                    ui.label(RichText::new("A CA can read every connection of every app that trusts it. Add only one you made or know.").color(crate::theme::palette(ui.ctx()).warn));
                    ui.horizontal(|ui| {
                        if ui
                            .button("Add as a user CA…")
                            .on_hover_text("Copies it to Download and opens Settings; you install it there")
                            .clicked()
                        {
                            ops::cert_offer_install(jobs, key.clone(), dev.clone(), der.clone(), c.title());
                        }
                        let root = self.has_root();
                        if ui
                            .add_enabled(root, egui::Button::new(RichText::new("Into the system store (root)…").color(crate::theme::palette(ui.ctx()).bad)))
                            .on_disabled_hover_text("Needs root: read the user store first")
                            .clicked()
                        {
                            *ask = Some((
                                "A CA into the system store".into(),
                                format!(
                                    "{} becomes a system CA until the phone restarts: every app trusts it, also those that do not trust user CAs. Whoever holds its key can read and change their encrypted connections. The system store is mounted over with a checked copy (root); after a restart it is as before.{}\n\nSHA-256 {}",
                                    c.title(),
                                    self.collision_note(c),
                                    c.fingerprint()
                                ),
                                "Put it in".into(),
                                AskAction::SystemCa(der.clone()),
                            ));
                        }
                    });
                }
                None => {}
            }
        });
        // the stores
        let needle = self.filter.to_lowercase();
        let user: Vec<Entry> = match &self.user {
            Some(Ok(u)) => u.clone(),
            _ => Vec::new(),
        };
        if let Some(Err(e)) = &self.user {
            ui.label(RichText::new(format!("User store: {e}. Without root, see it on the phone: Settings → Trusted credentials → User.")).weak());
        }
        let rows: Vec<(bool, usize, String)> = user
            .iter()
            .enumerate()
            .map(|(i, e)| (true, i, e))
            .chain(self.system.iter().enumerate().map(|(i, e)| (false, i, e)))
            .map(|(u, i, e)| {
                let t = match &e.cert {
                    Ok(c) => c.title(),
                    Err(err) => format!("({}: {err})", e.file),
                };
                (u, i, t)
            })
            .filter(|(_, _, t)| needle.is_empty() || t.to_lowercase().contains(&needle))
            .collect();
        ui.label(
            RichText::new(format!(
                "{} user, {} system ({})",
                user.len(),
                self.system.len(),
                self.store
            ))
            .weak(),
        );
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        let mut pick = None;
        egui::ScrollArea::vertical()
            .id_salt("certs")
            .max_height((ui.available_height() - 200.0).max(80.0))
            .auto_shrink([false, false])
            .show_rows(ui, row_h, rows.len(), |ui, range| {
                for (u, i, t) in &rows[range] {
                    let sel = self.selected == Some((*u, *i));
                    let label = format!("{} {t}", if *u { "[user]" } else { "[system]" });
                    if ui
                        .add(egui::Button::selectable(sel, label).truncate())
                        .clicked()
                    {
                        pick = Some((*u, *i));
                    }
                }
            });
        if pick.is_some() {
            self.selected = pick;
        }
        if let Some((u, i)) = self.selected {
            let e = if u { user.get(i) } else { self.system.get(i) };
            if let Some(Ok(c)) = e.map(|e| &e.cert) {
                ui.separator();
                Self::details(ui, c);
            }
        }
    }
}
