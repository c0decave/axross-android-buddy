//! Syncing a folder of this computer with one on the phone: compared by
//! size and modification time (within two seconds), a plan shown before
//! anything is copied, then run on the transfer lanes. Nothing is deleted:
//! a file on one side only is copied to the other (where the direction
//! allows), never removed.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use buddy_adb::sync::Sync;
use buddy_adb::{AdbError, Cancel, Ctl, Result};

use crate::Device;
use crate::files::{MAX_ENTRIES, STALL, join, local_err, local_name, mtime_secs};
use crate::transfer::{self, Conflict, FileItem, LANES, Progress, Report, SAME_TIME, mkdir_many};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The phone's folder made like this computer's (copy what differs).
    ToPhone,
    /// This computer's folder made like the phone's.
    ToPc,
    /// Both ways: the newer copy wins; same time, other size: left alone.
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Meta {
    dir: bool,
    size: u64,
    mtime: i64,
}

#[derive(Clone, Debug, Default)]
pub struct SyncPlan {
    pub(crate) items: Vec<FileItem>,
    pub dirs_phone: Vec<Vec<u8>>,
    pub dirs_pc: Vec<PathBuf>,
    pub to_phone: u64,
    pub to_pc: u64,
    pub bytes_to_phone: u64,
    pub bytes_to_pc: u64,
    pub same: u64,
    /// Same time, different size (both ways only): left as they are.
    pub conflicts: Vec<String>,
    /// The first files of the plan, for the question (cleaned).
    pub sample: Vec<String>,
}

impl SyncPlan {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.dirs_phone.is_empty() && self.dirs_pc.is_empty()
    }
}

/// Relative path (as bytes, `/` between) -> what is there.
fn walk_pc(root: &Path, cancel: &Cancel) -> Result<BTreeMap<Vec<u8>, Meta>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), Vec::new())];
    while let Some((dir, rel)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        for e in fs::read_dir(&dir).map_err(|e| local_err(&dir, e))? {
            let e = e.map_err(|e| local_err(&dir, e))?;
            let m = fs::symlink_metadata(e.path()).map_err(|er| local_err(&e.path(), er))?;
            let name = crate::files::remote_name(&e.path())?;
            let r = if rel.is_empty() {
                name
            } else {
                join(&rel, &name)
            };
            if m.is_dir() {
                out.insert(
                    r.clone(),
                    Meta {
                        dir: true,
                        size: 0,
                        mtime: 0,
                    },
                );
                stack.push((e.path(), r));
            } else if m.is_file() {
                out.insert(
                    r,
                    Meta {
                        dir: false,
                        size: m.len(),
                        mtime: mtime_secs(&m),
                    },
                );
            }
            if out.len() > MAX_ENTRIES {
                return Err(AdbError::TooLarge("the folder"));
            }
        }
    }
    Ok(out)
}

fn walk_phone(dev: &Device, root: &[u8], cancel: &Cancel) -> Result<BTreeMap<Vec<u8>, Meta>> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut out = BTreeMap::new();
    if s.stat(root)?.is_none() {
        // (a folder not there yet: everything goes to it)
        return Ok(out);
    }
    let mut stack = vec![(root.to_vec(), Vec::new())];
    while let Some((dir, rel)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        for e in s.list(&dir, MAX_ENTRIES)? {
            let r = if rel.is_empty() {
                e.name.clone()
            } else {
                join(&rel, &e.name)
            };
            if e.stat.is_dir() {
                out.insert(
                    r.clone(),
                    Meta {
                        dir: true,
                        size: 0,
                        mtime: 0,
                    },
                );
                stack.push((join(&dir, &e.name), r));
            } else if e.stat.is_file() {
                out.insert(
                    r,
                    Meta {
                        dir: false,
                        size: e.stat.size,
                        mtime: e.stat.mtime,
                    },
                );
            }
            if out.len() > MAX_ENTRIES {
                return Err(AdbError::TooLarge("the folder"));
            }
        }
    }
    if s.usable() {
        s.quit();
    }
    Ok(out)
}

/// The local path of a relative byte path under `root`.
fn pc_path(root: &Path, rel: &[u8]) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split(|&c| c == b'/') {
        p.push(local_name(part).0);
    }
    p
}

/// Compares the two folders; nothing is changed.
pub fn plan(
    dev: &Device,
    pc_root: &Path,
    phone_root: &[u8],
    dir: Direction,
    cancel: &Cancel,
) -> Result<SyncPlan> {
    let pc = walk_pc(pc_root, cancel)?;
    let phone = walk_phone(dev, phone_root, cancel)?;
    let mut plan = SyncPlan::default();
    let mut keys: Vec<&Vec<u8>> = pc.keys().chain(phone.keys()).collect();
    keys.sort();
    keys.dedup();
    let push = |plan: &mut SyncPlan, rel: &[u8], m: Meta| {
        plan.to_phone += 1;
        plan.bytes_to_phone += m.size;
        plan.items.push(FileItem::Push {
            src: pc_path(pc_root, rel),
            dst: join(phone_root, rel),
            size: m.size,
            mtime: m.mtime,
            collided: false,
        });
    };
    let pull = |plan: &mut SyncPlan, rel: &[u8], m: Meta| {
        plan.to_pc += 1;
        plan.bytes_to_pc += m.size;
        plan.items.push(FileItem::Pull {
            src: join(phone_root, rel),
            dst: pc_path(pc_root, rel),
            size: m.size,
            mtime: m.mtime,
            collided: false,
        });
    };
    let to_phone = matches!(dir, Direction::ToPhone | Direction::Both);
    let to_pc = matches!(dir, Direction::ToPc | Direction::Both);
    if to_phone && phone.is_empty() {
        plan.dirs_phone.push(phone_root.to_vec());
    }
    for rel in keys {
        match (pc.get(rel).copied(), phone.get(rel).copied()) {
            (Some(a), None) if a.dir && to_phone => plan.dirs_phone.push(join(phone_root, rel)),
            (None, Some(b)) if b.dir && to_pc => plan.dirs_pc.push(pc_path(pc_root, rel)),
            (Some(a), None) if !a.dir && to_phone => push(&mut plan, rel, a),
            (None, Some(b)) if !b.dir && to_pc => pull(&mut plan, rel, b),
            (Some(a), Some(b)) if !a.dir && !b.dir => {
                let same_time = (a.mtime - b.mtime).abs() <= SAME_TIME;
                if same_time && a.size == b.size {
                    plan.same += 1;
                } else {
                    match dir {
                        Direction::ToPhone => push(&mut plan, rel, a),
                        Direction::ToPc => pull(&mut plan, rel, b),
                        Direction::Both if same_time => {
                            plan.conflicts.push(buddy_adb::text::show_bytes(rel, 200));
                        }
                        Direction::Both if a.mtime > b.mtime => push(&mut plan, rel, a),
                        Direction::Both => pull(&mut plan, rel, b),
                    }
                }
            }
            _ => {}
        }
    }
    // two phone names that are one name here (mapped, or differing only
    // in case where that is one name): refused, never one over the other
    // (buddy review 1, L5)
    let mut seen = std::collections::HashMap::new();
    for i in &plan.items {
        if let FileItem::Pull { src, dst, .. } = i {
            let key = dst.to_string_lossy().to_string();
            let key = if cfg!(any(windows, target_os = "macos")) {
                key.to_lowercase()
            } else {
                key
            };
            if let Some(other) = seen.insert(key, src.clone())
                && other != *src
            {
                return Err(AdbError::Refused(format!(
                    "{} and {} are one name on this computer: rename one on the phone first",
                    buddy_adb::text::show_bytes(&other, 200),
                    buddy_adb::text::show_bytes(src, 200)
                )));
            }
        }
    }
    plan.sample = plan
        .items
        .iter()
        .take(200)
        .map(|i| match i {
            FileItem::Push { dst, .. } => format!("→ {}", buddy_adb::text::show_bytes(dst, 200)),
            FileItem::Pull { dst, .. } => format!("← {}", dst.display()),
        })
        .collect();
    Ok(plan)
}

/// Runs a plan: folders first, then the files on the lanes.
pub fn run(
    dev: &Device,
    plan: SyncPlan,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report> {
    for d in &plan.dirs_pc {
        fs::create_dir_all(d).map_err(|e| local_err(d, e))?;
    }
    let mut parents: Vec<PathBuf> = plan
        .items
        .iter()
        .filter_map(|i| match i {
            FileItem::Pull { dst, .. } => dst.parent().map(Path::to_path_buf),
            _ => None,
        })
        .collect();
    parents.sort();
    parents.dedup();
    for p in &parents {
        fs::create_dir_all(p).map_err(|e| local_err(p, e))?;
    }
    mkdir_many(dev, &plan.dirs_phone, cancel)?;
    let mut progress = Progress {
        files_total: plan.items.len() as u64,
        bytes_total: plan.bytes_to_phone + plan.bytes_to_pc,
        ..Default::default()
    };
    on_progress(&progress);
    let mut report = Report::default();
    transfer::run_lanes(
        dev,
        plan.items,
        &transfer::Opts {
            lanes: LANES,
            ..transfer::Opts::new(Conflict::Overwrite)
        },
        cancel,
        &mut progress,
        on_progress,
        &mut Vec::new(),
        &mut report,
    )?;
    report.folders += (plan.dirs_pc.len() + plan.dirs_phone.len()) as u64;
    Ok(report)
}
