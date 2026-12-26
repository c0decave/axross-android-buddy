//! Boot and root: the wizards (SPEC "Boot and root"; DESIGN 4.1). Each is a
//! list of steps; a step that changes the phone goes through the existing
//! gates - gate B (the question with the identity read again) for what
//! runs over ADB, the fastboot pane's question (the identity, the image's
//! stamp, and the typed serial for anything that erases or weakens the
//! phone) for single fastboot changes, and one typed-serial question for
//! a whole plan (factory image, GSI) that lists every step it writes.
//! Every job runs on a worker; the window only draws and starts them.
//!
//! What is never built here: FRP bypass, carrier-unlock work-arounds,
//! anything that gets around `get_unlock_ability` = 0, EDL or emergency
//! flashing, IMEI/serial/NV writes, modem FTM switching.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use buddy_adb::{Adb, Cancel, DeviceEntry, RebootTarget};
use buddy_device::Device;
use buddy_device::bootroot::{Line, Module, ModuleAction, StockReport, Verdict};
use buddy_device::info::human_bytes;
use buddy_fastboot::factory::{Factory, Fit, Parts, Step};
use buddy_fastboot::plan::{End, Expect, Note};
use buddy_fastboot::zip::parse_sha256;
use buddy_fastboot::{Change, Fastboot, FbDevice, Identity, Lock, RebootTarget as FbTarget, Slot};
use egui::{RichText, Ui};

use super::fastboot::FbPane;
use super::{AskAction, AskOut, delayed_spinner, error_label, gate_banner};
use crate::bootroot::{self as job, ApkFrom, BootEvent, MAGISK_PINS, OtaInfo, Out};
use crate::jobs::{DeviceKey, Jobs};

/// The fastbootd comparison ran and every image it covers is the factory
/// image's (a refused fetch is not a pass).
pub fn compared_ok(lines: &[Line]) -> bool {
    !lines.is_empty() && lines.iter().all(|l| l.verdict == Verdict::Pass)
}

/// Whether the relock wizard lets the lock go ahead: the stock check passed
/// (with the factory image) and the boot images compared equal in
/// fastbootd - or the expert override was typed (review 0.2.0 security M3).
pub fn lock_allowed(w: &Wizard) -> bool {
    w.override_ok
        || w.report
            .as_ref()
            .is_some_and(|r| r.stock() && !r.already_locked && compared_ok(&w.fetch_lines))
}

/// The phrase the relock override must be typed with.
pub const OVERRIDE_PHRASE: &str = "I accept the brick risk";

/// A job a step starts once the step's borrows end.
type Act<'a> = Box<dyn FnOnce(&mut BootUi) + 'a>;

const TWRP_CHECK: &str = "check the TWRP image";

/// The backup step's words: the Backups feature (its own branch) hooks in
/// here; until then the Apps tab's per-app backup.
pub const BACKUP_HOOK: &str = "Back up first: photos and videos (Files), apps (Apps → Back up), messages - everything on the phone is erased by an unlock.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unlock,
    Relock,
    Magisk { after_ota: bool },
    Twrp,
    Sideload,
    Factory,
    Gsi,
    Root,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Unlock => "Unlock the bootloader",
            Kind::Relock => "Relock the bootloader (stock check)",
            Kind::Magisk { after_ota: false } => "Root with Magisk",
            Kind::Magisk { after_ota: true } => "Root again after an update (Magisk)",
            Kind::Twrp => "TWRP (start once)",
            Kind::Sideload => "Install an OTA package (sideload)",
            Kind::Factory => "Flash a factory image",
            Kind::Gsi => "GSI and Dynamic System Updates",
            Kind::Root => "Root extras",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Kind::Unlock => {
                "Checks that unlocking is allowed, erases the phone, unlocks with the phone's own confirmation."
            }
            Kind::Relock => {
                "Locks only a phone that runs the maker's unchanged software - anything else would not start."
            }
            Kind::Magisk { after_ota: false } => {
                "Pixel first: the matching factory image's boot image, patched in Magisk, flashed back."
            }
            Kind::Magisk { after_ota: true } => {
                "An update replaced the patched image: patch the new build's image again."
            }
            Kind::Twrp => {
                "Finds the official TWRP for the phone and starts it once - never flashed."
            }
            Kind::Sideload => "Sends an OTA package to recovery's \"Apply update from ADB\".",
            Kind::Factory => {
                "Google's flash-all, step by step: bootloader, radio, images; data kept unless you choose."
            }
            Kind::Gsi => "Try a GSI next to the installed system (DSU), or flash one in fastbootd.",
            Kind::Root => {
                "Magisk modules, a full backup of an app with its data, the system CA store."
            }
        }
    }

    pub const ALL: [Kind; 9] = [
        Kind::Unlock,
        Kind::Relock,
        Kind::Magisk { after_ota: false },
        Kind::Magisk { after_ota: true },
        Kind::Twrp,
        Kind::Sideload,
        Kind::Factory,
        Kind::Gsi,
        Kind::Root,
    ];
}

/// An action over ADB behind gate B (src/ui/mod.rs `AskAction::Boot`).
#[derive(Clone, Debug)]
pub enum BootAction {
    /// An app's data replaced from a backup (typed serial).
    Restore { package: String, tar: PathBuf },
    /// A Magisk module removed at the next restart.
    ModuleRemove(String),
}

impl BootAction {
    pub fn typed(&self) -> bool {
        matches!(self, BootAction::Restore { .. })
    }
}

pub struct Job {
    pub id: u64,
    pub what: String,
    pub since: Instant,
    pub progress: Option<(u64, u64)>,
    /// A sideload's cancel.
    pub cancel: Option<Cancel>,
    /// A plan's stop (between steps) and its hard cancel.
    pub stop: Option<Arc<AtomicBool>>,
    pub hard: Option<Arc<AtomicBool>>,
}

/// One wizard's state (every kind's fields; each kind uses its own).
#[derive(Default)]
pub struct Wizard {
    pub kind: Option<Kind>,
    pub serial: String,
    pub work: PathBuf,
    pub notice: Option<(String, bool)>,
    pub props: Option<BTreeMap<String, String>>,
    /// A fastboot change asked through the pane: its description, to see
    /// it end.
    pub waiting_for: Option<String>,
    pub finished: Vec<String>,
    // unlock
    pub ability: Option<Option<bool>>,
    pub erase_ack: bool,
    pub backup_ack: bool,
    // relock
    pub report: Option<StockReport>,
    pub factory_path: String,
    pub factory_sha: String,
    pub override_open: bool,
    pub override_text: String,
    pub override_ok: bool,
    pub fetch_lines: Vec<Line>,
    /// The Fastboot pane's change count when the relock wizard first saw
    /// it: a change after the check makes the check stale (review 0.2.0
    /// security M3).
    pub pane_changes: Option<(String, u64)>,
    // magisk
    pub tag: String,
    pub apk_file: String,
    pub apk_said: Option<String>,
    pub image: Option<(PathBuf, String)>,
    pub pushed: Option<String>,
    /// The phone's clock right before the copy (a patched image must be
    /// newer: review 0.2.0 security H1).
    pub pushed_at: Option<i64>,
    pub patched: Option<PathBuf>,
    /// What the flash question shows of the patched image (its name,
    /// maker, time, SHA-256).
    pub patched_info: Option<String>,
    pub both_slots: bool,
    // twrp
    pub twrp_img: String,
    pub twrp_sha: String,
    pub twrp_ok: Option<PathBuf>,
    // sideload
    pub ota_path: String,
    pub ota_sha: String,
    pub ota: Option<OtaInfo>,
    pub sideload_end: Option<(String, bool)>,
    // factory / gsi plans
    pub factory: Option<Factory>,
    pub fit: Option<Fit>,
    pub wipe: bool,
    pub parts: Option<Parts>,
    pub steps: Vec<Step>,
    pub plan_done: Vec<usize>,
    pub plan_journal: Option<PathBuf>,
    pub plan_end: Option<Result<End, String>>,
    pub gsi_path: String,
    pub gsi_sha: String,
    pub gsi_dsu: bool,
    pub userdata_gib: u64,
    pub gsi: Option<(PathBuf, Option<PathBuf>)>,
    pub disable_vbmeta: bool,
    // root extras
    pub root: Option<bool>,
    pub modules: Option<Vec<Module>>,
    pub package: String,
    pub restore_dir: String,
}

/// The typed question before a plan: every step it writes, listed.
pub struct PlanAsk {
    pub serial: String,
    pub usb: String,
    pub steps: Vec<Step>,
    pub typed: String,
    pub identity: Identity,
    pub expect: Expect,
    pub resume: Option<PathBuf>,
}

#[derive(Default)]
pub struct BootUi {
    pub wizard: Option<Wizard>,
    pub job: Option<Job>,
    pub plan_ask: Option<PlanAsk>,
    /// A tab the wizard asks the window to show (Apps, Certificates).
    pub open_tab: Option<super::Tab>,
    next_id: u64,
    /// The plan runner's limits (the tests shorten the restart pause).
    pub limits: buddy_fastboot::plan::Limits,
}

fn sha_of(s: &str) -> Result<Option<[u8; 32]>, String> {
    if s.trim().is_empty() {
        return Ok(None);
    }
    parse_sha256(s)
        .map(Some)
        .ok_or_else(|| "the SHA-256 is not 64 hex digits".to_owned())
}

fn path_of(s: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(s.trim());
    if !p.is_absolute() {
        return Err("give the file's absolute path".into());
    }
    Ok(p)
}

fn verdict_text(ui: &Ui, v: Verdict) -> RichText {
    let pal = crate::theme::palette(ui.ctx());
    match v {
        Verdict::Pass => RichText::new("ok").color(pal.ok),
        Verdict::Fail => RichText::new("NOT STOCK").color(pal.bad).strong(),
        Verdict::Unknown => RichText::new("unknown").color(pal.warn).strong(),
    }
}

fn lines_grid(ui: &mut Ui, id: &str, lines: &[Line]) {
    egui::Grid::new(id)
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            for l in lines {
                ui.label(&l.what);
                ui.label(verdict_text(ui, l.verdict));
                ui.add(egui::Label::new(&l.detail).wrap());
                ui.end_row();
            }
        });
}

fn heading(ui: &mut Ui, n: usize, title: &str, done: bool) {
    ui.add_space(6.0);
    let mark = if done {
        "✔".to_owned()
    } else {
        format!("{n}.")
    };
    ui.label(RichText::new(format!("{mark} {title}")).strong());
}

fn warn(ui: &mut Ui, text: &str) {
    ui.colored_label(crate::theme::palette(ui.ctx()).warn, text);
}

fn path_field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    ui.horizontal_wrapped(|ui| {
        let l = ui.label(label);
        ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(380.0)
                .hint_text(hint),
        )
        .labelled_by(l.id);
    });
}

impl BootUi {
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Starts a wizard for the phone `serial` (an earlier one is closed).
    pub fn start(&mut self, jobs: &Jobs, kind: Kind, serial: &str) {
        self.close(jobs);
        self.wizard = Some(Wizard {
            kind: Some(kind),
            serial: serial.to_owned(),
            // (a folder per wizard: the one closed before is removed on a
            // worker, never this one's)
            work: job::work_dir(serial).join(format!(
                "w{}-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0),
                self.next_id
            )),
            tag: MAGISK_PINS[0].0.to_owned(),
            userdata_gib: 8,
            gsi_dsu: true,
            ..Default::default()
        });
    }

    /// The wizard closed: its work folder removed.
    pub fn close(&mut self, jobs: &Jobs) {
        if let Some(w) = self.wizard.take() {
            job::tidy(jobs, w.work);
        }
        self.job = None;
        self.plan_ask = None;
    }

    fn begin(&mut self, what: &str) -> u64 {
        let id = self.id();
        self.job = Some(Job {
            id,
            what: what.to_owned(),
            since: Instant::now(),
            progress: None,
            cancel: None,
            stop: None,
            hard: None,
        });
        if let Some(w) = &mut self.wizard {
            w.notice = None;
        }
        id
    }

    /// A job's answer.
    pub fn event(&mut self, ev: BootEvent) {
        let Some(j) = &mut self.job else { return };
        if j.id != ev.id {
            return;
        }
        let Some(w) = &mut self.wizard else {
            self.job = None;
            return;
        };
        let mut end = true;
        let fail = |w: &mut Wizard, e: String| w.notice = Some((e, true));
        match ev.out {
            Out::Progress(n, total, _) => {
                j.progress = Some((n, total));
                end = false;
            }
            Out::Text(Ok(t)) if t.starts_with("plan journal: ") => {
                w.plan_journal = Some(PathBuf::from(&t["plan journal: ".len()..]));
                end = false;
            }
            Out::Text(r) => match r {
                Ok(t) => {
                    w.finished.push(j.what.clone());
                    w.notice = Some((t, false));
                }
                Err(e) => fail(w, e),
            },
            Out::Props(r) => match r {
                Ok(p) => w.props = Some(p),
                Err(e) => fail(w, e),
            },
            Out::Report(r) => match r {
                Ok(rep) => {
                    w.report = Some(rep);
                    w.fetch_lines.clear();
                }
                Err(e) => fail(w, e),
            },
            Out::Ability(r) => match r {
                Ok(a) => w.ability = Some(a),
                Err(e) => fail(w, e),
            },
            Out::Factory(r) => match r {
                Ok(f) => {
                    w.factory = Some(f);
                    w.fit = None;
                    w.parts = None;
                    w.steps.clear();
                }
                Err(e) => fail(w, e),
            },
            Out::Parts(r) => match r {
                Ok(p) => w.parts = Some(p),
                Err(e) => fail(w, e),
            },
            Out::Image(r) => match r {
                Ok(i) => {
                    w.image = Some(i);
                    // (another stock image: what was copied and fetched
                    // for the one before is not its - confirmation review
                    // I2)
                    w.pushed = None;
                    w.pushed_at = None;
                    w.patched = None;
                    w.patched_info = None;
                }
                Err(e) => fail(w, e),
            },
            Out::Apk(r) => match r {
                Ok(t) => w.apk_said = Some(t),
                Err(e) => fail(w, e),
            },
            Out::Pushed(r) => match r {
                Ok((p, t)) => {
                    w.pushed = Some(p);
                    w.pushed_at = Some(t);
                    // (a patched image fetched before is not of this copy)
                    w.patched = None;
                    w.patched_info = None;
                }
                Err(e) => fail(w, e),
            },
            Out::Patched(r) => match r {
                Ok((p, info)) => {
                    w.patched = Some(p);
                    w.patched_info = Some(info);
                }
                Err(e) => {
                    w.patched = None;
                    w.patched_info = None;
                    fail(w, e);
                }
            },
            Out::Ota(r) => match r {
                Ok(o) => w.ota = Some(o),
                Err(e) => fail(w, e),
            },
            Out::Sideloaded(r) => {
                use buddy_adb::sideload::Outcome;
                w.sideload_end = Some(match r {
                    Ok(Outcome::Installed) => (
                        "The phone took the package: recovery installs it now - watch its screen, then choose \"Reboot system now\".".into(),
                        false,
                    ),
                    Ok(Outcome::Refused) => (
                        "The phone refused the package (recovery says why on its screen): nothing was installed.".into(),
                        true,
                    ),
                    Err(e) => (format!("The sideload did not finish: {e}. Nothing is installed by a package that did not arrive whole; start it again."), true),
                });
            }
            Out::Plan(n) => {
                if let Note::Done(i, _) = n
                    && !w.plan_done.contains(&i)
                {
                    w.plan_done.push(i);
                }
                if let Note::Running(i) | Note::Waiting(i) = n {
                    j.what = format!(
                        "step {} of {}: {}",
                        i + 1,
                        w.steps.len(),
                        w.steps.get(i).map(|s| s.what.as_str()).unwrap_or("")
                    );
                }
                end = false;
            }
            Out::PlanEnd(r) => {
                if let Ok(e) = &r {
                    w.plan_done = e.done.clone();
                }
                w.plan_end = Some(r);
            }
            Out::Root(r) => match r {
                Ok(b) => w.root = Some(b),
                Err(e) => fail(w, e),
            },
            Out::Modules(r) => match r {
                Ok(m) => w.modules = Some(m),
                Err(e) => fail(w, e),
            },
            Out::Gsi(r) => match r {
                Ok(g) => w.gsi = Some(g),
                Err(e) => fail(w, e),
            },
            Out::Lines(r) => match r {
                Ok(l) => w.fetch_lines = l,
                Err(e) => fail(w, e),
            },
        }
        if end {
            self.job = None;
        }
    }

    /// An action of gate B said yes to (src/ui/mod.rs).
    pub fn run_action(
        &mut self,
        jobs: &Jobs,
        dev: Device,
        identity: buddy_device::identity::Identity,
        a: BootAction,
    ) {
        match a {
            BootAction::Restore { package, tar } => {
                let id = self.begin(&format!("put back the data of {package}"));
                // (a Stop button, and quitting asks first: review 0.2.0
                // robustness L2)
                let cancel = Cancel::new();
                if let Some(j) = &mut self.job {
                    j.cancel = Some(cancel.clone());
                }
                job::restore(jobs, id, dev, identity, package, tar, cancel);
            }
            BootAction::ModuleRemove(m) => {
                let id = self.begin(&format!("remove the module {m}"));
                job::module_remove(jobs, id, dev, identity, m);
            }
        }
    }

    fn job_line(&mut self, ui: &mut Ui) {
        let Some(j) = &self.job else { return };
        let mut cancel = false;
        let mut stop = false;
        ui.horizontal_wrapped(|ui| {
            delayed_spinner(ui, Some(j.since));
            let p = j
                .progress
                .map(|(n, t)| format!(" - {} of {}", human_bytes(n), human_bytes(t)))
                .unwrap_or_default();
            ui.label(format!("{}{p} … {} s", j.what, j.since.elapsed().as_secs()));
            if j.cancel.is_some() && ui.button("Stop").clicked() {
                cancel = true;
            }
            if j.stop.is_some() && ui.button("Stop after this step").clicked() {
                stop = true;
            }
        });
        if cancel && let Some(c) = &j.cancel {
            c.cancel();
        }
        if stop && let Some(s) = &j.stop {
            s.store(true, Ordering::SeqCst);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }

    fn header(&mut self, ui: &mut Ui, jobs: &Jobs) -> bool {
        let Some(w) = &self.wizard else { return false };
        let mut close = false;
        ui.horizontal(|ui| {
            crate::ui::kit::section(ui, w.kind.map(Kind::title).unwrap_or(""));
            ui.label(
                RichText::new(format!("phone {}", w.serial))
                    .monospace()
                    .weak(),
            );
            if ui
                .add_enabled(self.job.is_none(), egui::Button::new("Close"))
                .clicked()
            {
                close = true;
            }
        });
        if close {
            self.close(jobs);
            return false;
        }
        self.job_line(ui);
        if let Some(w) = &self.wizard
            && let Some((t, err)) = &w.notice
        {
            if *err {
                error_label(ui, t);
            } else {
                ui.label(t);
            }
        }
        true
    }

    /// The warnings above every wizard.
    fn banner(ui: &mut Ui) {
        gate_banner(
            ui,
            "These change how the phone starts. A wrong image or an interrupted write can leave it unable to start; unlocking and locking erase everything on it.",
        );
        ui.label(
            RichText::new("Only the official routes: nothing here gets around a locked-down bootloader (get_unlock_ability 0), FRP or a carrier lock, and nothing writes IMEI, serial or modem settings.")
                .small()
                .weak(),
        );
    }

    /// The menu of wizards.
    fn menu(&mut self, ui: &mut Ui, jobs: &Jobs, serial: &str) {
        Self::banner(ui);
        ui.add_space(6.0);
        egui::Grid::new("boot-menu")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for k in Kind::ALL {
                    if ui.button(k.title()).clicked() {
                        self.start(jobs, k, serial);
                    }
                    ui.add(egui::Label::new(RichText::new(k.blurb()).weak()).wrap());
                    ui.end_row();
                }
            });
    }

    // --- the ADB side: the "Boot and root" tab ---

    /// The tab for a phone over ADB. `ask` gets a gate-B question.
    #[allow(clippy::too_many_arguments)]
    pub fn adb_tab(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        entry: &DeviceEntry,
        pc_dir: &Path,
        ask: &mut AskOut,
    ) {
        // (said up front, before a step is taken: every wizard here ends in
        // a restart into a mode with no network - review net-1, wizards)
        if let Some(why) = crate::netlink::usb_only(
            &key.serial,
            "the bootloader, fastboot, recovery, sideload and root wizards",
        ) {
            crate::ui::kit::banner(ui, crate::ui::kit::Banner::Warn, &why, &[], false);
            ui.add_space(4.0);
        }
        if self.wizard.as_ref().is_none_or(|w| w.serial != key.serial) {
            if let Some(w) = &self.wizard {
                ui.label(format!(
                    "A wizard is open for the phone {} - it is shown with that phone.",
                    w.serial
                ));
                if ui.button("Close it").clicked() {
                    self.close(jobs);
                }
                ui.separator();
            }
            // (the window's own scrolling carries it: no inner scroll area)
            if self.wizard.is_none() {
                self.menu(ui, jobs, &key.serial);
            }
            return;
        }
        if !self.header(ui, jobs) {
            return;
        }
        {
            let kind = self.wizard.as_ref().and_then(|w| w.kind);
            match kind {
                Some(Kind::Unlock) => self.unlock_adb(ui, jobs, dev, ask),
                Some(Kind::Relock) => self.relock_adb(ui, jobs, dev, ask),
                Some(Kind::Magisk { after_ota }) => self.magisk_adb(ui, jobs, dev, after_ota, ask),
                Some(Kind::Twrp) => self.twrp_adb(ui, entry, ask),
                Some(Kind::Sideload) => self.sideload_adb(ui, jobs, entry, ask),
                Some(Kind::Factory) => self.factory_adb(ui, jobs, ask),
                Some(Kind::Gsi) => self.gsi_adb(ui, jobs, dev, ask),
                Some(Kind::Root) => self.root_adb(ui, jobs, dev, pc_dir, ask),
                None => {}
            }
        }
    }

    fn reboot_ask(target: RebootTarget, why: &str) -> AskOut {
        Some((
            format!("Restart into {}?", target.label()),
            why.to_owned(),
            "Restart".into(),
            AskAction::Reboot(target),
        ))
    }

    fn busy_ui(&self) -> bool {
        self.job.is_some()
    }

    fn unlock_adb(&mut self, ui: &mut Ui, jobs: &Jobs, dev: &Device, ask: &mut AskOut) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        heading(ui, 1, "Is unlocking allowed?", w.props.is_some());
        ui.label("Android's developer option \"OEM unlocking\" must be on (Settings → System → Developer options). If it is greyed out, the carrier or the maker does not allow unlocking: then this phone cannot be unlocked the official way, and this program does not try any other.");
        let mut read = false;
        if ui
            .add_enabled(!busy, egui::Button::new("Check the phone"))
            .clicked()
        {
            read = true;
        }
        let mut allowed = None;
        if let Some(p) = &w.props {
            allowed = buddy_device::bootroot::oem_unlock_allowed(p);
            let locked = p.get("ro.boot.flash.locked").map(String::as_str);
            match allowed {
                Some(true) => ui.label("OEM unlocking: on."),
                Some(false) => {
                    error_label(
                        ui,
                        "OEM unlocking is OFF. Turn it on in the developer options, then check again. Greyed out: unlocking is not allowed on this phone - stop here.",
                    );
                    ui.label("")
                }
                None => {
                    warn(
                        ui,
                        "The phone does not say (sys.oem_unlock_allowed): the bootloader is asked in step 4.",
                    );
                    ui.label("")
                }
            };
            if locked == Some("0") {
                warn(
                    ui,
                    "The bootloader is already unlocked (ro.boot.flash.locked=0).",
                );
            }
        }
        heading(ui, 2, "Everything on the phone is erased", w.erase_ack);
        ui.label("Unlocking resets the phone to factory settings: apps, photos, messages, accounts - all gone. The phone's own protection asks for its owner's Google account after the reset (FRP); this program does not touch that.");
        ui.checkbox(
            &mut w.erase_ack,
            "I understand that all data on the phone is erased",
        );
        heading(ui, 3, "Back up first", w.backup_ack);
        ui.label(BACKUP_HOOK);
        ui.horizontal(|ui| {
            if ui.button("Open Apps (Back up)").clicked() {
                self.open_tab = Some(super::Tab::Apps);
            }
            if ui.button("Open Files").clicked() {
                self.open_tab = Some(super::Tab::Files);
            }
        });
        let Some(w) = &mut self.wizard else { return };
        ui.checkbox(&mut w.backup_ack, "I have a backup, or need none");
        heading(ui, 4, "Restart into the bootloader", false);
        ui.label("The rest happens in fastboot mode: this wizard goes on in the phone's Fastboot view on the left.");
        let ok = w.erase_ack && w.backup_ack && allowed != Some(false) && w.props.is_some();
        if ui
            .add_enabled(
                ok && !busy,
                egui::Button::new("Restart into the bootloader…"),
            )
            .clicked()
        {
            *ask = Self::reboot_ask(
                RebootTarget::Bootloader,
                "The phone restarts into its bootloader (fastboot mode) for the unlock.",
            );
        }
        if read {
            let id = self.begin("read the phone");
            job::props(jobs, id, dev.clone());
        }
    }

    fn relock_adb(&mut self, ui: &mut Ui, jobs: &Jobs, dev: &Device, ask: &mut AskOut) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        ui.label("Locking a phone that runs anything but the maker's unchanged, verified software can leave it unable to start - a brick that only the maker can fix. So the lock is refused unless every check below passes.");
        heading(
            ui,
            1,
            "Check the software (stock and verified)",
            w.report.is_some(),
        );
        ui.label("Needed for the lock: the factory image of the build the phone runs. Its vbmeta is compared with what the phone started, and in fastbootd its boot images with the phone's. Without it the check can't tell the maker's build from a custom OS or a patched boot image with its root app removed (only the expert override is left).");
        path_field(
            ui,
            "Factory image (.zip):",
            &mut w.factory_path,
            "/path/to/<device>-<build>-factory-<hash>.zip",
        );
        path_field(
            ui,
            "Its SHA-256:",
            &mut w.factory_sha,
            "as Google's page lists it (recommended)",
        );
        let mut start = None;
        if ui
            .add_enabled(!busy, egui::Button::new("Run the stock check"))
            .clicked()
        {
            let f = if w.factory_path.trim().is_empty() {
                Ok(None)
            } else {
                path_of(&w.factory_path).and_then(|p| sha_of(&w.factory_sha).map(|s| Some((p, s))))
            };
            match f {
                Ok(f) => start = Some(f),
                Err(e) => w.notice = Some((e, true)),
            }
        }
        if let Some(r) = &w.report {
            lines_grid(ui, "stock-report", &r.lines);
            if r.already_locked {
                warn(
                    ui,
                    "The bootloader is already locked: there is nothing to lock.",
                );
            } else if r.stock() {
                ui.colored_label(
                    crate::theme::palette(ui.ctx()).ok,
                    "Stock and verified so far: next the boot images are compared in fastbootd, then the lock may go ahead.",
                );
            } else {
                error_label(
                    ui,
                    "Not stock (or not known to be): the lock is refused. Flash the factory image first (Flash a factory image), remove root completely, then check again.",
                );
                Self::override_ui(ui, w);
            }
        }
        let go = w
            .report
            .as_ref()
            .is_some_and(|r| !r.already_locked && (r.stock() || w.override_ok));
        heading(ui, 2, "Restart into the bootloader", false);
        if ui
            .add_enabled(
                go && !busy,
                egui::Button::new("Restart into the bootloader…"),
            )
            .clicked()
        {
            *ask = Self::reboot_ask(
                RebootTarget::Bootloader,
                "The phone restarts into its bootloader, where it is locked (the wizard goes on in its Fastboot view).",
            );
        }
        if let Some(f) = start {
            let id = self.begin("check the software");
            let work = self
                .wizard
                .as_ref()
                .map(|w| w.work.clone())
                .unwrap_or_default();
            job::stock(jobs, id, dev.clone(), f, work);
        }
    }

    /// The expert override: only behind the typed phrase that names the
    /// brick risk.
    fn override_ui(ui: &mut Ui, w: &mut Wizard) {
        if w.override_ok {
            gate_banner(
                ui,
                "Expert override given: the lock is allowed although the check did not pass. The phone may not start again.",
            );
            return;
        }
        if !w.override_open {
            if ui.small_button("Lock anyway (experts)…").clicked() {
                w.override_open = true;
            }
            return;
        }
        gate_banner(
            ui,
            "Locking software that is not the maker's verified build can make the phone unable to start - a brick. Only when you know this build is signed with a key the bootloader trusts.",
        );
        ui.label(format!(
            "Type \"{OVERRIDE_PHRASE}\" to allow the lock anyway:"
        ));
        ui.add(egui::TextEdit::singleline(&mut w.override_text).hint_text(OVERRIDE_PHRASE));
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                w.override_open = false;
                w.override_text.clear();
            }
            if ui
                .add_enabled(
                    w.override_text == OVERRIDE_PHRASE,
                    egui::Button::new("Allow the lock"),
                )
                .clicked()
            {
                w.override_ok = true;
            }
        });
    }

    fn magisk_adb(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        dev: &Device,
        after_ota: bool,
        ask: &mut AskOut,
    ) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        let mut act: Option<Act<'_>> = None;
        if after_ota {
            ui.label(
                "An update (OTA) writes a new boot image: root is gone after it. Two ways back:",
            );
            ui.label("• Before restarting after the update: in Magisk, Install → \"Install to Inactive Slot (After OTA)\" - then restart. Nothing for this program to do.");
            ui.label("• After it: patch the new build's image again - the steps below, with the factory image of the build the phone runs NOW.");
        } else {
            ui.label("Pixel first. Needs an unlocked bootloader (Unlock the bootloader). Root lowers the phone's security: apps with root can read everything.");
        }
        ui.label(RichText::new("KernelSU and APatch are other ways (a patched kernel, or a patched boot image with APatch's app): not built here - follow their own guides.").small().weak());
        heading(ui, 1, "The exact build", w.props.is_some());
        if ui
            .add_enabled(!busy, egui::Button::new("Read the build"))
            .clicked()
        {
            act = Some(Box::new(|b: &mut BootUi| {
                let id = b.begin("read the build");
                job::props(jobs, id, dev.clone());
            }));
        }
        let (device, build) = w
            .props
            .as_ref()
            .map(|p| {
                (
                    p.get("ro.product.device").cloned().unwrap_or_default(),
                    p.get("ro.build.id").cloned().unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        if let Some(p) = &w.props {
            ui.label(format!(
                "{} - build {build} ({})",
                device,
                p.get("ro.build.fingerprint")
                    .map(String::as_str)
                    .unwrap_or("")
            ));
            if p.get("ro.boot.flash.locked").map(String::as_str) == Some("1") {
                error_label(ui, "The bootloader is locked: unlock it first.");
            }
        }
        heading(
            ui,
            2,
            "The factory image of exactly this build",
            w.image.is_some(),
        );
        ui.label("From Google's factory images page: the ZIP for this phone and this build. Its init_boot.img (Pixel 7 and newer) or boot.img (older) is taken out. An OTA package holds a payload.bin that this program does not take apart: use the factory image.");
        path_field(
            ui,
            "Factory image (.zip):",
            &mut w.factory_path,
            "/path/to/<device>-<build>-factory-<hash>.zip",
        );
        path_field(
            ui,
            "Its SHA-256:",
            &mut w.factory_sha,
            "recommended: the one Google lists for it",
        );
        if ui
            .add_enabled(
                !busy && w.props.is_some(),
                egui::Button::new("Take out the boot image"),
            )
            .clicked()
        {
            match path_of(&w.factory_path).and_then(|p| sha_of(&w.factory_sha).map(|s| (p, s))) {
                Ok((p, s)) => {
                    let work = w.work.clone();
                    let (d, b) = (device.clone(), build.clone());
                    act = Some(Box::new(move |bu: &mut BootUi| {
                        let id = bu.begin("take out the boot image");
                        job::magisk_image(jobs, id, p, s, d, b, work);
                    }));
                }
                Err(e) => w.notice = Some((e, true)),
            }
        }
        if let Some((p, part)) = &w.image {
            ui.label(format!("{part}.img taken out: {}", p.display()));
        }
        heading(ui, 3, "The Magisk app (pinned)", w.apk_said.is_some());
        ui.label("Downloaded from github.com/topjohnwu/Magisk at a pinned release - or an APK file you have - and installed only when both its SHA-256 and its signing certificate are the pinned ones.");
        egui::ComboBox::from_id_salt("magisk-tag")
            .selected_text(&w.tag)
            .show_ui(ui, |ui| {
                for (t, _, date) in MAGISK_PINS {
                    ui.selectable_value(&mut w.tag, (*t).to_owned(), format!("{t} ({date})"));
                }
            });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !busy && crate::companion_get::CAN_DOWNLOAD,
                    egui::Button::new("Download from GitHub and install"),
                )
                .clicked()
            {
                let tag = w.tag.clone();
                act = Some(Box::new(move |b: &mut BootUi| {
                    let id = b.begin(&format!("download and install Magisk {tag}"));
                    job::magisk_install(jobs, id, dev.clone(), tag, ApkFrom::Download);
                }));
            }
        });
        path_field(
            ui,
            "or the APK file:",
            &mut w.apk_file,
            "/path/to/Magisk-v31.1.apk",
        );
        if ui
            .add_enabled(
                !busy && !w.apk_file.trim().is_empty(),
                egui::Button::new("Check and install this APK"),
            )
            .clicked()
        {
            match path_of(&w.apk_file) {
                Ok(p) => {
                    let tag = w.tag.clone();
                    act = Some(Box::new(move |b: &mut BootUi| {
                        let id = b.begin(&format!("check and install Magisk {tag}"));
                        job::magisk_install(jobs, id, dev.clone(), tag, ApkFrom::File(p));
                    }));
                }
                Err(e) => w.notice = Some((e, true)),
            }
        }
        if let Some(s) = &w.apk_said {
            ui.label(RichText::new(s).small());
        }
        heading(ui, 4, "The image to the phone", w.pushed.is_some());
        if ui
            .add_enabled(
                !busy && w.image.is_some(),
                egui::Button::new("Copy it to Download"),
            )
            .clicked()
            && let Some((p, _)) = w.image.clone()
        {
            act = Some(Box::new(move |b: &mut BootUi| {
                let id = b.begin("copy the image to the phone");
                job::push_image(jobs, id, dev.clone(), p);
            }));
        }
        if let Some(p) = &w.pushed {
            ui.label(format!("on the phone: {p}"));
        }
        heading(ui, 5, "Patch it in Magisk", false);
        ui.label("In Magisk: Install (next to \"Magisk\") → \"Select and Patch a File\" → the image in Download → Let's go. Wait for \"All done!\" - it writes magisk_patched-<…>.img to Download.");
        if ui
            .add_enabled(
                !busy && w.apk_said.is_some(),
                egui::Button::new("Open Magisk on the phone"),
            )
            .clicked()
        {
            act = Some(Box::new(|b: &mut BootUi| {
                let id = b.begin("open Magisk");
                job::open_app(
                    jobs,
                    id,
                    dev.clone(),
                    buddy_device::bootroot::MAGISK_PACKAGE,
                );
            }));
        }
        heading(ui, 6, "Fetch the patched image", w.patched.is_some());
        ui.label(RichText::new("Only an image Magisk made after the copy above is taken, and only when it is a patch of that image (the same header and kernel).").small().weak());
        if ui
            .add_enabled(
                !busy && w.pushed.is_some() && w.pushed_at.is_some() && w.image.is_some(),
                egui::Button::new("Fetch the newest magisk_patched image"),
            )
            .clicked()
            && let (Some(since), Some((stock, _))) = (w.pushed_at, w.image.clone())
        {
            let work = w.work.clone();
            act = Some(Box::new(move |b: &mut BootUi| {
                let id = b.begin("fetch the patched image");
                job::fetch_patched(jobs, id, dev.clone(), work, since, stock);
            }));
        }
        if let Some(p) = &w.patched {
            ui.label(format!("fetched: {}", p.display()));
        }
        if let Some(i) = &w.patched_info {
            ui.label(RichText::new(i).small());
        }
        heading(ui, 7, "Restart into the bootloader", false);
        ui.label("The patched image is flashed in fastboot mode (the wizard goes on in the phone's Fastboot view).");
        if ui
            .add_enabled(
                !busy && w.patched.is_some(),
                egui::Button::new("Restart into the bootloader…"),
            )
            .clicked()
        {
            *ask = Self::reboot_ask(
                RebootTarget::Bootloader,
                "The phone restarts into its bootloader to have the patched image flashed.",
            );
        }
        if let Some(a) = act {
            a(self);
        }
    }

    fn twrp_adb(&mut self, ui: &mut Ui, entry: &DeviceEntry, ask: &mut AskOut) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        Self::twrp_lookup(ui, &entry.device);
        Self::twrp_files(ui, w);
        heading(ui, 3, "Restart into the bootloader", false);
        if ui
            .add_enabled(!busy, egui::Button::new("Restart into the bootloader…"))
            .clicked()
        {
            *ask = Self::reboot_ask(
                RebootTarget::Bootloader,
                "The phone restarts into its bootloader, where TWRP is started once (the wizard goes on in its Fastboot view).",
            );
        }
    }

    fn twrp_lookup(ui: &mut Ui, codename: &str) {
        heading(ui, 1, "TWRP for this phone", false);
        match buddy_device::twrp::lookup(codename) {
            Some((name, page)) => {
                ui.label(format!("Official TWRP for {name} ({codename}):"));
                ui.label(RichText::new(&page).monospace());
                ui.label("Download the .img there (and its .sha256 / .asc files).");
            }
            None => {
                warn(
                    ui,
                    &format!(
                        "TWRP has no official build for \"{codename}\"{}. Most current phones have none - every Pixel from the Pixel 6 on among them. An unofficial build is someone else's software for your recovery: this guide does not help with those.",
                        if buddy_device::twrp::NEWER_PIXELS.contains(&codename) {
                            " (a Pixel 6 or newer)"
                        } else {
                            ""
                        }
                    ),
                );
            }
        }
    }

    fn twrp_files(ui: &mut Ui, w: &mut Wizard) {
        heading(ui, 2, "The image, checked", w.twrp_ok.is_some());
        path_field(
            ui,
            "twrp-….img:",
            &mut w.twrp_img,
            "/path/to/twrp-3.7.1_12-0-<device>.img",
        );
        path_field(
            ui,
            "Its SHA-256:",
            &mut w.twrp_sha,
            "from twrp.me's .sha256 file next to the download",
        );
        ui.label(RichText::new("TWRP also signs its files with OpenPGP (.asc). That signature is not checked here: TWRP's public key could not be pinned in this program (twrp.me was not reachable when it was built), and a key fetched at run time would prove nothing. Check it with `gpg --verify twrp-….img.asc twrp-….img` if you have their key; here the SHA-256 is required.").small());
        if ui.button("Take this image").clicked() {
            match path_of(&w.twrp_img).and_then(|p| {
                sha_of(&w.twrp_sha)?
                    .ok_or_else(|| "the SHA-256 from twrp.me is needed".to_owned())
                    .map(|_| p)
            }) {
                Ok(p) => {
                    w.twrp_ok = Some(p);
                    w.notice = None;
                    w.finished.retain(|f| f != TWRP_CHECK);
                }
                Err(e) => w.notice = Some((e, true)),
            }
        }
        if let Some(p) = &w.twrp_ok {
            ui.label(format!(
                "taken: {} (its SHA-256 is checked before it is started)",
                p.display()
            ));
        }
    }

    fn sideload_adb(&mut self, ui: &mut Ui, jobs: &Jobs, entry: &DeviceEntry, ask: &mut AskOut) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        ui.label("An OTA package (the full OTA ZIP from Google's OTA page, or the maker's) is sent to recovery, which checks its signature and installs it. A package that is not signed for this phone is refused by the phone itself.");
        heading(ui, 1, "The package", w.ota.is_some());
        path_field(
            ui,
            "OTA package (.zip):",
            &mut w.ota_path,
            "/path/to/<device>-ota-<build>-<hash>.zip",
        );
        path_field(
            ui,
            "Its SHA-256:",
            &mut w.ota_sha,
            "recommended: the one the download page lists",
        );
        if ui
            .add_enabled(!busy, egui::Button::new("Check the package"))
            .clicked()
        {
            match path_of(&w.ota_path).and_then(|p| sha_of(&w.ota_sha).map(|s| (p, s))) {
                Ok((p, s)) => {
                    let device = entry.device.clone();
                    let id = self.begin("check the package");
                    job::ota_check(jobs, id, p, s, device);
                    return;
                }
                Err(e) => w.notice = Some((e, true)),
            }
        }
        if let Some(o) = &w.ota {
            ui.label(format!(
                "{} - for {}, becomes {}{}",
                human_bytes(o.size),
                if o.pre_device.is_empty() {
                    "?".to_owned()
                } else {
                    o.pre_device.join(", ")
                },
                o.post_build,
                o.sha256
                    .as_ref()
                    .map(|s| format!(" (SHA-256 {s} as given)"))
                    .unwrap_or_default()
            ));
        }
        heading(ui, 2, "Restart into sideload", false);
        ui.label("The phone starts recovery and waits in \"Apply update from ADB\". The package is sent from the phone's view in the list once it shows as \"sideload\".");
        if ui
            .add_enabled(
                !busy && w.ota.is_some(),
                egui::Button::new("Restart into sideload…"),
            )
            .clicked()
        {
            *ask = Self::reboot_ask(
                RebootTarget::Sideload,
                "The phone restarts into recovery's sideload mode to receive the package.",
            );
        }
    }

    fn factory_adb(&mut self, ui: &mut Ui, jobs: &Jobs, ask: &mut AskOut) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        Self::factory_pick(ui, jobs, w, busy, &mut self.job, &mut self.next_id);
        heading(ui, 2, "Restart into the bootloader", false);
        ui.label("The factory image is flashed from fastboot mode (the wizard goes on in the phone's Fastboot view).");
        if ui
            .add_enabled(
                !busy && w.factory.is_some(),
                egui::Button::new("Restart into the bootloader…"),
            )
            .clicked()
        {
            *ask = Self::reboot_ask(
                RebootTarget::Bootloader,
                "The phone restarts into its bootloader for the factory image.",
            );
        }
    }

    fn factory_pick(
        ui: &mut Ui,
        jobs: &Jobs,
        w: &mut Wizard,
        busy: bool,
        slot: &mut Option<Job>,
        next: &mut u64,
    ) {
        heading(ui, 1, "The factory image", w.factory.is_some());
        ui.label("Google's factory image ZIP for this phone (developers.google.com/android/images). Its SHA-256 there is checked when you give it.");
        path_field(
            ui,
            "Factory image (.zip):",
            &mut w.factory_path,
            "/path/to/<device>-<build>-factory-<hash>.zip",
        );
        path_field(ui, "Its SHA-256:", &mut w.factory_sha, "recommended");
        if ui
            .add_enabled(!busy, egui::Button::new("Read the factory image"))
            .clicked()
        {
            match path_of(&w.factory_path).and_then(|p| sha_of(&w.factory_sha).map(|s| (p, s))) {
                Ok((p, s)) => {
                    *next += 1;
                    let id = *next;
                    *slot = Some(Job {
                        id,
                        what: "read the factory image".into(),
                        since: Instant::now(),
                        progress: None,
                        cancel: None,
                        stop: None,
                        hard: None,
                    });
                    w.notice = None;
                    job::factory_inspect(jobs, id, p, s, w.work.clone());
                }
                Err(e) => w.notice = Some((e, true)),
            }
        }
        if let Some(f) = &w.factory {
            ui.label(format!(
                "{} build {} - bootloader {}, radio {}, {} images",
                f.device,
                f.image.1.to_ascii_uppercase(),
                f.bootloader
                    .as_ref()
                    .map(|b| b.1.as_str())
                    .unwrap_or("none"),
                f.radio.as_ref().map(|b| b.1.as_str()).unwrap_or("none"),
                f.partitions.len()
            ));
        }
    }

    fn gsi_adb(&mut self, ui: &mut Ui, jobs: &Jobs, dev: &Device, ask: &mut AskOut) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        ui.horizontal(|ui| {
            ui.selectable_value(&mut w.gsi_dsu, true, "Try it (DSU, nothing wiped)");
            ui.selectable_value(&mut w.gsi_dsu, false, "Flash it (fastbootd)");
        });
        path_field(
            ui,
            "GSI (.zip from Google's GSI page):",
            &mut w.gsi_path,
            "/path/to/gsi_gms_arm64-exp-<build>.zip",
        );
        path_field(ui, "Its SHA-256:", &mut w.gsi_sha, "recommended");
        if w.gsi_dsu {
            ui.label("Dynamic System Updates install the GSI next to the phone's system, on the data partition, and start it once: the installed system and its data stay. Restarting without it goes back. Needs the developer option \"DSU Loader\" area to be present (Android 10+) and the bootloader - locked or not - as is.");
            ui.horizontal(|ui| {
                ui.label("Room for its data:");
                ui.add(egui::Slider::new(&mut w.userdata_gib, 2..=32).suffix(" GiB"));
            });
            if ui
                .add_enabled(!busy, egui::Button::new("Start the DSU install"))
                .clicked()
            {
                match path_of(&w.gsi_path).and_then(|p| sha_of(&w.gsi_sha).map(|s| (p, s))) {
                    Ok((p, s)) => {
                        let gib = w.userdata_gib;
                        let id = self.begin("copy the GSI and start DSU");
                        job::dsu(jobs, id, dev.clone(), p, s, gib);
                    }
                    Err(e) => w.notice = Some((e, true)),
                }
            }
        } else {
            ui.label("Flashing replaces the system partition in fastbootd; it needs an unlocked bootloader. A different system usually starts only after a wipe. Back to stock: Flash a factory image.");
            if ui
                .add_enabled(!busy, egui::Button::new("Restart into the bootloader…"))
                .clicked()
            {
                *ask = Self::reboot_ask(
                    RebootTarget::Bootloader,
                    "The phone restarts into its bootloader; the GSI is written in fastbootd (the wizard goes on in its Fastboot view).",
                );
            }
        }
    }

    fn root_adb(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        dev: &Device,
        pc_dir: &Path,
        ask: &mut AskOut,
    ) {
        let busy = self.busy_ui();
        let Some(w) = &mut self.wizard else { return };
        let mut act: Option<Act<'_>> = None;
        match w.root {
            None => {
                ui.label("These need root (su). Magisk asks on the phone the first time.");
                if ui
                    .add_enabled(!busy, egui::Button::new("Check for root"))
                    .clicked()
                {
                    act = Some(Box::new(|b: &mut BootUi| {
                        let id = b.begin("check for root");
                        job::detect_root(jobs, id, dev.clone());
                    }));
                }
            }
            Some(false) => {
                error_label(
                    ui,
                    "This phone gives no root (no su, or it was refused on the phone): these extras need a rooted phone.",
                );
                if ui.button("Check again").clicked() {
                    w.root = None;
                }
            }
            Some(true) => {
                heading(ui, 1, "Magisk modules", w.modules.is_some());
                if ui
                    .add_enabled(!busy, egui::Button::new("List the modules"))
                    .clicked()
                {
                    act = Some(Box::new(|b: &mut BootUi| {
                        let id = b.begin("list the modules");
                        job::modules(jobs, id, dev.clone());
                    }));
                }
                if let Some(ms) = &w.modules {
                    if ms.is_empty() {
                        ui.label("No modules.");
                    }
                    egui::Grid::new("modules").num_columns(3).striped(true).show(ui, |ui| {
                        for m in ms {
                            ui.label(format!("{} {} ({})", m.name, m.version, m.id))
                                .on_hover_text(format!("{}\nby {}", m.description, m.author));
                            ui.label(if m.remove {
                                "removed at the next restart"
                            } else if m.disabled {
                                "off"
                            } else {
                                "on"
                            });
                            ui.horizontal(|ui| {
                                let mut set = |a: ModuleAction, label: &str, ui: &mut Ui| {
                                    if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                                        let id = m.id.clone();
                                        act = Some(Box::new(move |b: &mut BootUi| {
                                            let j = b.begin(&format!("module {id}"));
                                            job::module_set(jobs, j, dev.clone(), id, a);
                                        }));
                                    }
                                };
                                if m.remove {
                                    set(ModuleAction::KeepAfterAll, "Keep", ui);
                                } else {
                                    if m.disabled {
                                        set(ModuleAction::Enable, "Turn on", ui);
                                    } else {
                                        set(ModuleAction::Disable, "Turn off", ui);
                                    }
                                    if ui.add_enabled(!busy, egui::Button::new("Remove…")).clicked() {
                                        *ask = Some((
                                            format!("Remove the module {}?", m.name),
                                            format!("Magisk removes {} ({}) at the next restart - its files are gone then.", m.name, m.id),
                                            "Remove".into(),
                                            AskAction::Boot(BootAction::ModuleRemove(m.id.clone())),
                                        ));
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    });
                    ui.label(
                        RichText::new("Changes take effect at the next restart.")
                            .small()
                            .weak(),
                    );
                }
                heading(ui, 2, "An app with its data", false);
                ui.label(format!("Saves the app's APKs and its private data (/data/data/<package>, read with su while the app is stopped) into {}. The data is personal (the app's accounts, keys, chats): its folder there is yours alone; keep it safe. Putting it back checks that the backup is this app's.", pc_dir.display()));
                ui.horizontal(|ui| {
                    ui.label("Package:");
                    ui.add(
                        egui::TextEdit::singleline(&mut w.package)
                            .desired_width(260.0)
                            .hint_text("org.example.app"),
                    );
                });
                let pkg = w.package.trim().to_owned();
                let valid = buddy_device::cmd::is_package(&pkg);
                if ui
                    .add_enabled(
                        !busy && valid,
                        egui::Button::new("Back up the app and its data"),
                    )
                    .clicked()
                {
                    let into = pc_dir.to_path_buf();
                    let p = pkg.clone();
                    act = Some(Box::new(move |b: &mut BootUi| {
                        let id = b.begin(&format!("back up {p}"));
                        let cancel = Cancel::new();
                        if let Some(j) = &mut b.job {
                            j.cancel = Some(cancel.clone());
                        }
                        job::backup_full(jobs, id, dev.clone(), p, into, cancel);
                    }));
                }
                path_field(
                    ui,
                    "Restore from (backup folder):",
                    &mut w.restore_dir,
                    "/path/to/<package>-<version>",
                );
                if ui
                    .add_enabled(
                        !busy && valid && !w.restore_dir.trim().is_empty(),
                        egui::Button::new("Put the data back…"),
                    )
                    .clicked()
                {
                    match path_of(&w.restore_dir) {
                        Ok(d) => {
                            *ask = Some((
                                format!("Replace the data of {pkg}?"),
                                format!(
                                    "The app's present data on the phone is deleted and replaced by the backup's ({}). The app must be installed (install its APK from the backup first).",
                                    d.join("data.tar").display()
                                ),
                                "Replace its data".into(),
                                AskAction::Boot(BootAction::Restore {
                                    package: pkg.clone(),
                                    tar: d.join("data.tar"),
                                }),
                            ));
                        }
                        Err(e) => w.notice = Some((e, true)),
                    }
                }
                heading(ui, 3, "System CA store", false);
                ui.label("The Certificates tab puts a CA into the system store until the next restart: a complete copy of the store in a tmpfs, bind-mounted over /system/etc/security/cacerts and Android 14's Conscrypt APEX store, also into the running apps' mount namespaces - checked, and undone on failure. Nothing on the system partition changes.");
                if ui.button("Open Certificates").clicked() {
                    self.open_tab = Some(super::Tab::Certs);
                }
            }
        }
        if let Some(a) = act {
            a(self);
        }
    }

    // --- the sideload view (a phone in state "sideload") ---

    pub fn sideload_view(&mut self, ui: &mut Ui, jobs: &Jobs, adb: &Adb, entry: &DeviceEntry) {
        crate::ui::kit::section(ui, "Sideload");
        ui.label("The phone waits in recovery's \"Apply update from ADB\".");
        let busy = self.busy_ui();
        let matches = self
            .wizard
            .as_ref()
            .is_some_and(|w| w.serial == entry.serial && w.kind == Some(Kind::Sideload));
        if !matches {
            if ui.button("Install an OTA package…").clicked() {
                self.start(jobs, Kind::Sideload, &entry.serial);
            }
            return;
        }
        if !self.header(ui, jobs) {
            return;
        }
        let Some(w) = &mut self.wizard else { return };
        if w.ota.is_none() {
            path_field(
                ui,
                "OTA package (.zip):",
                &mut w.ota_path,
                "/path/to/<device>-ota-<build>-<hash>.zip",
            );
            path_field(ui, "Its SHA-256:", &mut w.ota_sha, "recommended");
            if ui
                .add_enabled(!busy, egui::Button::new("Check the package"))
                .clicked()
            {
                match path_of(&w.ota_path).and_then(|p| sha_of(&w.ota_sha).map(|s| (p, s))) {
                    Ok((p, s)) => {
                        let device = entry.device.clone();
                        let id = self.begin("check the package");
                        job::ota_check(jobs, id, p, s, device);
                    }
                    Err(e) => w.notice = Some((e, true)),
                }
            }
            return;
        }
        if let Some((t, err)) = &w.sideload_end {
            if *err {
                error_label(ui, t);
            } else {
                ui.label(t);
            }
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Send the package"))
            .clicked()
        {
            let path = PathBuf::from(w.ota_path.trim());
            w.sideload_end = None;
            let cancel = Cancel::new();
            let id = self.begin("send the package");
            if let Some(j) = &mut self.job {
                j.cancel = Some(cancel.clone());
            }
            job::sideload(jobs, id, adb.clone(), entry.transport(), path, cancel);
        }
    }

    // --- the fastboot side ---

    /// The wizard's fastboot steps, above the fastboot pane of the phone
    /// it is for.
    pub fn fastboot_section(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        fbt: &Fastboot,
        pane: &mut FbPane,
    ) {
        if pane.want_unlock || pane.want_relock {
            let kind = if pane.want_unlock {
                Kind::Unlock
            } else {
                Kind::Relock
            };
            pane.want_unlock = false;
            pane.want_relock = false;
            let open = self
                .wizard
                .as_ref()
                .is_some_and(|w| w.serial == pane.key.serial && w.kind == Some(kind));
            if !open && self.job.is_none() {
                self.start(jobs, kind, &pane.key.serial);
            }
        }
        if self
            .wizard
            .as_ref()
            .is_none_or(|w| w.serial != pane.key.serial)
        {
            return;
        }
        // a change asked through the pane ended
        if let Some(w) = &mut self.wizard
            && let (Some(want), Some((what, ok))) = (&w.waiting_for, &pane.last)
            && want == what
        {
            if *ok {
                w.finished.push(what.clone());
            }
            w.waiting_for = None;
        }
        crate::ui::kit::group_frame(ui).show(ui, |ui| {
            if !self.header(ui, jobs) {
                return;
            }
            let kind = self.wizard.as_ref().and_then(|w| w.kind);
            match kind {
                Some(Kind::Unlock) => self.unlock_fb(ui, jobs, fbt, pane),
                Some(Kind::Relock) => self.relock_fb(ui, jobs, fbt, pane),
                Some(Kind::Magisk { .. }) => self.magisk_fb(ui, jobs, pane),
                Some(Kind::Twrp) => self.twrp_fb(ui, jobs, pane),
                Some(Kind::Factory) => self.factory_fb(ui, jobs, pane),
                Some(Kind::Gsi) => self.gsi_fb(ui, jobs, pane),
                Some(Kind::Sideload) => {
                    ui.label("Sideload runs from recovery: restart into recovery, choose \"Apply update from ADB\".");
                }
                Some(Kind::Root) => {
                    ui.label("Root extras run while Android runs: restart into the system.");
                }
                None => {}
            }
        });
        ui.add_space(6.0);
    }

    fn ask_pane(w: &mut Wizard, pane: &mut FbPane, change: Change) {
        w.waiting_for = Some(change.describe());
        pane.last = None;
        pane.ask_for(change);
    }

    fn unlocked(pane: &FbPane) -> Option<bool> {
        pane.vars
            .as_ref()
            .and_then(|v| v.get("unlocked"))
            .map(|v| v.trim() == "yes")
    }

    fn unlock_fb(&mut self, ui: &mut Ui, jobs: &Jobs, fbt: &Fastboot, pane: &mut FbPane) {
        let busy = self.busy_ui() || pane.busy();
        let serial = pane.key.serial.clone();
        let Some(w) = &mut self.wizard else { return };
        let unlocked = Self::unlocked(pane);
        heading(ui, 4, "Does the bootloader allow it?", w.ability.is_some());
        let mut check = false;
        if ui
            .add_enabled(
                !busy,
                egui::Button::new("Ask the bootloader (get_unlock_ability)"),
            )
            .clicked()
        {
            check = true;
        }
        match w.ability {
            Some(Some(true)) => {
                ui.label("get_unlock_ability: 1 - unlocking is allowed.");
            }
            Some(Some(false)) => error_label(
                ui,
                "get_unlock_ability: 0 - the bootloader refuses to unlock (OEM unlocking off, or forbidden by the carrier or maker). Turn OEM unlocking on in Android if you can; otherwise this phone cannot be unlocked, and this program does not try anything else.",
            ),
            Some(None) => warn(
                ui,
                "The bootloader does not say; the unlock itself will tell.",
            ),
            None => {}
        }
        heading(ui, 5, "Unlock", unlocked == Some(true));
        if !(w.erase_ack && w.backup_ack) {
            ui.label("Steps 2 and 3 (erase and backup) are confirmed in the phone's Boot and root tab while Android runs; confirm them here if you came straight to fastboot:");
            ui.checkbox(
                &mut w.erase_ack,
                "I understand that all data on the phone is erased",
            );
            ui.checkbox(&mut w.backup_ack, "I have a backup, or need none");
        }
        let ok = w.erase_ack
            && w.backup_ack
            && matches!(w.ability, Some(Some(true)) | Some(None))
            && unlocked == Some(false);
        if ui
            .add_enabled(ok && !busy, egui::Button::new("Unlock the bootloader…"))
            .clicked()
        {
            Self::ask_pane(w, pane, Change::Flashing(Lock::Unlock));
        }
        heading(ui, 6, "Confirm on the phone", false);
        ui.label("The phone now asks \"Unlock the bootloader?\" on its own screen. Choose \"Unlock the bootloader\" with the volume keys and press the power button. \"Do not unlock\" leaves it locked. The phone erases itself and restarts into the bootloader.");
        if ui
            .add_enabled(!busy, egui::Button::new("Read the lock state again"))
            .clicked()
        {
            pane.vars = None;
        }
        match unlocked {
            Some(true) => ui.colored_label(crate::theme::palette(ui.ctx()).ok, "unlocked: yes"),
            Some(false) => ui.label("unlocked: no"),
            None => ui.label("unlocked: ?"),
        };
        heading(ui, 7, "Afterwards: the orange state", false);
        ui.label("From now on the phone shows a warning for a few seconds at every start (\"Your device software can't be checked for corruption\", orange): verified boot is orange while unlocked. Apps that check the phone's integrity (banking, payments, some games) may refuse to run. Back to green: flash the factory image, then relock with the stock check.");
        if check {
            let id = self.begin("ask the bootloader");
            job::unlock_ability(jobs, id, fbt.clone(), serial);
        }
    }

    fn relock_fb(&mut self, ui: &mut Ui, jobs: &Jobs, fbt: &Fastboot, pane: &mut FbPane) {
        let busy = self.busy_ui() || pane.busy();
        let serial = pane.key.serial.clone();
        let Some(w) = &mut self.wizard else { return };
        let userspace = pane
            .vars
            .as_ref()
            .and_then(|v| v.get("is-userspace"))
            .is_some_and(|v| v.trim() == "yes");
        // (a change the pane ran after the check: the check no longer
        // holds - review 0.2.0 security M3)
        match &w.pane_changes {
            Some((k, n)) if *k == serial && *n == pane.changes => {}
            Some((k, _)) if *k == serial => {
                w.report = None;
                w.fetch_lines.clear();
                w.override_ok = false;
                w.notice = Some((
                    "The phone was changed in the Fastboot pane after the stock check: run the check again before the lock.".into(),
                    true,
                ));
                w.pane_changes = Some((serial.clone(), pane.changes));
            }
            _ => w.pane_changes = Some((serial.clone(), pane.changes)),
        }
        let Some(report) = w.report.clone() else {
            ui.label("The stock check reads Android: restart into the system, then run it in the phone's Boot and root tab.");
            if ui
                .add_enabled(!busy, egui::Button::new("Restart into Android…"))
                .clicked()
            {
                Self::ask_pane(w, pane, Change::Reboot(FbTarget::System));
            }
            ui.add_space(4.0);
            ui.label("Without the check the lock is refused.");
            Self::override_ui(ui, w);
            if w.override_ok {
                Self::lock_button(ui, w, pane, busy, userspace);
            }
            return;
        };
        lines_grid(ui, "stock-report-fb", &report.lines);
        if !w.fetch_lines.is_empty() {
            lines_grid(ui, "fetch-report", &w.fetch_lines);
        }
        let fetch_bad = w.fetch_lines.iter().any(|l| l.verdict == Verdict::Fail);
        if fetch_bad && !w.override_ok {
            error_label(
                ui,
                "The phone's boot images are not the factory image's: the lock is refused.",
            );
        } else if !compared_ok(&w.fetch_lines) && !w.fetch_lines.is_empty() && !w.override_ok {
            error_label(
                ui,
                "Not every boot image could be compared: the lock is refused (the expert override is left).",
            );
        }
        heading(
            ui,
            3,
            "Compare the boot images (fastbootd, needed)",
            !w.fetch_lines.is_empty(),
        );
        if w.factory_path.trim().is_empty() {
            ui.label(RichText::new("Needs the factory image in the check (step 1).").weak());
        } else if userspace {
            let slot = pane
                .vars
                .as_ref()
                .and_then(|v| v.get("current-slot"))
                .map(|s| s.trim().trim_start_matches('_').to_owned())
                .unwrap_or_default();
            if ui
                .add_enabled(!busy, egui::Button::new("Compare with the factory image"))
                .clicked()
            {
                let (p, work) = (PathBuf::from(w.factory_path.trim()), w.work.clone());
                let id = self.begin("compare the boot images");
                job::compare_fetched(jobs, id, fbt.clone(), serial, p, slot, work);
                return;
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Back to the bootloader…"))
                .clicked()
            {
                Self::ask_pane(w, pane, Change::Reboot(FbTarget::Bootloader));
            }
        } else if ui
            .add_enabled(
                !busy,
                egui::Button::new("Restart into fastbootd to compare…"),
            )
            .clicked()
        {
            Self::ask_pane(w, pane, Change::Reboot(FbTarget::Fastbootd));
        }
        if !report.stock() || !compared_ok(&w.fetch_lines) {
            Self::override_ui(ui, w);
        }
        Self::lock_button(ui, w, pane, busy, userspace);
    }

    fn lock_button(ui: &mut Ui, w: &mut Wizard, pane: &mut FbPane, busy: bool, userspace: bool) {
        let allowed = lock_allowed(w);
        heading(ui, 4, "Lock", false);
        ui.label("The phone asks once more on its own screen: choose \"Lock the bootloader\" with the volume keys, press power. It erases all data, and from then on starts only the maker's signed software.");
        if userspace {
            warn(
                ui,
                "The phone is in fastbootd: the lock is done from the bootloader.",
            );
        }
        if ui
            .add_enabled(
                allowed && !busy && !userspace && Self::unlocked(pane) == Some(true),
                egui::Button::new("Lock the bootloader…"),
            )
            .clicked()
        {
            pane.relock_ok = true;
            Self::ask_pane(w, pane, Change::Flashing(Lock::Lock));
        }
    }

    /// The image set up in the pane's fields and checked there (the pane's
    /// own image check and stamp then guard the flash).
    fn check_in_pane(
        jobs: &Jobs,
        pane: &mut FbPane,
        image: &Path,
        partition: &str,
        slot: Option<Slot>,
    ) {
        pane.partition = partition.to_owned();
        pane.image = image.display().to_string();
        pane.slot = slot;
        let size = pane
            .vars
            .as_ref()
            .and_then(|v| crate::fb::partition_size(v, partition, slot));
        crate::fb::check(
            jobs,
            pane.key.clone(),
            image.to_path_buf(),
            partition.to_owned(),
            slot,
            size,
        );
    }

    fn checked_in_pane(pane: &FbPane, image: &Path, partition: &str, slot: Option<Slot>) -> bool {
        pane.checked
            .as_ref()
            .is_some_and(|(p, part, _)| p == image && part == partition)
            && pane.checked_slot == Some(slot)
    }

    fn magisk_fb(&mut self, ui: &mut Ui, jobs: &Jobs, pane: &mut FbPane) {
        let busy = self.busy_ui() || pane.busy();
        let Some(w) = &mut self.wizard else { return };
        let Some(patched) = w.patched.clone() else {
            ui.label("Patch the image first (the phone's Boot and root tab, while Android runs).");
            return;
        };
        let part = w
            .image
            .as_ref()
            .map(|i| i.1.clone())
            .unwrap_or_else(|| "init_boot".into());
        if Self::unlocked(pane) != Some(true) {
            error_label(ui, "The bootloader is locked: unlock it first.");
            return;
        }
        heading(ui, 8, &format!("Flash the patched image to {part}"), false);
        if let Some(i) = &w.patched_info {
            ui.label(RichText::new(i).small());
        }
        ui.checkbox(&mut w.both_slots, "both slots (else only the active one)");
        let slot = if w.both_slots { Some(Slot::All) } else { None };
        let ready = Self::checked_in_pane(pane, &patched, &part, slot);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Check the image"))
                .clicked()
            {
                Self::check_in_pane(jobs, pane, &patched, &part, slot);
            }
            if ui
                .add_enabled(
                    ready && !busy,
                    egui::Button::new("Flash the patched image…"),
                )
                .clicked()
            {
                Self::ask_pane(
                    w,
                    pane,
                    Change::Flash {
                        partition: part.clone(),
                        image: patched.clone(),
                        slot,
                    },
                );
            }
        });
        heading(ui, 9, "Restart", false);
        ui.label("The phone starts with Magisk; open the Magisk app once to finish its setup.");
        if ui
            .add_enabled(!busy, egui::Button::new("Restart into Android…"))
            .clicked()
        {
            Self::ask_pane(w, pane, Change::Reboot(FbTarget::System));
        }
    }

    fn twrp_fb(&mut self, ui: &mut Ui, jobs: &Jobs, pane: &mut FbPane) {
        let busy = self.busy_ui() || pane.busy();
        let product = pane
            .vars
            .as_ref()
            .and_then(|v| v.get("product"))
            .cloned()
            .unwrap_or_default();
        let Some(w) = &mut self.wizard else { return };
        if w.twrp_ok.is_none() {
            Self::twrp_lookup(ui, &product);
            Self::twrp_files(ui, w);
        }
        heading(ui, 4, "Start TWRP once (fastboot boot)", false);
        ui.label("TWRP is started from memory, never written: the next restart is the phone's own recovery again. Installing it for good is TWRP's own business (and not done here).");
        let (Some(img), Some(want)) = (w.twrp_ok.clone(), parse_sha256(&w.twrp_sha)) else {
            ui.label(
                RichText::new("Give the image and its SHA-256, then \"Take this image\".").weak(),
            );
            return;
        };
        let ready = Self::checked_in_pane(pane, &img, "boot", None);
        let sha_ok = w.finished.iter().any(|f| f == TWRP_CHECK);
        let mut check = false;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new("Check the image (SHA-256, boot header)"),
                )
                .clicked()
            {
                check = true;
            }
            if ui
                .add_enabled(
                    ready && sha_ok && !busy,
                    egui::Button::new("Boot TWRP once…"),
                )
                .clicked()
            {
                Self::ask_pane(w, pane, Change::Boot(img.clone()));
            }
        });
        if check {
            // the digest on a worker; the pane's own image check beside it
            Self::check_in_pane(jobs, pane, &img, "boot", None);
            let id = self.begin(TWRP_CHECK);
            twrp_digest(jobs, id, img, want);
        }
    }

    fn factory_fb(&mut self, ui: &mut Ui, jobs: &Jobs, pane: &mut FbPane) {
        let busy = self.busy_ui() || pane.busy();
        let running = self.job.as_ref().is_some_and(|j| j.stop.is_some());
        {
            let Some(w) = &mut self.wizard else { return };
            if w.factory.is_none() {
                Self::factory_pick(ui, jobs, w, busy, &mut self.job, &mut self.next_id);
                return;
            }
        }
        let Some(w) = &mut self.wizard else { return };
        let Some(vars) = pane.vars.clone() else {
            ui.label("Reading the phone…");
            return;
        };
        let f = w.factory.clone().unwrap();
        let fit = buddy_fastboot::factory::check(&f, &vars);
        heading(ui, 2, "Does it fit this phone?", fit.ok());
        for r in &fit.refusals {
            error_label(ui, &format!("Refused: {r}"));
        }
        for n in &fit.notes {
            warn(ui, n);
        }
        if fit.ok() {
            ui.label(format!(
                "{} build {}: fits.",
                f.device,
                f.image.1.to_ascii_uppercase()
            ));
        }
        w.fit = Some(fit.clone());
        heading(ui, 3, "Wipe?", false);
        ui.radio_value(
            &mut w.wipe,
            false,
            "Keep the data (no wipe) - for the same or a newer build of the same system",
        );
        ui.radio_value(
            &mut w.wipe,
            true,
            "ERASE all data (-w) - needed to go back to an older build, or from another system",
        );
        heading(ui, 4, "Prepare", w.parts.is_some());
        if ui
            .add_enabled(
                fit.ok() && !busy && w.parts.is_none(),
                egui::Button::new("Take out the bootloader, radio and images"),
            )
            .clicked()
        {
            let (f2, work) = (f.clone(), w.work.clone());
            let cancel = Arc::new(AtomicBool::new(false));
            let id = self.begin("take out the parts");
            job::factory_prepare(jobs, id, f2, work, cancel);
            return;
        }
        let Some(parts) = w.parts.clone() else { return };
        if !running {
            w.steps = buddy_fastboot::factory::plan(&f, &parts, w.wipe);
        }
        heading(
            ui,
            5,
            "Flash",
            w.plan_end
                .as_ref()
                .is_some_and(|r| r.as_ref().is_ok_and(|e| !e.stopped)),
        );
        Self::steps_list(ui, w);
        let can_resume = w.plan_journal.is_some()
            && w.plan_done.len() < w.steps.len()
            && !w.plan_done.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    fit.ok() && !busy && !running,
                    egui::Button::new("Flash the factory image…"),
                )
                .clicked()
            {
                w.plan_done.clear();
                w.plan_end = None;
                self.plan_ask = Some(Self::plan_question(pane, &vars, w.steps.clone(), None));
            }
            if can_resume
                && ui
                    .add_enabled(!busy && !running, egui::Button::new("Resume…"))
                    .clicked()
            {
                self.plan_ask = Some(Self::plan_question(
                    pane,
                    &vars,
                    w.steps.clone(),
                    w.plan_journal.clone(),
                ));
            }
        });
        Self::plan_result(ui, w);
    }

    fn steps_list(ui: &mut Ui, w: &Wizard) {
        for (i, s) in w.steps.iter().enumerate() {
            let done = w.plan_done.contains(&i);
            ui.label(format!(
                "{} {}. {}",
                if done { "✔" } else { " " },
                i + 1,
                s.what
            ));
        }
    }

    fn plan_result(ui: &mut Ui, w: &Wizard) {
        match &w.plan_end {
            Some(Ok(e)) if e.stopped => warn(
                ui,
                &format!(
                    "Stopped after {} of {} steps (between steps: nothing half-written). Resume goes on from there.",
                    e.done.len(),
                    w.steps.len()
                ),
            ),
            Some(Ok(_)) => {
                ui.colored_label(crate::theme::palette(ui.ctx()).ok, "All steps done.");
            }
            Some(Err(e)) => error_label(ui, &format!("The plan stopped: {e}")),
            None => {}
        }
        if let Some(j) = &w.plan_journal {
            ui.label(
                RichText::new(format!("Journal: {}", j.display()))
                    .small()
                    .weak(),
            );
        }
    }

    fn plan_question(
        pane: &FbPane,
        vars: &BTreeMap<String, String>,
        steps: Vec<Step>,
        resume: Option<PathBuf>,
    ) -> PlanAsk {
        PlanAsk {
            serial: pane.key.serial.clone(),
            usb: pane.key.usb.clone(),
            identity: Identity::of(
                &FbDevice {
                    serial: pane.key.serial.clone(),
                    usb: pane.key.usb.clone(),
                },
                vars,
            ),
            expect: Expect::of(&pane.key.serial, vars, true),
            steps,
            typed: String::new(),
            resume,
        }
    }

    fn gsi_fb(&mut self, ui: &mut Ui, jobs: &Jobs, pane: &mut FbPane) {
        let busy = self.busy_ui() || pane.busy();
        let running = self.job.as_ref().is_some_and(|j| j.stop.is_some());
        let Some(w) = &mut self.wizard else { return };
        let Some(vars) = pane.vars.clone() else {
            ui.label("Reading the phone…");
            return;
        };
        let unlocked = vars.get("unlocked").map(|v| v.trim()) == Some("yes");
        if !unlocked {
            error_label(
                ui,
                "The bootloader is locked: a GSI is flashed only on an unlocked bootloader.",
            );
            return;
        }
        let userspace = vars.get("is-userspace").map(|v| v.trim()) == Some("yes");
        heading(ui, 1, "The GSI", w.gsi.is_some());
        path_field(
            ui,
            "GSI (.zip or system .img):",
            &mut w.gsi_path,
            "/path/to/gsi_gms_arm64-exp-<build>.zip",
        );
        path_field(ui, "Its SHA-256:", &mut w.gsi_sha, "recommended");
        if ui
            .add_enabled(!busy, egui::Button::new("Read the GSI"))
            .clicked()
        {
            match path_of(&w.gsi_path).and_then(|p| sha_of(&w.gsi_sha).map(|s| (p, s))) {
                Ok((p, s)) => {
                    let work = w.work.clone();
                    let id = self.begin("read the GSI");
                    job::gsi_prepare(jobs, id, p, s, work);
                    return;
                }
                Err(e) => w.notice = Some((e, true)),
            }
        }
        let Some((system, vbmeta)) = w.gsi.clone() else {
            return;
        };
        heading(ui, 2, "Choices", false);
        ui.add_enabled_ui(vbmeta.is_some(), |ui| {
            ui.checkbox(&mut w.disable_vbmeta, "Turn off verity and verification (vbmeta --disable-verity --disable-verification) - most GSIs need it; the phone then no longer checks what it starts");
        });
        if vbmeta.is_none() {
            w.disable_vbmeta = false;
            ui.label(RichText::new("(the archive has no vbmeta.img)").weak());
        }
        ui.checkbox(
            &mut w.wipe,
            "ERASE all data (-w) - a different system usually starts only after a wipe",
        );
        let mut steps = Vec::new();
        if !userspace {
            steps.push(Step {
                change: Change::Reboot(FbTarget::Fastbootd),
                what: "restart into fastbootd".into(),
                userspace: false,
            });
        }
        steps.push(Step {
            change: Change::Flash {
                partition: "system".into(),
                image: system.clone(),
                slot: None,
            },
            what: format!("write {} to system", system.display()),
            userspace: true,
        });
        if w.disable_vbmeta
            && let Some(v) = &vbmeta
        {
            steps.push(Step {
                change: Change::FlashVbmetaDisabled {
                    image: v.clone(),
                    slot: None,
                },
                what: "write vbmeta with verity and verification OFF".into(),
                userspace: true,
            });
        }
        if w.wipe {
            steps.push(Step {
                change: Change::Wipe,
                what: "ERASE all data (-w)".into(),
                userspace: true,
            });
        }
        steps.push(Step {
            change: Change::Reboot(FbTarget::System),
            what: "restart into the new system".into(),
            userspace: true,
        });
        // (the list a plan runs is kept while it runs and after: the
        // phone's mode changes under it)
        if !running && w.plan_end.is_none() {
            w.steps = steps.clone();
        }
        heading(ui, 3, "Flash", false);
        Self::steps_list(ui, w);
        if ui
            .add_enabled(!busy && !running, egui::Button::new("Flash the GSI…"))
            .clicked()
        {
            w.plan_done.clear();
            w.plan_end = None;
            w.steps = steps;
            self.plan_ask = Some(Self::plan_question(pane, &vars, w.steps.clone(), None));
        }
        Self::plan_result(ui, w);
    }

    /// The plan's question: every step listed, the serial typed. Cancel
    /// first; Enter never confirms.
    pub fn plan_dialog(&mut self, ctx: &egui::Context, jobs: &Jobs, fbt: Option<&Fastboot>) {
        let Some(a) = &mut self.plan_ask else { return };
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::unique(("boot-plan", &a.serial))).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading(if a.resume.is_some() {
                "Resume writing to the phone"
            } else {
                "Write to the phone in fastboot mode"
            });
            ui.label(format!("Phone: {} (usb {})", a.serial, a.usb));
            ui.label("Everything this writes, in this order:");
            for (i, s) in a.steps.iter().enumerate() {
                ui.label(format!("{}. {}", i + 1, s.what));
            }
            ui.label("Before each step the phone is read again: product, serial number, mode, lock state. Stop ends it between steps, never in the middle of a write.");
            ui.add_space(6.0);
            gate_banner(ui, "This cannot be undone. Type the phone's serial to go ahead:");
            let r = ui.add(egui::TextEdit::singleline(&mut a.typed).hint_text(&a.serial));
            if ui.memory(|m| m.focused().is_none()) {
                r.request_focus();
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
                if ui
                    .add_enabled(
                        a.typed == a.serial,
                        egui::Button::new(
                            RichText::new("Write it").color(crate::theme::palette(ui.ctx()).bad),
                        ),
                    )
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
                let a = self.plan_ask.take().unwrap();
                if let Some(fbt) = fbt {
                    self.plan_go(jobs, fbt, a);
                }
            }
            Some(false) => self.plan_ask = None,
            None => {}
        }
    }

    /// The plan's question answered yes (as its button; for the tests).
    pub fn plan_go(&mut self, jobs: &Jobs, fbt: &Fastboot, a: PlanAsk) {
        if a.typed != a.serial {
            if let Some(w) = &mut self.wizard {
                w.notice = Some((
                    "the serial typed is not this phone's: nothing was done".into(),
                    true,
                ));
            }
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let hard = Arc::new(AtomicBool::new(false));
        let id = self.begin("write the plan");
        if let Some(j) = &mut self.job {
            j.stop = Some(stop.clone());
            j.hard = Some(hard.clone());
        }
        if let Some(w) = &mut self.wizard {
            w.plan_end = None;
            if a.resume.is_none() {
                w.plan_journal = None;
            }
        }
        job::plan_run(
            jobs,
            id,
            fbt.clone(),
            a.identity,
            a.expect,
            a.steps,
            a.resume,
            stop,
            hard,
            self.limits.clone(),
        );
    }

    /// Stops a running plan between steps (as its button).
    pub fn plan_stop(&self) {
        if let Some(s) = self.job.as_ref().and_then(|j| j.stop.as_ref()) {
            s.store(true, Ordering::SeqCst);
        }
    }
}

/// The TWRP image's SHA-256 against the one given (on a worker).
fn twrp_digest(jobs: &Jobs, id: u64, img: PathBuf, want: [u8; 32]) {
    jobs.spawn("boot-twrp", move |jobs| {
        let r = buddy_fastboot::zip::sha256_file(&img, &AtomicBool::new(false))
            .map_err(|e| e.to_string())
            .and_then(|have| {
                if have == want {
                    Ok(format!(
                        "SHA-256 {} as given",
                        buddy_fastboot::zip::hex(&have)
                    ))
                } else {
                    Err(format!(
                        "the image's SHA-256 is {}, not the one given: not started",
                        buddy_fastboot::zip::hex(&have)
                    ))
                }
            });
        jobs.send(
            crate::jobs::Event::Boot(BootEvent {
                id,
                out: Out::Text(r),
            }),
            None,
        );
    });
}
