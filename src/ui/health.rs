//! The Health tab: battery (with its history), storage, CPU / memory /
//! processes, and the radio's signal. Read only while the tab shows,
//! one shell command per tick (buddy_device::health); the battery is
//! sampled on while the phone is connected once the tab was opened
//! ("Keep recording"), every minute by default. Charts are drawn with
//! the painter (no chart crate).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use buddy_adb::Cancel;
use buddy_device::Device;
use buddy_device::health::battery::{self, Battery, Deep};
use buddy_device::health::radio::Signal;
use buddy_device::health::storage::{self, DiskStats, ScanOptions, Volume};
use buddy_device::health::system::{self, MemInfo, MemSummary, ProcSource, Stat};
use buddy_device::health::thermal::{self, Thermal};
use buddy_device::health::{Plan, Tick};
use buddy_device::info::{human_bytes, human_kib};
use egui::{RichText, Ui};

use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::health::{self as work, CacheAction, HealthEvent, History, Sample, ScanView};
use crate::jobs::{DeviceKey, Jobs, Pane};
use crate::ops;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Battery,
    Storage,
    System,
    Radio,
}

impl View {
    pub const ALL: [View; 4] = [View::Battery, View::Storage, View::System, View::Radio];
    fn label(self) -> &'static str {
        match self {
            View::Battery => "Battery",
            View::Storage => "Storage",
            View::System => "CPU, memory, processes",
            View::Radio => "Signal",
        }
    }
}

/// The battery view reads this often while shown.
pub const BATTERY_LIVE: Duration = Duration::from_secs(5);
pub const RADIO_EVERY: Duration = Duration::from_secs(5);
/// The history's sample intervals offered (seconds).
pub const INTERVALS: [u64; 4] = [10, 30, 60, 300];
/// The saved history is written at most this often.
pub const SAVE_EVERY: Duration = Duration::from_secs(60);
/// A tick not answered after this is given up (its deadline is 20 s).
const STALE_TICK: Duration = Duration::from_secs(60);
const LOAD_POINTS: usize = 120;
/// The most process rows drawn (the filter finds the others).
const MAX_PROC_ROWS: usize = 150;
const RADIO_POINTS: usize = 360;

/// A process as the table shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcRow {
    pub pid: u32,
    pub name: String,
    pub user: String,
    pub rss_kib: u64,
    pub cpu: Option<f32>,
    pub package: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcSort {
    Cpu,
    Memory,
    Name,
}

pub struct HealthPane {
    pub view: View,
    started: bool,
    /// A tick in flight (since), and what it reads.
    pending: Option<Instant>,
    sdk: Option<u32>,
    cores: Vec<u16>,
    max_freq_read: bool,
    last_battery: Option<Instant>,
    last_system: Option<Instant>,
    last_radio: Option<Instant>,
    pub error: Option<String>,
    // battery
    pub battery: Option<Battery>,
    pub history: History,
    pub interval_s: u64,
    pub record: bool,
    pub save: bool,
    history_file: Option<std::path::PathBuf>,
    pub history_note: Option<String>,
    last_sample: Option<Instant>,
    /// A history file job runs (load, save, delete: one at a time, so a
    /// delete never lands before a save still writing).
    file_busy: bool,
    forget_queued: bool,
    pending_forget: Option<std::path::PathBuf>,
    unsaved: usize,
    last_save: Option<Instant>,
    pub deep: Option<Deep>,
    deep_since: Option<Instant>,
    deep_error: Option<String>,
    // system
    pub sys_every_s: u64,
    stat_prev: Option<Stat>,
    pub loads: Vec<(u16, f32)>,
    pub load_all: Option<f32>,
    load_hist: VecDeque<f32>,
    pub freqs: Vec<(u16, u32)>,
    max_freqs: BTreeMap<u16, u32>,
    pub mem: Option<MemInfo>,
    pub mem_summary: Option<MemSummary>,
    mem_since: Option<Instant>,
    mem_error: Option<String>,
    pub thermal: Option<Thermal>,
    pub procs: Vec<ProcRow>,
    pub proc_source: Option<ProcSource>,
    proc_prev: HashMap<u32, u64>,
    proc_prev_at: Option<Instant>,
    sort: ProcSort,
    filter: String,
    pub confirm_stop: Option<String>,
    // storage
    pub volumes: Vec<Volume>,
    volumes_read: bool,
    show_all_volumes: bool,
    pub disk: Option<DiskStats>,
    disk_since: Option<Instant>,
    disk_error: Option<String>,
    pub scan_path: String,
    pub scan_depth: u8,
    big_mib: u32,
    pub scan: Option<Box<ScanView>>,
    scan_id: u64,
    pub scanning: Option<(Cancel, Instant, usize)>,
    pub scan_error: Option<String>,
    expanded: BTreeSet<Vec<u8>>,
    // radio
    pub radio: Vec<Signal>,
    radio_hist: BTreeMap<u8, VecDeque<(f64, f64)>>,
    radio_t0: Option<Instant>,
    /// A folder the Files tab is to open (taken by the window).
    pub open_folder: Option<Vec<u8>>,
}

impl Default for HealthPane {
    fn default() -> Self {
        HealthPane {
            view: View::Battery,
            started: false,
            pending: None,
            sdk: None,
            cores: Vec::new(),
            max_freq_read: false,
            last_battery: None,
            last_system: None,
            last_radio: None,
            error: None,
            battery: None,
            history: History::default(),
            interval_s: 60,
            record: true,
            save: false,
            history_file: None,
            history_note: None,
            last_sample: None,
            file_busy: false,
            forget_queued: false,
            pending_forget: None,
            unsaved: 0,
            last_save: None,
            deep: None,
            deep_since: None,
            deep_error: None,
            sys_every_s: 3,
            stat_prev: None,
            loads: Vec::new(),
            load_all: None,
            load_hist: VecDeque::new(),
            freqs: Vec::new(),
            max_freqs: BTreeMap::new(),
            mem: None,
            mem_summary: None,
            mem_since: None,
            mem_error: None,
            thermal: None,
            procs: Vec::new(),
            proc_source: None,
            proc_prev: HashMap::new(),
            proc_prev_at: None,
            sort: ProcSort::Cpu,
            filter: String::new(),
            confirm_stop: None,
            volumes: Vec::new(),
            volumes_read: false,
            show_all_volumes: false,
            disk: None,
            disk_since: None,
            disk_error: None,
            scan_path: "/sdcard".into(),
            scan_depth: 2,
            big_mib: 50,
            scan: None,
            scan_id: 0,
            scanning: None,
            scan_error: None,
            expanded: BTreeSet::new(),
            radio: Vec::new(),
            radio_hist: BTreeMap::new(),
            radio_t0: None,
            open_folder: None,
        }
    }
}

fn due(last: Option<Instant>, every: Duration) -> bool {
    last.is_none_or(|t| t.elapsed() >= every)
}

fn left(last: Option<Instant>, every: Duration) -> Duration {
    last.map_or(Duration::ZERO, |t| every.saturating_sub(t.elapsed()))
}

fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl HealthPane {
    /// The scan stopped (the phone went, the window closes).
    pub fn stop(&mut self) {
        if let Some((c, _, _)) = self.scanning.take() {
            c.cancel();
        }
    }

    fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_s.max(work::MIN_INTERVAL.as_secs()))
    }

    /// The first showing: the saved history (if there is one) is read.
    fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, settings_file: &Path) {
        if self.started {
            return;
        }
        self.started = true;
        let p = work::history_path(settings_file, &key.serial, dev.android_id.as_deref());
        self.history_file = Some(p.clone());
        self.file_busy = true;
        work::history_load(jobs, key.clone(), p);
    }

    /// Starts a tick when one is due (one at a time); `visible` the tab
    /// shows. The time until the next is due.
    fn drive(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, visible: bool) -> Duration {
        let mut wait = Duration::from_secs(3600);
        let record = self.record && self.started;
        if record {
            wait = wait.min(left(self.last_battery, self.interval()));
        }
        if visible {
            match self.view {
                View::Battery => wait = wait.min(left(self.last_battery, BATTERY_LIVE)),
                View::System => {
                    wait = wait.min(left(
                        self.last_system,
                        Duration::from_secs(self.sys_every_s.clamp(2, 5)),
                    ))
                }
                View::Radio => wait = wait.min(left(self.last_radio, RADIO_EVERY)),
                View::Storage => {}
            }
        }
        self.keep_saved(jobs, key);
        // (a tick ends within its deadline; one whose worker was lost -
        // a panic, no thread - is not waited for)
        if self.pending.is_some_and(|t| t.elapsed() > STALE_TICK) {
            self.pending = None;
        }
        if self.pending.is_some() {
            return wait.max(Duration::from_millis(250));
        }
        let mut plan = Plan {
            sdk: self.sdk,
            cores: self.cores.clone(),
            ..Plan::default()
        };
        let battery_every = if visible && self.view == View::Battery {
            BATTERY_LIVE
        } else {
            self.interval()
        };
        if (record || (visible && self.view == View::Battery))
            && due(self.last_battery, battery_every)
        {
            plan.battery = true;
            self.last_battery = Some(Instant::now());
        }
        if visible {
            match self.view {
                View::System
                    if due(
                        self.last_system,
                        Duration::from_secs(self.sys_every_s.clamp(2, 5)),
                    ) =>
                {
                    plan.cpu = true;
                    plan.max_freq = !self.max_freq_read && !self.cores.is_empty();
                    plan.mem = true;
                    plan.procs = true;
                    plan.thermal = true;
                    self.last_system = Some(Instant::now());
                }
                View::Radio if due(self.last_radio, RADIO_EVERY) => {
                    plan.radio = true;
                    self.last_radio = Some(Instant::now());
                }
                View::Storage if !self.volumes_read => {
                    plan.volumes = true;
                    self.volumes_read = true;
                }
                _ => {}
            }
        }
        if plan.battery || plan.cpu || plan.radio || plan.volumes {
            self.pending = Some(Instant::now());
            work::tick(jobs, key.clone(), dev.clone(), plan);
        }
        wait
    }

    /// The saved history written now and then (never in a frame).
    fn keep_saved(&mut self, jobs: &Jobs, key: &DeviceKey) {
        if let Some(p) = self.pending_forget.take() {
            work::history_forget(jobs, key.clone(), p);
            return;
        }
        if self.save
            && !self.file_busy
            && self.unsaved > 0
            && due(self.last_save, SAVE_EVERY)
            && let Some(p) = &self.history_file
        {
            self.file_busy = true;
            self.unsaved = 0;
            self.last_save = Some(Instant::now());
            work::history_save(
                jobs,
                key.clone(),
                p.clone(),
                self.history.samples.iter().copied().collect(),
            );
        }
    }

    /// While another tab shows: the battery sampled on when recording.
    /// The time until the next sample (for a repaint then).
    pub fn background(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
    ) -> Option<Duration> {
        if !self.started || !self.record {
            return None;
        }
        let dev = dev?;
        Some(self.drive(jobs, key, dev, false))
    }

    /// An event of a worker; a line for the status bar when it has one.
    pub fn event(&mut self, ev: HealthEvent) -> Option<(String, bool)> {
        match ev {
            HealthEvent::Tick(r) => {
                self.pending = None;
                match r {
                    Ok(t) => {
                        self.error = None;
                        self.ticked(*t);
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            HealthEvent::ScanProgress { id, dirs } => {
                if id == self.scan_id
                    && let Some(s) = &mut self.scanning
                {
                    s.2 = dirs;
                }
            }
            HealthEvent::ScanDone { id, result } => {
                if id == self.scan_id && self.scanning.is_some() {
                    self.scanning = None;
                    match result {
                        Ok(v) => {
                            self.expanded.clear();
                            self.expanded.insert(v.scan.root.clone());
                            self.scan = Some(v);
                            self.scan_error = None;
                        }
                        Err(e) => self.scan_error = Some(e),
                    }
                }
            }
            HealthEvent::DiskStats(r) => {
                self.disk_since = None;
                match r {
                    Ok(d) => {
                        self.disk = Some(d);
                        self.disk_error = None;
                    }
                    Err(e) => self.disk_error = Some(e),
                }
            }
            HealthEvent::Deep(r) => {
                self.deep_since = None;
                match r {
                    Ok(d) => {
                        self.deep = Some(*d);
                        self.deep_error = None;
                    }
                    Err(e) => self.deep_error = Some(e),
                }
            }
            HealthEvent::MemSummary(r) => {
                self.mem_since = None;
                match r {
                    Ok(m) => {
                        self.mem_summary = Some(m);
                        self.mem_error = None;
                    }
                    Err(e) => self.mem_error = Some(e),
                }
            }
            HealthEvent::HistoryLoaded(r) => {
                self.file_busy = false;
                match r {
                    Ok(Some(v)) => {
                        self.history.merge_older(v);
                        // (ticked while it was read: kept)
                        self.save |= !self.forget_queued;
                        self.unsaved = self.unsaved.max(1);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        self.history_note =
                            Some(format!("The saved history could not be read: {e}"))
                    }
                }
                self.file_queue_done();
            }
            HealthEvent::HistorySaved(r) => {
                self.file_busy = false;
                if let Err(e) = r {
                    self.history_note = Some(format!("The history file: {e}"));
                }
                self.file_queue_done();
            }
            HealthEvent::CacheDone { what, result } => {
                // the sizes read again
                self.disk = None;
                self.volumes_read = false;
                let err = result.is_err();
                let text = match result {
                    Ok(r) => format!("{what}: {r}"),
                    Err(e) => format!("{what}: {e}"),
                };
                return Some((text, err));
            }
        }
        None
    }

    /// A delete asked for while another file job ran.
    fn file_queue_done(&mut self) {
        if self.forget_queued && !self.save {
            self.forget_queued = false;
            if let Some(p) = &self.history_file {
                self.file_busy = true;
                self.pending_forget = Some(p.clone());
            }
        } else {
            self.forget_queued = false;
        }
    }

    fn ticked(&mut self, t: Tick) {
        if t.sdk.is_some() {
            self.sdk = t.sdk;
        }
        if let Some(c) = t.cores
            && !c.is_empty()
        {
            self.cores = c;
        }
        if let Some(stat) = t.stat {
            if let Some(prev) = &self.stat_prev {
                self.loads = stat
                    .cores
                    .iter()
                    .filter_map(|(c, now)| {
                        let (_, p) = prev.cores.iter().find(|(pc, _)| pc == c)?;
                        Some((*c, system::load(*p, *now)?))
                    })
                    .collect();
                self.load_all = match (prev.all, stat.all) {
                    (Some(p), Some(n)) => system::load(p, n),
                    _ => None,
                };
                if let Some(l) = self.load_all {
                    self.load_hist.push_back(l);
                    while self.load_hist.len() > LOAD_POINTS {
                        self.load_hist.pop_front();
                    }
                }
            }
            self.stat_prev = Some(stat);
        }
        if !t.freqs.is_empty() {
            self.freqs = t.freqs;
        }
        if !t.max_freqs.is_empty() {
            self.max_freq_read = true;
            self.max_freqs = t.max_freqs.into_iter().collect();
        }
        if t.mem.is_some() {
            self.mem = t.mem;
        }
        if t.thermal.is_some() {
            self.thermal = t.thermal;
        }
        if let Some(p) = t.procs {
            self.take_procs(p);
        }
        if let Some(b) = t.battery {
            if b.level.is_some() && due(self.last_sample, self.interval()) {
                self.last_sample = Some(Instant::now());
                if self.history.push(Sample {
                    t: now_s(),
                    level: b.level.unwrap_or(0).min(100) as u8,
                    temp_dc: b.temp_dc,
                    mv: b.voltage_mv,
                    ma: b.current_now_ma,
                    charging: b.status.map(|s| s == 2 || s == 5),
                }) {
                    self.unsaved += 1;
                }
            }
            self.battery = Some(b);
        }
        if let Some(r) = t.radio {
            let t0 = *self.radio_t0.get_or_insert_with(Instant::now);
            let x = t0.elapsed().as_secs_f64();
            for s in r.iter().filter(|s| s.primary) {
                if let Some(d) = s.dbm {
                    let h = self.radio_hist.entry(s.slot).or_default();
                    h.push_back((x, d as f64));
                    while h.len() > RADIO_POINTS {
                        h.pop_front();
                    }
                }
            }
            self.radio = r;
        }
        if let Some(v) = t.volumes {
            self.volumes = v;
        }
    }

    fn take_procs(&mut self, p: system::Procs) {
        let now = Instant::now();
        let secs = self
            .proc_prev_at
            .map(|t| now.duration_since(t).as_secs_f32())
            .filter(|&s| s > 0.2);
        let mut prev = HashMap::with_capacity(p.list.len());
        let mut rows: Vec<ProcRow> = p
            .list
            .into_iter()
            .map(|x| {
                let cpu = match (p.source, x.cpu_cs, secs) {
                    (ProcSource::Top, _, _) => x.cpu_pct,
                    (ProcSource::Ps, Some(cs), Some(s)) => self
                        .proc_prev
                        .get(&x.pid)
                        .and_then(|&old| cs.checked_sub(old))
                        .map(|d| d as f32 / s),
                    _ => None,
                };
                if let Some(cs) = x.cpu_cs {
                    prev.insert(x.pid, cs);
                }
                ProcRow {
                    package: system::package_of(&x.name).map(str::to_owned),
                    pid: x.pid,
                    name: x.name,
                    user: x.user,
                    rss_kib: x.rss_kib,
                    cpu,
                }
            })
            .collect();
        self.proc_prev = prev;
        self.proc_prev_at = Some(now);
        self.proc_source = Some(p.source);
        Self::sort_rows(&mut rows, self.sort);
        self.procs = rows;
    }

    fn sort_rows(rows: &mut [ProcRow], by: ProcSort) {
        match by {
            ProcSort::Cpu => rows.sort_by(|a, b| {
                b.cpu
                    .unwrap_or(-1.0)
                    .total_cmp(&a.cpu.unwrap_or(-1.0))
                    .then(b.rss_kib.cmp(&a.rss_kib))
            }),
            ProcSort::Memory => rows.sort_by_key(|r| std::cmp::Reverse(r.rss_kib)),
            ProcSort::Name => rows.sort_by(|a, b| a.name.cmp(&b.name)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        settings_file: &Path,
        ask: &mut AskOut,
    ) {
        self.start(jobs, key, dev, settings_file);
        let wait = self.drive(jobs, key, dev, true);
        ui.ctx()
            .request_repaint_after(wait.max(Duration::from_millis(200)));
        ui.horizontal_wrapped(|ui| {
            for v in View::ALL {
                ui.selectable_value(&mut self.view, v, v.label());
            }
            delayed_spinner(ui, self.pending);
        });
        if let Some(e) = &self.error {
            error_label(ui, &format!("Reading the phone: {e}"));
        }
        ui.separator();
        // (no scroll area of its own: the window's scrolls - both ways -
        // and a nested one would keep controls out of reach in a small
        // window)
        match self.view {
            View::Battery => self.battery_ui(ui, jobs, key, dev),
            View::Storage => self.storage_ui(ui, jobs, key, dev, ask),
            View::System => self.system_ui(ui, jobs, key, dev),
            View::Radio => self.radio_ui(ui),
        }
    }

    // --- battery ---

    fn battery_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let pal = crate::theme::palette(ui.ctx());
        let Some(b) = self.battery.clone() else {
            ui.label(RichText::new("Reading the battery…").weak());
            return;
        };
        egui::Grid::new("battery-now")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                let row = |ui: &mut Ui, k: &str, v: String, src: Option<&String>| {
                    ui.label(RichText::new(k).strong());
                    let r = ui.label(RichText::new(v).monospace());
                    if let Some(s) = src {
                        r.on_hover_text(format!("From {s}"));
                    }
                    ui.end_row();
                };
                row(
                    ui,
                    "Level",
                    b.level.map_or("?".into(), |l| format!("{l} %")),
                    None,
                );
                row(ui, "Charging", b.charging(), None);
                if let Some(s) = b.charging_state.and_then(battery::charging_state_label) {
                    row(ui, "Charging state", s.into(), None);
                }
                if let Some(mw) = b.max_charge_mw {
                    row(
                        ui,
                        "Charger limit",
                        format!("{:.1} W", mw as f32 / 1000.0),
                        None,
                    );
                }
                row(
                    ui,
                    "Temperature",
                    b.temp_dc.map_or("not readable".into(), |t| {
                        format!("{:.1} °C", t as f32 / 10.0)
                    }),
                    b.sources.get("temperature"),
                );
                row(
                    ui,
                    "Voltage",
                    b.voltage_mv
                        .map_or("not readable".into(), |v| format!("{v} mV")),
                    b.sources.get("voltage"),
                );
                row(
                    ui,
                    "Current now",
                    b.current_now_ma
                        .map_or("not readable".into(), |a| format!("{a} mA")),
                    b.sources.get("current now"),
                );
                row(
                    ui,
                    "Current average",
                    b.current_avg_ma
                        .map_or("not readable".into(), |a| format!("{a} mA")),
                    b.sources.get("current average"),
                );
                row(
                    ui,
                    "Charge counter",
                    b.charge_counter_mah
                        .map_or("not readable".into(), |c| format!("{c} mAh")),
                    b.sources.get("charge counter"),
                );
                if let Some(h) = b.health {
                    row(
                        ui,
                        "Android's verdict",
                        battery::health_label(h).into(),
                        None,
                    );
                }
                if let Some(t) = &b.technology {
                    row(ui, "Technology", t.clone(), None);
                }
            });
        ui.label(
            RichText::new(
                "The current's sign is the phone's own: vendors differ on which way is charging.",
            )
            .weak()
            .small(),
        );
        ui.add_space(8.0);
        // health: capacity and cycles
        let deep = self.deep.as_ref();
        let both = deep.map(|d| &d.battery).unwrap_or(&b);
        crate::ui::kit::section(ui, "Battery health");
        egui::Grid::new("battery-health")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                ui.label(RichText::new("Capacity now vs. design").strong());
                match both.health_percent() {
                    Some(p) => {
                        ui.label(
                            RichText::new(format!(
                                "{p:.0} %  ({} of {} mAh)",
                                both.full_mah.unwrap_or(0),
                                both.design_mah.unwrap_or(0)
                            ))
                            .monospace()
                            .color(if p < 80.0 {
                                pal.warn
                            } else {
                                pal.cool
                            }),
                        )
                        .on_hover_text(format!(
                            "Full-charge capacity from {}, design from {}",
                            both.sources
                                .get("full-charge capacity")
                                .map_or("?", |s| s.as_str()),
                            both.sources
                                .get("design capacity")
                                .map_or("?", |s| s.as_str())
                        ));
                    }
                    None => {
                        ui.add(
                            egui::Label::new(
                                RichText::new("not readable on this phone without root").weak(),
                            )
                            .wrap(),
                        );
                    }
                }
                ui.end_row();
                if let Some(st) = deep.and_then(|d| d.stats.as_ref())
                    && let Some(p) = st.health_percent()
                {
                    ui.label(RichText::new("Learned capacity").strong());
                    ui.label(
                        RichText::new(format!(
                            "{p:.0} %  ({} of {} mAh, batterystats)",
                            st.learned_mah.unwrap_or(0),
                            st.estimated_mah.unwrap_or(0)
                        ))
                        .monospace(),
                    );
                    ui.end_row();
                }
                ui.label(RichText::new("Charge cycles").strong());
                match both.cycles {
                    Some(c) => {
                        ui.label(RichText::new(c.to_string()).monospace())
                            .on_hover_text(format!(
                                "From {}",
                                both.sources.get("cycle count").map_or("?", |s| s.as_str())
                            ));
                    }
                    None => {
                        ui.add(
                            egui::Label::new(
                                RichText::new("not readable on this phone without root").weak(),
                            )
                            .wrap(),
                        );
                    }
                }
                ui.end_row();
            });
        let missing = both.missing();
        if !missing.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Not readable here: {}. Android keeps them to the system on many phones (the shell user may not read the power supply's files); Android 14 and later report the cycle count more often.",
                    missing.join(", ")
                ))
                .weak()
                .small(),
            );
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(self.deep_since.is_none(), egui::Button::new("Read more (slow)"))
                .on_hover_text("The health HAL's dump, batterystats' learned capacity and charge history, and on Android 14+ the battery broadcast's cycle count: several seconds, numbers only are kept")
                .clicked()
            {
                self.deep_since = Some(Instant::now());
                work::deep(jobs, key.clone(), dev.clone(), self.sdk, b.clone());
            }
            delayed_spinner(ui, self.deep_since);
            if let Some(d) = &self.deep
                && !d.silent.is_empty()
            {
                ui.label(
                    RichText::new(format!("No answer from: {}", d.silent.join(", ")))
                        .weak()
                        .small(),
                );
            }
        });
        if let Some(e) = &self.deep_error {
            error_label(ui, e);
        }
        if let Some(st) = self.deep.as_ref().and_then(|d| d.stats.as_ref())
            && st.history.len() >= 2
        {
            let pts: Vec<(f64, f64)> = st
                .history
                .iter()
                .map(|h| (h.at_s as f64, h.level as f64))
                .collect();
            ui.label(
                RichText::new("Level since the phone's statistics were reset (batterystats)")
                    .strong(),
            );
            chart(
                ui,
                "batterystats level",
                &pts,
                Some((0.0, 100.0)),
                "%",
                "info",
                70.0,
            );
        }
        ui.add_space(8.0);
        self.history_ui(ui, jobs, key);
    }

    fn history_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey) {
        crate::ui::kit::section(ui, "History");
        ui.horizontal_wrapped(|ui| {
            let l = ui.label("A sample every");
            egui::ComboBox::from_id_salt("health-interval")
                .selected_text(interval_label(self.interval_s))
                .show_ui(ui, |ui| {
                    for i in INTERVALS {
                        ui.selectable_value(&mut self.interval_s, i, interval_label(i));
                    }
                })
                .response
                .labelled_by(l.id);
            ui.checkbox(&mut self.record, "Keep recording while connected")
                .on_hover_text("Also while another tab shows: one short read of the battery per interval");
            let before = self.save;
            ui.checkbox(&mut self.save, "Save on this PC").on_hover_text(
                "Kept per phone in the program's config folder (readable by you only, at most three days of samples); unticking deletes the file",
            );
            if self.save != before {
                if self.save {
                    // (written by keep_saved at once, after a running job)
                    self.forget_queued = false;
                    self.unsaved = self.unsaved.max(1);
                    self.last_save = None;
                } else if self.file_busy {
                    self.forget_queued = true;
                } else if let Some(p) = &self.history_file {
                    self.file_busy = true;
                    work::history_forget(jobs, key.clone(), p.clone());
                }
            }
            if ui.button("Clear history").clicked() {
                self.history = History::default();
                self.unsaved = 1;
                self.last_save = None;
            }
            ui.label(RichText::new(format!("{} samples", self.history.len())).weak());
        });
        if let Some(n) = &self.history_note {
            error_label(ui, n);
        }
        let h = &self.history.samples;
        if h.len() < 2 {
            ui.label(RichText::new("The charts fill as samples come in.").weak());
            return;
        }
        let t0 = h.front().map_or(0, |s| s.t) as f64;
        let series = |f: &dyn Fn(&Sample) -> Option<f64>| -> Vec<(f64, f64)> {
            h.iter()
                .filter_map(|s| Some((s.t as f64 - t0, f(s)?)))
                .collect()
        };
        ui.label(RichText::new("Level (%)").strong());
        chart(
            ui,
            "level history",
            &series(&|s| Some(s.level as f64)),
            Some((0.0, 100.0)),
            "%",
            "info",
            70.0,
        );
        let temp = series(&|s| s.temp_dc.map(|t| t as f64 / 10.0));
        if temp.len() >= 2 {
            ui.label(RichText::new("Temperature (°C)").strong());
            chart(ui, "temperature history", &temp, None, "°C", "warn", 60.0);
        }
        let cur = series(&|s| s.ma.map(|a| a as f64));
        if cur.len() >= 2 {
            ui.label(RichText::new("Current (mA)").strong());
            chart(ui, "current history", &cur, None, "mA", "info", 60.0);
        }
        let mv = series(&|s| s.mv.map(|v| v as f64));
        if mv.len() >= 2 {
            ui.label(RichText::new("Voltage (mV)").strong());
            chart(ui, "voltage history", &mv, None, "mV", "info", 60.0);
        }
    }

    // --- storage ---

    fn storage_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        ask: &mut AskOut,
    ) {
        let pal = crate::theme::palette(ui.ctx());
        if self.disk.is_none() && self.disk_since.is_none() && self.disk_error.is_none() {
            self.disk_since = Some(Instant::now());
            work::diskstats(jobs, key.clone(), dev.clone());
        }
        ui.horizontal_wrapped(|ui| {
            crate::ui::kit::section(ui, "Volumes");
            if ui.button("Refresh").clicked() {
                self.volumes_read = false;
                self.disk = None;
                self.disk_error = None;
            }
            ui.checkbox(&mut self.show_all_volumes, "show all mounts");
        });
        let data_total = self
            .volumes
            .iter()
            .find(|v| v.mount == "/data")
            .map(|v| v.total_kib);
        for v in self
            .volumes
            .iter()
            .filter(|v| self.show_all_volumes || v.interesting())
        {
            ui.horizontal_wrapped(|ui| {
                let frac = if v.total_kib > 0 {
                    v.used_kib as f32 / v.total_kib as f32
                } else {
                    0.0
                };
                ui.add(
                    egui::ProgressBar::new(frac.clamp(0.0, 1.0))
                        .desired_width(180.0)
                        .fill(pal.cool)
                        .text(format!("{:.0} %", frac * 100.0)),
                );
                let same = v.kind == storage::VolKind::Shared && Some(v.total_kib) == data_total;
                ui.label(RichText::new(&v.mount).monospace());
                ui.label(format!(
                    "{} free of {} - {}{}",
                    human_kib(v.free_kib),
                    human_kib(v.total_kib),
                    v.kind.label(),
                    if same {
                        " (the same space as /data)"
                    } else {
                        ""
                    }
                ));
            });
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            crate::ui::kit::section(ui, "What uses it");
            delayed_spinner(ui, self.disk_since);
        });
        if let Some(e) = &self.disk_error {
            error_label(ui, &format!("dumpsys diskstats: {e}"));
        }
        if let Some(d) = &self.disk {
            if d.categories.is_empty() {
                ui.label(RichText::new("This Android does not break the storage down (dumpsys diskstats has the categories from Android 8 on).").weak());
            } else {
                let mut groups = storage::groups(&d.categories);
                if let Some((free, _)) = d.data {
                    groups.push(("Free", free.saturating_mul(1024)));
                }
                stacked_bar(ui, &groups, &pal);
                ui.label(
                    RichText::new("Android's own figures (dumpsys diskstats), computed about once a day while charging: they can be a day old.")
                        .weak()
                        .small(),
                );
            }
            if !d.apps.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    crate::ui::kit::section(ui, "Apps");
                    if ui
                        .button("Free all caches…")
                        .on_hover_text("pm trim-caches: Android deletes the apps' cached files (they rebuild them)")
                        .clicked()
                    {
                        *ask = Some((
                            "Free all apps' caches".into(),
                            "Android deletes every app's cached files (pm trim-caches). Apps rebuild them as needed; nothing else of theirs is touched. Android may also remove unused instant apps and shared-library versions no app uses.".into(),
                            "Free caches".into(),
                            AskAction::HealthCache(CacheAction::All),
                        ));
                    }
                });
                let per_app = self.sdk.is_some_and(|s| s >= 34);
                egui::Grid::new("app-sizes")
                    .num_columns(5)
                    .striped(true)
                    .show(ui, |ui| {
                        for h in ["App", "Total", "App size", "Data", "Cache"] {
                            ui.label(RichText::new(h).strong());
                        }
                        ui.label("");
                        ui.end_row();
                        for a in d.apps.iter().take(100) {
                            ui.label(RichText::new(&a.package).monospace());
                            ui.label(human_bytes(a.total()));
                            ui.label(human_bytes(a.app));
                            ui.label(human_bytes(a.data));
                            ui.label(human_bytes(a.cache));
                            let r = ui.add_enabled(
                                per_app && a.cache > 0,
                                egui::Button::new("Clear cache…").small(),
                            );
                            let r = if per_app {
                                r
                            } else {
                                r.on_disabled_hover_text("Clearing one app's cache over ADB needs Android 14 (pm clear --cache-only); use \"Free all caches\" or the app's storage page on the phone")
                            };
                            if r.clicked() {
                                *ask = Some((
                                    format!("Clear the cache of {}", a.package),
                                    format!(
                                        "The cached files of {} ({}) are deleted (pm clear --cache-only). Its data and settings stay.",
                                        a.package,
                                        human_bytes(a.cache)
                                    ),
                                    "Clear cache".into(),
                                    AskAction::HealthCache(CacheAction::App(a.package.clone())),
                                ));
                            }
                            ui.end_row();
                        }
                    });
                if d.apps.len() > 100 {
                    ui.label(RichText::new(format!("… and {} more", d.apps.len() - 100)).weak());
                }
            } else if !d.categories.is_empty() || d.data.is_some() {
                ui.label(RichText::new("Per-app sizes: this Android's diskstats has none.").weak());
            }
        }
        ui.add_space(6.0);
        self.scan_ui(ui, jobs, key, dev);
    }

    fn scan_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let pal = crate::theme::palette(ui.ctx());
        crate::ui::kit::section(ui, "Largest folders and files");
        ui.horizontal_wrapped(|ui| {
            let l = ui.label("Folder:");
            ui.add(
                egui::TextEdit::singleline(&mut self.scan_path)
                    .desired_width(220.0)
                    .hint_text("/sdcard"),
            )
            .labelled_by(l.id);
            let l = ui.label("Depth:");
            ui.add(egui::Slider::new(&mut self.scan_depth, 1..=4))
                .labelled_by(l.id);
            let l = ui.label("Files over (MiB):");
            ui.add(egui::DragValue::new(&mut self.big_mib).range(1..=4096))
                .labelled_by(l.id);
            match &self.scanning {
                Some((c, since, n)) => {
                    if ui.button("Cancel scan").clicked() {
                        c.cancel();
                        self.scanning = None;
                        self.scan_error = Some("cancelled".into());
                    } else {
                        delayed_spinner(ui, Some(*since));
                        ui.label(format!("{n} folders so far"));
                    }
                }
                None => {
                    if ui.button("Scan").clicked() {
                        self.start_scan(jobs, key, dev);
                    }
                }
            }
        });
        ui.label(
            RichText::new("du and find on the phone, as the shell user: folders it may not read are left out (most of /data).")
                .weak()
                .small(),
        );
        if let Some(e) = &self.scan_error {
            error_label(ui, e);
        }
        let Some(v) = self.scan.as_deref() else {
            return;
        };
        let s = &v.scan;
        let total = s
            .dirs
            .iter()
            .find(|d| d.depth == 0)
            .map_or(1, |d| d.kib.max(1));
        let mut notes = Vec::new();
        if s.denied > 0 {
            notes.push(format!("{} folders not readable", s.denied));
        }
        if s.truncated {
            notes.push(format!("stopped at {} folders", storage::MAX_DIRS));
        }
        if !notes.is_empty() {
            ui.label(RichText::new(notes.join(", ")).weak());
        }
        let mut open = None;
        let mut toggle = None;
        let mut rescan = None;
        // the tree, as far as it is opened (at most 400 rows drawn)
        let mut stack: Vec<(usize, u8)> = Vec::new();
        if let Some(i) = s.dirs.iter().position(|d| d.depth == 0) {
            stack.push((i, 0));
        }
        let mut rows = 0;
        while let Some((i, indent)) = stack.pop() {
            rows += 1;
            if rows > 400 {
                ui.label(RichText::new("(more not shown: close some folders)").weak());
                break;
            }
            let d = &s.dirs[i];
            let kids = v.children.get(&d.path);
            let is_open = self.expanded.contains(&d.path);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(indent as f32 * 16.0);
                let glyph = match (kids.is_some(), is_open) {
                    (false, _) => "  ",
                    (true, true) => "▾",
                    (true, false) => "▸",
                };
                let name = if d.depth == 0 {
                    String::from_utf8_lossy(&d.path).into_owned()
                } else {
                    String::from_utf8_lossy(d.path.rsplit(|&c| c == b'/').next().unwrap_or(&d.path))
                        .into_owned()
                };
                let shown = buddy_adb::text::clean_line(&name, 80);
                if ui
                    .add_enabled(
                        kids.is_some(),
                        egui::Button::new(format!("{glyph} {shown}")).frame(false),
                    )
                    .clicked()
                {
                    toggle = Some(d.path.clone());
                }
                ui.add(
                    egui::ProgressBar::new((d.kib as f32 / total as f32).clamp(0.0, 1.0))
                        .desired_width(120.0)
                        .fill(pal.cool)
                        .text(human_kib(d.kib)),
                );
                if ui.small_button("Open in Files").clicked() {
                    open = Some(d.path.clone());
                }
                if d.depth > 0 && ui.small_button("Scan here").clicked() {
                    rescan = Some(d.path.clone());
                }
            });
            if is_open && let Some(k) = kids {
                // (largest first: pushed in reverse)
                for &c in k.iter().take(50).rev() {
                    stack.push((c, indent + 1));
                }
            }
        }
        if !s.files.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Files over {} MiB", self.big_mib)).strong());
            for f in &s.files {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(human_bytes(f.bytes)).monospace());
                    ui.label(buddy_adb::text::clean_line(
                        &String::from_utf8_lossy(&f.path),
                        120,
                    ));
                    if ui.small_button("Open folder in Files").clicked() {
                        open = Some(buddy_device::files::parent(&f.path));
                    }
                });
            }
        } else if let Some(n) = &s.files_note {
            ui.label(RichText::new(n).weak());
        }
        if let Some(p) = toggle
            && !self.expanded.remove(&p)
        {
            self.expanded.insert(p);
        }
        if let Some(p) = open {
            self.open_folder = Some(p);
        }
        if let Some(p) = rescan {
            self.scan_path = String::from_utf8_lossy(&p).into_owned();
            self.start_scan(jobs, key, dev);
        }
    }

    fn start_scan(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if let Some((c, _, _)) = self.scanning.take() {
            c.cancel();
        }
        let root = self.scan_path.trim().as_bytes().to_vec();
        if root.first() != Some(&b'/') {
            self.scan_error = Some("A folder on the phone starts with /".into());
            return;
        }
        self.scan_id += 1;
        self.scan_error = None;
        let cancel = Cancel::new();
        self.scanning = Some((cancel.clone(), Instant::now(), 0));
        work::scan(
            jobs,
            key.clone(),
            dev.clone(),
            ScanOptions {
                root,
                depth: self.scan_depth,
                big_kib: self.big_mib as u64 * 1024,
            },
            self.scan_id,
            cancel,
        );
    }

    // --- CPU, memory, processes ---

    fn system_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let pal = crate::theme::palette(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            let l = ui.label("Read every");
            ui.add(egui::Slider::new(&mut self.sys_every_s, 2..=5).suffix(" s"))
                .labelled_by(l.id);
            ui.label(RichText::new("(only while this view shows)").weak().small());
        });
        crate::ui::kit::section(ui, "CPU");
        match self.load_all {
            Some(l) => {
                ui.label(RichText::new(format!("All cores: {l:.0} %")).strong());
                let pts: Vec<(f64, f64)> = self
                    .load_hist
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (i as f64 * self.sys_every_s as f64, *v as f64))
                    .collect();
                if pts.len() >= 2 {
                    chart(
                        ui,
                        "CPU load history",
                        &pts,
                        Some((0.0, 100.0)),
                        "%",
                        "info",
                        60.0,
                    );
                }
            }
            None => {
                ui.label(RichText::new("The load shows from the second read on.").weak());
            }
        }
        egui::Grid::new("cores").num_columns(3).show(ui, |ui| {
            for (c, l) in &self.loads {
                ui.label(RichText::new(format!("cpu{c}")).monospace());
                ui.add(
                    egui::ProgressBar::new(l / 100.0)
                        .desired_width(160.0)
                        .fill(pal.cool)
                        .text(format!("{l:.0} %")),
                );
                let f = self.freqs.iter().find(|(fc, _)| fc == c).map(|(_, k)| *k);
                let m = self.max_freqs.get(c);
                ui.label(
                    RichText::new(match (f, m) {
                        (Some(f), Some(m)) => format!("{} of {} MHz", f / 1000, m / 1000),
                        (Some(f), None) => format!("{} MHz", f / 1000),
                        _ => "frequency not readable".into(),
                    })
                    .monospace(),
                );
                ui.end_row();
            }
        });
        if let Some(s) = &self.stat_prev
            && !self.cores.is_empty()
            && s.cores.len() < self.cores.len()
        {
            ui.label(
                RichText::new(format!(
                    "{} of {} cores online (the others sleep)",
                    s.cores.len(),
                    self.cores.len()
                ))
                .weak(),
            );
        }
        ui.add_space(6.0);
        crate::ui::kit::section(ui, "Temperatures");
        match &self.thermal {
            Some(t) => {
                if let Some(st) = t.status {
                    let c = if st >= 3 {
                        pal.bad
                    } else if st >= 1 {
                        pal.warn
                    } else {
                        pal.ok
                    };
                    ui.colored_label(c, format!("Thermal status: {}", thermal::status_label(st)));
                }
                egui::Grid::new("temps")
                    .num_columns(3)
                    .striped(true)
                    .show(ui, |ui| {
                        for x in &t.temps {
                            ui.label(RichText::new(&x.name).monospace());
                            ui.label(x.kind);
                            ui.label(RichText::new(format!("{:.1} °C", x.celsius)).monospace());
                            ui.end_row();
                        }
                    });
                ui.label(
                    RichText::new(format!("From the {}", t.source))
                        .weak()
                        .small(),
                );
            }
            None => {
                ui.label(RichText::new("Not readable on this phone (no thermal service, the zones closed to the shell user).").weak());
            }
        }
        ui.add_space(6.0);
        crate::ui::kit::section(ui, "Memory");
        if let Some(m) = &self.mem {
            let used = m.total_kib.saturating_sub(m.available_kib);
            ui.add(
                egui::ProgressBar::new(used as f32 / m.total_kib.max(1) as f32)
                    .desired_width(260.0)
                    .fill(pal.cool)
                    .text(format!(
                        "{}{} available of {}",
                        if m.estimated { "≈ " } else { "" },
                        human_kib(m.available_kib),
                        human_kib(m.total_kib)
                    )),
            );
            if m.swap_total_kib > 0 {
                ui.label(format!(
                    "Swap (zram): {} used of {}",
                    human_kib(m.swap_total_kib.saturating_sub(m.swap_free_kib)),
                    human_kib(m.swap_total_kib)
                ));
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(self.mem_since.is_none(), egui::Button::new("Android's memory summary (slow)"))
                .on_hover_text("dumpsys meminfo: what Android counts as free, used and lost, and the largest processes (a few seconds)")
                .clicked()
            {
                self.mem_since = Some(Instant::now());
                work::mem_summary(jobs, key.clone(), dev.clone());
            }
            delayed_spinner(ui, self.mem_since);
        });
        if let Some(e) = &self.mem_error {
            error_label(ui, e);
        }
        if let Some(s) = &self.mem_summary {
            let k = |v: Option<u64>| v.map_or("?".into(), human_kib);
            ui.label(format!(
                "Total {}, free {}, used {}, lost {}",
                k(s.total_kib),
                k(s.free_kib),
                k(s.used_kib),
                k(s.lost_kib)
            ));
            if let Some((phys, swap, total)) = s.zram {
                ui.label(format!(
                    "ZRAM: {} physical for {} swapped (of {})",
                    human_kib(phys),
                    human_kib(swap),
                    human_kib(total)
                ));
            }
            for (name, pss) in &s.top {
                ui.label(RichText::new(format!("{:>10}  {name}", human_kib(*pss))).monospace());
            }
        }
        ui.add_space(6.0);
        self.procs_ui(ui, jobs, key, dev);
    }

    fn procs_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        crate::ui::kit::section(ui, "Processes");
        ui.horizontal_wrapped(|ui| {
            ui.label("Sort by");
            let before = self.sort;
            ui.selectable_value(&mut self.sort, ProcSort::Cpu, "CPU");
            ui.selectable_value(&mut self.sort, ProcSort::Memory, "memory");
            ui.selectable_value(&mut self.sort, ProcSort::Name, "name");
            if self.sort != before {
                Self::sort_rows(&mut self.procs, self.sort);
            }
            let l = ui.label("Filter:");
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .desired_width(180.0)
                    .hint_text("process name"),
            )
            .labelled_by(l.id);
            ui.label(
                RichText::new(match self.proc_source {
                    Some(ProcSource::Ps) => "CPU: % of one core between two reads (ps)",
                    Some(ProcSource::Top) => "CPU: top's own % (Android 7 and older)",
                    None => "",
                })
                .weak()
                .small(),
            );
        });
        if let Some(p) = self.confirm_stop.clone() {
            ui.horizontal_wrapped(|ui| {
                super::gate_banner(
                    ui,
                    &format!("Force stop {p}? Work not saved in it may be lost."),
                );
                if ui.button("Force stop").clicked() {
                    ops::change(
                        jobs,
                        key.clone(),
                        dev.clone(),
                        Pane::Info,
                        ops::Change::ForceStop(p.clone()),
                    );
                    self.confirm_stop = None;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_stop = None;
                }
            });
        }
        if self.procs.is_empty() {
            ui.label(RichText::new("Reading…").weak());
            return;
        }
        let needle = self.filter.to_lowercase();
        let rows: Vec<&ProcRow> = self
            .procs
            .iter()
            .filter(|r| needle.is_empty() || r.name.to_lowercase().contains(&needle))
            .take(MAX_PROC_ROWS)
            .collect();
        let mut stop = None;
        let mut kill = None;
        if self.procs.len() > MAX_PROC_ROWS && needle.is_empty() {
            ui.label(
                RichText::new(format!(
                    "The top {MAX_PROC_ROWS} of {} processes (the filter finds the others)",
                    self.procs.len()
                ))
                .weak(),
            );
        }
        ui.label(
            RichText::new(format!("{:>7} {:>7} {:>10}  name", "PID", "CPU", "memory"))
                .monospace()
                .weak(),
        );
        for r in rows {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{:>7} {:>7} {:>10}  {}",
                        r.pid,
                        r.cpu.map_or("-".into(), |c| format!("{c:.1}%")),
                        human_kib(r.rss_kib),
                        r.name
                    ))
                    .monospace(),
                );
                if let Some(p) = &r.package {
                    ui.menu_button("Stop…", |ui| {
                        if ui.button("Force stop the app…").clicked() {
                            stop = Some(p.clone());
                            ui.close();
                        }
                        if ui
                            .button("Kill its background processes")
                            .on_hover_text("am kill: only what Android could end anyway; nothing you see is closed")
                            .clicked()
                        {
                            kill = Some(p.clone());
                            ui.close();
                        }
                    });
                }
            });
        }
        if let Some(p) = stop {
            self.confirm_stop = Some(p);
        }
        if let Some(p) = kill {
            work::kill_background(jobs, key.clone(), dev.clone(), p);
        }
    }

    // --- radio ---

    fn radio_ui(&mut self, ui: &mut Ui) {
        ui.label(
            RichText::new("The signal as Android reports it (dumpsys telephony.registry), every 5 s while shown; nothing else of the registry is read.")
                .weak()
                .small(),
        );
        if self.radio.is_empty() {
            ui.label(
                RichText::new("Reading… (a phone without telephony shows nothing here)").weak(),
            );
            return;
        }
        egui::Grid::new("signal")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for s in &self.radio {
                    ui.label(format!("SIM {}", s.slot + 1));
                    ui.label(if s.primary {
                        RichText::new(s.tech).strong()
                    } else {
                        RichText::new(s.tech)
                    });
                    ui.label(
                        RichText::new(s.dbm.map_or("-".into(), |d| format!("{d} dBm"))).monospace(),
                    );
                    ui.label(s.level.map_or("".into(), |l| format!("{} {l}/4", bars(l))));
                    ui.end_row();
                }
            });
        for (slot, h) in &self.radio_hist {
            if h.len() >= 2 {
                let pts: Vec<(f64, f64)> = h.iter().copied().collect();
                ui.label(RichText::new(format!("SIM {} (dBm)", slot + 1)).strong());
                chart(
                    ui,
                    &format!("signal history SIM {}", slot + 1),
                    &pts,
                    None,
                    "dBm",
                    "info",
                    60.0,
                );
            }
        }
    }
}

fn bars(level: u8) -> &'static str {
    ["▁", "▂", "▃", "▅", "▇"][level.min(4) as usize]
}

fn interval_label(s: u64) -> String {
    if s < 60 {
        format!("{s} s")
    } else {
        format!("{} min", s / 60)
    }
}

/// A span of seconds as "2 h 5 min", "45 s".
pub fn span(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 {
        format!("{} h {} min", s / 3600, s / 60 % 60)
    } else if s >= 60 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// The points a chart draws: at most about two per pixel column.
pub fn thin(pts: &[(f64, f64)], width: usize) -> Vec<(f64, f64)> {
    let max = (width * 2).max(2);
    if pts.len() <= max {
        return pts.to_vec();
    }
    let n = pts.len();
    (0..max).map(|i| pts[i * (n - 1) / (max - 1)]).collect()
}

/// A line chart drawn with the painter: x in seconds, the range given or
/// from the data; min and max written in, the value under the pointer.
pub fn chart(
    ui: &mut Ui,
    label: &str,
    pts: &[(f64, f64)],
    range: Option<(f64, f64)>,
    unit: &str,
    // (the theme token the line is drawn in: "info", "warn")
    token: &str,
    height: f32,
) {
    let color = crate::theme::palette(ui.ctx())
        .get(token)
        .unwrap_or_else(|| ui.visuals().text_color());
    let w = ui.available_width().clamp(120.0, 900.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, height), egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, label));
    let painter = ui.painter_at(rect);
    let vis = ui.visuals();
    painter.rect_filled(rect, 2.0, vis.extreme_bg_color);
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0, vis.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    if pts.len() < 2 {
        return;
    }
    let (x0, x1) = (pts[0].0, pts[pts.len() - 1].0.max(pts[0].0 + 1.0));
    let (mut y0, mut y1) = range.unwrap_or_else(|| {
        pts.iter()
            .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)))
    });
    if (y1 - y0).abs() < 1e-9 {
        y0 -= 1.0;
        y1 += 1.0;
    }
    let inner = rect.shrink2(egui::vec2(4.0, 6.0));
    let map = |p: (f64, f64)| {
        egui::pos2(
            inner.left() + ((p.0 - x0) / (x1 - x0)) as f32 * inner.width(),
            inner.bottom() - ((p.1 - y0) / (y1 - y0)) as f32 * inner.height(),
        )
    };
    let line: Vec<egui::Pos2> = thin(pts, inner.width() as usize)
        .into_iter()
        .map(map)
        .collect();
    painter.add(egui::Shape::line(line, egui::Stroke::new(1.5, color)));
    let weak = vis.weak_text_color();
    let font = egui::FontId::proportional(10.0);
    painter.text(
        rect.left_top() + egui::vec2(4.0, 2.0),
        egui::Align2::LEFT_TOP,
        format!("{y1:.0} {unit}"),
        font.clone(),
        weak,
    );
    painter.text(
        rect.left_bottom() + egui::vec2(4.0, -2.0),
        egui::Align2::LEFT_BOTTOM,
        format!("{y0:.0} {unit}"),
        font.clone(),
        weak,
    );
    painter.text(
        rect.right_bottom() + egui::vec2(-4.0, -2.0),
        egui::Align2::RIGHT_BOTTOM,
        format!("{} shown", span(x1 - x0)),
        font.clone(),
        weak,
    );
    if let Some(h) = resp.hover_pos() {
        let x = x0 + ((h.x - inner.left()) / inner.width()) as f64 * (x1 - x0);
        let i = pts.partition_point(|p| p.0 < x).min(pts.len() - 1);
        let p = pts[i];
        let at = map(p);
        painter.vline(at.x, rect.y_range(), egui::Stroke::new(1.0, weak));
        painter.circle_filled(at, 3.0, color);
        painter.text(
            egui::pos2(
                at.x.clamp(rect.left() + 40.0, rect.right() - 40.0),
                rect.top() + 2.0,
            ),
            egui::Align2::CENTER_TOP,
            format!("{:.1} {unit}, {} ago", p.1, span(x1 - p.0)),
            font,
            vis.text_color(),
        );
    }
}

/// A bar of shares (Media, Apps, System, Other, Free) with its legend.
fn stacked_bar(ui: &mut Ui, parts: &[(&str, u64)], pal: &crate::theme::Palette) {
    let total: u64 = parts.iter().map(|p| p.1).sum::<u64>().max(1);
    // (the phone's readings: its colour and the inks, never the accent)
    let colors = [
        pal.cool,
        pal.ink_2,
        pal.muted,
        pal.rule_strong,
        pal.raised_2,
    ];
    let w = ui.available_width().clamp(120.0, 700.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 16.0), egui::Sense::hover());
    let text: Vec<String> = parts
        .iter()
        .map(|(n, v)| format!("{n} {}", human_bytes(*v)))
        .collect();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, text.join(", ")));
    let painter = ui.painter_at(rect);
    let mut x = rect.left();
    for (i, (_, v)) in parts.iter().enumerate() {
        let wpx = *v as f32 / total as f32 * rect.width();
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(wpx, rect.height())),
            0.0,
            colors[i % colors.len()],
        );
        x += wpx;
    }
    ui.horizontal_wrapped(|ui| {
        for (i, t) in text.iter().enumerate() {
            ui.label(RichText::new("■").color(colors[i % colors.len()]));
            ui.label(t);
            ui.add_space(6.0);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinning_keeps_the_ends() {
        let pts: Vec<(f64, f64)> = (0..10_000).map(|i| (i as f64, i as f64)).collect();
        let t = thin(&pts, 100);
        assert_eq!(t.len(), 200);
        assert_eq!(t[0], (0.0, 0.0));
        assert_eq!(*t.last().unwrap(), (9999.0, 9999.0));
        assert_eq!(thin(&pts[..5], 100).len(), 5);
    }

    #[test]
    fn spans() {
        assert_eq!(span(45.0), "45 s");
        assert_eq!(span(125.0), "2 min");
        assert_eq!(span(7500.0), "2 h 5 min");
    }

    #[test]
    fn process_cpu_from_two_reads() {
        let mut p = HealthPane::default();
        let mk = |cs| system::Procs {
            list: vec![system::Proc {
                pid: 7,
                user: "u0_a1".into(),
                rss_kib: 10,
                cpu_cs: Some(cs),
                cpu_pct: None,
                name: "org.example.notes".into(),
            }],
            source: ProcSource::Ps,
        };
        p.take_procs(mk(100));
        assert_eq!(p.procs[0].cpu, None);
        assert_eq!(p.procs[0].package.as_deref(), Some("org.example.notes"));
        p.proc_prev_at = Some(Instant::now() - Duration::from_secs(2));
        p.take_procs(mk(300));
        let c = p.procs[0].cpu.unwrap();
        assert!((90.0..=110.0).contains(&c), "{c}");
    }
}
