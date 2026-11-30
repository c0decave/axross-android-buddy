//! Apps: the list with a search, and what can be done to one - install
//! (drop an APK on the window, or pick it in the Files tab's PC side),
//! force stop, export the APK, clear data and uninstall (both asked first).

use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_device::Device;
use buddy_device::packages::{InstallOptions, Package};
use egui::{RichText, Ui};

use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs};
use crate::ops;

#[derive(Default)]
pub struct AppsPane {
    pub list: Vec<Package>,
    loading_since: Option<Instant>,
    error: Option<String>,
    filter: String,
    show_system: bool,
    selected: Option<String>,
    started: bool,
    install_path: String,
    replace: bool,
    downgrade: bool,
}

impl AppsPane {
    fn load(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.loading_since.is_none() {
            self.loading_since = Some(Instant::now());
            ops::packages(jobs, key.clone(), dev.clone());
        }
    }

    pub fn listed(&mut self, result: Result<Vec<Package>, String>) {
        self.loading_since = None;
        match result {
            Ok(l) => {
                self.list = l;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn after_action(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>) {
        if let Some(d) = dev {
            self.load(jobs, key, d);
        }
    }

    pub fn install(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, apk: PathBuf) {
        let opts = InstallOptions {
            replace: self.replace,
            downgrade: self.downgrade,
            grant: false,
        };
        ops::install(jobs, key.clone(), dev.clone(), apk, opts);
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        pc_folder: &Path,
        ask: &mut AskOut,
    ) {
        if !self.started {
            self.started = true;
            self.load(jobs, key, dev);
        }
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                self.load(jobs, key, dev);
            }
            delayed_spinner(ui, self.loading_since);
            ui.label("Search:");
            ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(200.0));
            ui.checkbox(&mut self.show_system, "System apps");
        });
        ui.horizontal(|ui| {
            ui.label("Install APK:");
            ui.add(
                egui::TextEdit::singleline(&mut self.install_path)
                    .hint_text("path of an .apk on this computer - or drop one on the window")
                    .desired_width(320.0),
            );
            ui.checkbox(&mut self.replace, "replace");
            ui.checkbox(&mut self.downgrade, "allow older version")
                .on_hover_text("Installs a lower version over a newer one (pm install -d).");
            if ui
                .add_enabled(
                    !self.install_path.trim().is_empty(),
                    egui::Button::new("Install"),
                )
                .clicked()
            {
                let p = PathBuf::from(self.install_path.trim());
                self.install(jobs, key, dev, p);
            }
        });
        if let Some(e) = &self.error {
            error_label(ui, e);
        }
        let needle = self.filter.to_lowercase();
        let rows: Vec<usize> = self
            .list
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                (self.show_system || !p.system) && (needle.is_empty() || p.name.contains(&needle))
            })
            .map(|(i, _)| i)
            .collect();
        ui.label(RichText::new(format!("{} of {} apps", rows.len(), self.list.len())).weak());
        let actions_h = 70.0;
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        egui::ScrollArea::vertical()
            .id_salt("apps")
            .max_height((ui.available_height() - actions_h).max(80.0))
            .auto_shrink([false, false])
            .show_rows(ui, row_h, rows.len(), |ui, range| {
                for &i in &rows[range] {
                    let p = &self.list[i];
                    let sel = self.selected.as_deref() == Some(p.name.as_str());
                    let mut text = p.name.clone();
                    if let Some(v) = p.version_code {
                        text.push_str(&format!("   v{v}"));
                    }
                    if p.system {
                        text.push_str("   system");
                    }
                    if p.disabled {
                        text.push_str("   disabled");
                    }
                    if ui
                        .add(egui::Button::selectable(sel, text).truncate())
                        .clicked()
                    {
                        self.selected = Some(p.name.clone());
                    }
                }
            });
        ui.separator();
        let Some(name) = self.selected.clone() else {
            ui.label(RichText::new("Choose an app for its actions.").weak());
            return;
        };
        let pkg = self.list.iter().find(|p| p.name == name).cloned();
        ui.horizontal(|ui| {
            ui.strong(&name);
            if let Some(p) = &pkg {
                if let Some(uid) = p.uid {
                    ui.label(RichText::new(format!("uid {uid}")).weak());
                }
                ui.label(RichText::new(&p.path).weak().small());
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Force stop").clicked() {
                ops::change(jobs, key.clone(), dev.clone(), crate::jobs::Pane::Apps, ops::Change::ForceStop(name.clone()));
            }
            if ui
                .button("Export APK")
                .on_hover_text(format!("Into {}", pc_folder.display()))
                .clicked()
            {
                ops::export_apk(jobs, key.clone(), dev.clone(), name.clone(), pc_folder.to_path_buf());
            }
            if ui.button("Clear data…").clicked() {
                *ask = Some((
                    "Clear the app's data".into(),
                    format!("Delete all data of {name} (settings, accounts, files in its storage)? This cannot be undone."),
                    "Clear data".into(),
                    AskAction::ClearData(name.clone()),
                ));
            }
            if ui.button("Uninstall…").clicked() {
                let system = pkg.as_ref().is_some_and(|p| p.system);
                *ask = Some((
                    "Uninstall".into(),
                    if system {
                        format!("{name} is a system app. Uninstalling it may fail or leave the phone without a function it needs.")
                    } else {
                        format!("Uninstall {name} and delete its data?")
                    },
                    "Uninstall".into(),
                    AskAction::Uninstall(name.clone()),
                ));
            }
        });
    }
}
