//! Everything the panes ask for, run on worker threads. The GUI modules
//! (`ui/`) call these and never touch a socket, a file or a process
//! themselves (`scripts/check_gui_thread.py` checks that in CI).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, Ctl, RebootTarget, Transport, shell};
use buddy_device::files::{self, Conflict};
use buddy_device::identity::{self, Identity};
use buddy_device::logcat::{self, LogEntry};
use buddy_device::{Device, info, packages};

use crate::install_check;
use crate::jobs::{DeviceKey, Event, Jobs, ListTo, Pane};
use crate::logfilter::Filter;

/// An entry of a folder on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
    /// The permission bits (unix), when read.
    pub mode: Option<u32>,
    /// A symbolic link (its target's kind in `is_dir`).
    pub link: bool,
}

/// The order of a listing as the worker sends it: folders first, then by
/// name - letters compared without case (ASCII), then as bytes.
pub fn name_order(a_dir: bool, a: &[u8], b_dir: bool, b: &[u8]) -> std::cmp::Ordering {
    b_dir.cmp(&a_dir).then_with(|| name_cmp(a, b))
}

/// Names compared without ASCII case, then as bytes (a stable order).
pub fn name_cmp(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    a.iter()
        .map(u8::to_ascii_lowercase)
        .cmp(b.iter().map(u8::to_ascii_lowercase))
        .then_with(|| a.cmp(b))
}

pub const MAX_LOCAL: usize = 200_000;

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

pub fn open_device(jobs: &Jobs, adb: Adb, key: DeviceKey) {
    jobs.spawn("open", move |jobs| {
        let t = Transport {
            serial: key.serial.clone(),
            transport_id: key.transport_id,
        };
        let result =
            Device::open_with_identity(&adb, &t, &Ctl::timeout(Duration::from_secs(10))).map_err(s);
        jobs.send(Event::Opened { key, result }, None);
    });
}

/// What a cut cable, a quit or a crash left on this phone, removed at its
/// connect - review 0.2.0 privacy M3 and L5, robustness M2 and L7: the
/// private copies of a root read, old recordings and staged installs, and
/// a contacts file handed to the Contacts app more than an hour ago. Started
/// by the window once the phone's connection is open for it (review net-10
/// R10-1: not before the answer on a network phone).
pub fn sweep_leftovers(jobs: &Jobs, dev: Device) {
    jobs.spawn("sweep-leftovers", move |_| {
        let _ = buddy_device::files::sweep_tmp(&dev, &Cancel::new());
        crate::export::sweep_pushed(&dev, false);
    });
}

/// Lists a folder of this computer (on a worker: a network mount can hang).
pub fn list_local(jobs: &Jobs, key: DeviceKey, path: PathBuf, to: ListTo) {
    jobs.spawn("local-list", move |jobs| {
        // (the sort orders made here, never on the GUI thread: 012-ui M1)
        let result = read_local(&path).map(crate::ui::filelist::Prepared::new);
        jobs.send(
            Event::LocalList {
                key,
                path,
                to,
                result,
            },
            None,
        );
    });
}

/// This computer's drives, on a worker (Windows: `C:\`, `D:\`, ... that
/// answer; elsewhere none: `/` is the one root).
pub fn drives(jobs: &Jobs, key: DeviceKey) {
    jobs.spawn("drives", move |jobs| {
        let mut drives = Vec::new();
        if cfg!(windows) {
            for c in b'A'..=b'Z' {
                let p = PathBuf::from(format!("{}:\\", c as char));
                if fs::metadata(&p).is_ok() {
                    drives.push(p);
                }
            }
        }
        jobs.send(Event::Drives { key, drives }, None);
    });
}

// gui-worker: called by list_local's worker (and the tests)
pub fn read_local(path: &Path) -> Result<Vec<LocalEntry>, String> {
    let mut out = Vec::new();
    for e in fs::read_dir(path).map_err(s)? {
        let Ok(e) = e else { continue };
        if out.len() >= MAX_LOCAL {
            break;
        }
        let p = e.path();
        let link = fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink());
        let meta = fs::metadata(&p).or_else(|_| fs::symlink_metadata(&p));
        let (is_dir, size, modified, mode) = match meta {
            Ok(m) => (m.is_dir(), m.len(), m.modified().ok(), mode_of(&m)),
            Err(_) => (false, 0, None, None),
        };
        out.push(LocalEntry {
            name: buddy_adb::text::clean_line(&e.file_name().to_string_lossy(), 500),
            path: p,
            is_dir,
            size,
            modified,
            mode,
            link,
        });
    }
    out.sort_by(|a, b| name_order(a.is_dir, a.name.as_bytes(), b.is_dir, b.name.as_bytes()));
    Ok(out)
}

#[cfg(unix)]
fn mode_of(m: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(m.permissions().mode())
}

#[cfg(not(unix))]
fn mode_of(_: &fs::Metadata) -> Option<u32> {
    None
}

pub fn list_remote(jobs: &Jobs, key: DeviceKey, dev: Device, path: Vec<u8>, to: ListTo) {
    jobs.spawn("remote-list", move |jobs| {
        // (a case-only rename cut half-way in it finished first:
        // 012-confirmation N4)
        let result = files::list_finishing(&dev, &path, &Ctl::timeout(Duration::from_secs(30)))
            .map(|mut v| {
                // (the order the panes show first, and every sort's: no
                // sort on the GUI thread - 012-ui M1)
                v.sort_by(|a, b| name_order(a.is_dir(), &a.name, b.is_dir(), &b.name));
                crate::ui::filelist::Prepared::new(v)
            })
            .map_err(s);
        jobs.send(
            Event::RemoteList {
                key,
                path,
                to,
                result,
            },
            None,
        );
    });
}

/// Throttles progress events to about 10 a second.
struct Throttle(Instant);

impl Throttle {
    fn ready(&mut self) -> bool {
        if self.0.elapsed() >= Duration::from_millis(100) {
            self.0 = Instant::now();
            true
        } else {
            false
        }
    }
}

pub enum Direction {
    Pull { remote: Vec<Vec<u8>>, into: PathBuf },
    Push { local: Vec<PathBuf>, into: Vec<u8> },
}

pub fn transfer(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    dir: Direction,
    conflict: Conflict,
    cancel: Cancel,
) {
    jobs.spawn("transfer", move |jobs| {
        let mut total = files::Report::default();
        let mut throttle = Throttle(Instant::now() - Duration::from_secs(1));
        let mut progress = |p: &files::Progress| {
            if throttle.ready() || p.files_done == p.files_total {
                jobs.send(
                    Event::Transfer {
                        key: key.clone(),
                        id,
                        progress: p.clone(),
                    },
                    Some(&cancel),
                );
            }
        };
        let mut add = |r: files::Report| {
            total.files += r.files;
            total.folders += r.folders;
            total.bytes += r.bytes;
            total.skipped += r.skipped;
            total.renamed += r.renamed;
        };
        let result = match dir {
            Direction::Pull { remote, into } => remote.iter().try_for_each(|r| {
                files::pull(&dev, r, &into, conflict, &cancel, &mut progress).map(&mut add)
            }),
            Direction::Push { local, into } => local.iter().try_for_each(|l| {
                files::push(&dev, l, &into, conflict, &cancel, &mut progress).map(&mut add)
            }),
        };
        jobs.send(
            Event::TransferDone {
                key,
                id,
                result: result.map(|()| total).map_err(s),
            },
            None,
        );
    });
}

pub(crate) fn done(
    jobs: &Jobs,
    key: DeviceKey,
    pane: Pane,
    what: String,
    result: Result<String, String>,
) {
    // (the pane and the outcome; an error's text is scrubbed on its way
    // into the log - never `what`, which can name a file)
    match &result {
        Ok(_) => log::debug!("{pane:?} on {}: done", crate::logfile::serial(&key.serial)),
        // (an error's text can name a file - an APK refused names its path,
        // spaces and all, which the log's scrubber cuts after the first
        // word only: at trace level only, for every pane - 012-privacy L1)
        Err(e) => {
            log::warn!(
                "{pane:?} on {}: failed",
                crate::logfile::serial(&key.serial)
            );
            log::trace!("{pane:?}: {e}");
        }
    }
    jobs.send(
        Event::Done {
            key,
            pane,
            what,
            result,
        },
        None,
    );
}

/// What the Files and Apps panes change on the phone.
pub enum Change {
    Mkdir(Vec<u8>),
    Rename {
        from: Vec<u8>,
        to: Vec<u8>,
    },
    /// Gate B: checked against the identity first.
    Delete {
        paths: Vec<Vec<u8>>,
        identity: Identity,
    },
    Uninstall {
        package: String,
        /// The user it goes for (the others keep it).
        user: u32,
        identity: Identity,
    },
    ClearData {
        package: String,
        identity: Identity,
    },
    ForceStop(String),
    Reboot {
        target: RebootTarget,
    },
    MkdirLocal(PathBuf),
    /// Gate A: checked against the identity first.
    SystemCa {
        der: Vec<u8>,
        identity: Identity,
    },
    Permission {
        package: String,
        permission: String,
        grant: bool,
    },
    /// A runtime permission the companion lacks, granted over ADB on the
    /// user's click (its short name: one of `messages::GRANTABLE`).
    CompanionPermission {
        package: String,
        permission: String,
    },
    Enabled {
        package: String,
        enabled: bool,
    },
    /// Gate B (review 1, L13): an install that may put an older version
    /// over a newer one, checked against the identity first.
    InstallDowngrade {
        src: ApkSource,
        identity: Identity,
    },
    /// Gate B (0.2.2): the answer to an install held because the app is
    /// installed already - checked against the identity, the installed app
    /// and the APK read again first ([`install_check::carry_out`]).
    ReplaceInstall {
        held: Box<install_check::Held>,
        choice: install_check::Choice,
        /// Where the installed APKs are backed up first (asked).
        backup: Option<PathBuf>,
        identity: Identity,
    },
    /// A file or folder on this computer renamed (refused when the new
    /// name exists).
    RenameLocal {
        from: PathBuf,
        to: PathBuf,
    },
}

/// Where the APKs of an install are.
#[derive(Clone, Debug)]
pub enum ApkSource {
    /// On this computer: one APK, or a base and its splits.
    Pc(Vec<PathBuf>),
    /// On a phone: the target itself (`from` None), or another phone
    /// (`from`: that one - copied to this computer first).
    Phone {
        paths: Vec<Vec<u8>>,
        from: Option<Device>,
    },
}

impl ApkSource {
    pub fn count(&self) -> usize {
        match self {
            ApkSource::Pc(v) => v.len(),
            ApkSource::Phone { paths, .. } => paths.len(),
        }
    }

    /// One app's APKs in a few words: the first file's name, and how many
    /// more go with it (a base and its splits).
    pub fn label(&self) -> String {
        let names = self.names();
        match names.len() {
            0 => String::new(),
            1 => names[0].clone(),
            n => format!("{} (+{} split APK(s))", names[0], n - 1),
        }
    }

    /// The files' names, for a question or a notice.
    pub fn names(&self) -> Vec<String> {
        match self {
            ApkSource::Pc(v) => v
                .iter()
                .map(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .collect(),
            ApkSource::Phone { paths, .. } => paths
                .iter()
                .map(|p| buddy_adb::text::show_bytes(files::base_name(p), 80))
                .collect(),
        }
    }
}

/// A base APK first, then its splits by name (the order `pm` takes them in).
fn apk_order(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let base = |n: &[u8]| !n.eq_ignore_ascii_case(b"base.apk");
    base(a).cmp(&base(b)).then_with(|| name_cmp(a, b))
}

fn is_apk_name(n: &[u8]) -> bool {
    n.len() > 4 && n[n.len() - 4..].eq_ignore_ascii_case(b".apk")
}

// gui-worker: a folder given as an install's source: its APKs (a base and
// its splits), none below it
fn expand_folder(dev: &Device, src: &ApkSource) -> buddy_adb::Result<Option<ApkSource>> {
    let none = || buddy_adb::AdbError::Refused("no APK in the folder".into());
    match src {
        ApkSource::Pc(v) if v.len() == 1 && fs::metadata(&v[0]).is_ok_and(|m| m.is_dir()) => {
            let mut apks: Vec<(Vec<u8>, PathBuf)> = fs::read_dir(&v[0])
                .map_err(|e| buddy_adb::AdbError::Local(e.to_string()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
                .filter_map(|p| {
                    let n = p.file_name()?.to_string_lossy().into_owned().into_bytes();
                    is_apk_name(&n).then_some((n, p))
                })
                .collect();
            apks.sort_by(|a, b| apk_order(&a.0, &b.0));
            if apks.is_empty() {
                return Err(none());
            }
            Ok(Some(ApkSource::Pc(
                apks.into_iter().map(|(_, p)| p).collect(),
            )))
        }
        ApkSource::Phone { paths, from } if paths.len() == 1 => {
            let on = from.as_ref().unwrap_or(dev);
            let ctl = Ctl::timeout(Duration::from_secs(30));
            if !files::stat(on, &paths[0], &ctl)?.is_some_and(|st| st.is_dir()) {
                return Ok(None);
            }
            let mut names: Vec<Vec<u8>> = files::list(on, &paths[0], &ctl)?
                .into_iter()
                .filter(|e| e.stat.is_file() && is_apk_name(&e.name))
                .map(|e| e.name)
                .collect();
            names.sort_by(|a, b| apk_order(a, b));
            if names.is_empty() {
                return Err(none());
            }
            Ok(Some(ApkSource::Phone {
                paths: names.iter().map(|n| files::join(&paths[0], n)).collect(),
                from: from.clone(),
            }))
        }
        _ => Ok(None),
    }
}

/// What an install does about an app that is installed already (0.2.2,
/// [`crate::install_check`]). The default: nothing (the answer to a
/// question installs as told).
#[derive(Debug, Default)]
pub struct Check {
    /// Each app's APK read and compared with the installed one first.
    pub preflight: bool,
    /// Android's refusal for that reason (another signer, an older
    /// version) held for a question too.
    pub reactive: bool,
    pub flags: install_check::Flags,
    /// The installs held for the user's answer.
    pub held: Vec<install_check::Held>,
    /// The apps installed.
    pub installed: usize,
}

impl Check {
    /// Both checks, as the install's settings say.
    pub fn on(opts: packages::InstallOptions) -> Check {
        Check {
            preflight: true,
            reactive: true,
            flags: install_check::Flags {
                replace: opts.replace,
                allow_older: opts.downgrade,
            },
            ..Check::default()
        }
    }
}

/// What an install of several things is made of (several APKs, folders,
/// a base and its splits picked together): each app's own install, what
/// was left out - neither an APK nor a folder - with why, and a note where
/// APKs were grouped by their names (their manifests did not read).
#[derive(Debug, Default)]
pub struct Units {
    pub apps: Vec<ApkSource>,
    pub left: Vec<(String, String)>,
    pub note: Option<String>,
}

/// At most this many APKs on a phone are read (their manifests, in place
/// with `dd`) to group them: more are grouped by their names.
pub const MAX_PHONE_READS: usize = 16;

/// A name a split APK has (`split_*`, `config.*`, `*.split.*`).
fn split_named(n: &[u8]) -> bool {
    let l = n.to_ascii_lowercase();
    l.starts_with(b"split_") || l.starts_with(b"config.") || l.windows(7).any(|w| w == b".split.")
}

/// Several APKs grouped into apps: see [`group_apks`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Grouped {
    /// Each one install (base first), in the order given.
    pub groups: Vec<Vec<usize>>,
    /// An app given in two versions (two bases): none of its APKs, and why.
    pub refused: Vec<(Vec<usize>, String)>,
    /// How many were grouped by their names.
    pub by_name: usize,
}

/// Several APKs grouped into apps (`metas`: each one's package and whether
/// it is the base, as its manifest says - None where it did not read). Read
/// ones by their package: one base and its splits together; a split
/// without its base on its own (pm says what it lacks); two bases of one
/// app - two versions given together - refused as a whole, never broken
/// up (review 0.2.2 final, N-7). The ones that did not read by their
/// names, strictly: one not named as a split and the rest named as splits
/// are one app, else each on its own (review N-4).
pub fn group_apks(names: &[Vec<u8>], metas: &[Option<(String, bool)>]) -> Grouped {
    // (each group with the index it starts at)
    let mut out: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut by_pkg: Vec<(String, Vec<usize>)> = Vec::new();
    let mut unread: Vec<usize> = Vec::new();
    for (i, m) in metas.iter().enumerate() {
        match m {
            Some((pkg, _)) => match by_pkg.iter_mut().find(|(p, _)| p == pkg) {
                Some((_, v)) => v.push(i),
                None => by_pkg.push((pkg.clone(), vec![i])),
            },
            None => unread.push(i),
        }
    }
    let base_first = |v: &mut Vec<usize>, is_base: &dyn Fn(usize) -> bool| {
        v.sort_by(|&a, &b| {
            is_base(b)
                .cmp(&is_base(a))
                .then_with(|| apk_order(&names[a], &names[b]))
        });
    };
    let read_base = |i: usize| metas[i].as_ref().is_some_and(|m| m.1);
    let mut refused = Vec::new();
    for (pkg, mut v) in by_pkg {
        let bases = v.iter().filter(|&&i| read_base(i)).count();
        if bases == 1 {
            let first = v[0];
            base_first(&mut v, &read_base);
            out.push((first, v));
        } else if bases > 1 {
            let files: Vec<String> = v
                .iter()
                .map(|&i| buddy_adb::text::show_bytes(&names[i], 80))
                .collect();
            refused.push((
                v,
                format!(
                    "{bases} versions of {pkg} given together ({}): pick one - none of them was installed",
                    files.join(", ")
                ),
            ));
        } else {
            out.extend(v.into_iter().map(|i| (i, vec![i])));
        }
    }
    let mut by_name = 0;
    if !unread.is_empty() {
        let plain: Vec<usize> = unread
            .iter()
            .copied()
            .filter(|&i| !split_named(&names[i]))
            .collect();
        if unread.len() > 1 && plain.len() == 1 {
            let first = unread[0];
            let base = plain[0];
            let mut v = unread;
            base_first(&mut v, &|i| i == base);
            by_name = v.len();
            out.push((first, v));
        } else {
            out.extend(unread.into_iter().map(|i| (i, vec![i])));
        }
    }
    out.sort_by_key(|(first, _)| *first);
    Grouped {
        groups: out.into_iter().map(|(_, v)| v).collect(),
        refused,
        by_name,
    }
}

/// A group's files in a few words (the first one's name, how many more).
fn label_of(names: &[Vec<u8>], v: &[usize]) -> String {
    let first = v
        .first()
        .map(|&i| buddy_adb::text::show_bytes(&names[i], 80))
        .unwrap_or_default();
    match v.len() {
        0 | 1 => first,
        n => format!("{first} (+{} more)", n - 1),
    }
}

/// The installs `src` is made of. A folder: one app's APKs (as before).
/// Several things: each folder its own app; the APKs grouped into apps by
/// their manifests ([`group_apks`]) - on this computer read here, on a
/// phone read in place (at most [`MAX_PHONE_READS`], else by their names,
/// said in the note); anything else is left with why.
// gui-worker: the install jobs
pub fn units(dev: &Device, src: &ApkSource, cancel: &Cancel) -> Units {
    let mut out = Units::default();
    // (one thing on a phone: itself - a folder is listed by its install;
    // one on this computer is looked at below: neither an APK nor a
    // folder, it is left with why)
    if matches!(src, ApkSource::Phone { .. }) && src.count() <= 1 {
        out.apps.push(src.clone());
        return out;
    }
    // (each install with the index of the first thing it was given as)
    let mut units: Vec<(usize, ApkSource)> = Vec::new();
    let unread_note = |out: &mut Units, by_name: usize, why: &str| {
        if by_name > 0 {
            out.note = Some(format!(
                "{by_name} APK(s) grouped by their file names: {why}"
            ));
        }
    };
    match src {
        ApkSource::Pc(v) => {
            let name_of = |p: &Path| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string())
            };
            let mut apks: Vec<(usize, PathBuf)> = Vec::new();
            for (k, p) in v.iter().enumerate() {
                let name = name_of(p);
                match fs::metadata(p) {
                    Ok(m) if m.is_dir() => units.push((k, ApkSource::Pc(vec![p.clone()]))),
                    Ok(_) if !is_apk_name(name.as_bytes()) => {
                        out.left.push((name, "neither an APK nor a folder".into()))
                    }
                    Err(e) if !is_apk_name(name.as_bytes()) => out.left.push((name, e.to_string())),
                    _ => apks.push((k, p.clone())),
                }
            }
            let names: Vec<Vec<u8>> = apks.iter().map(|(_, p)| name_of(p).into_bytes()).collect();
            let metas: Vec<Option<(String, bool)>> = apks
                .iter()
                .map(|(_, p)| {
                    crate::apkinfo::inspect_local(p)
                        .ok()
                        .map(|m| (m.manifest.package, m.manifest.split.is_none()))
                })
                .collect();
            let g = group_apks(&names, &metas);
            unread_note(&mut out, g.by_name, "their manifests did not read");
            for (v, why) in g.refused {
                out.left.push((label_of(&names, &v), why));
            }
            for g in g.groups {
                // (where the app was first given)
                units.push((
                    g.iter().map(|&i| apks[i].0).min().unwrap_or(0),
                    ApkSource::Pc(g.iter().map(|&i| apks[i].1.clone()).collect()),
                ));
            }
        }
        ApkSource::Phone { paths, from } => {
            let on = from.as_ref().unwrap_or(dev);
            // (no command to sort them: a name that is no APK's is a
            // folder - its APKs are listed by its own install)
            let mut apks: Vec<(usize, Vec<u8>)> = Vec::new();
            for (k, p) in paths.iter().enumerate() {
                if is_apk_name(files::base_name(p)) {
                    apks.push((k, p.clone()));
                } else {
                    units.push((
                        k,
                        ApkSource::Phone {
                            paths: vec![p.clone()],
                            from: from.clone(),
                        },
                    ));
                }
            }
            let names: Vec<Vec<u8>> = apks
                .iter()
                .map(|(_, p)| files::base_name(p).to_vec())
                .collect();
            // (one APK needs no reading; too many are not read: a few
            // reads each)
            let read = apks.len() > 1 && apks.len() <= MAX_PHONE_READS;
            let metas: Vec<Option<(String, bool)>> = apks
                .iter()
                .map(|(_, p)| {
                    if !read || cancel.is_cancelled() {
                        return None;
                    }
                    crate::apkinfo::PhoneFile::open(on, p, cancel)
                        .and_then(crate::apkinfo::inspect)
                        .ok()
                        .map(|m| (m.manifest.package, m.manifest.split.is_none()))
                })
                .collect();
            let grouped = group_apks(&names, &metas);
            for (v, why) in &grouped.refused {
                out.left.push((label_of(&names, v), why.clone()));
            }
            unread_note(
                &mut out,
                grouped.by_name,
                if read {
                    "their manifests did not read"
                } else {
                    "too many to read on the phone"
                },
            );
            for g in grouped.groups {
                units.push((
                    g.iter().map(|&i| apks[i].0).min().unwrap_or(0),
                    ApkSource::Phone {
                        paths: g.iter().map(|&i| apks[i].1.clone()).collect(),
                        from: from.clone(),
                    },
                ));
            }
        }
    }
    units.sort_by_key(|(k, _)| *k);
    out.apps = units.into_iter().map(|(_, u)| u).collect();
    out
}

// gui-worker: an install of APKs from anywhere (install_apks' and the
// downgrade's workers)
pub(crate) fn install_from(
    dev: &Device,
    src: &ApkSource,
    opts: packages::InstallOptions,
    check: &mut Check,
) -> buddy_adb::Result<()> {
    // several things given: each app installed on its own - one session
    // for two apps fails in pm (012-correctness F12)
    let u = if src.count() > 1 {
        units(dev, src, &Cancel::new())
    } else {
        Units {
            apps: vec![src.clone()],
            ..Units::default()
        }
    };
    install_units(dev, &u, opts, check)
}

/// Each app of `u` installed on its own ([`install_one`]); what was left
/// and what failed said together.
// gui-worker: install_from's, install_one's
fn install_units(
    dev: &Device,
    u: &Units,
    opts: packages::InstallOptions,
    check: &mut Check,
) -> buddy_adb::Result<()> {
    if let ([one], []) = (u.apps.as_slice(), u.left.as_slice()) {
        return install_one(dev, one, opts, check);
    }
    let all = u.apps.len() + u.left.len();
    let mut failed: Vec<String> = u
        .left
        .iter()
        .map(|(n, why)| format!("{n}: {why}"))
        .collect();
    for one in &u.apps {
        if let Err(e) = install_one(dev, one, opts, check) {
            if e == buddy_adb::AdbError::Cancelled || e.is_connection() {
                return Err(e);
            }
            failed.push(format!("{}: {e}", one.label()));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(buddy_adb::AdbError::Fail(format!(
            "{} of {all} not installed - {}",
            failed.len(),
            failed.join("; ")
        )))
    }
}

/// One app's install (one APK, a base and its splits, a folder of one
/// app's APKs), checked against the installed app first.
// gui-worker: install_from's, the batch install's
pub(crate) fn install_one(
    dev: &Device,
    src: &ApkSource,
    opts: packages::InstallOptions,
    check: &mut Check,
) -> buddy_adb::Result<()> {
    let cancel = Cancel::new();
    // (a folder: the APKs in it - one app's base and splits one session,
    // several apps each its own, as loose APKs are: review 0.2.2 final,
    // N-2)
    if let Some(inner) = expand_folder(dev, src)? {
        let u = units(dev, &inner, &cancel);
        return install_units(dev, &u, opts, check);
    }
    // (one app's APKs on this computer or the phone itself: checked
    // against the installed app first - another phone's are checked as
    // the copies on this computer, below)
    let local = matches!(src, ApkSource::Pc(_) | ApkSource::Phone { from: None, .. });
    let new = if local && check.preflight {
        install_check::read_new(dev, src, &cancel).ok()
    } else {
        None
    };
    if let Some(n) = &new {
        let old = match install_check::read_installed(dev, &n.package, &cancel) {
            Ok(o) => o,
            Err(e) if e.is_connection() || e == buddy_adb::AdbError::Cancelled => return Err(e),
            // (the phone did not say: not compared - Android's refusal
            // still is, below)
            Err(_) => None,
        };
        match install_check::decide(n, old.as_ref(), check.flags, None) {
            install_check::Verdict::Go => {}
            install_check::Verdict::Ask(mut h) => {
                h.src = src.clone();
                check.held.push(*h);
                return Ok(());
            }
            install_check::Verdict::Refuse(why) => return Err(buddy_adb::AdbError::Refused(why)),
        }
    }
    let r = match src {
        ApkSource::Pc(apks) if apks.len() == 1 => {
            packages::install(dev, &apks[0], opts, &cancel, &mut |_, _| {})
        }
        ApkSource::Pc(apks) => packages::install_split(dev, apks, opts, &cancel, &mut |_, _| {}),
        ApkSource::Phone { paths, from: None } => {
            packages::install_phone(dev, paths, opts, &cancel)
        }
        ApkSource::Phone {
            paths,
            from: Some(other),
        } => {
            // another phone's APKs: through a folder of this computer's
            // own, removed after
            // (the program's own cache folder, made 0700 and new - never a
            // folder that was there, never the shared /tmp: 012-security
            // I3, 012-privacy L6; left by a quit, swept at the next start)
            let dir = apk_staging()?;
            let r = (|| {
                let mut local = Vec::new();
                for (i, p) in paths.iter().enumerate() {
                    let sub = dir.join(i.to_string());
                    fs::create_dir_all(&sub)
                        .map_err(|e| buddy_adb::AdbError::Local(e.to_string()))?;
                    files::pull(other, p, &sub, Conflict::Overwrite, &cancel, &mut |_| {})?;
                    let (name, _) = files::local_name(files::base_name(p));
                    local.push(sub.join(name));
                }
                let before = check.held.len();
                let r = install_one(dev, &ApkSource::Pc(local.clone()), opts, check);
                // (a held install names the other phone's APKs: the copies
                // here are removed now, the answer copies them again)
                for h in &mut check.held[before..] {
                    if let ApkSource::Pc(v) = &h.src {
                        let back: Vec<Vec<u8>> = v
                            .iter()
                            .filter_map(|p| local.iter().position(|l| l == p))
                            .map(|i| paths[i].clone())
                            .collect();
                        h.src = ApkSource::Phone {
                            paths: back,
                            from: Some(other.clone()),
                        };
                    }
                }
                r
            })();
            let _ = fs::remove_dir_all(&dir);
            return r;
        }
    };
    match r {
        Ok(()) => {
            check.installed += 1;
            Ok(())
        }
        Err(e) if check.reactive && install_check::refusal(&e).is_some() => {
            held_on_refusal(dev, src, new, e, check, &cancel)
        }
        Err(e) => Err(e),
    }
}

/// Android refused an install for an installed app of another signer or
/// a newer version: the question, where the installed app reads.
// gui-worker: install_from's
fn held_on_refusal(
    dev: &Device,
    src: &ApkSource,
    new: Option<install_check::NewApp>,
    e: buddy_adb::AdbError,
    check: &mut Check,
    cancel: &Cancel,
) -> buddy_adb::Result<()> {
    let text = e.to_string();
    let new = match new {
        Some(n) => n,
        None => match install_check::read_new(dev, src, cancel) {
            Ok(n) => n,
            Err(_) => match install_check::package_in(&text) {
                Some(package) => install_check::NewApp {
                    package,
                    ..Default::default()
                },
                None => return Err(e),
            },
        },
    };
    let old = match install_check::read_installed(dev, &new.package, cancel) {
        Ok(Some(o)) => o,
        _ => return Err(e),
    };
    match install_check::decide(&new, Some(&old), check.flags, Some(&text)) {
        install_check::Verdict::Ask(mut h) => {
            h.src = src.clone();
            check.held.push(*h);
            Ok(())
        }
        install_check::Verdict::Refuse(why) => Err(buddy_adb::AdbError::Fail(why)),
        install_check::Verdict::Go => Err(e),
    }
}

/// An install with the check ([`Check::on`]): the held ones sent to the
/// window as questions (each one its own, one after another); its words.
// gui-worker: the install jobs
pub(crate) fn install_checked(
    jobs: &Jobs,
    key: &DeviceKey,
    dev: &Device,
    src: &ApkSource,
    opts: packages::InstallOptions,
) -> Result<String, String> {
    let mut check = Check::on(opts);
    let r = install_from(dev, src, opts, &mut check);
    held_words(jobs, key, dev, check, r)
}

/// An install's outcome in words, its held installs sent as questions.
// gui-worker: the install jobs
pub(crate) fn held_words(
    jobs: &Jobs,
    key: &DeviceKey,
    dev: &Device,
    check: Check,
    r: buddy_adb::Result<()>,
) -> Result<String, String> {
    let mut check = check;
    let names = send_held(jobs, key, dev, &mut check);
    let asked = match names.len() {
        0 => String::new(),
        1 => format!("{} is installed already - see the question", names[0]),
        n => format!(
            "{n} apps are installed already ({}) - each is asked about",
            names.join(", ")
        ),
    };
    match r {
        Ok(()) if names.is_empty() => Ok("installed".to_owned()),
        Ok(()) if check.installed == 0 => Ok(format!("not installed yet: {asked}")),
        Ok(()) => Ok(format!("{} installed; {asked}", check.installed)),
        Err(e) if names.is_empty() => Err(s(e)),
        Err(e) => Err(format!("{e}; {asked}")),
    }
}

/// The installs held for a question sent to the window (each its own
/// question, one after another; stamped with the phone they were read
/// on): their apps' names.
// gui-worker: the install jobs
pub(crate) fn send_held(
    jobs: &Jobs,
    key: &DeviceKey,
    dev: &Device,
    check: &mut Check,
) -> Vec<String> {
    let names: Vec<String> = check.held.iter().map(|h| h.package().to_owned()).collect();
    if !check.held.is_empty() {
        // (the phone they were read on: the answer goes to it only -
        // review L-7)
        let id = identity::read(dev).ok();
        for h in &mut check.held {
            h.identity = id.clone();
        }
        log::info!(
            "install: {} held for a question (installed already)",
            names.len()
        );
        jobs.send(
            Event::InstallHeld {
                key: key.clone(),
                held: std::mem::take(&mut check.held),
            },
            None,
        );
    }
    names
}

/// Whether several APKs are one app's base and splits (one install
/// session): one is `base.apk`, or they are named as splits are
/// (`split_*.apk`, `*.split.*`, `config.*.apk`).
pub fn one_app(names: &[Vec<u8>]) -> bool {
    names.iter().any(|n| {
        let l = n.to_ascii_lowercase();
        l == b"base.apk"
            || l.starts_with(b"split_")
            || l.starts_with(b"config.")
            || l.windows(7).any(|w| w == b".split.")
    })
}

/// The folder where another phone's APKs wait for their install: under the
/// program's cache folder, new and 0700 on Unix.
// gui-worker: install_from's
fn apk_staging() -> buddy_adb::Result<PathBuf> {
    staging("buddy-apk-")
}

/// A new private folder (0700 on Unix) under the program's cache folder,
/// named `prefix` and a random part: another phone's APKs before their
/// install, a phone-to-phone file sent again (the spool). Never a folder
/// that was there, never the shared /tmp (012-security I3, 012-privacy L6);
/// what a quit left is swept at the next start.
// gui-worker: apk_staging, the phone-to-phone jobs
pub fn staging(prefix: &str) -> buddy_adb::Result<PathBuf> {
    let base = crate::companion_get::cache_dir()
        .and_then(|d| d.parent().map(|p| p.join("apk-staging")))
        .ok_or_else(|| {
            buddy_adb::AdbError::Refused(
                "no private cache folder (no home folder): nothing is staged in a shared one"
                    .into(),
            )
        })?;
    fs::create_dir_all(&base).map_err(|e| buddy_adb::AdbError::Local(e.to_string()))?;
    let dir = base.join(format!("{prefix}{}", &buddy_adb::shell::marker()[..12]));
    private_dir(&dir).map_err(|e| buddy_adb::AdbError::Local(format!("{}: {e}", dir.display())))?;
    Ok(dir)
}

/// The staging folders a run that was quit left behind, removed (at start).
// gui-worker: the start's sweep
pub fn sweep_apk_staging() {
    let Some(base) =
        crate::companion_get::cache_dir().and_then(|d| d.parent().map(|p| p.join("apk-staging")))
    else {
        return;
    };
    let Ok(rd) = fs::read_dir(&base) else { return };
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d > Duration::from_secs(3600));
        let n = e.file_name().to_string_lossy().into_owned();
        if old && (n.starts_with("buddy-apk-") || n.starts_with("buddy-spool-")) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// A new folder, 0700 on Unix; an error when it is there already.
// gui-worker: apk_staging
pub fn private_dir(p: &Path) -> std::io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(p)
}

/// A new file (never over one there), 0600 on Unix: screenshots,
/// recordings and the phone's clipboard images are the user's alone
/// (012-privacy L5, SPEC 8.6).
// gui-worker: the saves
pub fn private_create_new(p: &Path) -> std::io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)
}

/// What a saved picture's or recording's name starts with: the phone by
/// its hashed serial, as the log names it - never the full serial (a
/// wireless one, `192.168.1.5:5555`, is not even a valid name on Windows:
/// 012-privacy L5).
pub fn file_stem(what: &str, key: &DeviceKey) -> String {
    format!("{what}-{}", crate::logfile::serial(&key.serial))
}

/// Installs APKs from this computer or a phone (Apps: "Install APK…", the
/// Files tab's "Install on Android").
pub fn install_apks(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    src: ApkSource,
    opts: packages::InstallOptions,
) {
    let name = if src.count() == 1 {
        "install"
    } else {
        "install-split"
    };
    jobs.spawn(name, move |jobs| {
        let names = src.names();
        let what = if names.len() == 1 {
            format!("Install {}", names[0])
        } else {
            format!("Install {} APKs", names.len())
        };
        // (the link's question: the worker's half of the gate, review net-9)
        let r = if crate::linkgate::private_adb_ok(&dev.t.serial) {
            install_checked(jobs, &key, &dev, &src, opts)
        } else {
            Err(crate::linkgate::REFUSED.to_owned())
        };
        done(jobs, key, Pane::Apps, what, r);
    });
}

fn what_is_companion(c: &Change) -> bool {
    matches!(c, Change::CompanionPermission { .. })
}

pub fn change(jobs: &Jobs, key: DeviceKey, dev: Device, pane: Pane, change: Change) {
    // (taken before the thread starts: quitting asks from this frame on)
    // (an uninstall followed by an install, too: a quit between the two
    // would leave the phone without the app)
    let critical = matches!(
        change,
        Change::SystemCa { .. } | Change::ReplaceInstall { .. }
    )
    .then(|| jobs.critical_guard());
    jobs.spawn("change", move |jobs| {
        let _critical = critical;
        let cancel = Cancel::new();
        // (a change on the phone goes over adb: the link's question must be
        // answered - the worker's half of the gate, review net-9 R9-1/R9-3)
        if !matches!(change, Change::RenameLocal { .. } | Change::MkdirLocal(_))
            && !crate::linkgate::private_adb_ok(&dev.t.serial)
        {
            let what = if matches!(change, Change::CompanionPermission { .. }) {
                "Grant a permission to the companion".to_owned()
            } else {
                "Change".to_owned()
            };
            done(
                &jobs.clone(),
                key,
                pane,
                what,
                Err(if what_is_companion(&change) {
                    crate::linkgate::INSTALL_REFUSED.to_owned()
                } else {
                    crate::linkgate::REFUSED.to_owned()
                }),
            );
            return;
        }
        let (what, result) = match change {
            Change::Mkdir(p) => (
                "New folder".to_owned(),
                files::mkdir(&dev, &p).map(|_| "made".to_owned()),
            ),
            Change::Rename { from, to } => (
                "Rename".to_owned(),
                files::rename(&dev, &from, &to).map(|_| "renamed".to_owned()),
            ),
            Change::Delete { paths, identity } => (
                "Delete".to_owned(),
                identity::verify(&dev, &identity)
                    .and_then(|_| files::delete(&dev, &paths, &cancel))
                    .map(|_| format!("{} deleted", paths.len())),
            ),
            Change::Uninstall {
                package,
                user,
                identity,
            } => (
                format!("Uninstall {package}"),
                identity::verify(&dev, &identity)
                    .and_then(|_| packages::uninstall(&dev, &package, user))
                    .map(|_| format!("uninstalled for user {user}")),
            ),
            Change::ClearData { package, identity } => (
                format!("Clear data of {package}"),
                identity::verify(&dev, &identity)
                    .and_then(|_| packages::clear_data(&dev, &package))
                    .map(|_| "data cleared".to_owned()),
            ),
            Change::ForceStop(package) => (
                format!("Force stop {package}"),
                packages::force_stop(&dev, &package).map(|_| "stopped".to_owned()),
            ),
            Change::Reboot { target } => (
                target.label().to_owned(),
                dev.adb
                    .reboot(&dev.t, target, &Ctl::timeout(Duration::from_secs(10)))
                    .map(|_| "the phone restarts".to_owned()),
            ),
            Change::SystemCa { der, identity } => (
                "System CA".to_owned(),
                identity::verify(&dev, &identity).and_then(|_| {
                    let c = buddy_cert::parse(&der).map_err(buddy_adb::AdbError::Refused)?;
                    buddy_cert::android::system_overlay_noting(&dev, &c, &mut |p| {
                        jobs.send(
                            Event::OverlayPending {
                                identity: identity.clone(),
                                pending: p.clone(),
                            },
                            None,
                        );
                    })
                    .map(|o| format!("{}: {}", c.title(), o.describe()))
                }),
            ),
            Change::Permission {
                package,
                permission,
                grant,
            } => (
                format!("{} {permission}", if grant { "Grant" } else { "Revoke" }),
                packages::set_permission(&dev, &package, &permission, grant).map(|g| {
                    if g {
                        "granted".to_owned()
                    } else {
                        "revoked".to_owned()
                    }
                }),
            ),
            Change::CompanionPermission {
                package,
                permission,
            } => (
                format!("Grant {permission}"),
                grant_companion(&dev, &package, &permission),
            ),
            Change::Enabled { package, enabled } => (
                format!("{} {package}", if enabled { "Enable" } else { "Disable" }),
                packages::set_enabled(&dev, &package, enabled).map(|_| {
                    if enabled {
                        "enabled".to_owned()
                    } else {
                        "disabled".to_owned()
                    }
                }),
            ),
            Change::InstallDowngrade { src, identity } => {
                let what = format!("Install {} APK(s) (older version allowed)", src.count());
                let r = identity::verify(&dev, &identity).map_err(s).and_then(|_| {
                    let opts = packages::InstallOptions {
                        replace: true,
                        downgrade: true,
                        grant: false,
                    };
                    install_checked(jobs, &key, &dev, &src, opts)
                });
                done(&jobs.clone(), key, pane, what, r);
                return;
            }
            Change::ReplaceInstall {
                held,
                choice,
                backup,
                identity,
            } => {
                let what = match choice {
                    install_check::Choice::Reinstall => format!("Reinstall {}", held.package()),
                    _ => format!("Replace {}", held.package()),
                };
                let mut again = Check::default();
                let r = identity::verify(&dev, &identity)
                    .and_then(|_| match &held.identity {
                        Some(i) if *i != identity => Err(buddy_adb::AdbError::Refused(
                            "the phone is not the one the installed app was read on: nothing was done".into(),
                        )),
                        _ => Ok(()),
                    })
                    .and_then(|_| {
                    install_check::carry_out(&dev, &held, choice, backup.as_deref(), &mut again)
                });
                let r = match r {
                    // (an update in place Android refused: asked again)
                    Ok(_) if !again.held.is_empty() => held_words(jobs, &key, &dev, again, Ok(()))
                        .map(|_| "not installed: Android refused it over the installed app - see the new question".to_owned()),
                    r => r.map_err(s),
                };
                done(&jobs.clone(), key, pane, what, r);
                return;
            }
            Change::RenameLocal { from, to } => (
                "Rename".to_owned(),
                crate::fileops::rename_local(&from, &to).map(|_| "renamed".to_owned()),
            ),
            Change::MkdirLocal(p) => (
                "New folder".to_owned(),
                fs::create_dir(&p)
                    .map(|_| "made".to_owned())
                    .map_err(|e| buddy_adb::AdbError::Local(format!("{}: {e}", p.display()))),
            ),
        };
        done(&jobs.clone(), key, pane, what, result.map_err(s));
    });
}

/// A CA overlay whose outcome was not known, read again now that its phone
/// is back (chaos BUG-04). `same_boot`: not restarted since - a restart
/// ends every overlay, so then only the leftovers are removed.
pub fn overlay_recheck(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    identity: Identity,
    pending: buddy_cert::android::Pending,
    same_boot: bool,
) {
    jobs.spawn("overlay-check", move |jobs| {
        let result = if same_boot {
            let r = buddy_cert::android::overlay_check(&dev, &pending, Duration::from_secs(60));
            if let Err(buddy_adb::AdbError::Lost(_)) = &r {
                jobs.send(Event::OverlayPending { identity, pending }, None);
            }
            r.map(|o| o.describe())
        } else {
            buddy_cert::android::overlay_forget(&dev, &pending)
                .map(|_| "the phone restarted since - an overlay ends with a restart: the system store is the phone's own again".to_owned())
        };
        done(jobs, key, Pane::Certs, "System CA (read again)".to_owned(), result.map_err(s));
    });
}

pub fn packages(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("packages", move |jobs| {
        let result = packages::list(&dev, &Cancel::new()).map_err(s);
        jobs.send(Event::Packages { key, result }, None);
    });
}

pub fn export_apk(jobs: &Jobs, key: DeviceKey, dev: Device, package: String, into: PathBuf) {
    jobs.spawn("export", move |jobs| {
        let r = packages::export(&dev, &package, &into, &Cancel::new(), &mut |_| {})
            .map(|d| format!("saved to {}", d.display()))
            .map_err(s);
        done(jobs, key, Pane::Apps, format!("Export {package}"), r);
    });
}

/// Follows the log; batches go to `batches` (bounded: a flood slows the
/// reader on its thread, never the GUI).
pub fn logcat(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    cancel: Cancel,
    batches: crossbeam_channel::Sender<Vec<LogEntry>>,
) {
    jobs.spawn("logcat", move |jobs| {
        let r = logcat::follow(&dev, 2000, &cancel, &mut |mut batch| {
            loop {
                match batches.send_timeout(batch, Duration::from_millis(100)) {
                    Ok(()) => {
                        jobs.repaint();
                        return true;
                    }
                    Err(crossbeam_channel::SendTimeoutError::Timeout(b)) => {
                        if cancel.is_cancelled() {
                            return false;
                        }
                        batch = b;
                    }
                    Err(_) => return false,
                }
            }
        });
        let error = match r {
            Ok(()) | Err(buddy_adb::AdbError::Cancelled) => None,
            Err(e) => Some(e.to_string()),
        };
        jobs.send(Event::LogEnded { key, error }, None);
    });
}

/// Filters a snapshot of the log on a worker.
pub fn log_filter(
    jobs: &Jobs,
    key: DeviceKey,
    generation: u64,
    snapshot: Vec<(u64, Arc<LogEntry>)>,
    filter: Filter,
) {
    jobs.spawn("log-filter", move |jobs| {
        let upto = snapshot.last().map(|(s, _)| *s).unwrap_or(0);
        let seqs = snapshot
            .iter()
            .filter(|(_, e)| filter.matches(e))
            .map(|(s, _)| *s)
            .collect();
        jobs.send(
            Event::LogFiltered {
                key,
                generation,
                upto,
                seqs,
            },
            None,
        );
    });
}

/// Runs a command typed by the user (their shell: sent as it is).
pub fn shell_run(jobs: &Jobs, key: DeviceKey, dev: Device, run: u64, cmd: String, cancel: Cancel) {
    jobs.spawn("shell", move |jobs| {
        let mut pending: Vec<u8> = Vec::new();
        let mut pending_err: Vec<u8> = Vec::new();
        let ctl = Ctl::until_cancelled().with_cancel(&cancel);
        let r = shell::run_streaming(
            &dev.adb,
            &dev.t,
            &dev.features,
            cmd.as_bytes(),
            &ctl,
            &mut |kind, data| {
                let stderr = kind == shell::StreamKind::Stderr;
                let buf = if stderr {
                    &mut pending_err
                } else {
                    &mut pending
                };
                buf.extend_from_slice(data);
                let text = take_utf8(buf);
                if text.is_empty() {
                    return true;
                }
                jobs.send(
                    Event::ShellOutput {
                        key: key.clone(),
                        run,
                        text: buddy_adb::text::clean_text(&text, 1 << 20),
                        stderr,
                    },
                    Some(&cancel),
                )
            },
        );
        for (buf, stderr) in [(pending, false), (pending_err, true)] {
            if !buf.is_empty() {
                jobs.send(
                    Event::ShellOutput {
                        key: key.clone(),
                        run,
                        text: buddy_adb::text::clean_text(&String::from_utf8_lossy(&buf), 1 << 20),
                        stderr,
                    },
                    None,
                );
            }
        }
        jobs.send(
            Event::ShellDone {
                key,
                run,
                result: r.map_err(s),
            },
            None,
        );
    });
}

/// The complete UTF-8 at the start of `buf` (an incomplete sequence at its
/// end stays for the next piece; invalid bytes become U+FFFD).
fn take_utf8(buf: &mut Vec<u8>) -> String {
    let cut = match std::str::from_utf8(buf) {
        Ok(_) => buf.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => buf.len(),
    };
    let text = String::from_utf8_lossy(&buf[..cut]).into_owned();
    buf.drain(..cut);
    text
}

pub fn info(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("info", move |jobs| {
        let result = info::read(&dev).map_err(s);
        jobs.send(Event::Info { key, result }, None);
    });
}

/// A screenshot, decoded here (never on the GUI thread).
pub fn screenshot(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("screenshot", move |jobs| {
        let result = info::screenshot(&dev).map_err(s).and_then(|png| {
            let img = decode_png(&png)?;
            Ok((png, img))
        });
        jobs.send(Event::Screenshot { key, result }, None);
    });
}

/// A screenshot (screencap) saved as PNG into `dir`.
pub fn screenshot_to(jobs: &Jobs, key: DeviceKey, dev: Device, dir: PathBuf) {
    jobs.spawn("screenshot-save", move |jobs| {
        match info::screenshot(&dev) {
            Ok(png) => save_new_for(
                jobs,
                key.clone(),
                Pane::Screen,
                dir,
                file_stem("screen", &key),
                "png",
                png,
            ),
            Err(e) => done(
                jobs,
                key,
                Pane::Screen,
                "Screenshot".into(),
                Err(e.to_string()),
            ),
        }
    });
}

/// The largest picture decoded (pixels).
pub const MAX_PIXELS: u64 = 40_000_000;

/// A PNG decoded (within [`buddy_media::MAX_SIDE`] and [`MAX_PIXELS`]) and
/// made to fit the GPU.
pub fn decode_png(png: &[u8]) -> Result<egui::ColorImage, String> {
    let pic = buddy_media::decode_image(png, image::ImageFormat::Png)?;
    crate::texture::color_image(pic)
}

/// Saves bytes to a new file in `dir` (a screenshot), never over another.
pub fn save_new(
    jobs: &Jobs,
    key: DeviceKey,
    dir: PathBuf,
    stem: String,
    ext: &'static str,
    bytes: Vec<u8>,
) {
    save_new_for(jobs, key, Pane::Info, dir, stem, ext, bytes)
}

/// As [`save_new`], the result told to `pane`.
pub fn save_new_for(
    jobs: &Jobs,
    key: DeviceKey,
    pane: Pane,
    dir: PathBuf,
    stem: String,
    ext: &'static str,
    bytes: Vec<u8>,
) {
    jobs.spawn("save", move |jobs| {
        let mut r = Err("no free name".to_owned());
        for n in 0..1000 {
            let name = if n == 0 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem}-{n}.{ext}")
            };
            let p = dir.join(name);
            match private_create_new(&p) {
                Ok(mut f) => {
                    use std::io::Write;
                    r = f
                        .write_all(&bytes)
                        .map(|_| format!("saved to {}", p.display()))
                        .map_err(s);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    r = Err(s(e));
                    break;
                }
            }
        }
        done(jobs, key, pane, "Save picture".into(), r);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_split_across_pieces() {
        let mut b = "aä".as_bytes()[..2].to_vec();
        assert_eq!(take_utf8(&mut b), "a");
        b.push("ä".as_bytes()[1]);
        assert_eq!(take_utf8(&mut b), "ä");
        let mut bad = vec![b'x', 0xff, b'y'];
        assert_eq!(take_utf8(&mut bad), "x\u{fffd}y");
    }
}

// --- P2: previews and folder sync ---

/// What the preview area shows.
#[derive(Debug)]
pub enum PreviewOut {
    Image(egui::ColorImage),
    Text(String),
    Hex(String),
    Note(String),
}

#[derive(Debug)]
pub struct Preview {
    pub title: String,
    pub out: PreviewOut,
    /// The file is longer than what is shown.
    pub cut: bool,
}

fn preview_of(title: String, sample: buddy_device::preview::Sample) -> Preview {
    use buddy_device::preview::{self, Kind};
    let out = match sample.kind {
        Kind::Empty => PreviewOut::Note("(empty)".into()),
        k if k.is_image() && sample.cut => {
            PreviewOut::Note("a picture too large for a preview".into())
        }
        k if k.is_image() => {
            let format = match k {
                Kind::Jpeg => image::ImageFormat::Jpeg,
                Kind::Png => image::ImageFormat::Png,
                _ => image::ImageFormat::Bmp,
            };
            match buddy_media::decode_fit(&sample.bytes, format, 1024) {
                Ok(p) => PreviewOut::Image(egui::ColorImage::from_rgba_unmultiplied(
                    [p.width as usize, p.height as usize],
                    &p.pixels,
                )),
                Err(e) => PreviewOut::Note(format!("not a picture that can be shown: {e}")),
            }
        }
        Kind::Text => PreviewOut::Text(preview::text(&sample.bytes)),
        _ => PreviewOut::Hex(preview::hex(&sample.bytes)),
    };
    Preview {
        title,
        out,
        cut: sample.cut,
    }
}

/// A preview of a file on the phone (read and decoded here).
pub fn preview_phone(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    seq: u64,
    path: Vec<u8>,
    size: u64,
    cancel: Cancel,
) {
    jobs.spawn("preview", move |jobs| {
        let title = buddy_adb::text::show_bytes(&path, 300);
        let result = buddy_device::preview::read_phone(&dev, &path, size, &cancel)
            .map(|s| preview_of(title, s))
            .map_err(s);
        jobs.send(Event::Preview { key, seq, result }, Some(&cancel));
    });
}

/// A preview of a file on this computer.
pub fn preview_pc(jobs: &Jobs, key: DeviceKey, seq: u64, path: PathBuf, cancel: Cancel) {
    jobs.spawn("preview", move |jobs| {
        let title = path.display().to_string();
        let result = buddy_device::preview::read_pc(&path)
            .map(|s| preview_of(title, s))
            .map_err(s);
        jobs.send(Event::Preview { key, seq, result }, Some(&cancel));
    });
}

/// Compares two folders (nothing changes).
pub fn sync_plan(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    pc: PathBuf,
    phone: Vec<u8>,
    dir: buddy_device::foldersync::Direction,
    cancel: Cancel,
) {
    jobs.spawn("sync-plan", move |jobs| {
        let result = buddy_device::foldersync::plan(&dev, &pc, &phone, dir, &cancel).map_err(s);
        jobs.send(Event::SyncPlan { key, result }, Some(&cancel));
    });
}

/// Runs a sync plan as a transfer (its progress and result as one).
pub fn sync_run(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    plan: buddy_device::foldersync::SyncPlan,
    cancel: Cancel,
) {
    jobs.spawn("sync-run", move |jobs| {
        let mut throttle = Throttle(Instant::now() - Duration::from_secs(1));
        let result = buddy_device::foldersync::run(&dev, plan, &cancel, &mut |p| {
            if throttle.ready() || p.files_done == p.files_total {
                jobs.send(
                    Event::Transfer {
                        key: key.clone(),
                        id,
                        progress: p.clone(),
                    },
                    Some(&cancel),
                );
            }
        })
        .map_err(s);
        jobs.send(Event::TransferDone { key, id, result }, None);
    });
}

// --- the file manager (0.1.2) ---

/// A copy or move of the file manager, as a transfer (its progress and
/// result as one). `identity`: the phone as asked about (a move across the
/// cable); `dev`: None for work on this computer only.
#[allow(clippy::too_many_arguments)]
pub fn file_job(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Option<Device>,
    id: u64,
    job: crate::fileops::FileJob,
    identity: Option<Identity>,
    cancel: Cancel,
) {
    jobs.spawn("transfer", move |jobs| {
        let mut throttle = Throttle(Instant::now() - Duration::from_secs(1));
        let mut report = files::Report::default();
        let result = crate::fileops::run_into(
            dev.as_ref(),
            &job,
            identity.as_ref(),
            &cancel,
            &mut |p| {
                if throttle.ready() || p.files_done == p.files_total {
                    jobs.send(
                        Event::Transfer {
                            key: key.clone(),
                            id,
                            progress: p.clone(),
                        },
                        Some(&cancel),
                    );
                }
            },
            &mut report,
        );
        // (a job that stopped says what it had done by then: copies made,
        // sources removed - 012-robustness L1)
        let result = match result {
            Ok(()) => Ok(report),
            Err(e) => Err(match crate::fileops::partial_note(&job, &report) {
                Some(n) => format!("{e} - {n}"),
                None => e.to_string(),
            }),
        };
        if let Ok(r) = &result
            && r.failed() > 0
        {
            log::warn!(
                "Files on {}: a job ended with {} file error(s)",
                crate::logfile::serial(&key.serial),
                r.failed()
            );
        }
        jobs.send(Event::TransferDone { key, id, result }, None);
    });
}

/// Where a size is asked for.
#[derive(Clone, Debug)]
pub enum Place {
    Pc(PathBuf),
    Phone(Device, Vec<u8>),
}

/// Where a quick search looks.
pub enum SearchIn {
    Pc(PathBuf),
    Phone(Device, Vec<u8>),
}

/// A quick search in subfolders (crate::search) on a worker: its progress
/// and its results as events numbered `seq`; `cancel` ends it at once
/// (then nothing is sent).
pub fn search(
    jobs: &Jobs,
    key: DeviceKey,
    seq: u64,
    at: SearchIn,
    q: crate::search::Query,
    cancel: Cancel,
) {
    let k2 = key.clone();
    jobs.spawn_or(
        "file-search",
        move |jobs| {
            let mut progress = |found: usize, looked: usize| {
                jobs.send(
                    Event::SearchProgress {
                        key: key.clone(),
                        seq,
                        found,
                        looked,
                    },
                    Some(&cancel),
                );
            };
            use crate::search::{FoundItems, SearchHits};
            let result = match &at {
                SearchIn::Pc(root) => crate::search::walk_local(root, &q, &cancel, &mut progress)
                    .map(|h| SearchHits {
                        count: h.items.len(),
                        items: FoundItems::Pc(crate::ui::filelist::Prepared::found(h.items)),
                        limited: h.limited,
                        note: h.note,
                    }),
                SearchIn::Phone(dev, root) => {
                    crate::search::find_phone(dev, root, &q, &cancel, &mut progress).map(|h| {
                        SearchHits {
                            count: h.items.len(),
                            items: FoundItems::Phone(crate::ui::filelist::Prepared::found(h.items)),
                            limited: h.limited,
                            note: h.note,
                        }
                    })
                }
            };
            if cancel.is_cancelled() {
                return;
            }
            // (counts only in the log: never a name or the pattern)
            if let Ok(h) = &result {
                log::debug!("file search: {} result(s), limited: {}", h.count, h.limited);
            }
            jobs.send(
                Event::SearchDone {
                    key,
                    seq,
                    result: result.map_err(s),
                },
                Some(&cancel),
            );
        },
        move |jobs| {
            jobs.send(
                Event::SearchDone {
                    key: k2,
                    seq,
                    result: Err("the search stopped (an internal error)".into()),
                },
                None,
            );
        },
    );
}

/// A file's or folder's size, all told (Properties).
pub fn folder_size(jobs: &Jobs, key: DeviceKey, id: u64, place: Place, cancel: Cancel) {
    jobs.spawn("folder-size", move |jobs| {
        let result = match &place {
            Place::Pc(p) => crate::fileops::local_size(p, &cancel),
            Place::Phone(dev, p) => buddy_device::fileops::tree_size(dev, p, &cancel),
        }
        .map_err(s);
        jobs.send(Event::FolderSize { key, id, result }, Some(&cancel));
    });
}

/// Deletes files and folders on this computer (asked first).
pub fn delete_local(jobs: &Jobs, key: DeviceKey, paths: Vec<PathBuf>) {
    jobs.spawn("local-delete", move |jobs| {
        let r = crate::fileops::delete_local(&paths, &Cancel::new())
            .map(|n| format!("{n} deleted"))
            .map_err(s);
        done(jobs, key, Pane::Files, "Delete".into(), r);
    });
}

/// The companion granted one of the permissions it may need (only those,
/// only its own packages). Android refuses the SMS permissions to an app
/// installed outside ADB ("hard restricted"): then it says to install the
/// companion from here - an install over ADB allows them (pm install
/// whitelists restricted permissions unless told --restrict-permissions,
/// which this program never passes).
// gui-worker: called by ops::change's worker
fn grant_companion(
    dev: &Device,
    package: &str,
    permission: &str,
) -> Result<String, buddy_adb::AdbError> {
    use buddy_companion::setup;
    if package != setup::PACKAGE && package != setup::DEBUG_PACKAGE {
        return Err(buddy_adb::AdbError::Refused("not the companion".into()));
    }
    if !crate::messages::GRANTABLE.contains(&permission) {
        return Err(buddy_adb::AdbError::Refused(
            "not a permission the companion is granted from here".into(),
        ));
    }
    let full = format!("android.permission.{permission}");
    match packages::set_permission(dev, package, &full, true) {
        // (the Messages tab reads its lists again by itself: MR-M1)
        Ok(_) => Ok("granted".into()),
        Err(e) => {
            let t = e.to_string();
            if t.contains("restricted")
                || t.contains("SecurityException")
                || t.contains("not allowed")
            {
                Err(buddy_adb::AdbError::Fail(format!(
                    "Android refused {permission}: it is hard-restricted for an app installed outside ADB. Install the companion from the Companion tab (an install over ADB allows it), or on the phone: App info → the three-dot menu → \"Allow restricted settings\", then grant it there"
                )))
            } else {
                Err(e)
            }
        }
    }
}

/// What a delete job removes: files and folders of this computer, or of
/// the phone (that phone checked to be the one asked about first).
// (one per delete, moved once into its job: its size does not matter)
#[allow(clippy::large_enum_variant)]
pub enum DeleteWhat {
    Pc(Vec<PathBuf>),
    Phone {
        dev: Device,
        paths: Vec<Vec<u8>>,
        identity: Identity,
    },
}

/// A delete (asked already) as a job of the Files tab's list: its row, a
/// Cancel, its result - a big tree no longer runs to its end unseen
/// (012-ui L9).
pub fn delete_job(jobs: &Jobs, key: DeviceKey, id: u64, what: DeleteWhat, cancel: Cancel) {
    jobs.spawn("delete", move |jobs| {
        let result = match what {
            DeleteWhat::Pc(paths) => crate::fileops::delete_local(&paths, &cancel),
            DeleteWhat::Phone {
                dev,
                paths,
                identity,
            } => identity::verify(&dev, &identity)
                .and_then(|_| files::delete(&dev, &paths, &cancel))
                .map(|_| paths.len() as u64),
        }
        .map(|n| files::Report {
            deleted: n,
            ..Default::default()
        })
        .map_err(s);
        jobs.send(Event::TransferDone { key, id, result }, None);
    });
}

// --- P3: apps and system ---

/// The phone's identity read for a question that just opened (review 1,
/// L13: taken when asked, not when the phone was opened).
pub fn ask_identity(jobs: &Jobs, key: DeviceKey, dev: Device, seq: u64) {
    jobs.spawn("ask-identity", move |jobs| {
        let result = identity::read(&dev).map_err(s);
        jobs.send(Event::AskIdentity { key, seq, result }, None);
    });
}

pub fn app_details(jobs: &Jobs, key: DeviceKey, dev: Device, package: String) {
    jobs.spawn("app-details", move |jobs| {
        let result = packages::details(&dev, &package).map_err(s);
        jobs.send(
            Event::AppDetails {
                key,
                package,
                result,
            },
            None,
        );
    });
}

pub fn backup_app(jobs: &Jobs, key: DeviceKey, dev: Device, package: String, into: PathBuf) {
    jobs.spawn("backup", move |jobs| {
        let r = packages::backup(&dev, &package, &into, &Cancel::new(), &mut |_| {})
            .map(|d| format!("saved to {}", d.display()))
            .map_err(s);
        done(jobs, key, Pane::Apps, format!("Back up {package}"), r);
    });
}

/// Whether the phone gives root (su may ask on the phone).
pub fn detect_root(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("root", move |jobs| {
        let r = packages::detect_root(&dev)
            .map(|r| match r {
                packages::Root::Adbd => "adbd runs as root (a userdebug build)".to_owned(),
                packages::Root::Su => "su gives root".to_owned(),
                packages::Root::No => "no root".to_owned(),
            })
            .map_err(s);
        done(jobs, key, Pane::Info, "Root".into(), r);
    });
}

// --- P5: the network over ADB ---

pub struct NetworkRead {
    pub sockets: Vec<buddy_device::net::Socket>,
    /// uid -> apps (read again only when asked for).
    pub names: Option<std::collections::HashMap<u32, Vec<String>>>,
    pub overview: Option<buddy_device::net::Overview>,
}

impl std::fmt::Debug for NetworkRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NetworkRead({} sockets)", self.sockets.len())
    }
}

pub fn network(jobs: &Jobs, key: DeviceKey, dev: Device, with_names: bool) {
    jobs.spawn("network", move |jobs| {
        let result = buddy_device::net::sockets(&dev)
            .map_err(s)
            .map(|sockets| NetworkRead {
                sockets,
                names: with_names
                    .then(|| {
                        packages::list(&dev, &Cancel::new())
                            .ok()
                            .map(|p| buddy_device::net::uid_names(&p))
                    })
                    .flatten(),
                overview: with_names
                    .then(|| buddy_device::net::overview(&dev).ok())
                    .flatten(),
            });
        jobs.send(Event::Network { key, result }, None);
    });
}

// --- P6: certificates ---

#[derive(Debug)]
pub enum CertsEvent {
    System(Result<(String, Vec<buddy_cert::android::Entry>), String>),
    User(Result<Vec<buddy_cert::android::Entry>, String>),
    File(Result<(Vec<u8>, buddy_cert::Cert), String>),
}

fn certs_send(jobs: &Jobs, key: DeviceKey, ev: CertsEvent) {
    jobs.send(Event::Certs { key, ev }, None);
}

pub fn certs_system(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("certs", move |jobs| {
        let r = buddy_cert::android::system(&dev, &Cancel::new()).map_err(s);
        certs_send(jobs, key, CertsEvent::System(r));
    });
}

/// The user store (asks su: it may ask on the phone).
pub fn certs_user(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("certs-user", move |jobs| {
        let r = buddy_cert::android::user(&dev).map_err(s);
        certs_send(jobs, key, CertsEvent::User(r));
    });
}

/// A certificate file of this computer, read and parsed here.
pub fn cert_file(jobs: &Jobs, key: DeviceKey, path: PathBuf) {
    jobs.spawn("cert-file", move |jobs| {
        let r = (|| {
            let meta = fs::metadata(&path).map_err(s)?;
            if meta.len() > 1 << 20 {
                return Err("not a certificate file (too large)".to_owned());
            }
            let data = fs::read(&path).map_err(s)?;
            let der = buddy_cert::pem::certificates(&data)
                .into_iter()
                .next()
                .ok_or("no certificate in the file")?;
            let c = buddy_cert::parse(&der)?;
            Ok((der, c))
        })();
        certs_send(jobs, key, CertsEvent::File(r));
    });
}

pub fn cert_offer_install(jobs: &Jobs, key: DeviceKey, dev: Device, der: Vec<u8>, name: String) {
    jobs.spawn("cert-install", move |jobs| {
        let r = buddy_cert::android::offer_user_install(&dev, &der, &name)
            .map(|p| format!("copied to {p}; Settings is open on the phone: Encryption & credentials → Install a certificate → CA certificate → pick the file"))
            .map_err(s);
        done(jobs, key, Pane::Certs, "Add a user CA".into(), r);
    });
}

pub fn cert_open_trusted(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("cert-remove", move |jobs| {
        let r = buddy_cert::android::open_trusted_credentials(&dev)
            .map(|_| "Settings → Trusted credentials is open on the phone: the User tab, the certificate, Remove".to_owned())
            .map_err(s);
        done(jobs, key, Pane::Certs, "Remove a user CA".into(), r);
    });
}

/// Opens a folder in the system's file manager (the log folder).
pub fn open_folder(jobs: &Jobs, dir: PathBuf) {
    jobs.spawn("open-folder", move |_| {
        let _ = std::fs::create_dir_all(&dir);
        let program = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        match crate::detach::no_window(&mut std::process::Command::new(program))
            .arg(&dir)
            .status()
        {
            Ok(_) => log::debug!("the log folder opened ({program})"),
            Err(e) => log::warn!("the log folder could not be opened with {program}: {e}"),
        }
    });
}

/// Where the companion to install comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum CompanionFrom {
    /// The APK beside the program (found by [`companion_bundle`]).
    Bundled(PathBuf),
    /// Its GitHub release, by its tag (an explicit click).
    Download,
}

/// Looks for the APK beside the program (checked against its pin).
pub fn companion_bundle(jobs: &Jobs) {
    jobs.spawn("companion-bundle", move |jobs| {
        let found = crate::companion_get::bundled();
        log::info!(
            "companion: {}",
            if found.is_some() {
                "the release's APK is beside the program"
            } else {
                "no APK beside the program"
            }
        );
        jobs.send(Event::CompanionBundle(found), None);
    });
}

/// Installs the companion on a phone: its bytes read once (or
/// downloaded), checked against the pinned SHA-256 before anything
/// touches the phone, and those very bytes streamed to it from memory
/// (`pm install -r`, never a downgrade) - no copy file between the check
/// and the phone, none shared by two installs at once (review 8, N8-L4).
pub fn companion_install(jobs: &Jobs, key: DeviceKey, dev: Device, from: CompanionFrom) {
    jobs.spawn("companion-install", move |jobs| {
        use crate::companion_get as get;
        use buddy_companion::setup::NEEDED_RELEASE;
        let r = (|| -> Result<String, String> {
            // (the link's question first: nothing is read, downloaded or
            // pushed over a connection that is not accepted - review net-9
            // R9-4)
            if !crate::linkgate::private_adb_ok(&dev.t.serial) {
                return Err(crate::linkgate::INSTALL_REFUSED.to_owned());
            }
            // never over a newer companion (one a companion update put on,
            // verified by its signed SHA256SUMS): no downgrade, no "repair" -
            // asked before anything is read or downloaded
            let carried = crate::update::Version::parse(NEEDED_RELEASE)
                .ok_or("the carried companion's version is not understood")?;
            // (a phone that can't be read here: Android's own check - no
            // `-d` - still refuses a downgrade)
            let phone = crate::companion_update::read_phone(&dev, false, &Cancel::new())
                .unwrap_or_else(|e| {
                    log::info!("companion: the installed companion is not read first: {e}");
                    None
                });
            if let Some(why) = crate::companion_update::carried_refused(phone.as_ref(), carried) {
                return Err(why);
            }
            let bytes = match &from {
                CompanionFrom::Bundled(p) => {
                    get::read_apk(p, get::READ_TIMEOUT)?.ok_or("the APK file is gone")?
                }
                CompanionFrom::Download => get::download_release()?.bytes,
            };
            get::verify(&bytes, NEEDED_RELEASE)?;
            let opts = packages::InstallOptions {
                replace: true,
                downgrade: false,
                grant: false,
            };
            packages::install_bytes(&dev, &bytes, opts, &Cancel::new(), &mut |_, _| {})
                .map_err(s)?;
            // (what is on the phone now is the pinned APK, signed by the
            // pinned certificate - or it is refused with the next step)
            crate::companion_update::verify_installed(
                &dev,
                &get::sha256(&bytes),
                &crate::companion_update::pinned_cert(),
                &Cancel::new(),
            )?;
            log::info!("companion: release {NEEDED_RELEASE} installed");
            Ok(format!("the companion {NEEDED_RELEASE} is installed"))
        })();
        if let Err(e) = &r {
            log::warn!("companion: not installed: {e}");
        }
        jobs.send(Event::CompanionInstalled { key, result: r }, None);
    });
}
