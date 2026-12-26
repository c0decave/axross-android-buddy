//! Device info, a screenshot, and restarts (asked first).

use std::path::Path;
use std::time::Instant;

use buddy_adb::RebootTarget;
use buddy_device::Device;
use buddy_device::info::Info;
use egui::{RichText, Ui};

use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs};
use crate::ops;

#[derive(Default)]
pub struct InfoPane {
    pub info: Option<Info>,
    loading_since: Option<Instant>,
    error: Option<String>,
    started: bool,
    shot: Option<(Vec<u8>, egui::TextureHandle)>,
    shot_pending: Option<egui::ColorImage>,
    shot_png: Option<Vec<u8>>,
    shot_since: Option<Instant>,
    shot_error: Option<String>,
}

impl InfoPane {
    pub fn loaded(&mut self, r: Result<Info, String>) {
        self.loading_since = None;
        match r {
            Ok(i) => {
                self.info = Some(i);
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn shot(&mut self, r: Result<(Vec<u8>, egui::ColorImage), String>) {
        self.shot_since = None;
        match r {
            Ok((png, img)) => {
                self.shot_png = Some(png);
                self.shot_pending = Some(img);
                self.shot_error = None;
            }
            Err(e) => self.shot_error = Some(e),
        }
    }

    fn load(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.loading_since.is_none() {
            self.loading_since = Some(Instant::now());
            ops::info(jobs, key.clone(), dev.clone());
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        pc: &Path,
        ask: &mut AskOut,
    ) {
        if !self.started {
            self.started = true;
            self.load(jobs, key, dev);
        }
        // a decoded screenshot becomes a texture here (the upload only)
        if let (Some(img), Some(png)) = (self.shot_pending.take(), self.shot_png.take())
            && crate::texture::fits(ui.ctx(), &img)
        {
            let tex = ui
                .ctx()
                .load_texture("screenshot", img, egui::TextureOptions::LINEAR);
            self.shot = Some((png, tex));
        }
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                self.load(jobs, key, dev);
            }
            delayed_spinner(ui, self.loading_since);
            ui.separator();
            if ui.button("Screenshot").clicked() && self.shot_since.is_none() {
                self.shot_since = Some(Instant::now());
                ops::screenshot(jobs, key.clone(), dev.clone());
            }
            delayed_spinner(ui, self.shot_since);
            if let Some((png, _)) = &self.shot
                && ui
                    .button("Save to PC")
                    .on_hover_text(format!("Into {}", pc.display()))
                    .clicked()
            {
                ops::save_new(
                    jobs,
                    key.clone(),
                    pc.to_path_buf(),
                    ops::file_stem("screenshot", key),
                    "png",
                    png.clone(),
                );
            }
            if ui
                .button("Root?")
                .on_hover_text("Asks su (it may ask on the phone)")
                .clicked()
            {
                ops::detect_root(jobs, key.clone(), dev.clone());
            }
            ui.separator();
            ui.menu_button("Restart into…", |ui| {
                for t in RebootTarget::ALL {
                    if ui.button(t.label()).clicked() {
                        *ask = Some((
                            "Restart the phone".into(),
                            if crate::wifi::is_wireless(&key.serial) {
                                // (the connection is the thing that ends:
                                // say so first - review net-3 N8)
                                format!(
                                    "Restart into: {}. Open apps and transfers are interrupted, and this connection ends. {}",
                                    t.label(),
                                    crate::nextstep::AFTER_RESTART_HINT
                                )
                            } else {
                                format!(
                                    "Restart into: {}. Open apps and transfers are interrupted.",
                                    t.label()
                                )
                            },
                            "Restart".into(),
                            AskAction::Reboot(t),
                        ));
                        ui.close();
                    }
                }
            });
        });
        if let Some(e) = &self.error {
            error_label(ui, e);
        }
        if let Some(e) = &self.shot_error {
            error_label(ui, &format!("Screenshot: {e}"));
        }
        // (DESIGN: the readings first - what the phone reports, in the
        // phone's colour - then the facts and properties in panels)
        if let Some(info) = &self.info {
            let fact = |k: &str| {
                info.facts
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.clone())
            };
            let prop = |k: &str| {
                info.props
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.clone())
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                let lead = |v: &str| -> (String, String) {
                    let v = v.trim();
                    let n: String = v
                        .chars()
                        .take_while(|c| c.is_ascii_digit() || *c == '.')
                        .collect();
                    if n.is_empty() {
                        (v.chars().take(16).collect(), String::new())
                    } else {
                        let rest = v[n.len()..].trim();
                        let unit: String = rest
                            .chars()
                            .take_while(|c| !c.is_whitespace() && *c != ',')
                            .collect();
                        (n, unit)
                    }
                };
                for (label, v) in [
                    ("Battery", fact("Battery")),
                    ("Android", prop("ro.build.version.release")),
                    ("Storage (/data)", fact("Storage (/data)")),
                ] {
                    if let Some(v) = v {
                        let (n, unit) = lead(&v);
                        crate::ui::kit::group_frame(ui).show(ui, |ui| {
                            ui.set_min_width(180.0);
                            crate::ui::kit::reading(ui, label, &n, &unit).on_hover_text(&v);
                        });
                    }
                }
            });
            ui.add_space(crate::ui::kit::SPACE[3]);
        }
        let pal = crate::ui::kit::pal(ui);
        ui.columns(2, |cols| {
            egui::ScrollArea::vertical()
                .id_salt("info")
                .show(&mut cols[0], |ui| {
                    if let Some(info) = &self.info {
                        crate::ui::kit::panel(
                            ui,
                            "This phone",
                            |_| {},
                            |ui| {
                                egui::Grid::new("facts")
                                    .num_columns(2)
                                    .spacing([24.0, 8.0])
                                    .show(ui, |ui| {
                                        for (k, v) in &info.facts {
                                            ui.label(
                                                crate::ui::kit::medium(k).small().color(pal.muted),
                                            );
                                            ui.label(v);
                                            ui.end_row();
                                        }
                                        ui.label(
                                            crate::ui::kit::medium("Features")
                                                .small()
                                                .color(pal.muted),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(dev.features.list.join(", ")).small(),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    });
                            },
                        );
                        ui.add_space(crate::ui::kit::SPACE[3]);
                        crate::ui::kit::panel(
                            ui,
                            "Properties",
                            |_| {},
                            |ui| {
                                egui::Grid::new("props")
                                    .num_columns(2)
                                    .spacing([24.0, 6.0])
                                    .show(ui, |ui| {
                                        for (k, v) in &info.props {
                                            ui.label(
                                                RichText::new(k)
                                                    .monospace()
                                                    .small()
                                                    .color(pal.muted),
                                            );
                                            ui.label(crate::ui::kit::measured(v));
                                            ui.end_row();
                                        }
                                    });
                            },
                        );
                    } else if self.loading_since.is_some() {
                        crate::ui::kit::skeleton_rows(ui, 6, 32.0, false);
                    }
                });
            if let Some((_, tex)) = &self.shot {
                let size = tex.size_vec2();
                let avail = cols[1].available_size();
                let scale = (avail.x / size.x).min(avail.y / size.y).min(1.0);
                cols[1].image((tex.id(), size * scale));
            }
        });
    }
}
