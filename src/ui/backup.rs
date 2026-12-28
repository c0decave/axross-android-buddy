//! The Backup tab (0.2.0): the incremental media backup, the export of
//! messages and contacts (and their restore where Android allows one), and
//! the call log. Draws and starts work only: everything that reads the
//! phone or a disk runs on a job (crate::backup, crate::export,
//! crate::calllog).

use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_adb::Cancel;
use buddy_companion::setup::Trust;
use buddy_device::Device;
use buddy_device::info::human_bytes;
use egui::{RichText, Ui};

use super::error_label;
use crate::backup::{self, Kind, Outcome, PhoneId, PhoneState, Plan, SourceCfg};
use crate::calllog::{CallError, CallKind, CallLog};
use crate::export::{self, Options, RestoreFile, RestoreState, Restored, Written};
use crate::jobs::{DeviceKey, Event, Jobs};

/// What the tab's jobs tell it.
#[derive(Debug)]
pub enum BackupEvent {
    /// The phone's identity and backup state, read (sources looked for).
    Loaded(Result<(PhoneId, PhoneState), String>),
    /// The folders as found on the phone (`present` set; known folders
    /// the settings lacked added).
    Detected(Result<Vec<SourceCfg>, String>),
    Saved(Result<(), String>),
    Status(String),
    Planned(Result<Plan, String>),
    Progress(backup::Progress),
    Done(Result<Outcome, String>),
    ExportProgress(export::Progress),
    Exported(Result<Written, String>),
    RestoreRead(Result<(PathBuf, RestoreFile), String>),
    RestoreState(RestoreState),
    Restored(Result<Restored, String>),
    /// A vCard handed to the phone (its path there).
    Imported(Result<String, String>),
    Calls(Result<CallLog, CallError>),
    /// The kept call log, shown while the phone is read (the local cache).
    CallsKept(CallLog),
    Granted(Result<(), String>),
    CsvWritten(Result<PathBuf, String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Media,
    Messages,
    Calls,
}

/// The privacy mode, the companion's trust and the Files tab's folder,
/// from the window.
pub struct Ctx<'a> {
    pub privacy: bool,
    pub trust: Trust,
    pub pc_folder: &'a Path,
}

struct Running {
    cancel: Cancel,
    dry: bool,
    started: Instant,
    /// When copying began, and the bytes done then (the rate's start).
    copy_from: Option<(Instant, u64)>,
    progress: backup::Progress,
    status: String,
}

#[derive(Default)]
pub struct BackupPane {
    pub view: View,
    /// The local cache for the call log (App sets it; None: not to be
    /// used now - off, privacy mode).
    pub cache: Option<buddy_cache::Cache>,
    pub phone: Option<PhoneId>,
    pub state: Option<PhoneState>,
    loading: bool,
    pub load_error: Option<String>,
    /// The automatic run was looked at for this connection.
    auto_checked: bool,
    /// "Backup on connect" is on but the connection's question is open: the
    /// run waits for the answer (true: it resumes an interrupted one) -
    /// review net-10 R10-2.
    auto_waiting: Option<bool>,
    target_text: String,
    add_label: String,
    add_path: String,
    running: Option<Running>,
    pub plan: Option<Plan>,
    pub outcome: Option<Result<Outcome, String>>,
    pub save_error: Option<String>,
    // --- export ---
    pub export_opts: Options,
    export_dir: String,
    exporting: Option<(Cancel, export::Progress)>,
    pub exported: Option<Result<Written, String>>,
    restore_path: String,
    pub restore_file: Option<Result<(PathBuf, RestoreFile), String>>,
    restore_confirm: bool,
    restoring: Option<(Cancel, Option<RestoreState>)>,
    pub restored: Option<Result<Restored, String>>,
    vcf_path: String,
    import_confirm: bool,
    importing: bool,
    pub imported: Option<Result<String, String>>,
    // --- calls ---
    pub calls: Option<CallLog>,
    pub calls_error: Option<CallError>,
    reading_calls: Option<Cancel>,
    pub kind_filter: Option<CallKind>,
    pub sim_filter: Option<String>,
    pub search: String,
    calls_dir: String,
    pub csv_note: Option<Result<PathBuf, String>>,
    granting: bool,
    /// The companion's trust as the window gave it last.
    trust: Trust,
    /// (hardware serial, model) as the window opened the phone.
    who: Option<(String, String)>,
    /// The folders were looked for on the phone (this connection).
    detected: bool,
}

impl BackupPane {
    /// The phone was opened: its identity and backup state are read, and
    /// the run started when it is set to run on connect.
    /// `serialno`: the hardware serial the window read when it opened the
    /// phone; `model`: the device list's. With the android_id the device
    /// read, they name the phone's state without asking the phone again.
    pub fn opened(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        serialno: Option<&str>,
        model: &str,
    ) {
        self.auto_checked = false;
        self.auto_waiting = None;
        self.detected = false;
        self.who = serialno.map(|s| (s.to_owned(), model.to_owned()));
        self.load(jobs, key, dev);
    }

    /// The run on connect that waited for the connection's answer starts
    /// the frame the gate opens (`dev`: the gate's device).
    pub fn tick(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>) {
        let (Some(resume), Some(dev)) = (self.auto_waiting, dev) else {
            return;
        };
        if self.state.is_none() {
            return;
        }
        self.auto_waiting = None;
        self.auto_checked = true;
        log::info!(
            "backup: runs on connect after the answer{}",
            if resume { " (resuming)" } else { "" }
        );
        self.start(jobs, key, dev, false);
    }

    /// Whether the run on connect waits for the connection's answer: the
    /// card says so.
    pub fn waits_for_answer(&self) -> bool {
        self.auto_waiting.is_some()
    }

    /// The phone's backup state, read from this computer only (the phone
    /// is asked only where it gave no android_id when it was opened).
    fn load(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.loading {
            return;
        }
        self.loading = true;
        let (key, dev, who) = (key.clone(), dev.clone(), self.who.clone());
        jobs.spawn("backup-load", move |jobs| {
            let id = match (&who, &dev.android_id) {
                (Some((serialno, model)), Some(aid)) if !serialno.is_empty() => {
                    Ok(PhoneId::new(serialno, aid, model))
                }
                _ => backup::phone_id(&dev),
            };
            let r = id.map(|id| {
                let st = backup::load_state(&id);
                (id, st)
            });
            jobs.send(
                Event::Backup {
                    key,
                    ev: BackupEvent::Loaded(r),
                },
                None,
            );
        });
    }

    /// Which of the folders the phone has (a STAT each), when the tab is
    /// first shown for this connection.
    fn detect(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let Some(st) = &self.state else { return };
        if self.detected {
            return;
        }
        self.detected = true;
        let mut cfg = st.config.clone();
        let (key, dev) = (key.clone(), dev.clone());
        jobs.spawn("backup-detect", move |jobs| {
            let r = backup::detect(&dev, &mut cfg, &Cancel::new()).map(|()| cfg.sources);
            jobs.send(
                Event::Backup {
                    key,
                    ev: BackupEvent::Detected(r),
                },
                None,
            );
        });
    }

    /// Phone jobs stopped (the phone went, the window closes).
    pub fn stop(&mut self) {
        if let Some(r) = &self.running {
            r.cancel.cancel();
        }
        if let Some((c, _)) = &self.exporting {
            c.cancel();
        }
        if let Some((c, _)) = &self.restoring {
            c.cancel();
        }
        if let Some(c) = &self.reading_calls {
            c.cancel();
        }
    }

    /// An SMS restore runs (quitting asks first: review 0.2.0 robustness
    /// M3).
    pub fn restoring(&self) -> bool {
        self.restoring.is_some()
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
            || self.exporting.is_some()
            || self.restoring.is_some()
            || self.reading_calls.is_some()
    }

    pub fn event(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>, ev: BackupEvent) {
        match ev {
            BackupEvent::Loaded(r) => {
                self.loading = false;
                match r {
                    Ok((id, st)) => {
                        self.target_text = st
                            .config
                            .target
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        let resume = st.interrupted;
                        let auto = st.config.auto && st.config.target.is_some();
                        self.phone = Some(id);
                        self.state = Some(st);
                        self.load_error = None;
                        // (run on connect, opt-in; an interrupted run is
                        // resumed by the same switch)
                        if !self.auto_checked {
                            match (auto, dev) {
                                (true, Some(dev)) => {
                                    self.auto_checked = true;
                                    log::info!(
                                        "backup: runs on connect{}",
                                        if resume { " (resuming)" } else { "" }
                                    );
                                    self.start(jobs, key, dev, false);
                                }
                                // (the gate is shut: not dropped - it waits for
                                // the answer and is said, net-10 R10-2)
                                (true, None) => self.auto_waiting = Some(resume),
                                (false, _) => self.auto_checked = true,
                            }
                        }
                    }
                    Err(e) => self.load_error = Some(e),
                }
            }
            BackupEvent::Detected(r) => {
                if let (Ok(found), Some(st)) = (r, &mut self.state) {
                    for f in found {
                        match st.config.sources.iter_mut().find(|s| s.path == f.path) {
                            Some(s) => s.present = f.present,
                            None => st.config.sources.push(f),
                        }
                    }
                }
            }
            BackupEvent::Saved(r) => self.save_error = r.err(),
            BackupEvent::Status(s) => {
                if let Some(r) = &mut self.running {
                    r.status = s;
                }
            }
            BackupEvent::Planned(r) => {
                if self.running.as_ref().is_some_and(|r| r.dry) {
                    self.running = None;
                }
                match r {
                    Ok(p) => {
                        self.plan = Some(p);
                        self.outcome = None;
                    }
                    Err(e) => self.outcome = Some(Err(e)),
                }
            }
            BackupEvent::Progress(p) => {
                if let Some(r) = &mut self.running {
                    if p.phase == "copying" && r.copy_from.is_none() {
                        r.copy_from = Some((Instant::now(), p.bytes_done));
                    }
                    r.progress = p;
                }
            }
            BackupEvent::Done(r) => {
                self.running = None;
                if let (Ok(o), Some(st)) = (&r, &mut self.state) {
                    st.interrupted = o.stopped.is_some();
                    st.last = Some((o.summary(), backup::now_secs() as u64));
                }
                if r.is_ok() {
                    self.plan = None;
                }
                self.outcome = Some(r);
            }
            BackupEvent::ExportProgress(p) => {
                if let Some((_, q)) = &mut self.exporting {
                    *q = p;
                }
            }
            BackupEvent::Exported(r) => {
                self.exporting = None;
                self.exported = Some(r);
            }
            BackupEvent::RestoreRead(r) => self.restore_file = Some(r),
            BackupEvent::RestoreState(s) => {
                if let Some((_, st)) = &mut self.restoring {
                    *st = Some(s);
                }
            }
            BackupEvent::Restored(r) => {
                self.restoring = None;
                self.restored = Some(r);
            }
            BackupEvent::Imported(r) => {
                self.importing = false;
                self.imported = Some(r);
            }
            BackupEvent::CallsKept(l) => {
                if self.reading_calls.is_some() {
                    self.calls = Some(l);
                    self.calls_error = None;
                }
            }
            BackupEvent::Calls(r) => {
                self.reading_calls = None;
                match r {
                    Ok(l) => {
                        self.calls = Some(l);
                        self.calls_error = None;
                    }
                    Err(e) => self.calls_error = Some(e),
                }
            }
            BackupEvent::Granted(r) => {
                self.granting = false;
                match r {
                    Ok(()) => {
                        if let Some(dev) = dev {
                            self.calls_error = None;
                            self.read_calls(jobs, key, dev, self.trust, true);
                        }
                    }
                    Err(e) => {
                        self.calls_error = Some(CallError::Permission {
                            text: e,
                            grant_to: None,
                        })
                    }
                }
            }
            BackupEvent::CsvWritten(r) => self.csv_note = Some(r),
        }
    }

    /// The state kept (a job: the file is written off the GUI thread).
    fn save(&mut self, jobs: &Jobs, key: &DeviceKey) {
        let (Some(id), Some(st)) = (self.phone.clone(), self.state.clone()) else {
            return;
        };
        let key = key.clone();
        jobs.spawn("backup-save", move |jobs| {
            let r = backup::save_state(&id, &st);
            jobs.send(
                Event::Backup {
                    key,
                    ev: BackupEvent::Saved(r),
                },
                None,
            );
        });
    }

    /// A run (or, `dry`, its plan only).
    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, dry: bool) {
        let (Some(id), Some(st)) = (self.phone.clone(), self.state.clone()) else {
            return;
        };
        if self.running.is_some() {
            return;
        }
        let cancel = Cancel::new();
        self.running = Some(Running {
            cancel: cancel.clone(),
            dry,
            started: Instant::now(),
            copy_from: None,
            progress: backup::Progress::default(),
            status: "starting".into(),
        });
        self.outcome = None;
        let (key, dev) = (key.clone(), dev.clone());
        let aborted_key = key.clone();
        jobs.spawn_or(
            "backup",
            move |jobs| {
                let send = |ev| {
                    jobs.send(
                        Event::Backup {
                            key: key.clone(),
                            ev,
                        },
                        Some(&cancel),
                    );
                };
                let plan = backup::plan(&dev, &id, &st.config, &cancel, &mut |s| {
                    send(BackupEvent::Status(s.to_owned()))
                });
                if dry {
                    jobs.send(
                        Event::Backup {
                            key: key.clone(),
                            ev: BackupEvent::Planned(plan),
                        },
                        None,
                    );
                    return;
                }
                let r = plan.and_then(|plan| {
                    // (marked unfinished first: a kill mid-run is seen next time)
                    let mut st2 = st.clone();
                    st2.interrupted = true;
                    let _ = backup::save_state(&id, &st2);
                    let mut last = Instant::now();
                    let r = backup::run(&dev, plan, backup::LANES, &cancel, &mut |p| {
                        if last.elapsed().as_millis() >= 100 || p.files_done == p.files_total {
                            last = Instant::now();
                            send(BackupEvent::Progress(p.clone()));
                        }
                    });
                    if let Ok(o) = &r {
                        st2.interrupted = o.stopped.is_some();
                        st2.last = Some((o.summary(), backup::now_secs() as u64));
                        let _ = backup::save_state(&id, &st2);
                    }
                    r
                });
                jobs.send(
                    Event::Backup {
                        key,
                        ev: BackupEvent::Done(r),
                    },
                    None,
                );
            },
            move |jobs| {
                // (a run that panicked or never ran: the pane is free again -
                // review 020-robustness I4)
                jobs.post(Event::Backup {
                    key: aborted_key,
                    ev: BackupEvent::Done(Err("the backup ended by an internal error".into())),
                });
            },
        );
    }

    pub fn export(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, trust: Trust) {
        let Some(id) = self.phone.clone() else { return };
        if self.exporting.is_some() {
            return;
        }
        let cancel = Cancel::new();
        self.exporting = Some((cancel.clone(), export::Progress::default()));
        self.exported = None;
        let base = PathBuf::from(self.export_dir.trim());
        let opts = self.export_opts.clone();
        let (key, dev) = (key.clone(), dev.clone());
        jobs.spawn("export", move |jobs| {
            let mut last = Instant::now();
            let r = export::export(&dev, trust, &base, &id.folder(), &opts, &cancel, &mut |p| {
                if last.elapsed().as_millis() >= 100 {
                    last = Instant::now();
                    jobs.send(
                        Event::Backup {
                            key: key.clone(),
                            ev: BackupEvent::ExportProgress(p.clone()),
                        },
                        Some(&cancel),
                    );
                }
            });
            jobs.send(
                Event::Backup {
                    key,
                    ev: BackupEvent::Exported(r),
                },
                None,
            );
        });
    }

    /// The call log shown (the tests).
    #[doc(hidden)]
    pub fn calls_for_tests(&self) -> Option<&CallLog> {
        self.calls.as_ref()
    }

    /// Whether the call log is being read (the tests).
    #[doc(hidden)]
    pub fn calls_reading(&self) -> bool {
        self.reading_calls.is_some()
    }

    pub fn read_calls(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        trust: Trust,
        force: bool,
    ) {
        if self.reading_calls.is_some() && !force {
            return;
        }
        let cancel = Cancel::new();
        self.reading_calls = Some(cancel.clone());
        // (a list is shown: this is the user's Read again - a whole read
        // is taken as it is, even far shorter than the kept one: review
        // cache-030, D1)
        let user = self.calls.is_some();
        let (key, dev, cache) = (key.clone(), dev.clone(), self.cache.clone());
        jobs.spawn("calls", move |jobs| {
            let k2 = key.clone();
            let r =
                crate::calllog::read_cached(&dev, trust, &cancel, cache.as_ref(), user, &mut |l| {
                    jobs.send(
                        Event::Backup {
                            key: k2.clone(),
                            ev: BackupEvent::CallsKept(l),
                        },
                        None,
                    );
                });
            jobs.send(
                Event::Backup {
                    key,
                    ev: BackupEvent::Calls(r),
                },
                None,
            );
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, cx: Ctx<'_>) {
        self.trust = cx.trust;
        if self.phone.is_none() && !self.loading && self.load_error.is_none() {
            self.load(jobs, key, dev);
        }
        if self.state.is_some() && self.running.is_none() {
            self.detect(jobs, key, dev);
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.view, View::Media, "Media");
            ui.selectable_value(&mut self.view, View::Messages, "Messages & contacts");
            ui.selectable_value(&mut self.view, View::Calls, "Call log");
        });
        ui.separator();
        if let Some(e) = self.load_error.clone() {
            error_label(
                ui,
                &format!("The phone's backup settings can't be read: {e}"),
            );
            if ui.button("Try again").clicked() {
                self.load_error = None;
                self.load(jobs, key, dev);
            }
            return;
        }
        if self.view == View::Calls {
            // (the list scrolls by itself: no outer scroll area)
            self.calls_ui(ui, jobs, key, dev, &cx);
            return;
        }
        // (the window's own scroll area scrolls this view: one inside it
        // would keep controls out of reach in a small window)
        match self.view {
            View::Media => self.media_ui(ui, jobs, key, dev, &cx),
            View::Messages => self.messages_ui(ui, jobs, key, dev, &cx),
            View::Calls => {}
        }
    }

    fn media_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, cx: &Ctx<'_>) {
        ui.label("New photos and videos copied to this computer and verified (SHA-256 on both sides). Only what is new or changed is copied; nothing on the phone is changed, and nothing is ever deleted on this computer.");
        let Some(st) = self.state.as_mut() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the phone's backup settings…");
            });
            return;
        };
        let mut changed = false;
        let busy = self.running.is_some();
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Back up to:");
            let r = ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut self.target_text)
                    .hint_text("a folder on this computer")
                    .desired_width(320.0),
            );
            if r.lost_focus() || r.changed() {
                let t = PathBuf::from(self.target_text.trim());
                let want = (!self.target_text.trim().is_empty()).then_some(t);
                if want != st.config.target {
                    st.config.target = want;
                    changed = true;
                }
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Use the Files tab's folder"))
                .clicked()
            {
                let t = cx.pc_folder.join("Phone backups");
                self.target_text = t.display().to_string();
                st.config.target = Some(t);
                changed = true;
            }
        });
        if let Some(t) = &st.config.target
            && !t.is_absolute()
        {
            error_label(ui, "The folder must be a full path.");
        }
        if let (Some(t), Some(id)) = (&st.config.target, &self.phone) {
            ui.label(
                RichText::new(format!(
                    "This phone's folder: {}",
                    t.join(id.folder()).display()
                ))
                .weak(),
            );
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Folders on the phone").strong());
        let mut remove = None;
        for (k, s) in st.config.sources.iter_mut().enumerate() {
            ui.horizontal_wrapped(|ui| {
                let there = s.present != Some(false);
                if ui
                    .add_enabled(!busy, egui::Checkbox::new(&mut s.on, s.label.as_str()))
                    .changed()
                {
                    changed = true;
                }
                ui.label(RichText::new(&s.path).monospace().weak());
                if !there {
                    ui.label(RichText::new("not on this phone").weak().italics());
                }
                if s.custom && ui.add_enabled(!busy, egui::Button::new("Remove")).clicked() {
                    remove = Some(k);
                }
            });
        }
        if let Some(k) = remove {
            st.config.sources.remove(k);
            changed = true;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Add a folder:");
            ui.add(
                egui::TextEdit::singleline(&mut self.add_label)
                    .hint_text("name")
                    .desired_width(110.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.add_path)
                    .hint_text("/sdcard/…")
                    .desired_width(220.0),
            );
            let path = self.add_path.trim().trim_end_matches('/').to_owned();
            let label = self.add_label.trim().to_owned();
            let ok = !busy
                && !label.is_empty()
                && backup::in_storage(path.as_bytes())
                && !st
                    .config
                    .sources
                    .iter()
                    .any(|s| s.path == path || s.label == label);
            if ui.add_enabled(ok, egui::Button::new("Add")).clicked() {
                st.config.sources.push(SourceCfg {
                    label,
                    path,
                    on: true,
                    present: None,
                    custom: true,
                });
                self.add_label.clear();
                self.add_path.clear();
                changed = true;
            }
        });
        ui.label(
            RichText::new("Folders of the shared storage only (/sdcard, /storage). Hidden files and folders (thumbnails, the trash) are left out.")
                .weak(),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("On this computer:");
            if ui
                .add_enabled(
                    !busy,
                    egui::RadioButton::new(!st.config.by_date, "phone / folder / original path"),
                )
                .clicked()
            {
                st.config.by_date = false;
                changed = true;
            }
            if ui
                .add_enabled(
                    !busy,
                    egui::RadioButton::new(st.config.by_date, "phone / folder / year / month"),
                )
                .clicked()
            {
                st.config.by_date = true;
                changed = true;
            }
        });
        if ui
            .checkbox(&mut st.config.auto, "Run when this phone connects")
            .on_hover_text("Off unless you turn it on. Runs once each time the phone is connected and opened here; an interrupted run goes on.")
            .changed()
        {
            changed = true;
        }
        if let Some(e) = &self.save_error {
            error_label(ui, e);
        }
        let interrupted = st.interrupted;
        let last = st.last.clone();
        let can = st.config.target.as_ref().is_some_and(|t| t.is_absolute())
            && st.config.sources.iter().any(|s| s.on);
        if changed {
            self.save(jobs, key);
        }
        ui.add_space(6.0);
        crate::ui::netlink::slow_banner(ui, "a backup copies the phone's media and can be large");
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(can && !busy, egui::Button::new("What would be copied"))
                .clicked()
            {
                self.start(jobs, key, dev, true);
            }
            let label = if interrupted {
                "Resume the backup"
            } else {
                "Back up now"
            };
            if ui
                .add_enabled(can && !busy, egui::Button::new(label))
                .clicked()
            {
                self.start(jobs, key, dev, false);
            }
            if busy
                && let Some(r) = &self.running
                && ui.button("Cancel").clicked()
            {
                r.cancel.cancel();
            }
        });
        if interrupted && !busy {
            ui.label(
                RichText::new(
                    "The last backup stopped before its end: it goes on from where it stopped.",
                )
                .weak(),
            );
        }
        if let Some(r) = &self.running {
            progress_ui(ui, r);
        }
        if let Some(p) = &self.plan {
            plan_ui(ui, p, cx.privacy);
        }
        match &self.outcome {
            Some(Ok(o)) => outcome_ui(ui, o, cx.privacy),
            Some(Err(e)) => error_label(ui, e),
            None => {
                if let Some((s, t)) = last {
                    ui.label(
                        RichText::new(format!("Last run ({}): {s}", backup::utc_text(t as i64)))
                            .weak(),
                    );
                }
            }
        }
    }

    fn messages_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        cx: &Ctx<'_>,
    ) {
        ui.label("SMS, MMS and contacts read through the companion (every page) and written to a folder on this computer.");
        notice(ui, export::PRIVACY_NOTICE);
        if self.export_dir.is_empty() {
            self.export_dir = cx.pc_folder.join("Phone exports").display().to_string();
        }
        let busy = self.exporting.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.label("Export to:");
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut self.export_dir).desired_width(320.0),
            );
        });
        let o = &mut self.export_opts;
        ui.horizontal_wrapped(|ui| {
            ui.label("Messages:");
            ui.checkbox(&mut o.xml, "SMS Backup & Restore XML");
            ui.checkbox(&mut o.csv, "CSV");
            ui.checkbox(&mut o.html, "HTML to read");
            ui.checkbox(&mut o.attachments, "MMS attachments");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Contacts:");
            ui.checkbox(&mut o.contacts_vcf, "vCard");
            if o.contacts_vcf {
                ui.radio_value(&mut o.vcard4, false, "3.0");
                ui.radio_value(&mut o.vcard4, true, "4.0");
            }
            ui.checkbox(&mut o.contacts_csv, "CSV");
        });
        if export::RCS_SOURCE.is_some() {
            ui.checkbox(
                &mut o.rcs,
                "Also RCS chats from Google Messages' own database (root; read-only)",
            );
        } else {
            ui.label(RichText::new("RCS chats (Google Messages' chat features) are not in Android's message store; the root read of Google Messages is not in this build.").weak());
        }
        let can = (o.messages() || o.contacts())
            && Path::new(self.export_dir.trim()).is_absolute()
            && self.phone.is_some();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(can && !busy, egui::Button::new("Export"))
                .clicked()
            {
                self.export(jobs, key, dev, cx.trust);
            }
            if let Some((c, _)) = &self.exporting
                && ui.button("Cancel").clicked()
            {
                c.cancel();
            }
        });
        if let Some((_, p)) = &self.exporting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!(
                    "{}: {} of {} conversations, {} messages, {} attachments, {} contacts",
                    if p.phase.is_empty() {
                        "starting"
                    } else {
                        &p.phase
                    },
                    p.threads_done,
                    p.threads,
                    p.messages,
                    p.attachments,
                    p.contacts
                ));
            });
        }
        match &self.exported {
            Some(Ok(w)) => {
                ui.label(format!("Exported: {}", w.summary()));
                ui.label(RichText::new(w.dir.display().to_string()).monospace());
                ui.label(RichText::new(w.files.join(", ")).weak());
                if !w.missing.is_empty() {
                    ui.label(RichText::new("Not in the export:").strong());
                    for m in &w.missing {
                        ui.label(format!("• {m}"));
                    }
                }
            }
            Some(Err(e)) => error_label(ui, &format!("The export failed: {e}")),
            None => {}
        }
        ui.add_space(8.0);
        ui.separator();
        self.restore_ui(ui, jobs, key, dev, cx);
        ui.add_space(8.0);
        ui.separator();
        self.import_ui(ui, jobs, key, dev);
    }

    fn restore_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        cx: &Ctx<'_>,
    ) {
        ui.label(RichText::new("Restore SMS to the phone").strong());
        ui.label("Android lets only the default SMS app write messages. The companion asks on the phone, becomes the default SMS app for the restore with your yes there, adds only the SMS that are not on the phone yet, and asks you at the end to make your own messaging app the default again. MMS are not restored.");
        // (confirmation review L6: the buddy ends a restore on every way
        // out it can; a cut connection is ended on the phone by the
        // companion itself from 0.3.1 on)
        ui.label(RichText::new("If the cable or Wi-Fi is cut during a restore, the companion 0.3.1 or newer ends it on the phone by itself; with an older companion, force-stop the companion on the phone and make your messaging app the default SMS app again.").small().weak());
        let busy = self.restoring.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.label("File:");
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut self.restore_path)
                    .hint_text("…/sms-backup.xml")
                    .desired_width(320.0),
            );
            let path = PathBuf::from(self.restore_path.trim());
            if ui
                .add_enabled(
                    !busy && path.is_absolute(),
                    egui::Button::new("Read the file"),
                )
                .clicked()
            {
                self.restore_file = None;
                self.restore_confirm = false;
                let key = key.clone();
                jobs.spawn("restore-read", move |jobs| {
                    let r = std::fs::read(&path)
                        .map_err(|e| format!("{}: {e}", path.display()))
                        .and_then(|b| {
                            String::from_utf8(b).map_err(|_| "not a UTF-8 XML file".to_owned())
                        })
                        .and_then(|t| export::read_restore_file(&t))
                        .map(|f| (path, f));
                    jobs.send(
                        Event::Backup {
                            key,
                            ev: BackupEvent::RestoreRead(r),
                        },
                        None,
                    );
                });
            }
        });
        match &self.restore_file {
            Some(Ok((p, f))) => {
                ui.label(format!(
                    "{}: {} SMS{}{}",
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    f.sms.len(),
                    if f.mms > 0 {
                        format!(", {} MMS (not restored)", f.mms)
                    } else {
                        String::new()
                    },
                    if f.odd > 0 {
                        format!(", {} of no known kind (left out)", f.odd)
                    } else {
                        String::new()
                    }
                ));
                let n = f.sms.len();
                if !busy && !self.restore_confirm {
                    if ui
                        .add_enabled(
                            n > 0,
                            egui::Button::new(format!("Restore {n} SMS to the phone…")),
                        )
                        .clicked()
                    {
                        self.restore_confirm = true;
                    }
                } else if self.restore_confirm && !busy {
                    crate::ui::kit::group_frame(ui).show(ui, |ui| {
                        ui.label(format!("Write up to {n} SMS into the phone's message store? The phone asks first; SMS already there are skipped. Your messaging app has to be made the default again afterwards."));
                        ui.horizontal(|ui| {
                            if ui.button("Restore").clicked() {
                                self.restore_confirm = false;
                                let items = f.sms.clone();
                                let cancel = Cancel::new();
                                self.restoring = Some((cancel.clone(), None));
                                self.restored = None;
                                let (key, dev, trust) = (key.clone(), dev.clone(), cx.trust);
                                jobs.spawn("restore", move |jobs| {
                                    let r = export::restore(&dev, trust, &items, &cancel, &mut |s| {
                                        jobs.send(
                                            Event::Backup {
                                                key: key.clone(),
                                                ev: BackupEvent::RestoreState(s),
                                            },
                                            Some(&cancel),
                                        );
                                    });
                                    jobs.send(
                                        Event::Backup {
                                            key,
                                            ev: BackupEvent::Restored(r),
                                        },
                                        None,
                                    );
                                });
                            }
                            if ui.button("Don't restore").clicked() {
                                self.restore_confirm = false;
                            }
                        });
                    });
                }
            }
            Some(Err(e)) => error_label(ui, &format!("The file can't be restored: {e}")),
            None => {}
        }
        if let Some((c, s)) = &self.restoring {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(match s {
                    None => "Connecting to the companion…".to_owned(),
                    Some(RestoreState::Asking) => {
                        "Answer on the phone: tap the companion's notification, then Restore."
                            .into()
                    }
                    Some(RestoreState::Writing { done, total }) => {
                        format!("Writing: {done} of {total}")
                    }
                });
                if ui.button("Cancel").clicked() {
                    c.cancel();
                }
            });
        }
        match &self.restored {
            Some(Ok(r)) => {
                ui.label(format!(
                    "Restored: {} added, {} already there, {} refused.",
                    r.inserted, r.skipped, r.rejected
                ));
                ui.label(match &r.previous_default {
                    Some(p) => format!("Now make your messaging app the default again on the phone (Settings → Apps → Default apps → SMS app: {p})."),
                    None => "Now make your messaging app the default SMS app again on the phone (Settings → Apps → Default apps → SMS app).".into(),
                });
            }
            Some(Err(e)) if e.starts_with("partly restored") => {
                error_label(ui, &format!("Partly {}", &e["partly ".len()..]));
            }
            Some(Err(e)) => error_label(ui, &format!("Not restored: {e}")),
            None => {}
        }
    }

    fn import_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        ui.label(RichText::new("Contacts into the phone").strong());
        ui.label("A .vcf file is copied to the phone's Download/axross-share folder and opened in its Contacts app: you confirm the import there. No permission is needed for this.");
        ui.horizontal_wrapped(|ui| {
            ui.label("File:");
            ui.add_enabled(
                !self.importing,
                egui::TextEdit::singleline(&mut self.vcf_path)
                    .hint_text("…/contacts.vcf")
                    .desired_width(320.0),
            );
            let path = PathBuf::from(self.vcf_path.trim());
            if !self.import_confirm {
                if ui
                    .add_enabled(
                        !self.importing && path.is_absolute(),
                        egui::Button::new("Open in the phone's Contacts app…"),
                    )
                    .clicked()
                {
                    self.import_confirm = true;
                }
            } else {
                ui.label("Copy it to the phone and open it there?");
                if ui.button("Copy and open").clicked() {
                    self.import_confirm = false;
                    self.importing = true;
                    self.imported = None;
                    let (key, dev) = (key.clone(), dev.clone());
                    jobs.spawn("contacts-import", move |jobs| {
                        let r = export::import_vcf(&dev, &path, &Cancel::new());
                        jobs.send(
                            Event::Backup {
                                key,
                                ev: BackupEvent::Imported(r),
                            },
                            None,
                        );
                    });
                }
                if ui.button("Don't").clicked() {
                    self.import_confirm = false;
                }
            }
        });
        if self.importing {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Copying it to the phone…");
            });
        }
        match self.imported.clone() {
            Some(Ok(target)) => {
                ui.label("Opened on the phone: confirm the import in its Contacts app. The file holds personal data: remove it from the phone once imported (it goes by itself after an hour, at the next import).");
                if ui.button("Remove the file from the phone").clicked() {
                    let d = dev.clone();
                    jobs.spawn("contacts-import", move |_| {
                        export::remove_pushed(&d, &target)
                    });
                    self.imported = None;
                }
            }
            Some(Err(e)) => error_label(ui, &format!("Not opened: {e}")),
            None => {}
        }
    }

    fn calls_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, cx: &Ctx<'_>) {
        ui.horizontal_wrapped(|ui| {
            let busy = self.reading_calls.is_some();
            let label = if self.calls.is_some() {
                "Read again"
            } else {
                "Read the call log"
            };
            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                self.read_calls(jobs, key, dev, cx.trust, false);
            }
            if busy {
                ui.spinner();
                ui.label("Reading…");
            }
            if let Some(l) = &self.calls {
                ui.label(
                    RichText::new(format!(
                        "{} calls, read through {}",
                        l.calls.len(),
                        match l.via {
                            crate::calllog::Via::Companion => "the companion",
                            crate::calllog::Via::Shell => "the ADB shell",
                            crate::calllog::Via::Cache => "the local cache (reading the phone…)",
                        }
                    ))
                    .weak(),
                );
            }
        });
        if let Some(e) = self.calls_error.clone() {
            match e {
                CallError::Permission { text, grant_to } => {
                    crate::ui::kit::group_frame(ui).show(ui, |ui| {
                        ui.label(RichText::new("No access to the call log").strong());
                        ui.label(text);
                        if let Some(pkg) = grant_to
                            && ui
                                .add_enabled(
                                    !self.granting,
                                    egui::Button::new("Grant READ_CALL_LOG"),
                                )
                                .clicked()
                        {
                            self.granting = true;
                            let (key, dev) = (key.clone(), dev.clone());
                            jobs.spawn("calls-grant", move |jobs| {
                                let r = crate::calllog::grant(&dev, &pkg);
                                jobs.send(
                                    Event::Backup {
                                        key,
                                        ev: BackupEvent::Granted(r),
                                    },
                                    None,
                                );
                            });
                        }
                    });
                }
                CallError::Other(t) => error_label(ui, &format!("The call log can't be read: {t}")),
            }
        }
        let Some(log) = &self.calls else {
            return;
        };
        if let Some(n) = &log.note {
            ui.label(RichText::new(n).weak());
        }
        let sims: Vec<String> = {
            let mut s: Vec<String> = log
                .calls
                .iter()
                .map(|c| c.sim.clone())
                .filter(|s| !s.is_empty())
                .collect();
            s.sort();
            s.dedup();
            s
        };
        ui.horizontal_wrapped(|ui| {
            ui.label("Show:");
            ui.selectable_value(&mut self.kind_filter, None, "all");
            for k in CallKind::FILTERS {
                ui.selectable_value(&mut self.kind_filter, Some(k), k.label());
            }
            if sims.len() > 1 {
                ui.separator();
                ui.selectable_value(&mut self.sim_filter, None, "every SIM");
                for s in &sims {
                    ui.selectable_value(&mut self.sim_filter, Some(s.clone()), s.as_str());
                }
            }
        });
        let shown = self.shown(log, cx.privacy);
        ui.horizontal_wrapped(|ui| {
            ui.label("Search:");
            // (in privacy mode no search: its result would show whether a
            // name or number is in the log - review 0.2.0 privacy I5)
            ui.add_enabled(
                !cx.privacy,
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("number or name")
                    .desired_width(200.0),
            )
            .on_disabled_hover_text(
                "Privacy mode is on: a search would show whether a name or number is in the log.",
            );
            if self.calls_dir.is_empty() {
                self.calls_dir = cx.pc_folder.display().to_string();
            }
            ui.separator();
            ui.add(egui::TextEdit::singleline(&mut self.calls_dir).desired_width(220.0));
            let dir = PathBuf::from(self.calls_dir.trim());
            if ui
                .add_enabled(dir.is_absolute(), egui::Button::new("Export CSV"))
                .on_hover_text("The whole list as shown (the filters apply), numbers and names in full: personal data, written for you alone (0600).")
                .clicked()
            {
                let shown: Vec<crate::calllog::Call> = shown.iter().map(|c| (*c).clone()).collect();
                let key = key.clone();
                jobs.spawn("calls-csv", move |jobs| {
                    let r = crate::calllog::write_csv(&dir, &shown);
                    jobs.send(
                        Event::Backup {
                            key,
                            ev: BackupEvent::CsvWritten(r),
                        },
                        None,
                    );
                });
            }
        });
        match &self.csv_note {
            Some(Ok(p)) => {
                ui.label(RichText::new(format!("Written: {}", p.display())).weak());
            }
            Some(Err(e)) => error_label(ui, e),
            None => {}
        }
        if cx.privacy {
            ui.label(RichText::new("Privacy mode: numbers and names hidden.").weak());
        }
        ui.separator();
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        egui::ScrollArea::vertical()
            .id_salt("calls-list")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, shown.len(), |ui, range| {
                egui::Grid::new("calls-grid")
                    .striped(true)
                    .num_columns(6)
                    .min_row_height(row_h - 2.0)
                    .show(ui, |ui| {
                        for c in &shown[range] {
                            ui.label(backup::utc_text((c.date / 1000) as i64));
                            let color = match c.kind {
                                CallKind::Missed | CallKind::Rejected | CallKind::Blocked => {
                                    Some(crate::theme::palette(ui.ctx()).bad)
                                }
                                _ => None,
                            };
                            let kind = if c.video {
                                format!("{} (video)", c.kind.label())
                            } else {
                                c.kind.label().to_owned()
                            };
                            match color {
                                Some(col) => ui.colored_label(col, kind),
                                None => ui.label(kind),
                            };
                            let (num, name) = if cx.privacy {
                                (
                                    if c.number.is_empty() {
                                        String::new()
                                    } else {
                                        buddy_messages::model::masked_number(&c.number)
                                    },
                                    if c.name.is_empty() {
                                        String::new()
                                    } else {
                                        "•••".into()
                                    },
                                )
                            } else {
                                (c.number.clone(), c.name.clone())
                            };
                            ui.label(if num.is_empty() {
                                RichText::new("hidden number").italics().weak()
                            } else {
                                RichText::new(num).monospace()
                            });
                            ui.label(name);
                            ui.label(crate::calllog::duration_text(c.duration));
                            ui.label(c.sim.as_str());
                            ui.end_row();
                        }
                    });
            });
    }

    /// The calls the filters and the search let through.
    fn shown<'a>(&self, log: &'a CallLog, privacy: bool) -> Vec<&'a crate::calllog::Call> {
        let q = if privacy { "" } else { self.search.trim() };
        log.calls
            .iter()
            .filter(|c| self.kind_filter.is_none_or(|k| c.kind == k))
            .filter(|c| self.sim_filter.as_ref().is_none_or(|s| &c.sim == s))
            .filter(|c| c.matches(q))
            .collect()
    }
}

fn notice(ui: &mut Ui, text: &str) {
    crate::ui::kit::group_frame(ui).show(ui, |ui| {
        ui.label(RichText::new(text).color(crate::theme::palette(ui.ctx()).warn));
    });
}

fn progress_ui(ui: &mut Ui, r: &Running) {
    let p = &r.progress;
    if r.dry || (p.files_total == 0 && p.phase.is_empty()) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!("{} ({}s)", r.status, r.started.elapsed().as_secs()));
        });
        return;
    }
    let frac = if p.bytes_total > 0 {
        p.bytes_done as f32 / p.bytes_total as f32
    } else {
        0.0
    };
    ui.add(egui::ProgressBar::new(frac.clamp(0.0, 1.0)).show_percentage());
    let eta = r.copy_from.and_then(|(t, from)| {
        let secs = t.elapsed().as_secs_f64();
        let done = p.bytes_done.saturating_sub(from) as f64;
        (secs > 2.0 && done > 0.0).then(|| {
            let rate = done / secs;
            (
                rate,
                (p.bytes_total.saturating_sub(p.bytes_done) as f64 / rate) as u64,
            )
        })
    });
    ui.label(format!(
        "{}: {} of {} files, {} of {}{}",
        p.phase,
        p.files_done,
        p.files_total,
        human_bytes(p.bytes_done),
        human_bytes(p.bytes_total),
        match eta {
            Some((rate, left)) => format!(
                " - {}/s, about {} left",
                human_bytes(rate as u64),
                crate::calllog::duration_text(left)
            ),
            None => String::new(),
        }
    ));
}

fn plan_ui(ui: &mut Ui, p: &Plan, privacy: bool) {
    crate::ui::kit::group_frame(ui).show(ui, |ui| {
        ui.label(RichText::new("What would be copied").strong());
        ui.label(p.summary());
        for (k, s) in p.sources.iter().enumerate() {
            ui.label(format!(
                "{s}: {} files",
                p.per_source.get(k).copied().unwrap_or(0)
            ));
        }
        for (l, w) in &p.left {
            ui.label(RichText::new(format!("{l}: left out - {w}")).weak());
        }
        if p.hidden + p.links > 0 {
            ui.label(
                RichText::new(format!(
                    "{} hidden and {} links left out",
                    p.hidden, p.links
                ))
                .weak(),
            );
        }
        if !privacy && !p.items.is_empty() {
            egui::CollapsingHeader::new(format!("The files ({})", p.items.len()))
                .id_salt("plan-files")
                .show(ui, |ui| {
                    for it in p.items.iter().take(500) {
                        let why = match it.kind {
                            Kind::New => "new",
                            Kind::Changed => "changed",
                            Kind::Missing => "copy gone",
                            Kind::Adopt => "check",
                        };
                        let to = it
                            .dst
                            .strip_prefix(&p.phone_dir)
                            .unwrap_or(&it.dst)
                            .display()
                            .to_string();
                        ui.label(
                            RichText::new(format!(
                                "{why:9} {} → {to}",
                                buddy_adb::text::show_bytes(&it.src, 120)
                            ))
                            .monospace(),
                        );
                    }
                    if p.items.len() > 500 {
                        ui.label(format!("… and {} more", p.items.len() - 500));
                    }
                });
        }
    });
}

fn outcome_ui(ui: &mut Ui, o: &Outcome, privacy: bool) {
    ui.label(RichText::new(format!("Backup: {}", o.summary())).strong());
    ui.label(
        RichText::new(o.phone_dir.display().to_string())
            .monospace()
            .weak(),
    );
    for (l, w) in &o.left {
        ui.label(RichText::new(format!("{l}: left out - {w}")).weak());
    }
    if !o.errors.is_empty() {
        egui::CollapsingHeader::new(format!("{} file(s) not backed up", o.failed()))
            .id_salt("backup-errors")
            .show(ui, |ui| {
                for (f, why) in o.errors.iter().take(200) {
                    if privacy {
                        ui.label(why);
                    } else {
                        ui.label(format!("{f}: {why}"));
                    }
                }
            });
    }
}

/// The trust the tab's companion sessions use (the Messages tab's).
pub fn trust_of(m: &super::messages::MessagesPane) -> Trust {
    Trust {
        allow_unpinned: m.allow_unpinned,
        allow_debug: false,
        accept: m.accept,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_default_config_has_the_known_folders() {
        let c = crate::backup::Config::default();
        assert!(c.sources.iter().any(|s| s.path == "/sdcard/DCIM" && s.on));
        assert!(!c.auto, "run on connect is opt-in");
    }
}
