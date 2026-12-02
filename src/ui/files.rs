//! The file manager: this computer on the left, the phone on the right.
//! Copy with the buttons, F5, or by dragging rows between the panes (or
//! files from the desktop onto the window). Listings come from workers and
//! replace the old one only when they are there (no blank flash).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use buddy_adb::Cancel;
use buddy_adb::text::show_bytes;
use buddy_device::Device;
use buddy_device::files::{self, Conflict, Progress, RemoteEntry, Report};
use buddy_device::foldersync::{Direction as SyncDirection, SyncPlan};
use buddy_device::info::human_bytes;
use egui::{Key, RichText, Ui};

use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs, Pane};
use crate::ops::{self, Direction, LocalEntry};

/// Rows dragged from the PC pane.
struct DragLocal(Vec<PathBuf>);
/// Rows dragged from the phone pane.
struct DragRemote(Vec<Vec<u8>>);

pub struct Listing<T> {
    pub items: Vec<T>,
    pub loading_since: Option<Instant>,
    pub error: Option<String>,
    pub selected: BTreeSet<usize>,
    /// The row a shift-click extends from.
    anchor: Option<usize>,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            items: Vec::new(),
            loading_since: None,
            error: None,
            selected: BTreeSet::new(),
            anchor: None,
        }
    }
}

pub struct TransferRow {
    pub id: u64,
    pub label: String,
    pub progress: Progress,
    pub cancel: Cancel,
    pub result: Option<Result<Report, String>>,
    /// Which side to list again when it ends.
    pub into_phone: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Local,
    Remote,
}

pub struct FilesPane {
    pub local_path: PathBuf,
    local_edit: String,
    pub local: Listing<LocalEntry>,
    pub remote_path: Vec<u8>,
    remote_edit: String,
    pub remote: Listing<RemoteEntry>,
    pub transfers: Vec<TransferRow>,
    next_id: u64,
    pub conflict: Conflict,
    new_folder: Option<(Side, String)>,
    rename: Option<(Vec<u8>, String)>,
    started: bool,
    focus: Side,
    pub preview_on: bool,
    pub preview: Option<Shown>,
    preview_seq: u64,
    /// The file a preview was asked for (or is waiting to be).
    preview_target: Option<Target>,
    preview_due: Option<Instant>,
    preview_since: Option<Instant>,
    preview_cancel: Option<Cancel>,
    pub sync: Option<SyncDialog>,
}

/// The file the preview shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Phone(Vec<u8>, u64),
    Pc(PathBuf),
}

/// A preview as shown: a texture, or lines (laid out only when visible).
pub struct Shown {
    pub title: String,
    pub texture: Option<egui::TextureHandle>,
    pub lines: Vec<String>,
    pub cut: bool,
}

pub struct SyncDialog {
    pub dir: SyncDirection,
    pub planning: Option<Instant>,
    pub plan: Option<SyncPlan>,
    pub error: Option<String>,
    cancel: Cancel,
}

impl FilesPane {
    pub fn new(home: &Path) -> FilesPane {
        FilesPane {
            local_path: home.to_path_buf(),
            local_edit: home.display().to_string(),
            local: Listing::default(),
            remote_path: b"/sdcard".to_vec(),
            remote_edit: "/sdcard".into(),
            remote: Listing::default(),
            transfers: Vec::new(),
            next_id: 1,
            conflict: Conflict::Skip,
            new_folder: None,
            rename: None,
            started: false,
            focus: Side::Remote,
            preview_on: true,
            preview: None,
            preview_seq: 0,
            preview_target: None,
            preview_due: None,
            preview_since: None,
            preview_cancel: None,
            sync: None,
        }
    }

    /// The first listings, once the phone is open.
    /// Where the view of a phone that came back stood (chaos BUG-10): the
    /// folders and choices, never its transfers or a preview in flight.
    pub fn carry_view(&mut self, old: &FilesPane) {
        self.local_path = old.local_path.clone();
        self.remote_path = old.remote_path.clone();
        self.conflict = old.conflict;
        self.preview_on = old.preview_on;
    }

    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if !self.started {
            self.started = true;
            self.go_local(jobs, key, self.local_path.clone());
            self.go_remote(jobs, key, dev, self.remote_path.clone());
        }
    }

    fn go_local(&mut self, jobs: &Jobs, key: &DeviceKey, path: PathBuf) {
        self.local_edit = path.display().to_string();
        self.local_path = path.clone();
        self.local.loading_since = Some(Instant::now());
        ops::list_local(jobs, key.clone(), path);
    }

    fn go_remote(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: Vec<u8>) {
        self.remote_edit = String::from_utf8_lossy(&path).into_owned();
        self.remote_path = path.clone();
        self.remote.loading_since = Some(Instant::now());
        ops::list_remote(jobs, key.clone(), dev.clone(), path);
    }

    pub fn refresh_both(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>) {
        if !self.started {
            return;
        }
        self.go_local(jobs, key, self.local_path.clone());
        if let Some(d) = dev {
            self.go_remote(jobs, key, d, self.remote_path.clone());
        }
    }

    pub fn local_listed(&mut self, path: PathBuf, result: Result<Vec<LocalEntry>, String>) {
        if path != self.local_path {
            return; // an older request
        }
        self.local.loading_since = None;
        match result {
            Ok(items) => {
                self.local.items = items;
                self.local.error = None;
                self.local.selected.clear();
            }
            Err(e) => self.local.error = Some(e),
        }
    }

    pub fn remote_listed(&mut self, path: Vec<u8>, result: Result<Vec<RemoteEntry>, String>) {
        if path != self.remote_path {
            return;
        }
        self.remote.loading_since = None;
        match result {
            Ok(items) => {
                self.remote.items = items;
                self.remote.error = None;
                self.remote.selected.clear();
            }
            Err(e) => self.remote.error = Some(e),
        }
    }

    pub fn progress(&mut self, id: u64, p: Progress) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            t.progress = p;
        }
    }

    pub fn transfer_done(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
        id: u64,
        result: Result<Report, String>,
    ) {
        let into_phone = match self.transfers.iter_mut().find(|t| t.id == id) {
            Some(t) => {
                t.result = Some(result);
                t.into_phone
            }
            None => return,
        };
        if into_phone {
            if let Some(d) = dev {
                self.go_remote(jobs, key, d, self.remote_path.clone());
            }
        } else {
            self.go_local(jobs, key, self.local_path.clone());
        }
    }

    pub fn cancel_all(&mut self) {
        for t in &self.transfers {
            if t.result.is_none() {
                t.cancel.cancel();
            }
        }
    }

    fn start_transfer(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        dir: Direction,
        label: String,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        let cancel = Cancel::new();
        let into_phone = matches!(dir, Direction::Push { .. });
        self.transfers.push(TransferRow {
            id,
            label,
            progress: Progress::default(),
            cancel: cancel.clone(),
            result: None,
            into_phone,
        });
        ops::transfer(
            jobs,
            key.clone(),
            dev.clone(),
            id,
            dir,
            self.conflict,
            cancel,
        );
    }

    /// Files from the desktop (dropped on the window): to the phone's folder.
    pub fn push_paths(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, paths: Vec<PathBuf>) {
        let label = format!(
            "{} item(s) → phone {}",
            paths.len(),
            show_bytes(&self.remote_path, 60)
        );
        let into = self.remote_path.clone();
        self.start_transfer(
            jobs,
            key,
            dev,
            Direction::Push { local: paths, into },
            label,
        );
    }

    fn copy_to_phone(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let paths: Vec<PathBuf> = self
            .local
            .selected
            .iter()
            .filter_map(|&i| self.local.items.get(i))
            .map(|e| e.path.clone())
            .collect();
        if !paths.is_empty() {
            self.push_paths(jobs, key, dev, paths);
        }
    }

    fn copy_to_pc(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let remote: Vec<Vec<u8>> = self.remote_selected();
        if !remote.is_empty() {
            self.pull_paths(jobs, key, dev, remote);
        }
    }

    fn pull_paths(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, remote: Vec<Vec<u8>>) {
        let label = format!("{} item(s) → {}", remote.len(), self.local_path.display());
        let into = self.local_path.clone();
        self.start_transfer(jobs, key, dev, Direction::Pull { remote, into }, label);
    }

    fn remote_selected(&self) -> Vec<Vec<u8>> {
        self.remote
            .selected
            .iter()
            .filter_map(|&i| self.remote.items.get(i))
            .map(|e| files::join(&self.remote_path, &e.name))
            .collect()
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        ask: &mut AskOut,
    ) {
        self.keys(ui, jobs, key, dev, ask);
        ui.horizontal(|ui| {
            if ui
                .button("Copy to phone →")
                .on_hover_text("F5 with the PC side focused")
                .clicked()
            {
                self.copy_to_phone(jobs, key, dev);
            }
            if ui
                .button("← Save to PC")
                .on_hover_text("F5 with the phone side focused")
                .clicked()
            {
                self.copy_to_pc(jobs, key, dev);
            }
            ui.separator();
            if ui.button("New folder").clicked() {
                self.new_folder = Some((self.focus, String::new()));
            }
            let one_remote = self.remote.selected.len() == 1;
            if ui
                .add_enabled(one_remote, egui::Button::new("Rename"))
                .clicked()
                && let Some(e) = self
                    .remote
                    .selected
                    .first()
                    .and_then(|&i| self.remote.items.get(i))
            {
                self.rename = Some((
                    files::join(&self.remote_path, &e.name),
                    String::from_utf8_lossy(&e.name).into_owned(),
                ));
            }
            if ui
                .add_enabled(
                    !self.remote.selected.is_empty(),
                    egui::Button::new("Delete on phone…"),
                )
                .clicked()
            {
                self.ask_delete(ask);
            }
            ui.separator();
            ui.label("If it exists:");
            ui.selectable_value(&mut self.conflict, Conflict::Skip, "skip");
            ui.selectable_value(&mut self.conflict, Conflict::Overwrite, "overwrite");
            ui.selectable_value(&mut self.conflict, Conflict::Newer, "if newer");
            ui.separator();
            if ui
                .button("Sync…")
                .on_hover_text(
                    "Compare this computer's folder with the phone's and copy what differs",
                )
                .clicked()
                && self.sync.is_none()
            {
                self.sync = Some(SyncDialog {
                    dir: SyncDirection::Both,
                    planning: None,
                    plan: None,
                    error: None,
                    cancel: Cancel::new(),
                });
            }
            ui.checkbox(&mut self.preview_on, "Preview");
        });
        self.sync_dialog(ui, jobs, key, dev);
        self.preview_tick(jobs, key, dev);
        self.small_dialogs(ui, jobs, key, dev);
        let transfers_h = if self.transfers.is_empty() {
            0.0
        } else {
            110.0
        };
        let preview_h = if self.preview_on { 210.0 } else { 0.0 };
        let h = (ui.available_height() - transfers_h - preview_h).max(120.0);
        ui.columns(2, |cols| {
            cols[0].set_min_height(h);
            cols[1].set_min_height(h);
            self.local_side(&mut cols[0], jobs, key, dev, h);
            self.remote_side(&mut cols[1], jobs, key, dev, h);
        });
        if self.preview_on {
            self.preview_area(ui);
        }
        self.transfer_list(ui);
    }

    /// Selects one row (the phone's side or this computer's), as a click.
    pub fn select(&mut self, phone: bool, i: usize) {
        if phone {
            self.focus = Side::Remote;
            self.remote.selected = [i].into();
        } else {
            self.focus = Side::Local;
            self.local.selected = [i].into();
        }
    }

    /// Goes to a folder on the phone (as the path bar).
    pub fn open_phone_folder(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: &[u8]) {
        self.go_remote(jobs, key, dev, path.to_vec());
    }

    /// The single file selected on the focused side.
    fn selected_file(&self) -> Option<Target> {
        match self.focus {
            Side::Remote if self.remote.selected.len() == 1 => {
                let e = self.remote.items.get(*self.remote.selected.first()?)?;
                (e.stat.is_file())
                    .then(|| Target::Phone(files::join(&self.remote_path, &e.name), e.stat.size))
            }
            Side::Local if self.local.selected.len() == 1 => {
                let e = self.local.items.get(*self.local.selected.first()?)?;
                (!e.is_dir).then(|| Target::Pc(e.path.clone()))
            }
            _ => None,
        }
    }

    /// A preview asked for 150 ms after the selection settles (the last
    /// one stays shown until the new one is there).
    fn preview_tick(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if !self.preview_on {
            return;
        }
        let want = self.selected_file();
        if want != self.preview_target {
            self.preview_target = want;
            self.preview_due = Some(Instant::now() + std::time::Duration::from_millis(150));
        }
        let Some(due) = self.preview_due else { return };
        if Instant::now() < due {
            return;
        }
        self.preview_due = None;
        if let Some(c) = self.preview_cancel.take() {
            c.cancel();
        }
        let Some(t) = self.preview_target.clone() else {
            return;
        };
        self.preview_seq += 1;
        let cancel = Cancel::new();
        self.preview_cancel = Some(cancel.clone());
        self.preview_since = Some(Instant::now());
        match t {
            Target::Phone(path, size) => ops::preview_phone(
                jobs,
                key.clone(),
                dev.clone(),
                self.preview_seq,
                path,
                size,
                cancel,
            ),
            Target::Pc(path) => ops::preview_pc(jobs, key.clone(), self.preview_seq, path, cancel),
        }
    }

    pub fn preview_done(
        &mut self,
        ctx: &egui::Context,
        seq: u64,
        result: Result<ops::Preview, String>,
    ) {
        if seq != self.preview_seq {
            return;
        }
        self.preview_since = None;
        self.preview = Some(match result {
            Ok(p) => {
                let (texture, lines) = match p.out {
                    ops::PreviewOut::Image(img) if crate::texture::fits(ctx, &img) => (
                        Some(ctx.load_texture("file-preview", img, egui::TextureOptions::LINEAR)),
                        Vec::new(),
                    ),
                    ops::PreviewOut::Image(_) => {
                        (None, vec!["(the picture is too large to show)".into()])
                    }
                    ops::PreviewOut::Text(t) | ops::PreviewOut::Hex(t) => {
                        (None, t.lines().map(str::to_owned).collect())
                    }
                    ops::PreviewOut::Note(n) => (None, vec![n]),
                };
                Shown {
                    title: p.title,
                    texture,
                    lines,
                    cut: p.cut,
                }
            }
            Err(e) => Shown {
                title: String::new(),
                texture: None,
                lines: vec![format!("(no preview: {e})")],
                cut: false,
            },
        });
    }

    fn preview_area(&mut self, ui: &mut Ui) {
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Preview");
            delayed_spinner(ui, self.preview_since);
            if let Some(p) = &self.preview {
                ui.label(RichText::new(&p.title).weak().small());
                if p.cut {
                    ui.label(RichText::new("(the start of the file)").weak().small());
                }
            }
        });
        let h = 180.0;
        match &self.preview {
            None => {
                ui.allocate_space(egui::vec2(ui.available_width(), h));
            }
            Some(p) => {
                if let Some(t) = &p.texture {
                    let size = t.size_vec2();
                    let scale = (h / size.y).min(ui.available_width() / size.x).min(1.0);
                    ui.allocate_ui(egui::vec2(ui.available_width(), h), |ui| {
                        ui.image((t.id(), size * scale));
                    });
                } else {
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
                    egui::ScrollArea::both()
                        .id_salt("preview")
                        .max_height(h)
                        .auto_shrink([false, false])
                        .show_rows(ui, row_h, p.lines.len(), |ui, range| {
                            for line in &p.lines[range] {
                                ui.add(egui::Label::new(RichText::new(line).monospace()).extend());
                            }
                        });
                }
            }
        }
    }

    pub fn sync_planned(&mut self, result: Result<SyncPlan, String>) {
        if let Some(d) = &mut self.sync {
            d.planning = None;
            match result {
                Ok(p) => d.plan = Some(p),
                Err(e) => d.error = Some(e),
            }
        }
    }

    fn sync_dialog(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let Some(d) = &mut self.sync else { return };
        let mut close = false;
        let mut run = None;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Sync");
                ui.label(RichText::new(self.local_path.display().to_string()).monospace());
                ui.label("with the phone's");
                ui.label(RichText::new(show_bytes(&self.remote_path, 200)).monospace());
            });
            ui.horizontal(|ui| {
                let before = d.dir;
                ui.radio_value(&mut d.dir, SyncDirection::ToPhone, "this computer → phone");
                ui.radio_value(&mut d.dir, SyncDirection::ToPc, "phone → this computer");
                ui.radio_value(&mut d.dir, SyncDirection::Both, "both ways (newer wins)");
                if d.dir != before {
                    d.plan = None;
                }
            });
            ui.label(
                RichText::new("Compared by size and time. Nothing is deleted on either side.")
                    .weak()
                    .small(),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(d.planning.is_none(), egui::Button::new("Compare"))
                    .clicked()
                {
                    d.plan = None;
                    d.error = None;
                    d.planning = Some(Instant::now());
                    ops::sync_plan(
                        jobs,
                        key.clone(),
                        dev.clone(),
                        self.local_path.clone(),
                        self.remote_path.clone(),
                        d.dir,
                        d.cancel.clone(),
                    );
                }
                delayed_spinner(ui, d.planning);
                if let Some(p) = &d.plan {
                    let can = !p.is_empty();
                    if ui.add_enabled(can, egui::Button::new("Copy now")).clicked() {
                        run = Some(());
                    }
                }
                if ui.button("Close").clicked() {
                    d.cancel.cancel();
                    close = true;
                }
            });
            if let Some(e) = &d.error {
                error_label(ui, e);
            }
            if let Some(p) = &d.plan {
                ui.label(format!(
                    "{} to the phone ({}), {} to this computer ({}), {} the same{}",
                    p.to_phone,
                    human_bytes(p.bytes_to_phone),
                    p.to_pc,
                    human_bytes(p.bytes_to_pc),
                    p.same,
                    if p.conflicts.is_empty() {
                        String::new()
                    } else {
                        format!(", {} left alone (same time, other size)", p.conflicts.len())
                    }
                ));
                let row_h = ui.text_style_height(&egui::TextStyle::Body) + 2.0;
                egui::ScrollArea::vertical()
                    .id_salt("sync-plan")
                    .max_height(100.0)
                    .show_rows(ui, row_h, p.sample.len(), |ui, range| {
                        for line in &p.sample[range] {
                            ui.label(RichText::new(line).small());
                        }
                    });
            }
        });
        if run.is_some()
            && let Some(plan) = self.sync.as_mut().and_then(|d| d.plan.take())
        {
            let id = self.next_id;
            self.next_id += 1;
            let cancel = Cancel::new();
            self.transfers.push(TransferRow {
                id,
                label: format!(
                    "Sync {} ↔ {}",
                    self.local_path.display(),
                    show_bytes(&self.remote_path, 60)
                ),
                progress: Progress::default(),
                cancel: cancel.clone(),
                result: None,
                into_phone: true,
            });
            ops::sync_run(jobs, key.clone(), dev.clone(), id, plan, cancel);
            close = true;
        }
        if close {
            self.sync = None;
        }
    }

    fn keys(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, ask: &mut AskOut) {
        if ui.memory(|m| m.focused().is_some()) {
            return; // typing in a field
        }
        let (f5, f7, f8, del) = ui.input(|i| {
            (
                i.key_pressed(Key::F5),
                i.key_pressed(Key::F7),
                i.key_pressed(Key::F8),
                i.key_pressed(Key::Delete),
            )
        });
        if f5 {
            match self.focus {
                Side::Local => self.copy_to_phone(jobs, key, dev),
                Side::Remote => self.copy_to_pc(jobs, key, dev),
            }
        }
        if f7 {
            self.new_folder = Some((self.focus, String::new()));
        }
        if (f8 || del) && self.focus == Side::Remote && !self.remote.selected.is_empty() {
            self.ask_delete(ask);
        }
    }

    fn ask_delete(&self, ask: &mut AskOut) {
        let paths = self.remote_selected();
        let mut names: Vec<String> = paths.iter().take(5).map(|p| show_bytes(p, 80)).collect();
        if paths.len() > 5 {
            names.push(format!("… and {} more", paths.len() - 5));
        }
        let folders = self
            .remote
            .selected
            .iter()
            .filter_map(|&i| self.remote.items.get(i))
            .filter(|e| e.is_dir())
            .count();
        let body = format!(
            "Delete {} item(s){} on the phone? This cannot be undone.\n\n{}",
            paths.len(),
            if folders > 0 {
                format!(", {folders} of them folders with everything in them")
            } else {
                String::new()
            },
            names.join("\n")
        );
        *ask = Some((
            "Delete on the phone".into(),
            body,
            "Delete".into(),
            AskAction::Delete(paths),
        ));
    }

    fn small_dialogs(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if let Some((side, name)) = &mut self.new_folder {
            let side = *side;
            let mut done = None;
            ui.horizontal(|ui| {
                ui.label(if side == Side::Remote {
                    "New folder on the phone:"
                } else {
                    "New folder here:"
                });
                let r = ui.text_edit_singleline(name);
                r.request_focus();
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
                    || ui.button("Make").clicked()
                {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    done = Some(false);
                }
            });
            if let Some(ok) = done {
                let name = std::mem::take(name);
                self.new_folder = None;
                let valid = !name.is_empty() && !name.contains('/') && name != "." && name != "..";
                if ok && valid {
                    match side {
                        Side::Remote => ops::change(
                            jobs,
                            key.clone(),
                            dev.clone(),
                            Pane::Files,
                            ops::Change::Mkdir(files::join(&self.remote_path, name.as_bytes())),
                        ),
                        Side::Local => ops::change(
                            jobs,
                            key.clone(),
                            dev.clone(),
                            Pane::Files,
                            ops::Change::MkdirLocal(self.local_path.join(&name)),
                        ),
                    }
                }
            }
        }
        if let Some((from, name)) = &mut self.rename {
            let mut done = None;
            ui.horizontal(|ui| {
                ui.label("New name:");
                let r = ui.text_edit_singleline(name);
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
                    || ui.button("Rename").clicked()
                {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    done = Some(false);
                }
            });
            if let Some(ok) = done {
                let (from, name) = (from.clone(), std::mem::take(name));
                self.rename = None;
                if ok && !name.is_empty() && !name.contains('/') && name != "." && name != ".." {
                    let to = files::join(&files::parent(&from), name.as_bytes());
                    ops::change(
                        jobs,
                        key.clone(),
                        dev.clone(),
                        Pane::Files,
                        ops::Change::Rename { from, to },
                    );
                }
            }
        }
    }

    fn local_side(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, h: f32) {
        ui.horizontal(|ui| {
            ui.strong("This computer");
            delayed_spinner(ui, self.local.loading_since);
        });
        ui.horizontal(|ui| {
            if ui.button("⬆").on_hover_text("Up").clicked()
                && let Some(p) = self.local_path.parent()
            {
                self.go_local(jobs, key, p.to_path_buf());
            }
            let r = ui
                .add(egui::TextEdit::singleline(&mut self.local_edit).desired_width(f32::INFINITY))
                .on_hover_text("This computer's folder (Enter to go there)");
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.go_local(jobs, key, PathBuf::from(self.local_edit.clone()));
            }
        });
        if let Some(e) = &self.local.error {
            error_label(ui, e);
        }
        let mut enter = None;
        let frame = egui::Frame::default().inner_margin(2.0);
        let (_, dropped) = ui.dnd_drop_zone::<DragRemote, ()>(frame, |ui| {
            ui.set_min_height(h - 60.0);
            ui.set_min_width(ui.available_width());
            let rows = self.local.items.len();
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
            let selected_paths: Vec<PathBuf> = self
                .local
                .selected
                .iter()
                .filter_map(|&i| self.local.items.get(i))
                .map(|e| e.path.clone())
                .collect();
            egui::ScrollArea::vertical()
                .id_salt("local-rows")
                .max_height(h - 60.0)
                .auto_shrink([false, false])
                .show_rows(ui, row_h, rows, |ui, range| {
                    for i in range {
                        let e = &self.local.items[i];
                        let sel = self.local.selected.contains(&i);
                        let text = format!(
                            "{} {}{}",
                            if e.is_dir { "🗀" } else { "🗋" },
                            e.name,
                            if e.is_dir {
                                String::new()
                            } else {
                                format!("   {}", human_bytes(e.size))
                            }
                        );
                        let r = ui
                            .add(
                                egui::Button::selectable(sel, row_text(ui, text, e.is_dir, sel, i))
                                    .truncate(),
                            )
                            .interact(egui::Sense::drag());
                        if r.drag_started() && !sel {
                            self.local.selected = [i].into();
                        }
                        let payload = if sel {
                            selected_paths.clone()
                        } else {
                            vec![e.path.clone()]
                        };
                        r.dnd_set_drag_payload(DragLocal(payload));
                        if r.double_clicked() && e.is_dir {
                            enter = Some(e.path.clone());
                        } else if r.clicked() {
                            self.focus = Side::Local;
                            select(&mut self.local.selected, &mut self.local.anchor, i, ui);
                        }
                    }
                });
        });
        if let Some(p) = enter {
            self.go_local(jobs, key, p);
        }
        if let Some(d) = dropped {
            let d: Arc<DragRemote> = d;
            self.pull_paths(jobs, key, dev, d.0.clone());
        }
    }

    fn remote_side(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, h: f32) {
        ui.horizontal(|ui| {
            ui.strong("Phone");
            delayed_spinner(ui, self.remote.loading_since);
        });
        ui.horizontal(|ui| {
            if ui.button("⬆").on_hover_text("Up").clicked() {
                let up = files::parent(&self.remote_path);
                self.go_remote(jobs, key, dev, up);
            }
            let r = ui
                .add(egui::TextEdit::singleline(&mut self.remote_edit).desired_width(f32::INFINITY))
                .on_hover_text("The phone's folder (Enter to go there)");
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let p = self.remote_edit.clone().into_bytes();
                if p.starts_with(b"/") {
                    self.go_remote(jobs, key, dev, p);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (label, path) in [
                ("Storage", &b"/sdcard"[..]),
                ("Download", b"/sdcard/Download"),
                ("Camera", b"/sdcard/DCIM"),
                ("tmp", b"/data/local/tmp"),
            ] {
                if ui.small_button(label).clicked() {
                    self.go_remote(jobs, key, dev, path.to_vec());
                }
            }
        });
        if let Some(e) = &self.remote.error {
            error_label(ui, e);
        }
        let mut enter = None;
        let frame = egui::Frame::default().inner_margin(2.0);
        let (_, dropped) = ui.dnd_drop_zone::<DragLocal, ()>(frame, |ui| {
            ui.set_min_height(h - 80.0);
            ui.set_min_width(ui.available_width());
            let rows = self.remote.items.len();
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
            let selected = self.remote_selected();
            egui::ScrollArea::vertical()
                .id_salt("remote-rows")
                .max_height(h - 80.0)
                .auto_shrink([false, false])
                .show_rows(ui, row_h, rows, |ui, range| {
                    for i in range {
                        let e = &self.remote.items[i];
                        let sel = self.remote.selected.contains(&i);
                        let icon = if e.stat.is_symlink() {
                            "⮫"
                        } else if e.is_dir() {
                            "🗀"
                        } else {
                            "🗋"
                        };
                        let text = format!(
                            "{icon} {}{}",
                            show_bytes(&e.name, 300),
                            if e.is_dir() {
                                String::new()
                            } else {
                                format!("   {}", human_bytes(e.stat.size))
                            }
                        );
                        let r = ui
                            .add(
                                egui::Button::selectable(
                                    sel,
                                    row_text(ui, text, e.is_dir(), sel, i),
                                )
                                .truncate(),
                            )
                            .interact(egui::Sense::drag());
                        if r.drag_started() && !sel {
                            self.remote.selected = [i].into();
                        }
                        let path = files::join(&self.remote_path, &e.name);
                        let payload = if sel {
                            selected.clone()
                        } else {
                            vec![path.clone()]
                        };
                        r.dnd_set_drag_payload(DragRemote(payload));
                        if r.double_clicked() && e.is_dir() {
                            enter = Some(path);
                        } else if r.clicked() {
                            self.focus = Side::Remote;
                            select(&mut self.remote.selected, &mut self.remote.anchor, i, ui);
                        }
                    }
                });
        });
        if let Some(p) = enter {
            self.go_remote(jobs, key, dev, p);
        }
        if let Some(d) = dropped {
            let d: Arc<DragLocal> = d;
            self.push_paths(jobs, key, dev, d.0.clone());
        }
    }

    fn transfer_list(&mut self, ui: &mut Ui) {
        if self.transfers.is_empty() {
            return;
        }
        ui.separator();
        let mut dismiss = None;
        egui::ScrollArea::vertical()
            .id_salt("transfers")
            .max_height(90.0)
            .show(ui, |ui| {
                for t in self.transfers.iter().rev() {
                    ui.horizontal(|ui| {
                        ui.label(&t.label);
                        match &t.result {
                            None => {
                                let p = &t.progress;
                                let frac = if p.bytes_total > 0 {
                                    p.bytes_done as f32 / p.bytes_total as f32
                                } else {
                                    0.0
                                };
                                ui.add(egui::ProgressBar::new(frac).desired_width(160.0).text(
                                    format!(
                                        "{} / {} · {}/{} files",
                                        human_bytes(p.bytes_done),
                                        human_bytes(p.bytes_total),
                                        p.files_done,
                                        p.files_total
                                    ),
                                ));
                                if ui.small_button("Cancel").clicked() {
                                    t.cancel.cancel();
                                }
                            }
                            Some(Ok(r)) => {
                                ui.label(RichText::new(format!(
                                    "done: {} file(s), {}{}{}",
                                    r.files,
                                    human_bytes(r.bytes),
                                    if r.skipped > 0 {
                                        format!(", {} skipped (exist)", r.skipped)
                                    } else {
                                        String::new()
                                    },
                                    if r.renamed > 0 {
                                        format!(", {} renamed for this computer", r.renamed)
                                    } else {
                                        String::new()
                                    },
                                )));
                                if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                                    dismiss = Some(t.id);
                                }
                            }
                            Some(Err(e)) => {
                                error_label(ui, e);
                                if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                                    dismiss = Some(t.id);
                                }
                            }
                        }
                    });
                }
            });
        if let Some(id) = dismiss {
            self.transfers.retain(|t| t.id != id);
        }
    }
}

/// Click: this row; Ctrl/Cmd-click: toggle; Shift-click: a range.
fn select(sel: &mut BTreeSet<usize>, anchor: &mut Option<usize>, i: usize, ui: &Ui) {
    let m = ui.input(|i| i.modifiers);
    if m.shift
        && let Some(a) = *anchor
    {
        let (lo, hi) = if a <= i { (a, i) } else { (i, a) };
        sel.extend(lo..=hi);
    } else if m.command {
        if !sel.remove(&i) {
            sel.insert(i);
        }
        *anchor = Some(i);
    } else {
        *sel = [i].into();
        *anchor = Some(i);
    }
}

/// A row's text in the theme's file colours, a stripe under every second
/// row (the theme's tokens: row_dir, row_file, row_stripe).
fn row_text(ui: &Ui, text: String, dir: bool, selected: bool, i: usize) -> egui::RichText {
    let pal = crate::theme::palette(ui.ctx());
    if i % 2 == 1 && !selected {
        let h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        ui.painter().rect_filled(
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), h)),
            0.0,
            pal.row_stripe,
        );
    }
    let color = if selected {
        pal.accent_text
    } else if dir {
        pal.row_dir
    } else {
        pal.row_file
    };
    egui::RichText::new(text).color(color)
}
