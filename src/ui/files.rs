//! The file manager: this computer on the left, the phone on the right.
//!
//! - Copy and move inside each side and across (F5 copy, F6 move to the
//!   other pane; Ctrl+C / Ctrl+X / Ctrl+V; drag and drop between the panes
//!   and onto folders - Ctrl: copy, Shift: move, else a move inside a pane
//!   and a copy across; files from the desktop onto a pane); every job on
//!   the job runtime with its progress, a cancel and its errors per file.
//! - A right click: open, copy, cut, paste, rename, delete, new folder,
//!   properties, copy the path - and "Install on Android" for APKs.
//! - Columns that sort, hidden files, a breadcrumb, back/forward/up,
//!   refresh, a filter, the keyboard (arrows, Enter, Backspace, Alt+arrows,
//!   Ctrl+A, F2, F7, Del/F8).
//!
//! Listings come from workers and replace the old one only when they are
//! there (no blank flash). Dragging out of the window to the desktop is
//! not possible (winit 0.30 has no drag source): the PC pane is the way
//! out ("Save to PC").

use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_adb::Cancel;
use buddy_adb::text::show_bytes;
use buddy_device::Device;
use buddy_device::fileops::Size;
use buddy_device::files::{self, Conflict, Progress, RemoteEntry, Report};
use buddy_device::foldersync::{Direction as SyncDirection, SyncPlan};
use buddy_device::info::human_bytes;
use egui::{Key, Modifiers, RichText, Ui};

use super::filelist::{self, Entry, Listing, TableOut};
use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::fileops::{Dest, FileJob, Srcs};
use crate::jobs::{DeviceKey, Jobs, ListTo, Pane};
use crate::ops::{self, ApkSource, LocalEntry};

/// Rows dragged from a pane: the side they came from and their paths.
#[derive(Clone, Debug)]
pub struct DragFiles {
    pub from: Side,
    pub pc: Vec<PathBuf>,
    pub phone: Vec<Vec<u8>>,
}

pub struct TransferRow {
    pub id: u64,
    pub label: String,
    pub progress: Progress,
    pub cancel: Cancel,
    pub result: Option<Result<Report, String>>,
    /// The errors' list is open.
    pub open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Pc,
    Phone,
}

impl Side {
    fn other(self) -> Side {
        match self {
            Side::Pc => Side::Phone,
            Side::Phone => Side::Pc,
        }
    }
}

/// Files copied or cut (Ctrl+C / Ctrl+X), for a paste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    pub srcs: Srcs,
    pub cut: bool,
}

/// What the pane asks the window to do (another phone may be the target).
#[derive(Clone, Debug)]
pub enum FilesOut {
    /// Install APKs on the phone `target`.
    Install { target: DeviceKey, src: ApkSource },
}

/// The other phones an install can go to: (key, name).
pub type Phones = [(DeviceKey, String)];

/// Back and forward through the folders seen.
struct History<T> {
    back: Vec<T>,
    fwd: Vec<T>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        History {
            back: Vec::new(),
            fwd: Vec::new(),
        }
    }
}

/// Properties of a file or folder.
pub struct Props {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub kind: String,
    pub dir: bool,
    pub size: u64,
    pub mode: Option<u32>,
    pub mtime: i64,
    pub link: bool,
    pub since: Option<Instant>,
    pub total: Option<Result<Size, String>>,
    cancel: Cancel,
}

pub struct FilesPane {
    pub local_path: PathBuf,
    local_edit: String,
    pub local: Listing<LocalEntry>,
    pub remote_path: Vec<u8>,
    remote_edit: String,
    pub remote: Listing<RemoteEntry>,
    hist_local: History<PathBuf>,
    hist_remote: History<Vec<u8>>,
    pub transfers: Vec<TransferRow>,
    next_id: u64,
    pub conflict: Conflict,
    new_folder: Option<(Side, String)>,
    rename: Option<(Side, Target, String)>,
    started: bool,
    pub focus: Side,
    pub preview_on: bool,
    pub preview: Option<Shown>,
    preview_seq: u64,
    /// The file a preview was asked for (or is waiting to be).
    preview_target: Option<Target>,
    preview_due: Option<Instant>,
    preview_since: Option<Instant>,
    preview_cancel: Option<Cancel>,
    pub sync: Option<SyncDialog>,
    /// Files copied or cut, for a paste.
    pub clip: Option<Clip>,
    pub props: Option<Props>,
    /// Files on this computer to delete, asked first.
    pub ask_local_delete: Option<Vec<PathBuf>>,
    /// Hidden files (a dot first) shown.
    pub show_hidden: bool,
    /// The panes' areas and their folder rows, the last frame (a drop
    /// from the desktop lands where it was let go).
    pc_area: egui::Rect,
    phone_area: egui::Rect,
    pc_rows: Vec<(egui::Rect, usize)>,
    phone_rows: Vec<(egui::Rect, usize)>,
    /// Last frame's note for the status line (a drop held over a pane).
    hint: Option<String>,
    /// A short note in the pane (a refused drop, a paste with nothing).
    pub note: Option<String>,
    /// Another folder was asked for (its listing starts a new selection;
    /// the same folder listed again keeps it).
    local_fresh: bool,
    remote_fresh: bool,
}

/// The file the preview shows (or a rename's).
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

/// What is wrong with a name a user typed for a new folder or a rename
/// (one name, not a path; on Windows also no character, end or device
/// name Windows refuses); None when it is fine (012-ui L2: said, never
/// dropped without a word).
fn name_problem(n: &str, side: Side) -> Option<String> {
    if n.is_empty() {
        return Some("a name is needed".into());
    }
    if n == "." || n == ".." {
        return Some(format!("\"{n}\" is not a name"));
    }
    if n.contains('/') || n.contains('\0') {
        return Some("a name can't hold \"/\" (it is one name, not a path)".into());
    }
    if side == Side::Pc && cfg!(windows) && files::windows_name(n.as_bytes()).1 {
        return Some(
            "Windows takes no name with < > : \" / \\ | ? *, a dot or space at its end, or a device name (CON, NUL, COM1...)".into(),
        );
    }
    None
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
            hist_local: History::default(),
            hist_remote: History::default(),
            transfers: Vec::new(),
            next_id: 1,
            conflict: Conflict::Skip,
            new_folder: None,
            rename: None,
            started: false,
            focus: Side::Phone,
            preview_on: true,
            preview: None,
            preview_seq: 0,
            preview_target: None,
            preview_due: None,
            preview_since: None,
            preview_cancel: None,
            sync: None,
            clip: None,
            props: None,
            ask_local_delete: None,
            show_hidden: false,
            pc_area: egui::Rect::NOTHING,
            phone_area: egui::Rect::NOTHING,
            pc_rows: Vec::new(),
            phone_rows: Vec::new(),
            hint: None,
            note: None,
            local_fresh: true,
            remote_fresh: true,
        }
    }

    /// Where the view of a phone that came back stood (chaos BUG-10): the
    /// folders and choices, never its transfers or a preview in flight.
    pub fn carry_view(&mut self, old: &FilesPane) {
        self.local_path = old.local_path.clone();
        self.remote_path = old.remote_path.clone();
        self.conflict = old.conflict;
        self.preview_on = old.preview_on;
        self.show_hidden = old.show_hidden;
    }

    /// The first listings, once the phone is open.
    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if !self.started {
            self.started = true;
            self.list_local(jobs, key, self.local_path.clone());
            self.list_remote(jobs, key, dev, self.remote_path.clone());
        }
    }

    fn list_local(&mut self, jobs: &Jobs, key: &DeviceKey, path: PathBuf) {
        self.local_fresh |= path != self.local_path;
        self.local_edit = path.display().to_string();
        self.local_path = path.clone();
        self.local.loading_since = Some(Instant::now());
        ops::list_local(jobs, key.clone(), path, ListTo::Files);
    }

    fn list_remote(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: Vec<u8>) {
        self.remote_fresh |= path != self.remote_path;
        self.remote_edit = String::from_utf8_lossy(&path).into_owned();
        self.remote_path = path.clone();
        self.remote.loading_since = Some(Instant::now());
        ops::list_remote(jobs, key.clone(), dev.clone(), path, ListTo::Files);
    }

    /// Goes to a folder of this computer (kept in the history).
    fn go_local(&mut self, jobs: &Jobs, key: &DeviceKey, path: PathBuf) {
        if path != self.local_path {
            self.hist_local.back.push(self.local_path.clone());
            self.hist_local.fwd.clear();
        }
        self.list_local(jobs, key, path);
    }

    /// Goes to a folder of the phone (kept in the history).
    fn go_remote(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: Vec<u8>) {
        if path != self.remote_path {
            self.hist_remote.back.push(self.remote_path.clone());
            self.hist_remote.fwd.clear();
        }
        self.list_remote(jobs, key, dev, path);
    }

    fn back(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        match side {
            Side::Pc => {
                if let Some(p) = self.hist_local.back.pop() {
                    self.hist_local.fwd.push(self.local_path.clone());
                    self.list_local(jobs, key, p);
                }
            }
            Side::Phone => {
                if let Some(p) = self.hist_remote.back.pop() {
                    self.hist_remote.fwd.push(self.remote_path.clone());
                    self.list_remote(jobs, key, dev, p);
                }
            }
        }
    }

    fn forward(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        match side {
            Side::Pc => {
                if let Some(p) = self.hist_local.fwd.pop() {
                    self.hist_local.back.push(self.local_path.clone());
                    self.list_local(jobs, key, p);
                }
            }
            Side::Phone => {
                if let Some(p) = self.hist_remote.fwd.pop() {
                    self.hist_remote.back.push(self.remote_path.clone());
                    self.list_remote(jobs, key, dev, p);
                }
            }
        }
    }

    fn up(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        match side {
            Side::Pc => {
                if let Some(p) = self.local_path.parent() {
                    self.go_local(jobs, key, p.to_path_buf());
                }
            }
            Side::Phone => {
                let up = files::parent(&self.remote_path);
                self.go_remote(jobs, key, dev, up);
            }
        }
    }

    fn refresh(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        match side {
            Side::Pc => self.list_local(jobs, key, self.local_path.clone()),
            Side::Phone => self.list_remote(jobs, key, dev, self.remote_path.clone()),
        }
    }

    pub fn refresh_both(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>) {
        if !self.started {
            return;
        }
        self.list_local(jobs, key, self.local_path.clone());
        if let Some(d) = dev {
            self.list_remote(jobs, key, d, self.remote_path.clone());
        }
    }

    pub fn local_listed(&mut self, path: PathBuf, result: Result<Vec<LocalEntry>, String>) {
        if path != self.local_path {
            return; // an older request
        }
        self.local.loading_since = None;
        match result {
            Ok(items) => {
                // (the same folder again: what was selected stays so)
                if self.local.items.is_empty() || self.local_fresh {
                    self.local.set_items(items);
                } else {
                    self.local.refresh_items(items);
                }
                self.local_fresh = false;
                self.local.error = None;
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
                // (the same folder again: what was selected stays so)
                if self.remote.items.is_empty() || self.remote_fresh {
                    self.remote.set_items(items);
                } else {
                    self.remote.refresh_items(items);
                }
                self.remote_fresh = false;
                self.remote.error = None;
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
        match self.transfers.iter_mut().find(|t| t.id == id) {
            Some(t) => {
                // (errors per file: the list is open at once)
                t.open = matches!(&result, Ok(r) if r.failed() > 0);
                t.result = Some(result);
            }
            None => return,
        }
        self.refresh_both(jobs, key, dev);
    }

    pub fn cancel_all(&mut self) {
        for t in &self.transfers {
            if t.result.is_none() {
                t.cancel.cancel();
            }
        }
        if let Some(p) = &self.props {
            p.cancel.cancel();
        }
    }

    fn new_row(&mut self, label: String) -> (u64, Cancel) {
        let id = self.next_id;
        self.next_id += 1;
        let cancel = Cancel::new();
        self.transfers.push(TransferRow {
            id,
            label,
            progress: Progress::default(),
            cancel: cancel.clone(),
            result: None,
            open: false,
        });
        (id, cancel)
    }

    /// Starts a copy or move as a job of its own (a move across the cable
    /// comes here only after its question: `identity` the phone asked
    /// about).
    pub fn start_job(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
        job: FileJob,
        identity: Option<buddy_device::identity::Identity>,
    ) {
        let (id, cancel) = self.new_row(job.label());
        ops::file_job(jobs, key.clone(), dev.cloned(), id, job, identity, cancel);
    }

    /// A copy or move asked for: started, or (a move across the cable)
    /// asked first.
    fn run_job(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        job: FileJob,
        ask: &mut AskOut,
    ) {
        if job.count() == 0 {
            return;
        }
        if job.moving && job.crosses() {
            let names = match &job.srcs {
                Srcs::Pc(v) => v.iter().take(5).map(|p| p.display().to_string()).collect(),
                Srcs::Phone(v) => v
                    .iter()
                    .take(5)
                    .map(|p| show_bytes(p, 80))
                    .collect::<Vec<_>>(),
            };
            let mut list = names.join("\n");
            if job.count() > 5 {
                list.push_str(&format!("\n… and {} more", job.count() - 5));
            }
            let (from, to) = match job.dest {
                Dest::Phone(_) => ("this computer", "the phone"),
                Dest::Pc(_) => ("the phone", "this computer"),
            };
            *ask = Some((
                "Move".into(),
                format!(
                    "Move {} item(s) from {from} to {to}? Each file is copied and checked first (size, and SHA-256 when cheap); only then is it removed from {from}. If anything fails, everything is kept on {from}.\n\n{list}",
                    job.count()
                ),
                "Move".into(),
                AskAction::Move(job),
            ));
            return;
        }
        let phone = (matches!(job.srcs, Srcs::Phone(_)) || matches!(job.dest, Dest::Phone(_)))
            .then_some(dev);
        self.start_job(jobs, key, phone, job, None);
    }

    /// Files from the desktop (dropped on the window): to the phone's folder.
    pub fn push_paths(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, paths: Vec<PathBuf>) {
        let job = FileJob {
            srcs: Srcs::Pc(paths),
            dest: Dest::Phone(self.remote_path.clone()),
            moving: false,
            conflict: self.conflict,
        };
        self.start_job(jobs, key, Some(dev), job, None);
    }

    /// Files from the desktop let go at `pos`: onto the PC pane (or one of
    /// its folders) a copy on this computer; elsewhere to the phone (its
    /// folder, or the folder row under the pointer).
    pub fn os_drop(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        paths: Vec<PathBuf>,
        pos: Option<egui::Pos2>,
    ) {
        let on_pc = pos.is_some_and(|p| self.pc_area.contains(p));
        let row = |rows: &[(egui::Rect, usize)]| {
            pos.and_then(|p| rows.iter().find(|(r, _)| r.contains(p)).map(|(_, i)| *i))
        };
        if on_pc {
            let dest = row(&self.pc_rows)
                .and_then(|i| self.local.items.get(i))
                .filter(|e| e.is_dir)
                .map(|e| e.path.clone())
                .unwrap_or_else(|| self.local_path.clone());
            let job = FileJob {
                srcs: Srcs::Pc(paths),
                dest: Dest::Pc(dest),
                moving: false,
                conflict: self.conflict,
            };
            self.start_job(jobs, key, None, job, None);
        } else {
            let dest = row(&self.phone_rows)
                .and_then(|i| self.remote.items.get(i))
                .filter(|e| e.is_dir())
                .map(|e| files::join(&self.remote_path, &e.name))
                .unwrap_or_else(|| self.remote_path.clone());
            let job = FileJob {
                srcs: Srcs::Pc(paths),
                dest: Dest::Phone(dest),
                moving: false,
                conflict: self.conflict,
            };
            self.start_job(jobs, key, Some(dev), job, None);
        }
    }

    /// The selection of a side as a job's sources.
    fn srcs(&mut self, side: Side) -> Srcs {
        match side {
            Side::Pc => {
                let sel = self.local.selection();
                Srcs::Pc(
                    sel.iter()
                        .filter_map(|&i| self.local.items.get(i))
                        .map(|e| e.path.clone())
                        .collect(),
                )
            }
            Side::Phone => {
                let sel = self.remote.selection();
                Srcs::Phone(
                    sel.iter()
                        .filter_map(|&i| self.remote.items.get(i))
                        .map(|e| files::join(&self.remote_path, &e.name))
                        .collect(),
                )
            }
        }
    }

    fn here(&self, side: Side) -> Dest {
        match side {
            Side::Pc => Dest::Pc(self.local_path.clone()),
            Side::Phone => Dest::Phone(self.remote_path.clone()),
        }
    }

    /// F5 / F6: the focused side's selection to the other pane's folder.
    fn send_other(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        moving: bool,
        ask: &mut AskOut,
    ) {
        let srcs = self.srcs(self.focus);
        let job = FileJob {
            srcs,
            dest: self.here(self.focus.other()),
            moving,
            conflict: self.conflict,
        };
        self.run_job(jobs, key, dev, job, ask);
    }

    /// Ctrl+C / Ctrl+X: the focused side's selection kept for a paste (its
    /// paths also go to the system's clipboard as text).
    fn clip_selection(&mut self, ctx: &egui::Context, side: Side, cut: bool) {
        let srcs = self.srcs(side);
        let text = match &srcs {
            Srcs::Pc(v) if !v.is_empty() => v
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            Srcs::Phone(v) if !v.is_empty() => v
                .iter()
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return,
        };
        ctx.copy_text(text);
        self.clip = Some(Clip { srcs, cut });
    }

    /// Ctrl+V: what was copied or cut into `side`'s folder (or `into`).
    fn paste(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        side: Side,
        into: Option<Dest>,
        ask: &mut AskOut,
    ) {
        let Some(clip) = self.clip.clone() else {
            self.note = Some("Nothing to paste: copy or cut files first (Ctrl+C, Ctrl+X).".into());
            return;
        };
        let job = FileJob {
            srcs: clip.srcs,
            dest: into.unwrap_or_else(|| self.here(side)),
            moving: clip.cut,
            conflict: self.conflict,
        };
        if clip.cut {
            // (a cut is pasted once)
            self.clip = None;
        }
        self.run_job(jobs, key, dev, job, ask);
    }

    fn delete(&mut self, side: Side, ask: &mut AskOut) {
        match side {
            Side::Phone => {
                if !self.remote.selected.is_empty() {
                    self.ask_delete(ask);
                }
            }
            Side::Pc => {
                if let Srcs::Pc(v) = self.srcs(Side::Pc)
                    && !v.is_empty()
                {
                    self.ask_local_delete = Some(v);
                }
            }
        }
    }

    fn start_rename(&mut self, side: Side) {
        match side {
            Side::Phone => {
                if self.remote.selected.len() == 1
                    && let Some(e) = self
                        .remote
                        .selected
                        .first()
                        .and_then(|&i| self.remote.items.get(i))
                {
                    self.rename = Some((
                        side,
                        Target::Phone(files::join(&self.remote_path, &e.name), 0),
                        String::from_utf8_lossy(&e.name).into_owned(),
                    ));
                }
            }
            Side::Pc => {
                if self.local.selected.len() == 1
                    && let Some(e) = self
                        .local
                        .selected
                        .first()
                        .and_then(|&i| self.local.items.get(i))
                {
                    self.rename = Some((side, Target::Pc(e.path.clone()), e.name.clone()));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        ask: &mut AskOut,
        phones: &Phones,
        out: &mut Vec<FilesOut>,
    ) {
        self.keys(ui, jobs, key, dev, ask);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Copy to phone →")
                .on_hover_text("F5 with the PC side focused")
                .clicked()
            {
                self.focus = Side::Pc;
                self.send_other(jobs, key, dev, false, ask);
            }
            if ui
                .button("← Save to PC")
                .on_hover_text("F5 with the phone side focused")
                .clicked()
            {
                self.focus = Side::Phone;
                self.send_other(jobs, key, dev, false, ask);
            }
            if ui
                .button("Move to other side")
                .on_hover_text("F6: the focused side's selection, copied, checked, then removed")
                .clicked()
            {
                self.send_other(jobs, key, dev, true, ask);
            }
            ui.separator();
            if ui.button("New folder").on_hover_text("F7").clicked() {
                self.new_folder = Some((self.focus, String::new()));
            }
            let one = match self.focus {
                Side::Pc => self.local.selected.len() == 1,
                Side::Phone => self.remote.selected.len() == 1,
            };
            if ui
                .add_enabled(one, egui::Button::new("Rename"))
                .on_hover_text("F2")
                .clicked()
            {
                self.start_rename(self.focus);
            }
            let any = match self.focus {
                Side::Pc => !self.local.selected.is_empty(),
                Side::Phone => !self.remote.selected.is_empty(),
            };
            if ui
                .add_enabled(any, egui::Button::new("Delete…"))
                .on_hover_text("Del or F8")
                .clicked()
            {
                self.delete(self.focus, ask);
            }
            ui.separator();
            ui.label("If it exists:");
            ui.selectable_value(&mut self.conflict, Conflict::Skip, "skip");
            ui.selectable_value(&mut self.conflict, Conflict::Overwrite, "overwrite");
            ui.selectable_value(&mut self.conflict, Conflict::Rename, "rename")
                .on_hover_text("Keep both: the copy gets a free name, as \"a (2).txt\"");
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
            ui.checkbox(&mut self.show_hidden, "Hidden files")
                .on_hover_text("Names that start with a dot");
        });
        self.local.show_hidden = self.show_hidden;
        self.remote.show_hidden = self.show_hidden;
        self.sync_dialog(ui, jobs, key, dev);
        self.preview_tick(jobs, key, dev);
        self.small_dialogs(ui, jobs, key, dev);
        if let Some(n) = self.note.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(n).color(crate::theme::palette(ui.ctx()).warn));
                if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                    self.note = None;
                }
            });
        }
        let transfers_h = if self.transfers.is_empty() {
            0.0
        } else {
            110.0
        };
        let preview_h = if self.preview_on { 210.0 } else { 0.0 };
        let h = (ui.available_height() - transfers_h - preview_h).max(160.0);
        self.hint = None;
        ui.columns(2, |cols| {
            cols[0].set_min_height(h);
            cols[1].set_min_height(h);
            self.side_ui(&mut cols[0], jobs, key, dev, h, Side::Pc, ask, phones, out);
            self.side_ui(
                &mut cols[1],
                jobs,
                key,
                dev,
                h,
                Side::Phone,
                ask,
                phones,
                out,
            );
        });
        if self.preview_on {
            self.preview_area(ui);
        }
        self.transfer_list(ui);
        self.props_window(ui.ctx());
        self.local_delete_dialog(ui.ctx(), jobs, key);
    }

    /// Selects one row (the phone's side or this computer's), as a click.
    pub fn select(&mut self, phone: bool, i: usize) {
        if phone {
            self.focus = Side::Phone;
            self.remote.click(i, Modifiers::NONE);
        } else {
            self.focus = Side::Pc;
            self.local.click(i, Modifiers::NONE);
        }
    }

    /// Goes to a folder on the phone (as the path bar).
    pub fn open_phone_folder(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: &[u8]) {
        self.go_remote(jobs, key, dev, path.to_vec());
    }

    /// The two tables' areas the last frame (this computer's, the phone's).
    pub fn pane_rects(&self) -> (egui::Rect, egui::Rect) {
        (self.pc_area, self.phone_area)
    }

    /// Goes to a folder of this computer (as the path bar).
    pub fn open_pc_folder(&mut self, jobs: &Jobs, key: &DeviceKey, path: &Path) {
        self.go_local(jobs, key, path.to_path_buf());
    }

    /// The single file selected on the focused side.
    fn selected_file(&self) -> Option<Target> {
        match self.focus {
            Side::Phone if self.remote.selected.len() == 1 => {
                let e = self.remote.items.get(*self.remote.selected.first()?)?;
                (e.stat.is_file())
                    .then(|| Target::Phone(files::join(&self.remote_path, &e.name), e.stat.size))
            }
            Side::Pc if self.local.selected.len() == 1 => {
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
            ui_repaint(jobs);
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
            let (id, cancel) = self.new_row(format!(
                "Sync {} ↔ {}",
                self.local_path.display(),
                show_bytes(&self.remote_path, 60)
            ));
            ops::sync_run(jobs, key.clone(), dev.clone(), id, plan, cancel);
            close = true;
        }
        if close {
            self.sync = None;
        }
    }

    /// The keyboard, when no text field has it: on the focused side.
    fn keys(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, ask: &mut AskOut) {
        // (typing in a field, or a question open: its keys are its own)
        if ui.memory(|m| m.focused().is_some() || m.top_modal_layer().is_some())
            || self.new_folder.is_some()
            || self.rename.is_some()
            || self.ask_local_delete.is_some()
        {
            return;
        }
        // (the clipboard's keys come as Copy/Cut/Paste from the window,
        // or as keys)
        let (copy, cut, paste) = ui.input(|i| {
            let mut c = (false, false, false);
            for e in &i.events {
                match e {
                    egui::Event::Copy => c.0 = true,
                    egui::Event::Cut => c.1 = true,
                    egui::Event::Paste(_) | egui::Event::PasteImage(_) => c.2 = true,
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.command_only() => match key {
                        Key::C => c.0 = true,
                        Key::X => c.1 = true,
                        Key::V => c.2 = true,
                        _ => {}
                    },
                    _ => {}
                }
            }
            c
        });
        let side = self.focus;
        if copy {
            self.clip_selection(ui.ctx(), side, false);
        }
        if cut {
            self.clip_selection(ui.ctx(), side, true);
        }
        if paste {
            self.paste(jobs, key, dev, side, None, ask);
        }
        let k = |key: Key, m: Modifiers| ui.input_mut(|i| i.consume_key(m, key));
        let shift = ui.input(|i| i.modifiers.shift);
        let m = if shift {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        if k(Key::F5, Modifiers::NONE) {
            self.send_other(jobs, key, dev, false, ask);
        }
        if k(Key::F6, Modifiers::NONE) {
            self.send_other(jobs, key, dev, true, ask);
        }
        if k(Key::F7, Modifiers::NONE) {
            self.new_folder = Some((side, String::new()));
        }
        if k(Key::F2, Modifiers::NONE) {
            self.start_rename(side);
        }
        if k(Key::F8, Modifiers::NONE) || k(Key::Delete, Modifiers::NONE) {
            self.delete(side, ask);
        }
        if k(Key::A, Modifiers::COMMAND) {
            match side {
                Side::Pc => self.local.select_all(),
                Side::Phone => self.remote.select_all(),
            }
        }
        if k(Key::R, Modifiers::COMMAND) {
            self.refresh(jobs, key, dev, side);
        }
        if k(Key::ArrowLeft, Modifiers::ALT) {
            self.back(jobs, key, dev, side);
        }
        if k(Key::ArrowRight, Modifiers::ALT) {
            self.forward(jobs, key, dev, side);
        }
        if k(Key::ArrowUp, Modifiers::ALT) || k(Key::Backspace, Modifiers::NONE) {
            self.up(jobs, key, dev, side);
        }
        let page = match side {
            Side::Pc => self.local.page(),
            Side::Phone => self.remote.page(),
        };
        for (key_, delta) in [
            (Key::ArrowDown, 1),
            (Key::ArrowUp, -1),
            (Key::PageDown, page),
            (Key::PageUp, -page),
            (Key::End, isize::MAX / 4),
            (Key::Home, -(isize::MAX / 4)),
        ] {
            if k(key_, m) {
                match side {
                    Side::Pc => self.local.step(delta, shift),
                    Side::Phone => self.remote.step(delta, shift),
                }
            }
        }
        // switching sides: Ctrl+Left / Ctrl+Right
        if k(Key::ArrowLeft, Modifiers::COMMAND) {
            self.focus = Side::Pc;
        }
        if k(Key::ArrowRight, Modifiers::COMMAND) {
            self.focus = Side::Phone;
        }
        if k(Key::Enter, Modifiers::NONE) {
            let item = match side {
                Side::Pc => self.local.cursor,
                Side::Phone => self.remote.cursor,
            };
            if let Some(i) = item {
                self.open(jobs, key, dev, side, i);
            }
        }
    }

    /// A double click or Enter: a folder opened, a file previewed.
    fn open(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side, i: usize) {
        match side {
            Side::Pc => {
                let Some(e) = self.local.items.get(i) else {
                    return;
                };
                if e.is_dir {
                    let p = e.path.clone();
                    self.go_local(jobs, key, p);
                } else {
                    self.focus = Side::Pc;
                    self.local.click(i, Modifiers::NONE);
                    self.preview_on = true;
                    self.preview_target = None;
                }
            }
            Side::Phone => {
                let Some(e) = self.remote.items.get(i) else {
                    return;
                };
                if e.is_dir() {
                    let p = files::join(&self.remote_path, &e.name);
                    self.go_remote(jobs, key, dev, p);
                } else {
                    self.focus = Side::Phone;
                    self.remote.click(i, Modifiers::NONE);
                    self.preview_on = true;
                    self.preview_target = None;
                }
            }
        }
    }

    fn ask_delete(&mut self, ask: &mut AskOut) {
        let Srcs::Phone(paths) = self.srcs(Side::Phone) else {
            return;
        };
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

    /// The question before files of this computer are deleted (Cancel first).
    fn local_delete_dialog(&mut self, ctx: &egui::Context, jobs: &Jobs, key: &DeviceKey) {
        let Some(paths) = &self.ask_local_delete else {
            return;
        };
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::unique("files-local-delete")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading("Delete on this computer");
            let mut names: Vec<String> =
                paths.iter().take(5).map(|p| p.display().to_string()).collect();
            if paths.len() > 5 {
                names.push(format!("… and {} more", paths.len() - 5));
            }
            ui.label(format!(
                "Delete {} item(s) on this computer, folders with everything in them? They do not go to the trash: this cannot be undone.\n\n{}",
                paths.len(),
                names.join("\n")
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel");
                if ui.memory(|m| m.focused().is_none()) {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    answer = Some(false);
                }
                let pal = crate::theme::palette(ui.ctx());
                if ui
                    .button(RichText::new("Delete").color(pal.danger))
                    .clicked()
                {
                    answer = Some(true);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                let paths = self.ask_local_delete.take().unwrap_or_default();
                ops::delete_local(jobs, key.clone(), paths);
            }
            Some(false) => self.ask_local_delete = None,
            None => {}
        }
    }

    /// The delete on this computer answered yes (as its button; the tests).
    pub fn local_delete_yes(&mut self, jobs: &Jobs, key: &DeviceKey) {
        if let Some(paths) = self.ask_local_delete.take() {
            ops::delete_local(jobs, key.clone(), paths);
        }
    }

    fn small_dialogs(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if let Some((side, name)) = &mut self.new_folder {
            let side = *side;
            let mut done = None;
            ui.horizontal(|ui| {
                let l = ui.label(if side == Side::Phone {
                    "New folder on the phone:"
                } else {
                    "New folder here:"
                });
                let r = ui.text_edit_singleline(name).labelled_by(l.id);
                // (Enter first: a focus asked for again would hide its end)
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if !enter && !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                if enter || ui.button("Make").clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    done = Some(false);
                }
            });
            if let Some(ok) = done {
                let name = std::mem::take(name);
                self.new_folder = None;
                let problem = ok.then(|| name_problem(&name, side)).flatten();
                if let Some(p) = problem {
                    self.note = Some(format!("Not made: {p}."));
                } else if ok {
                    match side {
                        Side::Phone => ops::change(
                            jobs,
                            key.clone(),
                            dev.clone(),
                            Pane::Files,
                            ops::Change::Mkdir(files::join(&self.remote_path, name.as_bytes())),
                        ),
                        Side::Pc => ops::change(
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
        if let Some((side, from, name)) = &mut self.rename {
            let side = *side;
            let mut done = None;
            ui.horizontal(|ui| {
                let l = ui.label("New name:");
                let r = ui.text_edit_singleline(name).labelled_by(l.id);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if !enter && !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                if enter || ui.button("Rename").clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    done = Some(false);
                }
            });
            if let Some(ok) = done {
                let (from, name) = (from.clone(), std::mem::take(name));
                self.rename = None;
                let problem = ok.then(|| name_problem(&name, side)).flatten();
                if let Some(p) = problem {
                    self.note = Some(format!("Not renamed: {p}."));
                } else if ok {
                    let change = match from {
                        Target::Phone(from, _) => {
                            let to = files::join(&files::parent(&from), name.as_bytes());
                            ops::Change::Rename { from, to }
                        }
                        Target::Pc(from) => {
                            let to = from.with_file_name(&name);
                            ops::Change::RenameLocal { from, to }
                        }
                    };
                    ops::change(jobs, key.clone(), dev.clone(), Pane::Files, change);
                }
            }
        }
    }

    /// The path as buttons: a click goes there.
    fn breadcrumb(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        let mut go: Option<Dest> = None;
        egui::ScrollArea::horizontal()
            .id_salt(match side {
                Side::Pc => "crumbs-pc",
                Side::Phone => "crumbs-phone",
            })
            .max_height(ui.spacing().interact_size.y + 4.0)
            .stick_to_right(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    match side {
                        Side::Pc => {
                            let mut acc = PathBuf::new();
                            for c in self.local_path.components() {
                                acc.push(c);
                                let label = match c {
                                    std::path::Component::RootDir => "/".to_owned(),
                                    c => c.as_os_str().to_string_lossy().into_owned(),
                                };
                                if ui.small_button(label).clicked() {
                                    go = Some(Dest::Pc(acc.clone()));
                                }
                            }
                        }
                        Side::Phone => {
                            if ui.small_button("/").clicked() {
                                go = Some(Dest::Phone(b"/".to_vec()));
                            }
                            let mut acc = Vec::new();
                            for part in self
                                .remote_path
                                .split(|&c| c == b'/')
                                .filter(|p| !p.is_empty())
                            {
                                acc.push(b'/');
                                acc.extend_from_slice(part);
                                if ui.small_button(show_bytes(part, 60)).clicked() {
                                    go = Some(Dest::Phone(acc.clone()));
                                }
                            }
                        }
                    }
                });
            });
        match go {
            Some(Dest::Pc(p)) => self.go_local(jobs, key, p),
            Some(Dest::Phone(p)) => self.go_remote(jobs, key, dev, p),
            None => {}
        }
    }

    /// One pane: its header, path, table and status line.
    #[allow(clippy::too_many_arguments)]
    fn side_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        h: f32,
        side: Side,
        ask: &mut AskOut,
        phones: &Phones,
        out: &mut Vec<FilesOut>,
    ) {
        let pal = crate::theme::palette(ui.ctx());
        let focused = self.focus == side;
        ui.horizontal(|ui| {
            let title = match side {
                Side::Pc => "This computer",
                Side::Phone => "Phone",
            };
            if focused {
                ui.label(RichText::new(title).strong().color(pal.accent));
            } else {
                ui.strong(title);
            }
            delayed_spinner(
                ui,
                match side {
                    Side::Pc => self.local.loading_since,
                    Side::Phone => self.remote.loading_since,
                },
            );
        });
        ui.horizontal(|ui| {
            let (can_back, can_fwd) = match side {
                Side::Pc => (
                    !self.hist_local.back.is_empty(),
                    !self.hist_local.fwd.is_empty(),
                ),
                Side::Phone => (
                    !self.hist_remote.back.is_empty(),
                    !self.hist_remote.fwd.is_empty(),
                ),
            };
            if ui
                .add_enabled(can_back, egui::Button::new("⏴"))
                .on_hover_text("Back (Alt+Left)")
                .clicked()
            {
                self.back(jobs, key, dev, side);
            }
            if ui
                .add_enabled(can_fwd, egui::Button::new("⏵"))
                .on_hover_text("Forward (Alt+Right)")
                .clicked()
            {
                self.forward(jobs, key, dev, side);
            }
            if ui.button("⬆").on_hover_text("Up (Backspace)").clicked() {
                self.up(jobs, key, dev, side);
            }
            if ui.button("⟳").on_hover_text("Refresh (Ctrl+R)").clicked() {
                self.refresh(jobs, key, dev, side);
            }
            self.breadcrumb(ui, jobs, key, dev, side);
        });
        ui.horizontal(|ui| {
            let filter_w = 100.0;
            let path_w = (ui.available_width() - filter_w - 60.0).max(80.0);
            match side {
                Side::Pc => {
                    let r = ui
                        .add(egui::TextEdit::singleline(&mut self.local_edit).desired_width(path_w))
                        .on_hover_text("This computer's folder (Enter to go there)");
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        self.go_local(jobs, key, PathBuf::from(self.local_edit.clone()));
                    }
                    let l = ui.label("Filter:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.local.filter)
                            .hint_text("name")
                            .desired_width(filter_w),
                    )
                    .labelled_by(l.id)
                    .on_hover_text("Show only names with this in them");
                }
                Side::Phone => {
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.remote_edit).desired_width(path_w),
                        )
                        .on_hover_text("The phone's folder (Enter to go there)");
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let p = self.remote_edit.clone().into_bytes();
                        if p.starts_with(b"/") {
                            self.go_remote(jobs, key, dev, p);
                        }
                    }
                    let l = ui.label("Filter:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.remote.filter)
                            .hint_text("name")
                            .desired_width(filter_w),
                    )
                    .labelled_by(l.id)
                    .on_hover_text("Show only names with this in them");
                }
            }
        });
        if side == Side::Phone {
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
        }
        let err = match side {
            Side::Pc => self.local.error.clone(),
            Side::Phone => self.remote.error.clone(),
        };
        if let Some(e) = err {
            error_label(ui, &e);
        }
        // the desktop's files held over the window: the pane they would go to
        let os_hover = ui.input(|i| !i.raw.hovered_files.is_empty());
        let table_h = (h - if side == Side::Phone { 120.0 } else { 96.0 }).max(80.0);
        let mut acts: Vec<Act> = Vec::new();
        let clip = self.clip.is_some();
        let several = phones.len() > 1;
        let t: TableOut<DragFiles> = {
            match side {
                Side::Pc => {
                    let mut menu = |ui: &mut Ui, row: Option<filelist::MenuRow>| {
                        menu_ui(ui, side, row, clip, several, phones, &mut acts);
                    };
                    filelist::table(
                        ui,
                        &mut self.local,
                        "pc-rows",
                        table_h,
                        focused,
                        &mut menu,
                        true,
                    )
                }
                Side::Phone => {
                    let mut menu = |ui: &mut Ui, row: Option<filelist::MenuRow>| {
                        menu_ui(ui, side, row, clip, several, phones, &mut acts);
                    };
                    filelist::table(
                        ui,
                        &mut self.remote,
                        "phone-rows",
                        table_h,
                        focused,
                        &mut menu,
                        true,
                    )
                }
            }
        };
        match side {
            Side::Pc => {
                self.pc_area = t.rect;
                self.pc_rows = t.rows.clone();
            }
            Side::Phone => {
                self.phone_area = t.rect;
                self.phone_rows = t.rows.clone();
            }
        }
        if os_hover
            && (side == Side::Phone)
                == !ui
                    .input(|i| i.pointer.hover_pos())
                    .is_some_and(|p| self.pc_area.contains(p))
        {
            ui.painter().rect_stroke(
                t.rect,
                3.0,
                egui::Stroke::new(2.0, pal.accent),
                egui::StrokeKind::Inside,
            );
            self.hint = Some(match side {
                Side::Pc => "Let go: copied into this folder".into(),
                Side::Phone => "Let go: copied to the phone".into(),
            });
        }
        if t.clicked {
            self.focus = side;
        }
        if let Some(i) = t.open {
            self.open(jobs, key, dev, side, i);
        }
        if t.drag_from.is_some() {
            self.focus = side;
            let payload = match self.srcs(side) {
                Srcs::Pc(pc) => DragFiles {
                    from: Side::Pc,
                    pc,
                    phone: Vec::new(),
                },
                Srcs::Phone(phone) => DragFiles {
                    from: Side::Phone,
                    pc: Vec::new(),
                    phone,
                },
            };
            egui::DragAndDrop::set_payload(ui.ctx(), payload);
        }
        if let Some(hover) = t.drop_hover
            && let Some(p) = egui::DragAndDrop::payload::<DragFiles>(ui.ctx())
        {
            let m = ui.input(|i| i.modifiers);
            let moving = drop_moves(p.from, side, m);
            self.hint = Some(format!(
                "Let go: {} {} (Ctrl: copy, Shift: move)",
                if moving { "moved" } else { "copied" },
                if hover.is_some() {
                    "into this folder"
                } else {
                    "here"
                }
            ));
        }
        if let Some((row, p, m)) = t.dropped {
            self.dropped(jobs, key, dev, side, row, &p, m, ask);
        }
        for a in acts {
            self.act(ui.ctx(), jobs, key, dev, side, a, ask, out);
        }
        // the status line: what is shown and selected
        let (shown, all, sel, bytes) = match side {
            Side::Pc => self.local.stats(),
            Side::Phone => self.remote.stats(),
        };
        ui.horizontal(|ui| {
            let mut t = if shown == all {
                format!("{all} items")
            } else {
                format!("{shown} of {all} items")
            };
            if sel > 0 {
                t.push_str(&format!(" · {sel} selected"));
                if bytes > 0 {
                    t.push_str(&format!(" ({})", human_bytes(bytes)));
                }
            }
            ui.label(RichText::new(t).weak());
            if let Some(h) = &self.hint
                && focused_hint(side, h)
            {
                ui.label(RichText::new(h).color(pal.accent));
            }
        });
    }

    /// Something let go on `side` (a folder's row, or the free space).
    #[allow(clippy::too_many_arguments)]
    fn dropped(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        side: Side,
        row: Option<usize>,
        p: &DragFiles,
        m: Modifiers,
        ask: &mut AskOut,
    ) {
        let dest = match (side, row) {
            (Side::Pc, Some(i)) => match self.local.items.get(i) {
                Some(e) if e.is_dir => Dest::Pc(e.path.clone()),
                _ => return,
            },
            (Side::Phone, Some(i)) => match self.remote.items.get(i) {
                Some(e) if e.is_dir() => Dest::Phone(files::join(&self.remote_path, &e.name)),
                _ => return,
            },
            (s, None) => self.here(s),
        };
        let srcs = match p.from {
            Side::Pc => Srcs::Pc(p.pc.clone()),
            Side::Phone => Srcs::Phone(p.phone.clone()),
        };
        // (onto itself, or into its own folder: nothing)
        let into_self = match (&srcs, &dest) {
            (Srcs::Pc(v), Dest::Pc(d)) => v.iter().any(|s| d.starts_with(s)),
            (Srcs::Phone(v), Dest::Phone(d)) => {
                v.iter().any(|s| buddy_device::fileops::into_itself(s, d))
            }
            _ => false,
        };
        if into_self {
            self.note = Some("A folder can't go into itself: nothing was done.".into());
            return;
        }
        let same_folder = match (&srcs, &dest) {
            (Srcs::Pc(v), Dest::Pc(d)) => v.iter().all(|s| s.parent() == Some(d.as_path())),
            (Srcs::Phone(v), Dest::Phone(d)) => v.iter().all(|s| files::parent(s) == *d),
            _ => false,
        };
        let moving = drop_moves(p.from, side, m);
        if same_folder && moving {
            return;
        }
        self.focus = side;
        let job = FileJob {
            srcs,
            dest,
            moving,
            conflict: self.conflict,
        };
        self.run_job(jobs, key, dev, job, ask);
    }

    /// A right click's choice.
    #[allow(clippy::too_many_arguments)]
    fn act(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        side: Side,
        a: Act,
        ask: &mut AskOut,
        out: &mut Vec<FilesOut>,
    ) {
        self.focus = side;
        match a {
            Act::Open(i) => self.open(jobs, key, dev, side, i),
            Act::Copy => self.clip_selection(ctx, side, false),
            Act::Cut => self.clip_selection(ctx, side, true),
            Act::Paste(into) => {
                let into = into.and_then(|i| self.folder_dest(side, i));
                self.paste(jobs, key, dev, side, into, ask);
            }
            Act::ToOther(moving) => self.send_other(jobs, key, dev, moving, ask),
            Act::Rename => self.start_rename(side),
            Act::Delete => self.delete(side, ask),
            Act::NewFolder => self.new_folder = Some((side, String::new())),
            Act::Refresh => self.refresh(jobs, key, dev, side),
            Act::SelectAll => match side {
                Side::Pc => self.local.select_all(),
                Side::Phone => self.remote.select_all(),
            },
            Act::Properties(i) => self.properties(jobs, key, dev, side, i),
            Act::CopyPath(i) => {
                let p = match side {
                    Side::Pc => self
                        .local
                        .items
                        .get(i)
                        .map(|e| e.path.display().to_string()),
                    Side::Phone => self.remote.items.get(i).map(|e| {
                        String::from_utf8_lossy(&files::join(&self.remote_path, &e.name))
                            .into_owned()
                    }),
                };
                if let Some(p) = p {
                    ctx.copy_text(p);
                }
            }
            Act::Install(target, i) => {
                let src = self.apks(side, i);
                if let Some(src) = src {
                    let target = target.unwrap_or_else(|| key.clone());
                    // (another phone's install takes the APKs from this one)
                    let src = match src {
                        ApkSource::Phone { paths, .. } if target != *key => ApkSource::Phone {
                            paths,
                            from: Some(dev.clone()),
                        },
                        s => s,
                    };
                    out.push(FilesOut::Install { target, src });
                }
            }
        }
    }

    fn folder_dest(&self, side: Side, i: usize) -> Option<Dest> {
        match side {
            Side::Pc => self
                .local
                .items
                .get(i)
                .filter(|e| e.is_dir)
                .map(|e| Dest::Pc(e.path.clone())),
            Side::Phone => self
                .remote
                .items
                .get(i)
                .filter(|e| e.is_dir())
                .map(|e| Dest::Phone(files::join(&self.remote_path, &e.name))),
        }
    }

    /// The APKs a right click on row `i` installs: the selected APKs (a
    /// base and its splits), or a folder's (the worker lists them).
    fn apks(&mut self, side: Side, i: usize) -> Option<ApkSource> {
        // a folder: the APKs in it (listed by the worker)
        match side {
            Side::Pc => {
                if let Some(e) = self.local.items.get(i).filter(|e| e.is_dir) {
                    return Some(ApkSource::Pc(vec![e.path.clone()]));
                }
            }
            Side::Phone => {
                if let Some(e) = self.remote.items.get(i).filter(|e| e.is_dir()) {
                    return Some(ApkSource::Phone {
                        paths: vec![files::join(&self.remote_path, &e.name)],
                        from: None,
                    });
                }
            }
        }
        match side {
            Side::Pc => {
                let sel = self.local.selection();
                let pick: Vec<PathBuf> = sel
                    .iter()
                    .chain(std::iter::once(&i))
                    .filter_map(|&k| self.local.items.get(k))
                    .filter(|e| !e.is_dir && filelist::is_apk(e.name.as_bytes()))
                    .map(|e| e.path.clone())
                    .fold(Vec::new(), |mut v, p| {
                        if !v.contains(&p) {
                            v.push(p);
                        }
                        v
                    });
                (!pick.is_empty()).then_some(ApkSource::Pc(pick))
            }
            Side::Phone => {
                let sel = self.remote.selection();
                let mut pick: Vec<Vec<u8>> = Vec::new();
                for &k in sel.iter().chain(std::iter::once(&i)) {
                    if let Some(e) = self.remote.items.get(k)
                        && !e.is_dir()
                        && filelist::is_apk(&e.name)
                    {
                        let p = files::join(&self.remote_path, &e.name);
                        if !pick.contains(&p) {
                            pick.push(p);
                        }
                    }
                }
                (!pick.is_empty()).then_some(ApkSource::Phone {
                    paths: pick,
                    from: None,
                })
            }
        }
    }

    /// The Properties window for row `i` (a folder's size counted by a worker).
    fn properties(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side, i: usize) {
        if let Some(p) = self.props.take() {
            p.cancel.cancel();
        }
        let id = self.next_id;
        self.next_id += 1;
        let cancel = Cancel::new();
        let (props, place) = match side {
            Side::Pc => {
                let Some(e) = self.local.items.get(i) else {
                    return;
                };
                (
                    Props {
                        id,
                        name: e.name.clone(),
                        path: e.path.display().to_string(),
                        kind: filelist::kind_of(e.name.as_bytes(), e.is_dir),
                        dir: e.is_dir,
                        size: e.size,
                        mode: e.mode,
                        mtime: Entry::mtime(e),
                        link: e.link,
                        since: e.is_dir.then(Instant::now),
                        total: None,
                        cancel: cancel.clone(),
                    },
                    ops::Place::Pc(e.path.clone()),
                )
            }
            Side::Phone => {
                let Some(e) = self.remote.items.get(i) else {
                    return;
                };
                let path = files::join(&self.remote_path, &e.name);
                (
                    Props {
                        id,
                        name: show_bytes(&e.name, 300),
                        path: show_bytes(&path, 400),
                        kind: filelist::kind_of(&e.name, e.is_dir()),
                        dir: e.is_dir(),
                        size: e.stat.size,
                        mode: Some(e.stat.mode),
                        mtime: e.stat.mtime,
                        link: e.stat.is_symlink(),
                        since: e.is_dir().then(Instant::now),
                        total: None,
                        cancel: cancel.clone(),
                    },
                    ops::Place::Phone(dev.clone(), path),
                )
            }
        };
        if props.dir {
            ops::folder_size(jobs, key.clone(), id, place, cancel);
        }
        self.props = Some(props);
    }

    /// A folder's size counted (Properties).
    pub fn folder_sized(&mut self, id: u64, result: Result<Size, String>) {
        if let Some(p) = &mut self.props
            && p.id == id
        {
            p.since = None;
            p.total = Some(result);
        }
    }

    fn props_window(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.props else { return };
        let mut open = true;
        egui::Window::new("Properties")
            .id(egui::Id::unique("files-props"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("props-grid").num_columns(2).show(ui, |ui| {
                    ui.label("Name");
                    ui.label(&p.name);
                    ui.end_row();
                    ui.label("Where");
                    ui.label(RichText::new(&p.path).monospace());
                    ui.end_row();
                    ui.label("Type");
                    ui.label(if p.dir {
                        "folder".to_owned()
                    } else if p.link {
                        "link".to_owned()
                    } else if p.kind.is_empty() {
                        "file".to_owned()
                    } else {
                        format!("{} file", p.kind)
                    });
                    ui.end_row();
                    ui.label("Size");
                    if p.dir {
                        ui.horizontal(|ui| match &p.total {
                            None => {
                                ui.label(RichText::new("counting…").weak());
                                delayed_spinner(ui, p.since);
                            }
                            Some(Ok(s)) => {
                                ui.label(format!(
                                    "{} ({} bytes) in {} files, {} folders",
                                    human_bytes(s.bytes),
                                    s.bytes,
                                    s.files,
                                    s.folders
                                ));
                            }
                            Some(Err(e)) => error_label(ui, e),
                        });
                    } else {
                        ui.label(format!("{} ({} bytes)", human_bytes(p.size), p.size));
                    }
                    ui.end_row();
                    if let Some(m) = p.mode {
                        ui.label("Permissions");
                        ui.label(RichText::new(filelist::perms(m)).monospace());
                        ui.end_row();
                    }
                    ui.label("Changed");
                    ui.label(if p.mtime > 0 {
                        format!("{} UTC", filelist::when(p.mtime))
                    } else {
                        "not known".into()
                    });
                    ui.end_row();
                });
            });
        if !open && let Some(p) = self.props.take() {
            p.cancel.cancel();
        }
    }

    fn transfer_list(&mut self, ui: &mut Ui) {
        if self.transfers.is_empty() {
            return;
        }
        ui.separator();
        let mut dismiss = None;
        let mut toggle = None;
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
                                } else if p.files_total > 0 {
                                    p.files_done as f32 / p.files_total as f32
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
                                let pal = crate::theme::palette(ui.ctx());
                                let mut parts =
                                    vec![format!("{} file(s), {}", r.files, human_bytes(r.bytes))];
                                if r.skipped > 0 {
                                    parts.push(format!("{} skipped (exist)", r.skipped));
                                }
                                if r.renamed > 0 {
                                    parts.push(format!("{} renamed", r.renamed));
                                }
                                if r.hashed > 0 {
                                    parts.push(format!("{} verified by SHA-256", r.hashed));
                                }
                                if r.deleted > 0 {
                                    parts.push(format!("{} source(s) removed", r.deleted));
                                }
                                if r.failed() > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "done with {} error(s): {}",
                                            r.failed(),
                                            parts.join(", ")
                                        ))
                                        .color(pal.error),
                                    );
                                    if ui
                                        .small_button(if t.open {
                                            "Hide errors"
                                        } else {
                                            "Errors…"
                                        })
                                        .clicked()
                                    {
                                        toggle = Some(t.id);
                                    }
                                } else {
                                    ui.label(format!("done: {}", parts.join(", ")));
                                }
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
                    if t.open
                        && let Some(Ok(r)) = &t.result
                    {
                        // the errors per file: what failed and why
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            for e in &r.errors {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(&e.path).monospace().small());
                                    error_label(ui, &e.why);
                                });
                            }
                            if r.errors_more > 0 {
                                ui.label(format!("… and {} more", r.errors_more));
                            }
                        });
                    }
                }
            });
        if let Some(id) = toggle
            && let Some(t) = self.transfers.iter_mut().find(|t| t.id == id)
        {
            t.open = !t.open;
        }
        if let Some(id) = dismiss {
            self.transfers.retain(|t| t.id != id);
        }
    }
}

/// Whether a drop moves (else copies): Ctrl copies, Shift moves; without
/// them a drop inside a pane moves and one across copies.
pub fn drop_moves(from: Side, to: Side, m: Modifiers) -> bool {
    if m.command || m.ctrl {
        false
    } else if m.shift {
        true
    } else {
        from == to
    }
}

/// A frame's wait for the preview's due time.
fn ui_repaint(jobs: &Jobs) {
    jobs.repaint();
}

fn focused_hint(_side: Side, _h: &str) -> bool {
    true
}

/// A right click's choices.
#[derive(Clone, Debug)]
enum Act {
    Open(usize),
    Copy,
    Cut,
    /// Into the folder of this row, or the pane's folder.
    Paste(Option<usize>),
    ToOther(bool),
    Rename,
    Delete,
    NewFolder,
    Refresh,
    SelectAll,
    Properties(usize),
    CopyPath(usize),
    /// On this phone (None) or another; the row clicked.
    Install(Option<DeviceKey>, usize),
}

/// The right click's menu: on a row, or on the free space (`row` None).
#[allow(clippy::too_many_arguments)]
fn menu_ui(
    ui: &mut Ui,
    side: Side,
    row: Option<filelist::MenuRow>,
    clip: bool,
    several: bool,
    phones: &Phones,
    acts: &mut Vec<Act>,
) {
    let mut pick = |ui: &mut Ui, label: &str, hint: &str, act: Act, on: bool| {
        let b = if hint.is_empty() {
            egui::Button::new(label)
        } else {
            egui::Button::new(label).shortcut_text(hint)
        };
        if ui.add_enabled(on, b).clicked() {
            acts.push(act);
            ui.close();
        }
    };
    match row {
        Some(f) => {
            let i = f.item;
            pick(
                ui,
                if f.dir { "Open" } else { "Preview" },
                "Enter",
                Act::Open(i),
                true,
            );
            ui.separator();
            pick(ui, "Copy", "Ctrl+C", Act::Copy, true);
            pick(ui, "Cut", "Ctrl+X", Act::Cut, true);
            pick(
                ui,
                if f.dir { "Paste into folder" } else { "Paste" },
                "Ctrl+V",
                Act::Paste(f.dir.then_some(i)),
                clip,
            );
            pick(
                ui,
                match side {
                    Side::Pc => "Copy to phone",
                    Side::Phone => "Copy to this computer",
                },
                "F5",
                Act::ToOther(false),
                true,
            );
            pick(
                ui,
                match side {
                    Side::Pc => "Move to phone…",
                    Side::Phone => "Move to this computer…",
                },
                "F6",
                Act::ToOther(true),
                true,
            );
            ui.separator();
            pick(ui, "Rename", "F2", Act::Rename, true);
            pick(ui, "Delete…", "Del", Act::Delete, true);
            pick(ui, "New folder", "F7", Act::NewFolder, true);
            ui.separator();
            pick(ui, "Properties", "", Act::Properties(i), true);
            pick(ui, "Copy path", "", Act::CopyPath(i), true);
            if f.apk || f.dir {
                ui.separator();
                let label = if f.apk {
                    "Install on Android"
                } else {
                    "Install the APKs in it on Android"
                };
                if several {
                    ui.menu_button(label, |ui| {
                        for (k, name) in phones {
                            if ui.button(name).clicked() {
                                acts.push(Act::Install(Some(k.clone()), i));
                                ui.close();
                            }
                        }
                    });
                } else {
                    pick(ui, label, "", Act::Install(None, i), true);
                }
            }
        }
        None => {
            pick(ui, "Paste", "Ctrl+V", Act::Paste(None), clip);
            pick(ui, "New folder", "F7", Act::NewFolder, true);
            pick(ui, "Select all", "Ctrl+A", Act::SelectAll, true);
            pick(ui, "Refresh", "Ctrl+R", Act::Refresh, true);
        }
    }
}
