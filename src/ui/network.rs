//! The phone's network (through ADB only): every socket of
//! `/proc/net/{tcp,tcp6,udp,udp6}` with the app its uid belongs to, the
//! active network and Private DNS - read again every two seconds while
//! shown. Addresses are shown as they are: no names are looked up from
//! this computer (that would tell its DNS server whom the phone talks to).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use buddy_device::Device;
use buddy_device::net::{Overview, Socket, system_uid};
use egui::{RichText, Ui};

use super::{delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs};
use crate::ops;

pub const REFRESH: Duration = Duration::from_secs(2);
/// The uid -> app map is read again this often.
pub const NAMES_EVERY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct NetworkPane {
    pub sockets: Vec<Socket>,
    pub names: HashMap<u32, Vec<String>>,
    pub overview: Option<Overview>,
    loading_since: Option<Instant>,
    last: Option<Instant>,
    names_at: Option<Instant>,
    pub error: Option<String>,
    filter: String,
    hide_listening: bool,
}

impl NetworkPane {
    pub fn loaded(&mut self, r: Result<ops::NetworkRead, String>) {
        self.loading_since = None;
        self.last = Some(Instant::now());
        match r {
            Ok(n) => {
                self.sockets = n.sockets;
                if let Some(m) = n.names {
                    self.names = m;
                    self.names_at = Some(Instant::now());
                }
                if n.overview.is_some() {
                    self.overview = n.overview;
                }
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn app(&self, uid: u32) -> String {
        match self.names.get(&uid) {
            Some(v) if v.len() == 1 => v[0].clone(),
            Some(v) => format!("{} (+{} sharing the uid)", v[0], v.len() - 1),
            None => system_uid(uid)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("uid {uid}")),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let due = self.last.is_none_or(|t| t.elapsed() >= REFRESH);
        if due && self.loading_since.is_none() {
            self.loading_since = Some(Instant::now());
            let names = self.names_at.is_none_or(|t| t.elapsed() >= NAMES_EVERY);
            ops::network(jobs, key.clone(), dev.clone(), names);
        }
        ui.ctx().request_repaint_after(REFRESH);
        if let Some(o) = &self.overview {
            ui.horizontal_wrapped(|ui| {
                for (k, v) in &o.facts {
                    ui.label(RichText::new(format!("{k}:")).strong());
                    ui.label(v);
                    ui.add_space(8.0);
                }
            });
        }
        ui.horizontal(|ui| {
            ui.label("Filter:");
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .desired_width(200.0)
                    .hint_text("app, address, port"),
            );
            ui.checkbox(&mut self.hide_listening, "hide listening");
            delayed_spinner(ui, self.loading_since);
            ui.label(
                RichText::new("Names are not looked up: addresses as the phone has them.")
                    .weak()
                    .small(),
            );
        });
        if let Some(e) = &self.error {
            error_label(ui, e);
        }
        let needle = self.filter.to_lowercase();
        let rows: Vec<(String, &Socket)> = self
            .sockets
            .iter()
            .filter(|s| !(self.hide_listening && s.listening()))
            .map(|s| (self.app(s.uid), s))
            .filter(|(app, s)| {
                needle.is_empty()
                    || app.to_lowercase().contains(&needle)
                    || s.remote.0.to_string().contains(&needle)
                    || s.local.1.to_string() == needle
                    || s.remote.1.to_string() == needle
            })
            .collect();
        ui.label(RichText::new(format!("{} of {} sockets", rows.len(), self.sockets.len())).weak());
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 4.0;
        egui::ScrollArea::vertical()
            .id_salt("sockets")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, rows.len(), |ui, range| {
                for (app, s) in &rows[range] {
                    let remote = if s.listening() {
                        "*".to_owned()
                    } else {
                        format!("{}:{}", s.remote.0, s.remote.1)
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{:<5} {:>22}  →  {:<40} {:<12} {}",
                                s.proto,
                                format!("{}:{}", s.local.0, s.local.1),
                                remote,
                                s.state,
                                app
                            ))
                            .monospace(),
                        )
                        .truncate(),
                    );
                }
            });
    }
}
