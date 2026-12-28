//! Apps: the list with a search, and what can be done to one - install
//! (drop an APK on the window, "Install APK…" - a browser of this
//! computer's or the phone's folders - or a right click on an APK in the
//! Files tab), force stop, export the APK, clear data and uninstall (both
//! asked first).
//!
//! 0.2.1: the browser has the file manager's quick search (ui::quickfind,
//! the same code): the type-ahead, a filter with Ctrl+F, "Find APKs in
//! subfolders" (`.apk`, `.apks`, `.xapk` below the folder, on a worker),
//! a path field with Tab completion, and quick places - Downloads, the
//! phone's Download, and the folders APKs were installed from lately.
//!
//! 0.2.2: an APK whose app is installed already is compared with it first
//! (crate::install_check) and asked about: [`replace_question`].
//!
//! Several apps at once: the list picks several (Ctrl/Shift-click, Ctrl+A,
//! as the Files tab's rows), and they are uninstalled after one question
//! that names every app ([`uninstall_many_question`]) - one app's
//! "Uninstall…" is the same, a batch of one; "Install APK…",
//! a drop on the window and the Files tab install several APKs and
//! folders. Both run as one job with a row per app (crate::appbatch).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_adb::Cancel;

use buddy_device::Device;
use buddy_device::info::human_bytes;
use buddy_device::packages::{Details, InstallOptions, Package};

use crate::appbatch::{self, BatchEv, RowState, UninstallPlan};
use crate::install_check::{self, Choice, Held};
use egui::{RichText, Ui};

use super::filelist::{self, Listing};
use super::quickfind::{self, Finder};
use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs, ListTo};
use crate::ops::{self, ApkSource, LocalEntry};
use buddy_device::files::RemoteEntry;

#[derive(Default)]
pub struct AppsPane {
    pub list: Vec<Package>,
    /// "App shell (run-as)" asked for this app: the Shell tab opens it.
    pub shell_for: Option<String>,
    loading_since: Option<Instant>,
    error: Option<String>,
    filter: String,
    show_system: bool,
    /// The app whose actions and details show: the one picked, when one is.
    selected: Option<String>,
    /// The apps picked in the list (a click; Ctrl-click toggles, Shift-click
    /// a range, Ctrl+A all shown - as the Files tab's rows).
    picked: BTreeSet<String>,
    /// Where a Shift-click's range starts.
    anchor: Option<String>,
    /// The jobs on several apps (an install of several, an uninstall of
    /// several): their rows, newest last.
    pub batches: Vec<BatchView>,
    /// The read for the question of an uninstall of several apps: its number.
    pub plan_wait: Option<u64>,
    plan_since: Option<Instant>,
    started: bool,
    install_path: String,
    replace: bool,
    downgrade: bool,
    /// A question made outside ui() (an install dropped on the window).
    pending_ask: Option<(String, String, String, AskAction)>,
    /// The selected app's details (package, what dumpsys said).
    pub details: Option<(String, Result<Details, String>)>,
    details_for: Option<String>,
    /// "Install APK…": the browser, while open.
    pub picker: Option<ApkPicker>,
    /// The browser's last folder on this computer and on the phone (kept
    /// in the settings).
    pub last_pc_dir: Option<PathBuf>,
    pub last_phone_dir: Option<Vec<u8>>,
    /// The folders APKs were installed from lately, newest first (kept in
    /// the settings; the browser's "Recent").
    pub recent_pc: Vec<PathBuf>,
    pub recent_phone: Vec<Vec<u8>>,
    /// Ctrl+F asked for the list's search field.
    focus_search: bool,
    /// Privacy mode (App::sync_privacy): the recent folders are neither
    /// shown nor kept (review 0.2.1 L5).
    pub privacy: bool,
    /// "Fetch APK…" (src/fetchapk.rs): its window and the leftover question.
    pub fetch: super::fetch::FetchPane,
}

/// A job on several apps, as the Apps tab shows it: a row per app.
pub struct BatchView {
    pub id: u64,
    /// An uninstall (else an install).
    pub uninstall: bool,
    pub rows: Vec<(String, RowState)>,
    pub cancel: Cancel,
    /// Its summary, once it ended.
    pub summary: Option<String>,
}

/// The height kept below the list for the app's actions and details, in rows
/// while an app is picked (see the list's height).
const DETAILS_ROWS: f32 = 12.0;

impl BatchView {
    pub fn running(&self) -> bool {
        self.summary.is_none()
    }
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
    /// The quick search of each source (0.2.1).
    pub finder_pc: Finder,
    pub finder_phone: Finder,
    /// This computer's home folder (its Downloads is a quick place).
    home: Option<PathBuf>,
    /// A text field had the keys at the end of the last frame (its Esc
    /// and Enter are its own: egui takes its focus before the frame).
    field_keys: bool,
    /// Back and forward through each source's folders (the mouse's Back
    /// and Forward buttons, Alt+Left/Right - as the Files tab's).
    hist_pc: super::files::History<PathBuf>,
    hist_phone: super::files::History<Vec<u8>>,
}

/// This computer's home folder, as the environment says (no file read).
fn home_dir() -> Option<PathBuf> {
    let v = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    };
    v.map(PathBuf::from).filter(|p| p.is_absolute())
}

/// `item` first in `list` (once), at most [`crate::settings::MAX_RECENT`].
fn remember<T: PartialEq>(list: &mut Vec<T>, item: T) {
    list.retain(|x| *x != item);
    list.insert(0, item);
    list.truncate(crate::settings::MAX_RECENT);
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
            finder_pc: Finder::default(),
            finder_phone: Finder::default(),
            home: home_dir(),
            field_keys: false,
            hist_pc: Default::default(),
            hist_phone: Default::default(),
        }
    }

    /// Goes to a folder of this computer (kept in the history).
    fn go_pc(&mut self, jobs: &Jobs, key: &DeviceKey, p: PathBuf) {
        self.hist_pc.went(self.pc_path.clone(), &p);
        self.list_pc(jobs, key, p);
    }

    fn list_pc(&mut self, jobs: &Jobs, key: &DeviceKey, p: PathBuf) {
        if p != self.pc_path {
            self.pc.going();
            self.finder_pc.reset();
        }
        self.pc_edit = p.display().to_string();
        self.pc_path = p.clone();
        self.pc.loading_since = Some(Instant::now());
        self.listed_pc = true;
        ops::list_local(jobs, key.clone(), p, ListTo::Picker);
    }

    /// Goes to a folder of the phone (kept in the history).
    fn go_phone(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, p: Vec<u8>) {
        self.hist_phone.went(self.phone_path.clone(), &p);
        self.list_phone(jobs, key, dev, p);
    }

    /// Back to the folder before (none: nothing happens).
    fn back(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        match self.from {
            PickFrom::Pc => {
                if let Some(p) = self.hist_pc.back.pop() {
                    self.hist_pc.fwd.push(self.pc_path.clone());
                    self.list_pc(jobs, key, p);
                }
            }
            PickFrom::Phone => {
                if let Some(p) = self.hist_phone.back.pop() {
                    self.hist_phone.fwd.push(self.phone_path.clone());
                    self.list_phone(jobs, key, dev, p);
                }
            }
        }
    }

    /// Forward again, after a Back (none: nothing happens).
    fn forward(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        match self.from {
            PickFrom::Pc => {
                if let Some(p) = self.hist_pc.fwd.pop() {
                    self.hist_pc.back.push(self.pc_path.clone());
                    self.list_pc(jobs, key, p);
                }
            }
            PickFrom::Phone => {
                if let Some(p) = self.hist_phone.fwd.pop() {
                    self.hist_phone.back.push(self.phone_path.clone());
                    self.list_phone(jobs, key, dev, p);
                }
            }
        }
    }

    fn list_phone(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, p: Vec<u8>) {
        if p != self.phone_path {
            self.phone.going();
            self.finder_phone.reset();
        }
        self.phone_edit = String::from_utf8_lossy(&p).into_owned();
        self.phone_path = p.clone();
        self.phone.loading_since = Some(Instant::now());
        self.listed_phone = true;
        ops::list_remote(jobs, key.clone(), dev.clone(), p, ListTo::Picker);
    }

    /// How many APKs and folders are selected in the source shown (both
    /// 0 when anything else is selected too).
    fn apks_selected(&self) -> (usize, usize) {
        let (sel, apks, dirs): (usize, usize, usize) = match self.from {
            PickFrom::Pc => {
                let it = || {
                    self.pc
                        .selected
                        .iter()
                        .filter_map(|&i| self.pc.items.get(i))
                };
                (
                    self.pc.selected.len(),
                    it().filter(|e| !e.is_dir && filelist::is_apk(e.name.as_bytes()))
                        .count(),
                    it().filter(|e| e.is_dir).count(),
                )
            }
            PickFrom::Phone => {
                let it = || {
                    self.phone
                        .selected
                        .iter()
                        .filter_map(|&i| self.phone.items.get(i))
                };
                (
                    self.phone.selected.len(),
                    it().filter(|e| !e.is_dir() && filelist::is_apk(&e.name))
                        .count(),
                    it().filter(|e| e.is_dir()).count(),
                )
            }
        };
        if sel == apks + dirs {
            (apks, dirs)
        } else {
            (0, 0)
        }
    }

    /// "Find APKs in subfolders" (or Enter in the filter): the source's
    /// packages below its folder, the filter narrowing them.
    fn start_search(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let (filter, hidden, at) = match self.from {
            PickFrom::Pc => (
                self.pc.filter.clone(),
                self.pc.show_hidden,
                ops::SearchIn::Pc(self.pc_path.clone()),
            ),
            PickFrom::Phone => (
                self.phone.filter.clone(),
                self.phone.show_hidden,
                ops::SearchIn::Phone(dev.clone(), self.phone_path.clone()),
            ),
        };
        let q = crate::search::Query::new(&filter, hidden, true);
        let f = match self.from {
            PickFrom::Pc => &mut self.finder_pc,
            PickFrom::Phone => &mut self.finder_phone,
        };
        let root = super::files::search_root(&at);
        let (seq, cancel) = f.begin(&filter, &root);
        ops::search(jobs, key.clone(), seq, at, q, cancel);
    }

    /// The search's results closed: the folder again.
    fn close_search(&mut self) {
        match self.from {
            PickFrom::Pc => {
                self.finder_pc.reset();
                self.pc.end_found();
            }
            PickFrom::Phone => {
                self.finder_phone.reset();
                self.phone.end_found();
            }
        }
    }

    /// Up one folder (a search's results: back to their folder).
    fn up(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        match self.from {
            PickFrom::Pc if self.pc.is_found() => self.close_search(),
            PickFrom::Phone if self.phone.is_found() => self.close_search(),
            PickFrom::Pc => {
                if let Some(up) = self.pc_path.parent().map(Path::to_path_buf) {
                    self.go_pc(jobs, key, up);
                }
            }
            PickFrom::Phone => {
                let up = buddy_device::files::parent(&self.phone_path);
                self.go_phone(jobs, key, dev, up);
            }
        }
    }

    /// The APKs and folders selected in the source shown (a folder: one
    /// app's APKs, a base and its splits).
    fn chosen(&mut self) -> Option<ApkSource> {
        match self.from {
            PickFrom::Pc => {
                let sel = self.pc.selection();
                let v: Vec<PathBuf> = sel
                    .iter()
                    .filter_map(|&i| self.pc.items.get(i))
                    .filter(|e| e.is_dir || filelist::is_apk(e.name.as_bytes()))
                    .map(|e| e.path.clone())
                    .collect();
                (!v.is_empty() && v.len() == sel.len()).then_some(ApkSource::Pc(v))
            }
            PickFrom::Phone => {
                let sel = self.phone.selection();
                let v: Vec<Vec<u8>> = sel
                    .iter()
                    .filter_map(|&i| self.phone.items.get(i))
                    .filter(|e| e.is_dir() || filelist::is_apk(&e.name))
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
        self.click_row(name, egui::Modifiers::NONE, &[]);
    }

    /// The apps picked in the list.
    pub fn picked(&self) -> Vec<String> {
        self.picked.iter().cloned().collect()
    }

    /// A click on the row of `name` (`shown`: the rows as listed, for a
    /// Shift-click's range): this one; Ctrl/Cmd: toggled; Shift: a range
    /// from the last click - as the Files tab's rows (filelist::click).
    pub fn click_row(&mut self, name: &str, m: egui::Modifiers, shown: &[String]) {
        let pos = |n: &str| shown.iter().position(|x| x == n);
        if m.shift
            && let Some(a) = self.anchor.as_deref()
            && let (Some(pa), Some(pi)) = (pos(a), pos(name))
        {
            let (lo, hi) = if pa <= pi { (pa, pi) } else { (pi, pa) };
            if !m.command {
                self.picked.clear();
            }
            self.picked.extend(shown[lo..=hi].iter().cloned());
        } else if m.command {
            if !self.picked.remove(name) {
                self.picked.insert(name.to_owned());
            }
            self.anchor = Some(name.to_owned());
        } else {
            self.picked = [name.to_owned()].into();
            self.anchor = Some(name.to_owned());
        }
        self.sync_selected();
    }

    /// Ctrl+A: every app shown picked.
    pub fn pick_all(&mut self, shown: &[String]) {
        self.picked = shown.iter().cloned().collect();
        self.sync_selected();
    }

    /// The one app whose actions show: the one picked, when one is.
    fn sync_selected(&mut self) {
        self.selected = if self.picked.len() == 1 {
            self.picked.iter().next().cloned()
        } else {
            None
        };
    }

    /// "Uninstall N apps…": the picked apps read on a worker; their
    /// question opens when they are (App's Event::UninstallPlan).
    pub fn ask_uninstall_many(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.picked.is_empty() || self.plan_wait.is_some() {
            return;
        }
        let apps: Vec<(String, bool)> = self
            .picked
            .iter()
            .map(|n| {
                let system = self.list.iter().any(|p| &p.name == n && p.system);
                (n.clone(), system)
            })
            .collect();
        let seq = crate::jobs::worker_id();
        self.plan_wait = Some(seq);
        self.plan_since = Some(Instant::now());
        appbatch::uninstall_plan(jobs, key.clone(), dev.clone(), seq, apps);
    }

    /// The read for the question arrived: whether it is the one waited
    /// for (a late one of an earlier click is dropped).
    pub fn plan_arrived(&mut self, seq: u64) -> bool {
        if self.plan_wait == Some(seq) {
            self.plan_wait = None;
            self.plan_since = None;
            true
        } else {
            false
        }
    }

    /// Whether an uninstall of several apps runs on this phone.
    pub fn uninstalling(&self) -> bool {
        self.batches.iter().any(|b| b.uninstall && b.running())
    }

    /// The answer to the question of an uninstall of several apps: the
    /// job, its rows shown here (`identity`: the phone asked about, checked
    /// again on the worker). One at a time: an answer while one runs does
    /// nothing (false).
    pub fn start_uninstall_many(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        identity: buddy_device::identity::Identity,
        ask: &UninstallManyAsk,
    ) -> bool {
        if self.uninstalling() {
            return false;
        }
        let apps: Vec<String> = ask
            .plan
            .chosen(ask.system)
            .into_iter()
            .map(|a| a.package.clone())
            .collect();
        if apps.is_empty() {
            return false;
        }
        let id = crate::jobs::worker_id();
        let cancel = Cancel::new();
        self.batches.retain(BatchView::running);
        self.batches.push(BatchView {
            id,
            uninstall: true,
            rows: apps
                .iter()
                .map(|a| (a.clone(), RowState::Waiting))
                .collect(),
            cancel: cancel.clone(),
            summary: None,
        });
        self.picked.clear();
        self.sync_selected();
        appbatch::uninstall_many(
            jobs,
            key.clone(),
            dev.clone(),
            id,
            identity,
            ask.plan.user,
            apps,
            ask.backup.then(|| ask.backup_to.clone()),
            cancel,
        );
        true
    }

    /// An install, as one job with a row per app where it is several
    /// (`identity`: the phone asked about first, checked again on the
    /// worker).
    pub fn start_install(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        src: ApkSource,
        opts: InstallOptions,
        identity: Option<buddy_device::identity::Identity>,
    ) {
        let id = crate::jobs::worker_id();
        let cancel = Cancel::new();
        // (the ended ones' rows make room)
        self.batches.retain(BatchView::running);
        self.batches.push(BatchView {
            id,
            uninstall: false,
            rows: Vec::new(),
            cancel: cancel.clone(),
            summary: None,
        });
        appbatch::install_many(
            jobs,
            key.clone(),
            dev.clone(),
            id,
            src,
            opts,
            identity,
            cancel,
        );
    }

    /// A job on several apps: its rows, a row's progress, its end.
    pub fn batch_event(&mut self, id: u64, ev: BatchEv) {
        let Some(at) = self.batches.iter().position(|b| b.id == id) else {
            return;
        };
        let b = &mut self.batches[at];
        match ev {
            BatchEv::Rows(names) => {
                b.rows = names.into_iter().map(|n| (n, RowState::Waiting)).collect();
            }
            BatchEv::Row(i, st) => {
                if let Some(r) = b.rows.get_mut(i) {
                    r.1 = st;
                }
            }
            BatchEv::Done(summary) => {
                // (one app's install: its notice says it, no rows)
                if b.rows.is_empty() {
                    self.batches.remove(at);
                } else {
                    b.summary = Some(summary);
                }
            }
        }
    }

    /// "Stop after this app" (as the button; for the tests).
    pub fn stop_batches(&self) {
        for b in self.batches.iter().filter(|b| b.running()) {
            b.cancel.cancel();
        }
    }

    /// The jobs on several apps: a row per app and what it does, "Stop
    /// after this app" while it runs, its summary and Close once it ended.
    fn batches_ui(&mut self, ui: &mut Ui) {
        let pal = crate::theme::palette(ui.ctx());
        let mut close = None;
        for (k, b) in self.batches.iter().enumerate() {
            if b.rows.is_empty() {
                continue;
            }
            let n = b.rows.len();
            let ended = b.rows.iter().filter(|r| !r.1.open()).count();
            super::kit::group_frame(ui).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let apps = if n == 1 {
                        "1 app".to_owned()
                    } else {
                        format!("{n} apps")
                    };
                    let head = match (b.uninstall, b.running()) {
                        (true, true) => format!("Uninstalling {apps} - {ended} of {n} done"),
                        (false, true) => format!("Installing {apps} - {ended} of {n} done"),
                        (true, false) => format!("Uninstall of {apps} ended"),
                        (false, false) => format!("Install of {apps} ended"),
                    };
                    ui.label(super::kit::medium(&head).color(pal.ink));
                    if b.running() {
                        if b.cancel.is_cancelled() {
                            ui.label(
                                RichText::new("stopping after the app at work…")
                                    .color(pal.muted)
                                    .small(),
                            );
                        } else if ui
                            .button("Stop after this app")
                            .on_hover_text(
                                "The step at work is finished - an app whose backup is still running is then not uninstalled; the apps after it are not started",
                            )
                            .clicked()
                        {
                            b.cancel.cancel();
                        }
                    } else if ui.button("Close").clicked() {
                        close = Some(k);
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt(("apps-batch", b.id))
                    .max_height(150.0)
                    .show(ui, |ui| {
                        for (name, st) in &b.rows {
                            let (word, c) = match st {
                                RowState::Waiting => ("waiting".to_owned(), pal.muted),
                                RowState::Running(w) => (format!("{w}…"), pal.ink_2),
                                RowState::Done(t) => (t.clone(), pal.ok),
                                RowState::Asked => {
                                    ("installed already - asked about".to_owned(), pal.warn)
                                }
                                RowState::Failed(t) | RowState::LinkLost(t) => (format!("failed: {t}"), pal.bad),
                                RowState::Skipped(t) => (t.clone(), pal.muted),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(name).color(pal.ink));
                                ui.label(RichText::new(word).color(c).small());
                            });
                        }
                    });
                if let Some(t) = &b.summary {
                    ui.add(egui::Label::new(RichText::new(t).color(pal.ink_2).small()).wrap());
                }
            });
        }
        if let Some(k) = close {
            self.batches.remove(k);
        }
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

    /// "replace" (the tests: as the checkbox).
    pub fn set_replace(&mut self, on: bool) {
        self.replace = on;
    }

    /// Several files at once (a drop on the window): APKs and folders, each
    /// app installed on its own (a base and its splits together).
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
        self.start_install(jobs, key, dev, src, opts, None);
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
                    if let Some(crate::search::FoundItems::Pc(items)) =
                        p.finder_pc.take_pending(&p.pc.dir)
                    {
                        p.pc.refresh_prepared(items);
                    }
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
                    if let Some(crate::search::FoundItems::Phone(items)) =
                        p.finder_phone.take_pending(&p.phone.dir)
                    {
                        p.phone.refresh_prepared(items);
                    }
                }
                Err(e) => p.phone.failed(path, e),
            }
        }
    }

    /// Ctrl+F: the browser's filter while it is open, else the list's
    /// search.
    pub fn focus_filter(&mut self) {
        match &mut self.picker {
            Some(p) => match p.from {
                PickFrom::Pc => p.finder_pc.focus_filter = true,
                PickFrom::Phone => p.finder_phone.focus_filter = true,
            },
            None => self.focus_search = true,
        }
    }

    /// "Clear recent folders": the browser's recent folders forgotten (the
    /// settings follow).
    pub fn clear_recent(&mut self) {
        self.recent_pc.clear();
        self.recent_phone.clear();
    }

    /// A search's progress (the browser's).
    pub fn search_progress(&mut self, seq: u64, found: usize, looked: usize) {
        if let Some(p) = &mut self.picker
            && !p.finder_pc.progress(seq, found, looked)
        {
            p.finder_phone.progress(seq, found, looked);
        }
    }

    /// A search's results (the browser's).
    pub fn search_done(&mut self, seq: u64, result: Result<crate::search::SearchHits, String>) {
        use crate::search::FoundItems;
        let Some(p) = &mut self.picker else { return };
        // (only on a listing of the folder searched - review 0.2.1 M2)
        if p.finder_pc.finished(seq, &result) {
            if let Ok(h) = result
                && let Some(FoundItems::Pc(items)) = p.finder_pc.arrive(&p.pc.dir, h.items)
            {
                p.pc.refresh_prepared(items);
            }
        } else if p.finder_phone.finished(seq, &result)
            && let Ok(h) = result
            && let Some(FoundItems::Phone(items)) = p.finder_phone.arrive(&p.phone.dir, h.items)
        {
            p.phone.refresh_prepared(items);
        }
    }

    /// The folders of what is installed, remembered as recent ones (not
    /// in privacy mode).
    fn remember_src(&mut self, src: &ApkSource) {
        if self.privacy {
            return;
        }
        match src {
            ApkSource::Pc(v) => {
                if let Some(d) = v.first().and_then(|p| p.parent()) {
                    remember(&mut self.recent_pc, d.to_path_buf());
                }
            }
            ApkSource::Phone { paths, .. } => {
                if let Some(p) = paths.first() {
                    remember(&mut self.recent_phone, buddy_device::files::parent(p));
                }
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
        // (privacy mode: no recent folders shown)
        let (recent_pc, recent_phone) = if self.privacy {
            (Vec::new(), Vec::new())
        } else {
            (self.recent_pc.clone(), self.recent_phone.clone())
        };
        let mut clear_recent = false;
        let shown = egui::Window::new("Install APK")
            .id(egui::Id::unique("apk-picker"))
            .open(&mut open)
            .default_size([620.0, 440.0])
            .collapsible(false)
            .show(ctx, |ui| {
                // (whether a field had the keys as the last frame ended:
                // its Esc and Enter are its own, never the list's)
                let typing = std::mem::take(&mut p.field_keys);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut p.from, PickFrom::Pc, "This computer");
                    ui.selectable_value(&mut p.from, PickFrom::Phone, "Phone");
                });
                ui.horizontal(|ui| {
                    if super::files::icon_button(ui, true, "⬆", "Up", "Up (Backspace)").clicked() {
                        p.up(jobs, key, dev);
                    }
                    let l = ui.label("Folder:");
                    // (Enter goes there; Tab completes a folder's name -
                    // the file manager's field: ui::quickfind)
                    let w = ui.available_width();
                    let go = match p.from {
                        PickFrom::Pc => {
                            let listed = p.pc_path.display().to_string();
                            quickfind::path_field(ui, &mut p.pc_edit, &listed, &p.pc, true, "pick-pc", w,
                                "A folder of this computer: type or paste it, Enter goes there, Tab completes a folder's name", Some(l.id))
                        }
                        PickFrom::Phone => {
                            let listed = String::from_utf8_lossy(&p.phone_path).into_owned();
                            quickfind::path_field(ui, &mut p.phone_edit, &listed, &p.phone, false, "pick-phone", w,
                                "A folder of the phone: type or paste it, Enter goes there, Tab completes a folder's name", Some(l.id))
                        }
                    };
                    if let Some(to) = go {
                        match p.from {
                            PickFrom::Pc => p.go_pc(jobs, key, PathBuf::from(to)),
                            PickFrom::Phone => {
                                let mut to = to.into_bytes();
                                while to.len() > 1 && to.ends_with(b"/") {
                                    to.pop();
                                }
                                if to.starts_with(b"/") {
                                    p.go_phone(jobs, key, dev, to);
                                }
                            }
                        }
                    }
                });
                // the quick places: where APKs usually are, and the folders
                // APKs were installed from lately
                ui.horizontal_wrapped(|ui| {
                    ui.label(super::kit::meta(ui, "Go to:"));
                    match p.from {
                        PickFrom::Pc => {
                            let mut places: Vec<(String, PathBuf)> = Vec::new();
                            if let Some(h) = &p.home {
                                places.push(("Downloads".into(), h.join("Downloads")));
                                places.push(("Home".into(), h.clone()));
                            }
                            for (label, to) in places {
                                if ui.small_button(label).on_hover_text(to.display().to_string()).clicked() {
                                    p.go_pc(jobs, key, to);
                                }
                            }
                            if !recent_pc.is_empty() {
                                ui.menu_button("Recent", |ui| {
                                    for d in &recent_pc {
                                        if ui.button(d.display().to_string()).clicked() {
                                            p.go_pc(jobs, key, d.clone());
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                    if ui
                                        .button("Clear recent folders")
                                        .on_hover_text("Forget the folders APKs were installed from (this computer's and the phone's)")
                                        .clicked()
                                    {
                                        clear_recent = true;
                                        ui.close();
                                    }
                                })
                                .response
                                .on_hover_text("The folders APKs were installed from lately");
                            }
                        }
                        PickFrom::Phone => {
                            for (label, to) in [
                                ("Download", &b"/sdcard/Download"[..]),
                                ("Storage", b"/sdcard"),
                                ("tmp", b"/data/local/tmp"),
                            ] {
                                if ui
                                    .small_button(label)
                                    .on_hover_text(String::from_utf8_lossy(to))
                                    .clicked()
                                {
                                    p.go_phone(jobs, key, dev, to.to_vec());
                                }
                            }
                            if !recent_phone.is_empty() {
                                ui.menu_button("Recent", |ui| {
                                    for d in &recent_phone {
                                        if ui.button(String::from_utf8_lossy(d)).clicked() {
                                            p.go_phone(jobs, key, dev, d.clone());
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                    if ui
                                        .button("Clear recent folders")
                                        .on_hover_text("Forget the folders APKs were installed from (this computer's and the phone's)")
                                        .clicked()
                                    {
                                        clear_recent = true;
                                        ui.close();
                                    }
                                })
                                .response
                                .on_hover_text("The folders APKs were installed from lately");
                            }
                        }
                    }
                });
                // the filter and the search (the file manager's: ui::quickfind)
                let mut search = false;
                ui.horizontal(|ui| {
                    let (filter, finder, id) = match p.from {
                        PickFrom::Pc => (&mut p.pc.filter, &mut p.finder_pc, "pick-pc"),
                        PickFrom::Phone => (&mut p.phone.filter, &mut p.finder_phone, "pick-phone"),
                    };
                    if quickfind::filter_field(ui, filter, finder, id, 160.0, true) {
                        search = true;
                    }
                    if quickfind::search_button(ui, true, false, true) {
                        search = true;
                    }
                });
                if search {
                    p.start_search(jobs, key, dev);
                }
                let shown = match p.from {
                    PickFrom::Pc => p.pc.is_found(),
                    PickFrom::Phone => p.phone.is_found(),
                };
                let finder = match p.from {
                    PickFrom::Pc => &mut p.finder_pc,
                    PickFrom::Phone => &mut p.finder_phone,
                };
                if finder.running.is_some() || finder.done.is_some() || shown {
                    let out = ui.horizontal(|ui| quickfind::search_status(ui, finder, shown)).inner;
                    if out.close {
                        p.close_search();
                    }
                }
                let (loading, err) = match p.from {
                    PickFrom::Pc => (p.pc.loading_since, p.pc.error.clone()),
                    PickFrom::Phone => (p.phone.loading_since, p.phone.error.clone()),
                };
                delayed_spinner(ui, loading);
                if let Some(e) = err {
                    error_label(ui, &e);
                }
                ui.label(
                    RichText::new("Pick APKs and Install - several with Ctrl-click or Shift-click: single APKs, a base and its splits, or folders that hold one app's split APKs. A double click opens a folder or installs an APK; type a name's first letters to jump to it.")
                        .weak()
                        .small(),
                );
                // (a window's room is the screen's: the table a fixed height,
                // its buttons below it in the window)
                let h = (ui.available_height() - 64.0).clamp(160.0, 300.0);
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
                // Enter (a folder opened, an APK installed), Backspace up
                // (a search's results: back to the folder), Escape: the
                // results closed, the filter emptied, else the window
                // closed; a name's first letters jump to it
                let mut open_row = open_row;
                if !typing && !ui.ctx().text_edit_focused() {
                    let k = |key: egui::Key, m: egui::Modifiers| {
                        ui.input_mut(|i| i.consume_key(m, key))
                    };
                    let shift = ui.input(|i| i.modifiers.shift);
                    let m = if shift {
                        egui::Modifiers::SHIFT
                    } else {
                        egui::Modifiers::NONE
                    };
                    let page = match p.from {
                        PickFrom::Pc => p.pc.page(),
                        PickFrom::Phone => p.phone.page(),
                    };
                    for (key_, delta) in [
                        (egui::Key::ArrowDown, 1),
                        (egui::Key::ArrowUp, -1),
                        (egui::Key::PageDown, page),
                        (egui::Key::PageUp, -page),
                        (egui::Key::Home, filelist::HOME),
                        (egui::Key::End, filelist::END),
                    ] {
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
                        p.up(jobs, key, dev);
                    }
                    if k(egui::Key::ArrowLeft, egui::Modifiers::ALT) {
                        p.back(jobs, key, dev);
                    }
                    if k(egui::Key::ArrowRight, egui::Modifiers::ALT) {
                        p.forward(jobs, key, dev);
                    }
                    if k(egui::Key::Escape, egui::Modifiers::NONE) {
                        let (l, f) = match p.from {
                            PickFrom::Pc => (&mut p.pc.filter, &mut p.finder_pc),
                            PickFrom::Phone => (&mut p.phone.filter, &mut p.finder_phone),
                        };
                        if shown || f.is_running() {
                            p.close_search();
                        } else if !l.is_empty() {
                            l.clear();
                        } else {
                            close = true;
                        }
                    }
                    match p.from {
                        PickFrom::Pc => {
                            quickfind::type_ahead(ui, &mut p.pc);
                        }
                        PickFrom::Phone => {
                            quickfind::type_ahead(ui, &mut p.phone);
                        }
                    }
                }
                // (the type-ahead's letters, or that no name starts so)
                ui.horizontal(|ui| match p.from {
                    PickFrom::Pc => quickfind::typed_note(ui, &p.pc),
                    PickFrom::Phone => quickfind::typed_note(ui, &p.phone),
                });
                p.field_keys = ui.ctx().text_edit_focused();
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
                    let (apks, dirs) = p.apks_selected();
                    let label = match (apks, dirs) {
                        (1, 0) => "Install the APK".to_owned(),
                        (n, 0) => format!("Install {n} APKs"),
                        (0, 1) => "Install the folder's APKs".to_owned(),
                        (0, d) => format!("Install the APKs of {d} folders"),
                        (n, d) => format!("Install {n} APKs and {d} folder(s)"),
                    };
                    if ui
                        .add_enabled(apks + dirs > 0, egui::Button::new(label))
                        .on_disabled_hover_text("Select .apk files or folders only")
                        .clicked()
                    {
                        install = p.chosen();
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if clear_recent {
            self.clear_recent();
        }
        let Some(p) = &mut self.picker else { return };
        // the mouse's Back (the middle button, the side "back" one) and
        // Forward over the browser - as in the Files tab
        if let Some(w) = &shown {
            let (back, fwd) =
                super::files::mouse_history(ctx, w.response.layer_id, w.response.rect);
            if back {
                p.back(jobs, key, dev);
            }
            if fwd {
                p.forward(jobs, key, dev);
            }
        }
        if let Some(src) = install {
            self.last_pc_dir = Some(p.pc_path.clone());
            self.last_phone_dir = Some(p.phone_path.clone());
            p.finder_pc.stop();
            p.finder_phone.stop();
            self.picker = None;
            self.remember_src(&src);
            if let Some(a) = self.install_src(jobs, key, dev, src) {
                self.pending_ask = Some(a);
            }
            return;
        }
        if !open || close {
            self.last_pc_dir = Some(p.pc_path.clone());
            self.last_phone_dir = Some(p.phone_path.clone());
            p.finder_pc.stop();
            p.finder_phone.stop();
            self.picker = None;
        }
    }

    /// The browser's Install (as its button; for the tests): the APKs
    /// selected in the source shown.
    pub fn picker_install(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) -> bool {
        let Some(src) = self.picker.as_mut().and_then(ApkPicker::chosen) else {
            return false;
        };
        if let Some(p) = &mut self.picker {
            self.last_pc_dir = Some(p.pc_path.clone());
            self.last_phone_dir = Some(p.phone_path.clone());
            p.finder_pc.stop();
            p.finder_phone.stop();
        }
        self.picker = None;
        self.remember_src(&src);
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
        self.fetch.ui(&ui.ctx().clone(), jobs, key, dev);
        if let Some(a) = self.pending_ask.take() {
            *ask = Some(a);
        }
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                self.load(jobs, key, dev);
            }
            delayed_spinner(ui, self.loading_since);
            let l = ui.label("Search:");
            let r = ui
                .add(egui::TextEdit::singleline(&mut self.filter).desired_width(200.0))
                .labelled_by(l.id);
            if std::mem::take(&mut self.focus_search) {
                r.request_focus();
            }
            ui.checkbox(&mut self.show_system, "System apps");
        });
        crate::ui::netlink::slow_banner(ui, "an APK is pushed whole over it");
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Install APK…")
                .on_hover_text("Pick an APK on this computer or on the phone")
                .clicked()
            {
                self.open_picker(pc_folder);
            }
            if ui
                .button("Fetch APK…")
                .on_hover_text("Take an app that is not installed from Google Play through this phone and save its APK files here - the app is not started and does not stay on the phone")
                .clicked()
            {
                self.fetch.open(pc_folder);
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
        self.batches_ui(ui);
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
        let shown: Vec<String> = rows.iter().map(|&i| self.list[i].name.clone()).collect();
        // (what is picked stays what is shown: an app hidden by the search
        // or gone from the list is never acted on unseen)
        if !self.picked.is_empty() && !self.list.is_empty() && self.loading_since.is_none() {
            let before = self.picked.len();
            let seen: BTreeSet<&String> = shown.iter().collect();
            self.picked.retain(|n| seen.contains(n));
            if self.picked.len() != before {
                self.sync_selected();
            }
        }
        // (Ctrl+A: every app shown - as in the Files tab; never while a
        // field has the keys or the browser is open)
        if self.picker.is_none()
            && !ui.ctx().text_edit_focused()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.pick_all(&shown);
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} of {} apps", rows.len(), self.list.len())).weak());
            if self.picked.len() > 1 {
                ui.label(RichText::new(format!("· {} apps selected", self.picked.len())).strong());
            }
        });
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
        let min_list = (row_h * 4.0).min(avail * 0.5).min(seen).max(row_h * 2.0);
        // (a height of its own for what is below the list, the same in
        // every frame: it came from the last frame's measured details, and
        // the buttons moved tens of pixels under a click aimed at them -
        // review net-6 R6-2. What does not fit is reached by the window's
        // own scroll.)
        // (kept only while something is picked - with nothing picked the
        // list takes the room; and at most 40 % of the height, so a small
        // window or a big zoom keeps rows in the list - review net-7 R7-2.
        // The reserve depends on the pick, never on what has loaded.)
        let reserved = !self.picked.is_empty();
        let details_h = if self.picked.is_empty() {
            row_h
        } else {
            (row_h * DETAILS_ROWS).min(avail * 0.4)
        };

        let mut clicked: Option<(String, egui::Modifiers)> = None;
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
                    let sel = self.picked.contains(&p.name);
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
                        let m = ui.input(|i| i.modifiers);
                        clicked = Some((p.name.clone(), m));
                    }
                }
            });
        if let Some((name, m)) = clicked {
            self.click_row(&name, m, &shown);
        }
        ui.separator();
        // (the pick changed in this frame: the list was laid out for the old
        // state, so what is below it would sit where the next frame moves it
        // from - it is drawn from the next frame on, never twice in two
        // places; review net-6 R6-2)
        if reserved != !self.picked.is_empty() {
            ui.ctx().request_repaint();
            return;
        }
        if self.picked.len() > 1 {
            ui.scope(|ui| self.many_ui(ui, jobs, key, dev));
            return;
        }
        let Some(name) = self.selected.clone() else {
            ui.label(
                RichText::new("Choose an app for its actions - Ctrl-click or Shift-click picks several, Ctrl+A all shown.")
                    .weak(),
            );
            return;
        };
        // (no scroll area of its own: one inside the window's own would
        // keep "scroll to it" from reaching it - when it does not fit
        // beside the list's few rows, the window's scroll area scrolls)
        ui.scope(|ui| self.selected_ui(ui, jobs, key, dev, pc_folder, ask, &name));
    }

    /// Several apps picked: how many, and what can be done to all of them.
    fn many_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let n = self.picked.len();
        let system = self
            .picked
            .iter()
            .filter(|n| self.list.iter().any(|p| &p.name == *n && p.system))
            .count();
        ui.horizontal(|ui| {
            ui.strong(format!("{n} apps selected"));
            if system > 0 {
                ui.label(RichText::new(format!("({system} of them system apps)")).weak());
            }
        });
        ui.horizontal(|ui| {
            let reading = self.plan_wait.is_some();
            let running = self.uninstalling();
            if ui
                .add_enabled(
                    !reading && !running,
                    egui::Button::new(format!("Uninstall {n} apps…")),
                )
                .on_hover_text("Asked first: one question names every app")
                .on_disabled_hover_text(if running {
                    "An uninstall of several apps runs: wait for its end"
                } else {
                    "Reading the apps…"
                })
                .clicked()
            {
                self.ask_uninstall_many(jobs, key, dev);
            }
            if ui.button("Clear selection").clicked() {
                self.picked.clear();
                self.sync_selected();
            }
            if reading {
                delayed_spinner(ui, self.plan_since);
            }
        });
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
        let mut uninstall = false;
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
            if ui
                .button("App shell (run-as)")
                .on_hover_text("A terminal as this app (run-as): its own files in /data/data. Only a debuggable app allows it.")
                .clicked()
            {
                self.shell_for = Some(name.clone());
            }
            if ui.button("Clear data…").clicked() {
                *ask = Some((
                    "Clear the app's data".into(),
                    format!("Delete all data of {name} (settings, accounts, files in its storage)? This cannot be undone."),
                    "Clear data".into(),
                    AskAction::ClearData(name.clone()),
                ));
            }
            // (an uninstall of one app is one of several: the same read,
            // question - the backup, the system app apart, the armed
            // confirm - and job; for the phone's current user only, the
            // other users named: buddy review 1, M8, review 2, N-L11)
            let reading = self.plan_wait.is_some();
            let running = self.uninstalling();
            if ui
                .add_enabled(!reading && !running, egui::Button::new("Uninstall…"))
                .on_disabled_hover_text(if running {
                    "An uninstall runs: wait for its end"
                } else {
                    "Reading the app…"
                })
                .clicked()
            {
                uninstall = true;
            }
            if reading {
                delayed_spinner(ui, self.plan_since);
            }
        });
        if uninstall {
            self.ask_uninstall_many(jobs, key, dev);
        }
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

/// The question for an install held because its app is installed
/// already (0.2.2, [`crate::install_check`]): the choices it offers, the
/// backup asked for an uninstall.
#[derive(Clone, Debug)]
pub struct ReplaceAsk {
    pub held: Box<Held>,
    pub choice: Choice,
    /// The installed APKs backed up to this computer first (an uninstall).
    pub backup: bool,
    pub backup_to: PathBuf,
    /// More held installs waiting after this one.
    pub waiting: usize,
}

impl ReplaceAsk {
    /// The confirming button's words.
    pub fn confirm(&self) -> &'static str {
        self.choice.button()
    }
}

/// The held install's question: title, body, the button, the action.
pub fn replace_question(
    held: Held,
    backup_to: PathBuf,
    waiting: usize,
    (number, of): (usize, usize),
) -> (String, String, String, AskAction) {
    use install_check::{Signer, Version};
    let pkg = held.package().to_owned();
    let user = held.old.user;
    let mut title = if held.same_file {
        "Already installed".to_owned()
    } else if held.refused.is_some() {
        "Android refused the install".to_owned()
    } else {
        "Replace an installed app?".to_owned()
    };
    if of > 1 {
        title.push_str(&format!(" ({number} of {of})"));
    }
    let mut b = String::new();
    if held.same_file {
        b.push_str(&format!(
            "{pkg} is installed already, from the very same file(s) (SHA-256 equal): version {}.\n\nReinstall it (the app's data stays), or skip it and leave the phone as it is?",
            install_check::old_version(&held.old)
        ));
    } else {
        match &held.refused {
            Some(r) => b.push_str(&format!(
                "{pkg} is installed already, and Android refused the new APK over it:\n{r}\n\n"
            )),
            None => b.push_str(&format!("{pkg} is installed already.\n\n")),
        }
        b.push_str(&format!(
            "Installed: version {}{}\nNew APK: version {}\n",
            install_check::old_version(&held.old),
            if held.old.system {
                " - part of the phone's system"
            } else {
                ""
            },
            install_check::new_version(&held.new),
        ));
        b.push_str(&match held.signer {
            Signer::Same if held.rotated => {
                "Signer: the same signer line (its key was rotated)\n".to_owned()
            }
            Signer::Same => "Signer: the same\n".to_owned(),
            Signer::Differs => format!(
                "Signer: DIFFERENT - installed {}, new {}\n",
                install_check::short_cert(held.old.certs.as_ref()),
                install_check::short_cert(held.new.certs.as_ref())
            ),
            Signer::Unknown => {
                "Signer: not compared (a certificate could not be read)\n".to_owned()
            }
        });
        if held.incompatible && held.signer != Signer::Differs {
            b.push_str("Android says the update is incompatible (its reason is above): it can't go over the installed app.\n");
        }
        if held.old.sha256.is_empty() || held.new.sha256.is_empty() {
            b.push_str("Files: not compared (their SHA-256 could not be read).\n");
        }
        b.push_str(match held.version {
            Version::Newer => "The new APK is a newer version.",
            Version::Same => "The same version, but other files.",
            Version::Older => "The new APK is an OLDER version.",
            Version::Unknown => "Which one is newer is not known.",
        });
        let others: Vec<String> = held
            .old
            .users
            .iter()
            .filter(|u| **u != user)
            .map(|u| u.to_string())
            .collect();
        if !others.is_empty() {
            b.push_str(&format!(
                " It is installed for user {} too (another user or a work profile).",
                others.join(", ")
            ));
        }
        if held.choices.contains(&Choice::UninstallFirst) {
            b.push_str(&format!(
                "\n\nUninstalling the old version first DELETES the app's data for user {user}: its settings, accounts and files inside the app."
            ));
            if held.signer == Signer::Differs {
                b.push_str(" With a different signer Android can't update the app in place, and its data can't be kept in any way.");
            }
        }
    }
    if waiting > 0 {
        b.push_str(&format!(
            "\n\n({waiting} more install(s) wait for an answer after this one.)"
        ));
    }
    let choice = held.choices[0];
    let r = ReplaceAsk {
        held: Box::new(held),
        choice,
        backup: true,
        backup_to,
        waiting,
    };
    let confirm = r.confirm().to_owned();
    (title, b, confirm, AskAction::ReplaceInstall(Box::new(r)))
}

/// The question's own controls: the choices (where more than one), the
/// backup (an uninstall).
pub fn replace_controls(ui: &mut Ui, r: &mut ReplaceAsk) {
    let user = r.held.old.user;
    if r.held.choices.len() > 1 {
        ui.add_space(8.0);
        for c in r.held.choices.clone() {
            ui.radio_value(&mut r.choice, c, c.label(user));
        }
    }
    if r.choice == Choice::UninstallFirst {
        ui.add_space(4.0);
        ui.checkbox(
            &mut r.backup,
            format!(
                "First back up the installed APK(s) to this computer ({}, into {}) - the app's data is not in it",
                human_bytes(r.held.old.bytes),
                r.backup_to.display()
            ),
        );
    }
}

/// The question before an uninstall of several apps: what was read of
/// them, and what the question's own controls chose.
#[derive(Clone, Debug)]
pub struct UninstallManyAsk {
    pub plan: UninstallPlan,
    /// The system apps among them uninstalled too (off: left out).
    pub system: bool,
    /// Each app's APKs backed up to this computer first (on).
    pub backup: bool,
    pub backup_to: PathBuf,
}

impl UninstallManyAsk {
    /// How many apps the confirm uninstalls.
    pub fn count(&self) -> usize {
        self.plan.chosen(self.system).len()
    }

    /// The question's title: one app by its name, else as many as the
    /// confirm uninstalls (it follows the system apps' tick).
    pub fn title(&self) -> String {
        match (self.plan.apps.as_slice(), self.count()) {
            ([one], _) => format!("Uninstall {}", one.package),
            (_, 0) => "Uninstall apps: none chosen".to_owned(),
            (_, 1) => "Uninstall 1 app".to_owned(),
            (_, n) => format!("Uninstall {n} apps"),
        }
    }

    /// The confirming button's words.
    pub fn confirm(&self) -> String {
        match self.count() {
            0 => "Uninstall".to_owned(),
            1 => "Uninstall 1 app".to_owned(),
            n => format!("Uninstall {n} apps"),
        }
    }
}

/// The question before an uninstall of several apps (`phone`: the phone
/// it acts on, by name; `others`: how many more phones are connected -
/// they are not touched): title, body, the button, the action. The apps
/// are listed by [`uninstall_many_controls`].
pub fn uninstall_many_question(
    plan: UninstallPlan,
    backup_to: PathBuf,
    phone: &str,
    others: usize,
) -> (String, String, String, AskAction) {
    let user = plan.user;
    let one = plan.apps.len() == 1;
    let mut b = if one {
        format!(
            "Uninstall the app below for user {user} on {phone}? Its data is deleted for user {user}: its settings, accounts and files inside the app. This cannot be undone."
        )
    } else {
        format!(
            "Uninstall the apps below for user {user} on {phone}? Each app's data is deleted for user {user}: its settings, accounts and files inside the app. This cannot be undone."
        )
    };
    if plan.apps.iter().any(|a| !a.others.is_empty()) {
        b.push_str(if one {
            " Another user or a work profile that has it keeps it."
        } else {
            " An app that another user or a work profile has stays installed there."
        });
    }
    if others > 0 {
        b.push_str(&format!(
            "\n\nOnly this phone: the other connected phone(s) ({others}) are not touched."
        ));
    }
    let r = UninstallManyAsk {
        plan,
        system: false,
        backup: true,
        backup_to,
    };
    let (title, confirm) = (r.title(), r.confirm());
    (title, b, confirm, AskAction::UninstallMany(Box::new(r)))
}

/// The question's own part: every app (name, version, user or system app,
/// who else has it), the system apps apart - left out unless ticked - and
/// the ones left out; the backup (on).
pub fn uninstall_many_controls(ui: &mut Ui, r: &mut UninstallManyAsk) {
    let pal = crate::theme::palette(ui.ctx());
    let user = r.plan.user;
    let line = |a: &appbatch::PlanApp| {
        let mut t = format!(
            "{} · version {} · {}",
            a.package,
            a.version,
            if a.system { "system app" } else { "user app" }
        );
        if !a.others.is_empty() {
            let o: Vec<String> = a.others.iter().map(u32::to_string).collect();
            t.push_str(&format!(
                " · stays installed for user {} (another user or a work profile)",
                o.join(", ")
            ));
        }
        t
    };
    let users: Vec<&appbatch::PlanApp> = r
        .plan
        .apps
        .iter()
        .filter(|a| a.problem.is_none() && !a.system)
        .collect();
    let systems: Vec<&appbatch::PlanApp> = r
        .plan
        .apps
        .iter()
        .filter(|a| a.problem.is_none() && a.system)
        .collect();
    let left: Vec<&appbatch::PlanApp> =
        r.plan.apps.iter().filter(|a| a.problem.is_some()).collect();
    let mut system = r.system;
    ui.add_space(8.0);
    egui::ScrollArea::vertical()
        .id_salt("uninstall-many")
        .max_height(220.0)
        .show(ui, |ui| {
            if !users.is_empty() {
                ui.label(super::kit::secondary(ui, format!("Apps ({}):", users.len())));
                for a in &users {
                    ui.add(egui::Label::new(RichText::new(line(a)).color(pal.ink)).wrap());
                }
            }
            if !systems.is_empty() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "System apps ({}) - left out unless ticked below:",
                        systems.len()
                    ))
                    .color(pal.bad),
                );
                for a in &systems {
                    ui.add(egui::Label::new(RichText::new(line(a)).color(pal.ink)).wrap());
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "A system app's updates and data are removed for user {user}, and the app is hidden for that user. It can come back with `cmd package install-existing --user {user} <package>`. Uninstalling it may leave the phone without a function it needs."
                        ))
                        .color(pal.ink_2)
                        .small(),
                    )
                    .wrap(),
                );
            }
            if !left.is_empty() {
                ui.add_space(6.0);
                ui.label(super::kit::secondary(
                    ui,
                    format!("Left out - not uninstalled ({}):", left.len()),
                ));
                for a in &left {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} - {}",
                                a.package,
                                a.problem.as_deref().unwrap_or_default()
                            ))
                            .color(pal.muted),
                        )
                        .wrap(),
                    );
                }
            }
        });
    if !systems.is_empty() {
        ui.add_space(4.0);
        ui.checkbox(
            &mut system,
            format!(
                "Also uninstall the {} system app(s) - not recommended",
                systems.len()
            ),
        );
    }
    r.system = system;
    ui.add_space(4.0);
    let to = r.backup_to.display().to_string();
    ui.checkbox(
        &mut r.backup,
        if r.plan.apps.len() == 1 {
            format!(
                "First back up the app's APK(s) to this computer (into {to}) - each file checked against the phone's SHA-256; if the backup fails, the app is not uninstalled. Its data is not in it."
            )
        } else {
            format!(
                "First back up each app's APK(s) to this computer (into {to}) - each file checked against the phone's SHA-256; an app whose backup fails is not uninstalled. The apps' data is not in it."
            )
        },
    );
    if r.count() == 0 {
        ui.label(
            RichText::new("Nothing to uninstall: tick the system apps to include them.")
                .color(pal.warn),
        );
    }
}
