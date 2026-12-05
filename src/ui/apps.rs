//! Apps: the list with a search, and what can be done to one - install
//! (drop an APK on the window, "Install APK…" - a browser of this
//! computer's or the phone's folders - or a right click on an APK in the
//! Files tab), force stop, export the APK, clear data and uninstall (both
//! asked first).

use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_device::Device;
use buddy_device::packages::{Details, InstallOptions, Package};
use egui::{RichText, Ui};

use super::filelist::{self, Listing};
use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs, ListTo};
use crate::ops::{self, ApkSource, LocalEntry};
use buddy_device::files::RemoteEntry;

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
    /// A question made outside ui() (an install dropped on the window).
    pending_ask: Option<(String, String, String, AskAction)>,
    /// The selected app's details (package, what dumpsys said).
    pub details: Option<(String, Result<Details, String>)>,
    details_for: Option<String>,
    /// The selected app's part, as tall as it was the last frame.
    details_h: Option<f32>,
    /// "Install APK…": the browser, while open.
    pub picker: Option<ApkPicker>,
    /// The browser's last folder on this computer and on the phone (kept
    /// in the settings).
    pub last_pc_dir: Option<PathBuf>,
    pub last_phone_dir: Option<Vec<u8>>,
}

/// Where the browser looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickFrom {
    Pc,
    Phone,
}

/// "Install APK…": this computer's or the phone's folders, an APK (or a
/// base and its splits) picked and installed.
pub struct ApkPicker {
    pub from: PickFrom,
    pub pc_path: PathBuf,
    pc_edit: String,
    pub pc: Listing<LocalEntry>,
    pub phone_path: Vec<u8>,
    phone_edit: String,
    pub phone: Listing<RemoteEntry>,
    listed_pc: bool,
    listed_phone: bool,
}

/// A path of this computer as bytes (a listing's `dir`).
fn path_bytes(p: &Path) -> Vec<u8> {
    p.as_os_str().to_string_lossy().into_owned().into_bytes()
}

impl ApkPicker {
    fn new(pc: PathBuf, phone: Vec<u8>) -> ApkPicker {
        ApkPicker {
            from: PickFrom::Pc,
            pc_edit: pc.display().to_string(),
            pc_path: pc,
            pc: Listing::default(),
            phone_edit: String::from_utf8_lossy(&phone).into_owned(),
            phone_path: phone,
            phone: Listing::default(),
            listed_pc: false,
            listed_phone: false,
        }
    }

    fn go_pc(&mut self, jobs: &Jobs, key: &DeviceKey, p: PathBuf) {
        if p != self.pc_path {
            self.pc.going();
        }
        self.pc_edit = p.display().to_string();
        self.pc_path = p.clone();
        self.pc.loading_since = Some(Instant::now());
        self.listed_pc = true;
        ops::list_local(jobs, key.clone(), p, ListTo::Picker);
    }

    fn go_phone(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, p: Vec<u8>) {
        if p != self.phone_path {
            self.phone.going();
        }
        self.phone_edit = String::from_utf8_lossy(&p).into_owned();
        self.phone_path = p.clone();
        self.phone.loading_since = Some(Instant::now());
        self.listed_phone = true;
        ops::list_remote(jobs, key.clone(), dev.clone(), p, ListTo::Picker);
    }

    /// How many APKs are selected in the source shown (0 when anything
    /// else is selected too).
    fn apks_selected(&self) -> usize {
        let (sel, ok): (usize, usize) = match self.from {
            PickFrom::Pc => (
                self.pc.selected.len(),
                self.pc
                    .selected
                    .iter()
                    .filter_map(|&i| self.pc.items.get(i))
                    .filter(|e| !e.is_dir && filelist::is_apk(e.name.as_bytes()))
                    .count(),
            ),
            PickFrom::Phone => (
                self.phone.selected.len(),
                self.phone
                    .selected
                    .iter()
                    .filter_map(|&i| self.phone.items.get(i))
                    .filter(|e| !e.is_dir() && filelist::is_apk(&e.name))
                    .count(),
            ),
        };
        if sel == ok { ok } else { 0 }
    }

    /// The APKs selected in the source shown.
    fn chosen(&mut self) -> Option<ApkSource> {
        match self.from {
            PickFrom::Pc => {
                let sel = self.pc.selection();
                let v: Vec<PathBuf> = sel
                    .iter()
                    .filter_map(|&i| self.pc.items.get(i))
                    .filter(|e| !e.is_dir && filelist::is_apk(e.name.as_bytes()))
                    .map(|e| e.path.clone())
                    .collect();
                (!v.is_empty() && v.len() == sel.len()).then_some(ApkSource::Pc(v))
            }
            PickFrom::Phone => {
                let sel = self.phone.selection();
                let v: Vec<Vec<u8>> = sel
                    .iter()
                    .filter_map(|&i| self.phone.items.get(i))
                    .filter(|e| !e.is_dir() && filelist::is_apk(&e.name))
                    .map(|e| buddy_device::files::join(&self.phone.dir, &e.name))
                    .collect();
                (!v.is_empty() && v.len() == sel.len()).then_some(ApkSource::Phone {
                    paths: v,
                    from: None,
                })
            }
        }
    }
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
        // (the details read again)
        self.details_for = None;
    }

    pub fn details_loaded(&mut self, package: String, result: Result<Details, String>) {
        if self.selected.as_deref() == Some(package.as_str()) {
            self.details = Some((package, result));
        }
    }

    /// Selects an app (as a click) and asks for its details.
    pub fn select(&mut self, name: &str) {
        self.selected = Some(name.to_owned());
    }

    /// "Allow older version" (the tests: as the checkbox).
    pub fn set_downgrade(&mut self, on: bool) {
        self.downgrade = on;
    }

    /// An install that may downgrade: the question (gate B).
    fn downgrade_question(src: ApkSource) -> (String, String, String, AskAction) {
        let names = src.names();
        (
            "Install an older version".into(),
            format!(
                "Install {} with \"allow older version\" on? An older version over a newer one can lose the app's data or bring back fixed security problems.",
                names.join(", ")
            ),
            "Install".into(),
            AskAction::InstallDowngrade(src),
        )
    }

    pub fn install_split(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        apks: Vec<PathBuf>,
    ) {
        if let Some(a) = self.install_src(jobs, key, dev, ApkSource::Pc(apks)) {
            self.pending_ask = Some(a);
        }
    }

    pub fn install(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, apk: PathBuf) {
        if let Some(a) = self.install_src(jobs, key, dev, ApkSource::Pc(vec![apk])) {
            self.pending_ask = Some(a);
        }
    }

    /// The install path every install takes: this pane's "replace", and
    /// "allow older version" asked first (the question is returned, gate B).
    pub fn install_src(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        src: ApkSource,
    ) -> Option<(String, String, String, AskAction)> {
        if self.downgrade {
            return Some(Self::downgrade_question(src));
        }
        let opts = InstallOptions {
            replace: self.replace,
            downgrade: false,
            grant: false,
        };
        ops::install_apks(jobs, key.clone(), dev.clone(), src, opts);
        None
    }

    /// The browser's listing of this computer.
    pub fn picker_local_listed(
        &mut self,
        path: PathBuf,
        result: Result<filelist::Prepared<LocalEntry>, String>,
    ) {
        if let Some(p) = &mut self.picker
            && p.pc_path == path
        {
            p.pc.loading_since = None;
            match result {
                Ok(v) => {
                    p.pc.set_prepared(v);
                    p.pc.dir = path_bytes(&path);
                    p.pc.error = None;
                }
                Err(e) => p.pc.failed(path_bytes(&path), e),
            }
        }
    }

    /// The browser's listing of the phone.
    pub fn picker_remote_listed(
        &mut self,
        path: Vec<u8>,
        result: Result<filelist::Prepared<RemoteEntry>, String>,
    ) {
        if let Some(p) = &mut self.picker
            && p.phone_path == path
        {
            p.phone.loading_since = None;
            match result {
                Ok(v) => {
                    p.phone.set_prepared(v);
                    p.phone.dir = path;
                    p.phone.error = None;
                }
                Err(e) => p.phone.failed(path, e),
            }
        }
    }

    /// Opens "Install APK…" (in the folders it was last in).
    pub fn open_picker(&mut self, pc_folder: &Path) {
        if self.picker.is_none() {
            self.picker = Some(ApkPicker::new(
                self.last_pc_dir
                    .clone()
                    .unwrap_or_else(|| pc_folder.to_path_buf()),
                self.last_phone_dir
                    .clone()
                    .unwrap_or_else(|| b"/sdcard/Download".to_vec()),
            ));
        }
    }

    /// The browser's window.
    fn picker_ui(&mut self, ctx: &egui::Context, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let Some(p) = &mut self.picker else { return };
        // (each source listed when first shown)
        match p.from {
            PickFrom::Pc if !p.listed_pc => {
                let at = p.pc_path.clone();
                p.go_pc(jobs, key, at);
            }
            PickFrom::Phone if !p.listed_phone => {
                let at = p.phone_path.clone();
                p.go_phone(jobs, key, dev, at);
            }
            _ => {}
        }
        let mut open = true;
        let mut install: Option<ApkSource> = None;
        let mut close = false;
        egui::Window::new("Install APK")
            .id(egui::Id::unique("apk-picker"))
            .open(&mut open)
            .default_size([620.0, 440.0])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut p.from, PickFrom::Pc, "This computer");
                    ui.selectable_value(&mut p.from, PickFrom::Phone, "Phone");
                });
                ui.horizontal(|ui| {
                    if super::files::icon_button(ui, true, "⬆", "Up", "Up (Backspace)").clicked() {
                        match p.from {
                            PickFrom::Pc => {
                                if let Some(up) = p.pc_path.parent().map(Path::to_path_buf) {
                                    p.go_pc(jobs, key, up);
                                }
                            }
                            PickFrom::Phone => {
                                let up = buddy_device::files::parent(&p.phone_path);
                                p.go_phone(jobs, key, dev, up);
                            }
                        }
                    }
                    let l = ui.label("Folder:");
                    let edit = match p.from {
                        PickFrom::Pc => &mut p.pc_edit,
                        PickFrom::Phone => &mut p.phone_edit,
                    };
                    let r = ui
                        .add(egui::TextEdit::singleline(edit).desired_width(f32::INFINITY))
                        .labelled_by(l.id);
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        match p.from {
                            PickFrom::Pc => {
                                let to = PathBuf::from(p.pc_edit.clone());
                                p.go_pc(jobs, key, to);
                            }
                            PickFrom::Phone => {
                                let to = p.phone_edit.clone().into_bytes();
                                if to.starts_with(b"/") {
                                    p.go_phone(jobs, key, dev, to);
                                }
                            }
                        }
                    }
                });
                let (loading, err) = match p.from {
                    PickFrom::Pc => (p.pc.loading_since, p.pc.error.clone()),
                    PickFrom::Phone => (p.phone.loading_since, p.phone.error.clone()),
                };
                delayed_spinner(ui, loading);
                if let Some(e) = err {
                    error_label(ui, &e);
                }
                ui.label(
                    RichText::new("Pick an .apk - or a base and its splits (Ctrl-click) - and Install. A double click opens a folder or installs an APK.")
                        .weak()
                        .small(),
                );
                // (a window's room is the screen's: the table a fixed height,
                // its buttons below it in the window)
                let h = (ui.available_height() - 48.0).clamp(160.0, 300.0);
                let mut none = |_: &mut Ui, _: Option<filelist::MenuRow>| {};
                let open_row = match p.from {
                    PickFrom::Pc => {
                        filelist::table::<_, ()>(ui, &mut p.pc, "pick-pc", h, true, &mut none, false).open
                    }
                    PickFrom::Phone => {
                        filelist::table::<_, ()>(ui, &mut p.phone, "pick-phone", h, true, &mut none, false)
                            .open
                    }
                };
                // the keyboard, as in the Files tab (012-ui L1): arrows,
                // Enter (a folder opened, an APK installed), Backspace up,
                // Escape closes
                let mut open_row = open_row;
                if !ui.ctx().text_edit_focused() {
                    let k = |key: egui::Key, m: egui::Modifiers| {
                        ui.input_mut(|i| i.consume_key(m, key))
                    };
                    let shift = ui.input(|i| i.modifiers.shift);
                    let m = if shift {
                        egui::Modifiers::SHIFT
                    } else {
                        egui::Modifiers::NONE
                    };
                    for (key_, delta) in [(egui::Key::ArrowDown, 1), (egui::Key::ArrowUp, -1)] {
                        if k(key_, m) {
                            match p.from {
                                PickFrom::Pc => p.pc.step(delta, shift),
                                PickFrom::Phone => p.phone.step(delta, shift),
                            }
                        }
                    }
                    if k(egui::Key::Enter, egui::Modifiers::NONE) {
                        open_row = match p.from {
                            PickFrom::Pc => p.pc.cursor,
                            PickFrom::Phone => p.phone.cursor,
                        };
                    }
                    if k(egui::Key::Backspace, egui::Modifiers::NONE) {
                        match p.from {
                            PickFrom::Pc => {
                                if let Some(up) = p.pc_path.parent().map(Path::to_path_buf) {
                                    p.go_pc(jobs, key, up);
                                }
                            }
                            PickFrom::Phone => {
                                let up = buddy_device::files::parent(&p.phone_path);
                                p.go_phone(jobs, key, dev, up);
                            }
                        }
                    }
                    if k(egui::Key::Escape, egui::Modifiers::NONE) {
                        close = true;
                    }
                }
                if let Some(i) = open_row {
                    match p.from {
                        PickFrom::Pc => {
                            if let Some(e) = p.pc.items.get(i) {
                                if e.is_dir {
                                    let to = e.path.clone();
                                    p.go_pc(jobs, key, to);
                                } else if filelist::is_apk(e.name.as_bytes()) {
                                    install = Some(ApkSource::Pc(vec![e.path.clone()]));
                                }
                            }
                        }
                        PickFrom::Phone => {
                            if let Some(e) = p.phone.items.get(i) {
                                let path = buddy_device::files::join(&p.phone.dir, &e.name);
                                if e.is_dir() {
                                    p.go_phone(jobs, key, dev, path);
                                } else if filelist::is_apk(&e.name) {
                                    install = Some(ApkSource::Phone {
                                        paths: vec![path],
                                        from: None,
                                    });
                                }
                            }
                        }
                    }
                }
                ui.horizontal(|ui| {
                    // (the selection only: no pass over the folder a frame)
                    let n = p.apks_selected();
                    let label = if n > 1 {
                        format!("Install {n} APKs (one app)")
                    } else {
                        "Install the APK".to_owned()
                    };
                    if ui
                        .add_enabled(n > 0, egui::Button::new(label))
                        .on_disabled_hover_text("Select .apk files only")
                        .clicked()
                    {
                        install = p.chosen();
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if let Some(src) = install {
            self.last_pc_dir = Some(p.pc_path.clone());
            self.last_phone_dir = Some(p.phone_path.clone());
            self.picker = None;
            if let Some(a) = self.install_src(jobs, key, dev, src) {
                self.pending_ask = Some(a);
            }
            return;
        }
        if !open || close {
            self.last_pc_dir = Some(p.pc_path.clone());
            self.last_phone_dir = Some(p.phone_path.clone());
            self.picker = None;
        }
    }

    /// The browser's Install (as its button; for the tests): the APKs
    /// selected in the source shown.
    pub fn picker_install(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) -> bool {
        let Some(src) = self.picker.as_mut().and_then(ApkPicker::chosen) else {
            return false;
        };
        if let Some(p) = &self.picker {
            self.last_pc_dir = Some(p.pc_path.clone());
            self.last_phone_dir = Some(p.phone_path.clone());
        }
        self.picker = None;
        if let Some(a) = self.install_src(jobs, key, dev, src) {
            self.pending_ask = Some(a);
        }
        true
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
        self.picker_ui(&ui.ctx().clone(), jobs, key, dev);
        if let Some(a) = self.pending_ask.take() {
            *ask = Some(a);
        }
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                self.load(jobs, key, dev);
            }
            delayed_spinner(ui, self.loading_since);
            let l = ui.label("Search:");
            ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(200.0))
                .labelled_by(l.id);
            ui.checkbox(&mut self.show_system, "System apps");
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Install APK…")
                .on_hover_text("Pick an APK on this computer or on the phone")
                .clicked()
            {
                self.open_picker(pc_folder);
            }
            let l = ui.label("or its path:");
            ui.add(
                egui::TextEdit::singleline(&mut self.install_path)
                    .hint_text("path of an .apk on this computer - or drop one on the window")
                    .desired_width(320.0),
            )
            .labelled_by(l.id);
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
        // (the selected app's actions and details are as tall as their
        // content was the last frame - the list gets the rest, at least a few
        // rows; details taller than what is left make the window's scroll
        // area scroll: every action is in reach at every size and scale)
        // (DESIGN: a table - the package, its version in the mono face,
        // its kind and its state as words; the picked row in the accent's
        // soft colour; no stripes)
        let row_h = (ui.text_style_height(&egui::TextStyle::Body) + 6.0)
            .max(ui.spacing().interact_size.y - 4.0);
        let sep = ui.spacing().item_spacing.y * 2.0 + 2.0;
        let pal = crate::theme::palette(ui.ctx());
        let width = ui.available_width();
        let (ver_w, kind_w, state_w) = (110.0, 80.0, 90.0);
        let name_w = (width - ver_w - kind_w - state_w - 24.0).max(120.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // (sentence-case heads in muted 500, the numbers' head at the
            // right as its column - DESIGN.md 3, tables)
            for (label, w, right) in [
                ("Package", name_w, false),
                ("Version", ver_w, true),
                ("Kind", kind_w, false),
                ("State", state_w, false),
            ] {
                let (rect, r) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::hover());
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ColumnHeader, true, label));
                let g = egui::WidgetText::from(super::kit::medium(label).small().color(pal.muted))
                    .into_galley(
                        ui,
                        Some(egui::TextWrapMode::Extend),
                        f32::INFINITY,
                        egui::TextStyle::Small,
                    );
                let x = if right {
                    rect.right() - 8.0 - g.size().x
                } else {
                    rect.left() + 8.0
                };
                ui.painter().galley(
                    egui::pos2(x, rect.center().y - g.size().y / 2.0),
                    g,
                    pal.muted,
                );
            }
        });
        let avail = ui.available_height();
        // (the list's few rows stay within what is seen of the window: a
        // scroll area cut by the window's own can't bring a row into view)
        let seen = (ui.clip_rect().bottom() - ui.cursor().top()).max(row_h * 2.0);
        let min_list = (row_h * 4.0).min(avail * 0.5).min(seen);
        let details_h = if self.selected.is_some() {
            self.details_h.unwrap_or(row_h * 6.0)
        } else {
            row_h
        };

        egui::ScrollArea::vertical()
            .id_salt("apps")
            .max_height(
                (avail - details_h - sep)
                    .max(min_list)
                    .min(seen.max(min_list)),
            )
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
                    // (one row a package, named as before for a screen
                    // reader: the package, its version and its state)
                    let (rect, r) = super::kit::list_row(ui, row_h, sel, &text);
                    if ui.is_rect_visible(rect) {
                        let painter = ui.painter_at(rect);
                        let y = rect.center().y;
                        let mut x = rect.left() + 8.0;
                        let name_g = egui::WidgetText::from(RichText::new(&p.name).color(pal.ink))
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                name_w - 8.0,
                                egui::TextStyle::Body,
                            );
                        painter.galley(egui::pos2(x, y - name_g.size().y / 2.0), name_g, pal.ink);
                        x += name_w + 8.0;
                        if let Some(v) = p.version_code {
                            painter.text(
                                egui::pos2(x + ver_w - 8.0, y),
                                egui::Align2::RIGHT_CENTER,
                                v.to_string(),
                                egui::FontId::monospace(13.0),
                                pal.ink_2,
                            );
                        }
                        x += ver_w + 8.0;
                        painter.text(
                            egui::pos2(x, y),
                            egui::Align2::LEFT_CENTER,
                            if p.system { "System" } else { "User" },
                            egui::FontId::proportional(12.0),
                            pal.muted,
                        );
                        x += kind_w + 8.0;
                        let (word, c) = if p.disabled {
                            ("Disabled", pal.warn)
                        } else {
                            ("Enabled", pal.ok)
                        };
                        painter.text(
                            egui::pos2(x, y),
                            egui::Align2::LEFT_CENTER,
                            word,
                            egui::FontId::proportional(12.0),
                            c,
                        );
                        painter.hline(
                            rect.x_range(),
                            rect.bottom() - 0.5,
                            egui::Stroke::new(1.0, pal.rule),
                        );
                    }
                    if r.clicked() {
                        self.selected = Some(p.name.clone());
                    }
                }
            });
        ui.separator();
        let Some(name) = self.selected.clone() else {
            ui.label(RichText::new("Choose an app for its actions.").weak());
            return;
        };
        // (no scroll area of its own: one inside the window's own would
        // keep "scroll to it" from reaching it - when it does not fit
        // beside the list's few rows, the window's scroll area scrolls)
        let want = ui
            .scope(|ui| self.selected_ui(ui, jobs, key, dev, pc_folder, ask, &name))
            .response
            .rect
            .height();
        if self.details_h.is_none_or(|h| (h - want).abs() > 0.5) {
            self.details_h = Some(want);
            ui.ctx().request_repaint();
        }
    }

    /// The selected app: its name, its actions and its details.
    #[allow(clippy::too_many_arguments)]
    fn selected_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        pc_folder: &Path,
        ask: &mut AskOut,
        name: &str,
    ) {
        let name = name.to_owned();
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
            // (for the phone's current user only; the others are named:
            // buddy review 1, M8 - needs the details read)
            // (and only when the phone said who that is: review 2, N-L11)
            let details = self.details.as_ref().filter(|(p, _)| p == &name).and_then(|(_, d)| d.as_ref().ok());
            let user = details.and_then(|d| d.current_user);
            if ui
                .add_enabled(user.is_some(), egui::Button::new("Uninstall…"))
                .on_disabled_hover_text(if details.is_some() {
                    "The phone did not say its current user: nothing is uninstalled"
                } else {
                    "Reading the app's details…"
                })
                .clicked()
                && let (Some(d), Some(user)) = (details, user)
            {
                let system = pkg.as_ref().is_some_and(|p| p.system);
                let others: Vec<String> = d
                    .installed_users
                    .iter()
                    .filter(|u| **u != user)
                    .map(|u| format!("user {u}"))
                    .collect();
                let keep = if others.is_empty() {
                    String::new()
                } else {
                    format!(" It stays installed for {} (another user or a work profile).", others.join(", "))
                };
                *ask = Some((
                    "Uninstall".into(),
                    if system {
                        format!("{name} is a system app: its updates and data are removed for user {user}, and the app is hidden for that user. It can come back with `cmd package install-existing --user {user} {name}`. Uninstalling it may leave the phone without a function it needs.{keep}")
                    } else {
                        format!("Uninstall {name} for user {user} and delete its data for that user?{keep}")
                    },
                    "Uninstall".into(),
                    AskAction::Uninstall(name.clone(), user),
                ));
            }
        });
        self.details_ui(ui, jobs, key, dev, &name, pkg.as_ref(), pc_folder);
    }

    /// The selected app's details: version, runtime permissions (each a
    /// switch), disable/enable, backup.
    #[allow(clippy::too_many_arguments)]
    fn details_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        name: &str,
        pkg: Option<&Package>,
        pc: &Path,
    ) {
        if self.details_for.as_deref() != Some(name) {
            self.details_for = Some(name.to_owned());
            ops::app_details(jobs, key.clone(), dev.clone(), name.to_owned());
        }
        ui.horizontal(|ui| {
            let disabled = pkg.is_some_and(|p| p.disabled);
            // (a switch: takes effect at once - DESIGN.md 3)
            let mut on = !disabled;
            if super::kit::switch(ui, &mut on, "Enabled")
                .on_hover_text(if disabled {
                    "Enable the app"
                } else {
                    "Disable the app (it stays installed)"
                })
                .clicked()
            {
                ops::change(
                    jobs,
                    key.clone(),
                    dev.clone(),
                    crate::jobs::Pane::Apps,
                    ops::Change::Enabled {
                        package: name.to_owned(),
                        enabled: disabled,
                    },
                );
            }
            if ui
                .button("Back up")
                .on_hover_text(format!("The APKs and meta.json into {}", pc.display()))
                .clicked()
            {
                ops::backup_app(
                    jobs,
                    key.clone(),
                    dev.clone(),
                    name.to_owned(),
                    pc.to_path_buf(),
                );
            }
        });
        let Some((pkgname, r)) = &self.details else {
            return;
        };
        if pkgname != name {
            return;
        }
        match r {
            Err(e) => error_label(ui, e),
            Ok(d) => {
                ui.label(format!(
                    "Version {}{}",
                    d.version_name,
                    d.version_code
                        .map(|c| format!(" ({c})"))
                        .unwrap_or_default()
                ));
                if d.runtime.is_empty() {
                    ui.label(RichText::new("No runtime permissions.").weak());
                }
                // (in the details' own scroll area: each switch in reach)
                let mut flip = None;
                for (perm, granted) in &d.runtime {
                    let mut g = *granted;
                    let short = perm.rsplit('.').next().unwrap_or(perm);
                    if super::kit::switch(ui, &mut g, short)
                        .on_hover_text(perm)
                        .changed()
                    {
                        flip = Some((perm.clone(), g));
                    }
                }
                if let Some((permission, grant)) = flip {
                    ops::change(
                        jobs,
                        key.clone(),
                        dev.clone(),
                        crate::jobs::Pane::Apps,
                        ops::Change::Permission {
                            package: name.to_owned(),
                            permission,
                            grant,
                        },
                    );
                }
            }
        }
    }
}
