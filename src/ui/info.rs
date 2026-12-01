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
                    format!("screenshot-{}", key.serial),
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
                            format!(
                                "Restart into: {}. Open apps and transfers are interrupted.",
                                t.label()
                            ),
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
        ui.columns(2, |cols| {
            egui::ScrollArea::vertical()
                .id_salt("info")
                .show(&mut cols[0], |ui| {
                    if let Some(info) = &self.info {
                        egui::Grid::new("facts")
                            .num_columns(2)
                            .striped(true)
                            .show(ui, |ui| {
                                for (k, v) in &info.facts {
                                    ui.label(RichText::new(k).strong());
                                    ui.label(v);
                                    ui.end_row();
                                }
                                ui.label(RichText::new("Features").strong());
                                ui.label(RichText::new(dev.features.list.join(", ")).small());
                                ui.end_row();
                                for (k, v) in &info.props {
                                    ui.label(RichText::new(k).monospace().small());
                                    ui.label(v);
                                    ui.end_row();
                                }
                            });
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
