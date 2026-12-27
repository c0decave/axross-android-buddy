//! The several-phones view (0.2.0): the phones checked in the device list,
//! an action for all of them - APKs installed, files pushed to one folder,
//! a screenshot each, a restart - and a row per phone with its progress
//! and its result (one phone's failure is its own row's). What loses data
//! or interrupts is asked once, the question naming every phone; the work
//! is in crate::multi, on workers.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Instant;

use buddy_adb::{Cancel, RebootTarget};
use buddy_device::files::{Conflict, Progress};
use buddy_device::info::human_bytes;
use egui::{RichText, Ui};

use super::filelist::{self, Listing, TableOut};
use super::phones::{self, PhoneTag};
use super::{delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs, ListTo};
use crate::multi::{MultiAct, MultiEv};
use crate::ops::{self, LocalEntry};

/// The ended runs kept.
const MAX_RUNS: usize = 20;

/// A run's row as it starts: the phone, its colour and name, and the
/// result already where it does not run.
pub type RowStart = (DeviceKey, usize, String, Option<Result<String, String>>);

/// One phone's row of a run.
pub struct MultiRow {
    pub key: DeviceKey,
    pub colour: usize,
    pub name: String,
    pub progress: Option<Progress>,
    pub result: Option<Result<String, String>>,
    pub cancel: Cancel,
}

/// One action on several phones: a row per phone.
pub struct MultiRun {
    pub id: u64,
    pub label: String,
    pub rows: Vec<MultiRow>,
    pub started: Instant,
}

/// What the view asks the window to do.
#[derive(Clone, Debug)]
pub enum MultiOut {
    /// Run this on every checked phone (asked first where it must be).
    Run(MultiAct),
    /// Back to the selected phone.
    Close,
    /// Go to this phone's own page (where its question is answered).
    Open(DeviceKey),
}

pub struct MultiPane {
    /// The view is shown (instead of a phone's tabs).
    pub open: bool,
    /// The phones checked in the device list.
    pub checked: BTreeSet<DeviceKey>,
    pub local_path: PathBuf,
    local_edit: String,
    pub local: Listing<LocalEntry>,
    started: bool,
    /// The phones' folder a push goes to.
    pub dest: String,
    pub conflict: Conflict,
    pub runs: Vec<MultiRun>,
    pub note: Option<String>,
}

/// The key the view's own listings go by (no phone's).
pub fn view_key() -> DeviceKey {
    DeviceKey {
        serial: String::new(),
        transport_id: None,
    }
}

impl MultiPane {
    pub fn new(home: &std::path::Path) -> MultiPane {
        MultiPane {
            open: false,
            checked: BTreeSet::new(),
            local_path: home.to_path_buf(),
            local_edit: home.display().to_string(),
            local: Listing::default(),
            started: false,
            dest: "/sdcard/Download".into(),
            conflict: Conflict::Skip,
            runs: Vec::new(),
            note: None,
        }
    }

    fn list(&mut self, jobs: &Jobs, path: PathBuf) {
        if path != self.local_path {
            self.local.going();
        }
        self.local_edit = path.display().to_string();
        self.local_path = path.clone();
        self.local.loading_since = Some(Instant::now());
        ops::list_local(jobs, view_key(), path, ListTo::Multi);
    }

    /// This computer's listing for the view.
    pub fn local_listed(
        &mut self,
        path: PathBuf,
        result: Result<filelist::Prepared<LocalEntry>, String>,
    ) {
        if path != self.local_path {
            return;
        }
        self.local.loading_since = None;
        let dir = path.as_os_str().to_string_lossy().into_owned().into_bytes();
        match result {
            Ok(items) => {
                self.local.set_prepared(items);
                self.local.dir = dir;
                self.local.error = None;
            }
            Err(e) => self.local.failed(dir, e),
        }
    }

    /// The files selected in the view's browser.
    pub fn selected_paths(&mut self) -> Vec<PathBuf> {
        let sel = self.local.selection();
        sel.iter()
            .filter_map(|&i| self.local.items.get(i))
            .map(|e| e.path.clone())
            .collect()
    }

    /// A run started: a row per phone (`rows`: key, colour, name, and the
    /// result already where it does not run - a twin under the twin rules).
    pub fn start_run(
        &mut self,
        label: String,
        rows: Vec<RowStart>,
    ) -> (u64, Vec<(DeviceKey, Cancel)>) {
        if self.runs.len() >= MAX_RUNS
            && let Some(i) = self
                .runs
                .iter()
                .position(|r| r.rows.iter().all(|w| w.result.is_some()))
        {
            self.runs.remove(i);
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut go = Vec::new();
        let rows = rows
            .into_iter()
            .map(|(key, colour, name, result)| {
                let cancel = Cancel::new();
                if result.is_none() {
                    go.push((key.clone(), cancel.clone()));
                }
                MultiRow {
                    key,
                    colour,
                    name,
                    progress: None,
                    result,
                    cancel,
                }
            })
            .collect();
        self.runs.push(MultiRun {
            id,
            label,
            rows,
            started: Instant::now(),
        });
        (id, go)
    }

    /// A phone's job told something.
    pub fn event(&mut self, run: u64, key: &DeviceKey, ev: MultiEv) {
        let Some(r) = self.runs.iter_mut().find(|r| r.id == run) else {
            return;
        };
        let Some(row) = r.rows.iter_mut().find(|w| &w.key == key) else {
            return;
        };
        match ev {
            MultiEv::Progress(p) => row.progress = Some(p),
            MultiEv::Done(res) => row.result = Some(res),
        }
    }

    /// The jobs on `key` cancelled (its connection changed).
    pub fn cancel_on(&mut self, key: &DeviceKey) {
        for r in &self.runs {
            for w in &r.rows {
                if &w.key == key && w.result.is_none() {
                    w.cancel.cancel();
                }
            }
        }
    }

    /// Whether a job still runs (a gone phone's rows are kept until then).
    pub fn running(&self) -> bool {
        self.runs
            .iter()
            .any(|r| r.rows.iter().any(|w| w.result.is_none()))
    }

    /// The view: the checked phones, this computer's files, the actions,
    /// and each run's rows. `tags`: every connected phone as the window
    /// names it.
    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, tags: &[PhoneTag], out: &mut Vec<MultiOut>) {
        if !self.started {
            self.started = true;
            self.list(jobs, self.local_path.clone());
        }
        let pal = crate::theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            crate::ui::kit::section(ui, "Several phones");
            if ui
                .button("Uncheck all")
                .on_hover_text("Ends acting on several phones: every box unchecked")
                .clicked()
            {
                out.push(MultiOut::Close);
            }
        });
        // the phones it acts on, each by its colour and name
        let picked: Vec<&PhoneTag> = tags
            .iter()
            .filter(|t| self.checked.contains(&t.key))
            .collect();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Acting on {} phone(s):", picked.len()));
            for t in &picked {
                phones::label(ui, t.colour, &t.name());
                if let Some(m) = t.why_not_ready() {
                    // (the state in words, never a bare "not ready")
                    ui.label(RichText::new(format!("({})", m.text())).small().color(pal.warn));
                }
                if t.twin {
                    ui.label(RichText::new("(same serial twice)").small().color(pal.bad))
                        .on_hover_text("Another phone has this serial: it is told apart by its transport, and nothing that loses data runs on it.");
                }
            }
        });
        // each phone that cannot be acted on yet: what to do about it
        for t in &picked {
            if let Some(m) = t.why_not_ready() {
                ui.horizontal_wrapped(|ui| {
                    phones::label(ui, t.colour, &t.name());
                    if let Some(crate::nextstep::Act::OpenPhonePage) =
                        super::wifi::draw_steps(ui, &m, &[crate::nextstep::Act::OpenPhonePage])
                    {
                        out.push(MultiOut::Open(t.key.clone()));
                    }
                });
            }
        }
        if picked.is_empty() {
            ui.label("Check phones in the list on the left (the box beside each).");
        }
        ui.separator();
        // this computer's files: what an install or a push takes
        ui.horizontal(|ui| {
            ui.label("From this computer:");
            if super::files::icon_button(ui, true, "⬆", "Up", "Up").clicked()
                && let Some(p) = self.local_path.parent()
            {
                let p = p.to_path_buf();
                self.list(jobs, p);
            }
            if super::files::icon_button(ui, true, "⟳", "Refresh", "Refresh").clicked() {
                self.list(jobs, self.local_path.clone());
            }
            let r = ui
                .add(egui::TextEdit::singleline(&mut self.local_edit).desired_width(320.0))
                .on_hover_text("This computer's folder (Enter to go there)");
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let p = PathBuf::from(self.local_edit.clone());
                self.list(jobs, p);
            }
            delayed_spinner(ui, self.local.loading_since);
        });
        if let Some(e) = self.local.error.clone() {
            error_label(ui, &e);
        }
        let mut menu = |_: &mut Ui, _: Option<filelist::MenuRow>| {};
        let t: TableOut<()> = filelist::table(
            ui,
            &mut self.local,
            "multi-rows",
            180.0,
            true,
            &mut menu,
            false,
        );
        if let Some(i) = t.open
            && let Some(e) = self.local.items.get(i)
            && e.is_dir
        {
            let p = e.path.clone();
            self.list(jobs, p);
        }
        let sel = self.selected_paths();
        let apks: Vec<PathBuf> = sel
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk")))
            .cloned()
            .collect();
        let any = !picked.is_empty();
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(any && !apks.is_empty(), egui::Button::new(format!("Install {} APK(s) on each", apks.len())))
                .on_hover_text("The selected APKs: one app's base and splits, or apps one by one (an installed app is replaced)")
                .clicked()
            {
                out.push(MultiOut::Run(MultiAct::Install(apks.clone())));
            }
            if ui
                .add_enabled(any, egui::Button::new("Screenshot each"))
                .on_hover_text("Saved as PNG into this computer's folder above, named by each phone")
                .clicked()
            {
                out.push(MultiOut::Run(MultiAct::Screenshot(self.local_path.clone())));
            }
            if ui
                .add_enabled(
                    any,
                    egui::Button::new(RichText::new("Restart each…").color(pal.bad)),
                )
                .on_hover_text("Asked once, naming every phone")
                .clicked()
            {
                out.push(MultiOut::Run(MultiAct::Reboot(RebootTarget::System)));
            }
        });
        ui.horizontal_wrapped(|ui| {
            let go = ui
                .add_enabled(
                    any && !sel.is_empty(),
                    egui::Button::new(format!("Push {} item(s) to each phone's", sel.len())),
                )
                .on_hover_text("The selected files and folders, copied into this folder of every checked phone");
            let l = ui.label("folder");
            ui.add(egui::TextEdit::singleline(&mut self.dest).desired_width(200.0))
                .labelled_by(l.id);
            ui.label("If it exists:");
            ui.selectable_value(&mut self.conflict, Conflict::Skip, "skip");
            ui.selectable_value(&mut self.conflict, Conflict::Overwrite, "overwrite")
                .on_hover_text("Asked once, naming every phone; never on a phone whose serial another one has");
            ui.selectable_value(&mut self.conflict, Conflict::Rename, "rename");
            ui.selectable_value(&mut self.conflict, Conflict::Newer, "if newer");
            if go.clicked() {
                let dest = self.dest.trim().as_bytes().to_vec();
                if dest.starts_with(b"/") {
                    out.push(MultiOut::Run(MultiAct::Push {
                        srcs: sel.clone(),
                        dest,
                        conflict: self.conflict,
                    }));
                } else {
                    self.note = Some("The phones' folder is a path from \"/\".".into());
                }
            }
        });
        if let Some(n) = self.note.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(n).color(pal.warn));
                if ui.small_button("×").clicked() {
                    self.note = None;
                }
            });
        }
        self.runs_ui(ui);
    }

    /// Each run, newest first: a row per phone.
    fn runs_ui(&mut self, ui: &mut Ui) {
        if self.runs.is_empty() {
            return;
        }
        ui.separator();
        let pal = crate::theme::palette(ui.ctx());
        let mut dismiss = None;
        egui::ScrollArea::vertical()
            .id_salt("multi-runs")
            .max_height(260.0)
            .show(ui, |ui| {
                for r in self.runs.iter().rev() {
                    let done = r.rows.iter().filter(|w| w.result.is_some()).count();
                    let failed = r
                        .rows
                        .iter()
                        .filter(|w| matches!(w.result, Some(Err(_))))
                        .count();
                    ui.horizontal(|ui| {
                        ui.strong(&r.label);
                        ui.label(
                            RichText::new(format!(
                                "{done} of {} done{}",
                                r.rows.len(),
                                if failed > 0 {
                                    format!(", {failed} failed")
                                } else {
                                    String::new()
                                }
                            ))
                            .weak(),
                        );
                        if done == r.rows.len() && ui.small_button("×").clicked() {
                            dismiss = Some(r.id);
                        }
                    });
                    for w in &r.rows {
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            phones::label(ui, w.colour, &w.name);
                            match &w.result {
                                None => {
                                    match &w.progress {
                                        Some(p) if p.bytes_total > 0 || p.files_total > 0 => {
                                            let frac = if p.bytes_total > 0 {
                                                p.bytes_done as f32 / p.bytes_total as f32
                                            } else {
                                                p.files_done as f32 / p.files_total as f32
                                            };
                                            ui.add(
                                                egui::ProgressBar::new(frac)
                                                    .desired_width(160.0)
                                                    .text(format!(
                                                        "{} / {}",
                                                        human_bytes(p.bytes_done),
                                                        human_bytes(p.bytes_total)
                                                    )),
                                            );
                                        }
                                        _ => {
                                            delayed_spinner(ui, Some(r.started));
                                            ui.label(RichText::new("working…").weak());
                                        }
                                    }
                                    if ui.small_button("Cancel").clicked() {
                                        w.cancel.cancel();
                                    }
                                }
                                Some(Ok(t)) => {
                                    ui.label(RichText::new(format!("✔ {t}")).color(pal.ok));
                                }
                                Some(Err(e)) => error_label(ui, &format!("✖ {e}")),
                            }
                        });
                    }
                }
            });
        if let Some(id) = dismiss {
            self.runs.retain(|r| r.id != id);
        }
    }
}
