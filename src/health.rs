//! Device health's work (the Health tab, `ui/health.rs`), on workers:
//! the ticks, the storage scan, the slow reads, the caches - and the
//! battery history: kept in memory while the phone is connected, saved
//! per phone only when the user ticks "Save on this PC" (a file of its
//! own named by a hash of the phone's serial and android_id, 0600 in a
//! 0700 folder, at most [`MAX_SAMPLES`] samples; unticking deletes it).
//!
//! Nothing of what the phone says is logged: the events carry parsed
//! numbers to the window, and the log hears job names only.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use buddy_adb::{Cancel, Ctl};
use buddy_device::Device;
use buddy_device::health::{self, Plan, Tick, battery, storage, system};
use buddy_device::identity::{self, Identity};
use serde::{Deserialize, Serialize};

use crate::jobs::{DeviceKey, Event, Jobs};

/// A battery sample of the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    /// Seconds since 1970 (this computer's clock).
    pub t: u64,
    pub level: u8,
    pub temp_dc: Option<i32>,
    pub mv: Option<i32>,
    pub ma: Option<i32>,
    pub charging: Option<bool>,
}

/// The most samples kept (three days at one a minute) - in memory and
/// in the file.
pub const MAX_SAMPLES: usize = 4320;
/// The largest history file read.
pub const MAX_FILE: usize = 1024 * 1024;

/// The battery history: oldest first, bounded, time only forward.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub samples: VecDeque<Sample>,
}

impl History {
    /// Adds a sample (one not later than the last is dropped: the
    /// computer's clock went back).
    pub fn push(&mut self, s: Sample) -> bool {
        if self.samples.back().is_some_and(|l| s.t <= l.t) {
            return false;
        }
        self.samples.push_back(s);
        while self.samples.len() > MAX_SAMPLES {
            self.samples.pop_front();
        }
        true
    }

    /// Samples from a file put before the ones taken now.
    pub fn merge_older(&mut self, older: Vec<Sample>) {
        let first = self.samples.front().map(|s| s.t);
        let mut v: Vec<Sample> = older
            .into_iter()
            .filter(|s| first.is_none_or(|f| s.t < f))
            .collect();
        v.sort_by_key(|s| s.t);
        v.dedup_by_key(|s| s.t);
        let mut all: VecDeque<Sample> = v.into();
        all.extend(self.samples.drain(..));
        while all.len() > MAX_SAMPLES {
            all.pop_front();
        }
        self.samples = all;
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// A sample as the file stores it: `[t, level, temp, mV, mA, charging]`.
type Row = (u64, u8, Option<i32>, Option<i32>, Option<i32>, Option<bool>);

#[derive(Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    samples: Vec<Row>,
}

/// The file's text for `samples` (the last [`MAX_SAMPLES`]).
pub fn to_file(samples: &[Sample]) -> Vec<u8> {
    let from = samples.len().saturating_sub(MAX_SAMPLES);
    let f = HistoryFile {
        version: 1,
        samples: samples[from..]
            .iter()
            .map(|s| (s.t, s.level, s.temp_dc, s.mv, s.ma, s.charging))
            .collect(),
    };
    serde_json::to_vec(&f).unwrap_or_default()
}

/// A file's samples: bounded, believable values only, oldest first.
pub fn from_file(bytes: &[u8]) -> Result<Vec<Sample>, String> {
    if bytes.len() > MAX_FILE {
        return Err("the history file is too large".into());
    }
    let f: HistoryFile = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if f.version != 1 {
        return Err(format!("history file version {} is not known", f.version));
    }
    let mut v: Vec<Sample> = f
        .samples
        .into_iter()
        .filter(|r| r.1 <= 100)
        .map(|(t, level, temp, mv, ma, charging)| Sample {
            t,
            level,
            temp_dc: temp.filter(|t| (-400..=1200).contains(t)),
            mv: mv.filter(|v| (0..=30_000).contains(v)),
            ma: ma.filter(|a| a.unsigned_abs() <= 30_000),
            charging,
        })
        .collect();
    v.sort_by_key(|s| s.t);
    v.dedup_by_key(|s| s.t);
    let from = v.len().saturating_sub(MAX_SAMPLES);
    Ok(v.split_off(from))
}

/// The phone's own history file in the program's config folder (beside
/// `settings_file`): `health/battery-<16 hex>.json`, the hex a SHA-256
/// of serial and android_id - the file name says nothing of the phone.
pub fn history_path(settings_file: &Path, serial: &str, android_id: Option<&str>) -> PathBuf {
    let d = ring::digest::digest(
        &ring::digest::SHA256,
        format!(
            "axross-buddy-health\n{serial}\n{}",
            android_id.unwrap_or("")
        )
        .as_bytes(),
    );
    let hex: String = d.as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect();
    settings_file
        .parent()
        .unwrap_or(Path::new("."))
        .join("health")
        .join(format!("battery-{hex}.json"))
}

// gui-worker: history_load's worker (and the tests)
pub fn load_file(p: &Path) -> Result<Option<Vec<Sample>>, String> {
    match crate::settings::read_regular(p, MAX_FILE) {
        Ok(None) => Ok(None),
        Ok(Some(b)) => from_file(&b).map(Some),
        Err(e) => Err(e.to_string()),
    }
}

// gui-worker: history_save's worker (and the tests)
pub fn save_file(p: &Path, samples: &[Sample]) -> Result<(), String> {
    use std::io::Write;
    let dir = p.parent().ok_or("no folder")?;
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir).map_err(|e| e.to_string())?;
    let part = p.with_extension(format!("json.part-{}", std::process::id()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let r = (|| -> std::io::Result<()> {
        let mut f = o.open(&part)?;
        f.write_all(&to_file(samples))?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&part, p)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r.map_err(|e| e.to_string())
}

// gui-worker: history_forget's worker (and the tests)
pub fn forget_file(p: &Path) -> Result<(), String> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// A finished scan with its folders' children (made on the worker: a
/// hundred thousand folders are not indexed in a frame).
#[derive(Clone, Debug, Default)]
pub struct ScanView {
    pub scan: storage::Scan,
    /// A folder's index in `scan.dirs` -> its children's, largest first.
    pub children: BTreeMap<Vec<u8>, Vec<usize>>,
}

impl ScanView {
    pub fn new(scan: storage::Scan) -> ScanView {
        let mut children: BTreeMap<Vec<u8>, Vec<usize>> = BTreeMap::new();
        // (dirs is sorted largest first: each list keeps that order)
        for (i, d) in scan.dirs.iter().enumerate() {
            if d.depth == 0 {
                continue;
            }
            if let Some(cut) = d.path.iter().rposition(|&c| c == b'/') {
                let parent = if cut == 0 {
                    b"/".to_vec()
                } else {
                    d.path[..cut].to_vec()
                };
                children.entry(parent).or_default().push(i);
            }
        }
        ScanView { scan, children }
    }
}

/// Which caches to free.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheAction {
    /// One app's (Android 14+: `pm clear --cache-only`).
    App(String),
    /// Every app's (`pm trim-caches`).
    All,
}

impl CacheAction {
    pub fn what(&self) -> String {
        match self {
            CacheAction::App(p) => format!("Clear the cache of {p}"),
            CacheAction::All => "Free all apps' caches".into(),
        }
    }
}

#[derive(Debug)]
pub enum HealthEvent {
    Tick(Result<Box<Tick>, String>),
    ScanProgress {
        id: u64,
        dirs: usize,
    },
    ScanDone {
        id: u64,
        result: Result<Box<ScanView>, String>,
    },
    DiskStats(Result<storage::DiskStats, String>),
    Deep(Result<Box<battery::Deep>, String>),
    MemSummary(Result<system::MemSummary, String>),
    /// The saved history (None: no file - saving is off).
    HistoryLoaded(Result<Option<Vec<Sample>>, String>),
    HistorySaved(Result<(), String>),
    /// A cache freed (or not): said in the status line, the sizes read
    /// again.
    CacheDone {
        what: String,
        result: Result<String, String>,
    },
}

fn send(jobs: &Jobs, key: DeviceKey, ev: HealthEvent) {
    jobs.send(Event::Health { key, ev }, None);
}

pub fn tick(jobs: &Jobs, key: DeviceKey, dev: Device, plan: Plan) {
    jobs.spawn("health-tick", move |jobs| {
        let r = health::tick(&dev, &plan, &Ctl::timeout(health::TICK_TIMEOUT))
            .map(Box::new)
            .map_err(|e| e.to_string());
        send(jobs, key, HealthEvent::Tick(r));
    });
}

pub fn scan(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    opts: storage::ScanOptions,
    id: u64,
    cancel: Cancel,
) {
    jobs.spawn("health-scan", move |jobs| {
        let r = storage::scan(&dev, &opts, &cancel, &mut |n| {
            send(jobs, key.clone(), HealthEvent::ScanProgress { id, dirs: n });
        })
        .map(|s| Box::new(ScanView::new(s)))
        .map_err(|e| e.to_string());
        send(jobs, key, HealthEvent::ScanDone { id, result: r });
    });
}

pub fn diskstats(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("health-disk", move |jobs| {
        let r = storage::diskstats(&dev).map_err(|e| e.to_string());
        send(jobs, key, HealthEvent::DiskStats(r));
    });
}

pub fn deep(jobs: &Jobs, key: DeviceKey, dev: Device, sdk: Option<u32>, now: battery::Battery) {
    jobs.spawn("health-deep", move |jobs| {
        let r = battery::deep(&dev, sdk, &now, &Ctl::timeout(battery::DEEP_TIMEOUT))
            .map(Box::new)
            .map_err(|e| e.to_string());
        send(jobs, key, HealthEvent::Deep(r));
    });
}

pub fn mem_summary(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("health-mem", move |jobs| {
        let r = system::mem_summary(&dev, &Ctl::timeout(system::MEM_SUMMARY_TIMEOUT))
            .map_err(|e| e.to_string());
        send(jobs, key, HealthEvent::MemSummary(r));
    });
}

pub fn history_load(jobs: &Jobs, key: DeviceKey, path: PathBuf) {
    jobs.spawn("health-file", move |jobs| {
        let r = load_file(&path);
        send(jobs, key, HealthEvent::HistoryLoaded(r));
    });
}

pub fn history_save(jobs: &Jobs, key: DeviceKey, path: PathBuf, samples: Vec<Sample>) {
    jobs.spawn("health-file", move |jobs| {
        let r = save_file(&path, &samples);
        send(jobs, key, HealthEvent::HistorySaved(r));
    });
}

pub fn history_forget(jobs: &Jobs, key: DeviceKey, path: PathBuf) {
    jobs.spawn("health-file", move |jobs| {
        let r = forget_file(&path);
        send(jobs, key, HealthEvent::HistorySaved(r));
    });
}

/// A cache freed after the user's yes (gate B: the phone's identity
/// checked again first).
pub fn cache_change(jobs: &Jobs, key: DeviceKey, dev: Device, what: CacheAction, id: Identity) {
    jobs.spawn("change", move |jobs| {
        let r = identity::verify(&dev, &id).and_then(|_| match &what {
            CacheAction::App(p) => storage::clear_app_cache(&dev, p),
            CacheAction::All => storage::trim_caches(&dev),
        });
        send(
            jobs,
            key,
            HealthEvent::CacheDone {
                what: what.what(),
                result: r.map_err(|e| e.to_string()),
            },
        );
    });
}

/// `am kill`: an app's background processes ended.
pub fn kill_background(jobs: &Jobs, key: DeviceKey, dev: Device, package: String) {
    jobs.spawn("change", move |jobs| {
        let r = system::kill_background(&dev, &package)
            .map(|_| "background processes ended".to_owned())
            .map_err(|e| e.to_string());
        jobs.send(
            Event::Done {
                key,
                pane: crate::jobs::Pane::Info,
                what: format!("Kill {package}"),
                result: r,
            },
            None,
        );
    });
}

/// How often a hidden Health tab samples the battery when it records.
pub const MIN_INTERVAL: Duration = Duration::from_secs(10);

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: u64, level: u8) -> Sample {
        Sample {
            t,
            level,
            temp_dc: Some(300),
            mv: Some(4000),
            ma: Some(-500),
            charging: Some(false),
        }
    }

    #[test]
    fn the_history_is_bounded_and_ordered() {
        let mut h = History::default();
        for i in 0..(MAX_SAMPLES as u64 + 500) {
            assert!(h.push(s(1000 + i, 50)));
        }
        assert_eq!(h.len(), MAX_SAMPLES);
        assert_eq!(h.samples.front().unwrap().t, 1500);
        // the clock went back: dropped
        assert!(!h.push(s(10, 50)));
        assert_eq!(h.len(), MAX_SAMPLES);
        // older samples from a file go first, never over the bound
        let mut h = History::default();
        h.push(s(100, 50));
        h.merge_older(vec![s(90, 40), s(50, 30), s(100, 1), s(90, 41)]);
        let t: Vec<u64> = h.samples.iter().map(|x| x.t).collect();
        assert_eq!(t, vec![50, 90, 100]);
        let mut h = History::default();
        h.push(s(1_000_000, 50));
        h.merge_older((0..10_000).map(|i| s(i, 1)).collect());
        assert_eq!(h.len(), MAX_SAMPLES);
        assert_eq!(h.samples.back().unwrap().t, 1_000_000);
    }

    #[test]
    fn the_file_round_trips_and_refuses_junk() {
        let v: Vec<Sample> = (0..10).map(|i| s(100 + i, i as u8)).collect();
        let b = to_file(&v);
        assert_eq!(from_file(&b).unwrap(), v);
        assert!(from_file(b"not json").is_err());
        assert!(from_file(br#"{"version":2,"samples":[]}"#).is_err());
        // values nobody believes are dropped or blanked
        let odd = from_file(br#"{"version":1,"samples":[[5,101,null,null,null,null],[6,50,99999,4000,-99999,true]]}"#).unwrap();
        assert_eq!(odd.len(), 1);
        assert_eq!(odd[0].temp_dc, None);
        assert_eq!(odd[0].ma, None);
        assert_eq!(odd[0].mv, Some(4000));
        // the file never holds more than the bound
        let many: Vec<Sample> = (0..(MAX_SAMPLES as u64 * 2)).map(|i| s(i, 1)).collect();
        let b = to_file(&many);
        assert!(b.len() < MAX_FILE);
        assert_eq!(from_file(&b).unwrap().len(), MAX_SAMPLES);
        let big = vec![b' '; MAX_FILE + 1];
        assert!(from_file(&big).is_err());
    }

    #[test]
    fn the_file_name_says_nothing_of_the_phone() {
        let p = history_path(
            Path::new("/cfg/axross-android-buddy/settings.json"),
            "R58M12345",
            Some("abcdef0123456789"),
        );
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("battery-") && name.ends_with(".json"));
        assert!(!name.contains("R58M"));
        assert_eq!(
            p.parent().unwrap(),
            Path::new("/cfg/axross-android-buddy/health")
        );
        // two phones, two files; one phone, one file
        let q = history_path(
            Path::new("/cfg/axross-android-buddy/settings.json"),
            "R58M12345",
            Some("ffff"),
        );
        assert_ne!(p, q);
        assert_eq!(
            p,
            history_path(
                Path::new("/cfg/axross-android-buddy/settings.json"),
                "R58M12345",
                Some("abcdef0123456789")
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let base = buddy_fake::scratch::shared(format!("buddy-health-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let p = base.join("health").join("battery-x.json");
        save_file(&p, &[s(1, 50), s(2, 51)]).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dmode = std::fs::metadata(p.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dmode, 0o700);
        assert_eq!(load_file(&p).unwrap().unwrap().len(), 2);
        forget_file(&p).unwrap();
        assert_eq!(load_file(&p).unwrap(), None);
        forget_file(&p).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scan_children_index() {
        let scan = storage::Scan {
            root: b"/sdcard".to_vec(),
            dirs: vec![
                storage::DirSize {
                    path: b"/sdcard".to_vec(),
                    kib: 100,
                    depth: 0,
                },
                storage::DirSize {
                    path: b"/sdcard/DCIM".to_vec(),
                    kib: 60,
                    depth: 1,
                },
                storage::DirSize {
                    path: b"/sdcard/Music".to_vec(),
                    kib: 30,
                    depth: 1,
                },
                storage::DirSize {
                    path: b"/sdcard/DCIM/Camera".to_vec(),
                    kib: 50,
                    depth: 2,
                },
            ],
            ..Default::default()
        };
        let v = ScanView::new(scan);
        assert_eq!(v.children[&b"/sdcard".to_vec()], vec![1, 2]);
        assert_eq!(v.children[&b"/sdcard/DCIM".to_vec()], vec![3]);
    }
}
