//! Storage: every volume's totals (`df`), the largest folders and files
//! of a folder (`du` and `find` on a worker, streamed, bounded and
//! cancellable), the system's own per-app sizes and categories (`dumpsys
//! diskstats`, Android 8 and later), and freeing caches - every app's
//! (`pm trim-caches`) or, on Android 14 and later, one app's (`pm clear
//! --cache-only`, used only where `pm help` names that option: on older
//! versions `pm clear` would take the option for nothing and clear ALL of
//! the app's data).

use std::time::Duration;

use buddy_adb::shell::StreamKind;
use buddy_adb::text::clean_line;
use buddy_adb::{AdbError, Cancel, Ctl, Result};

use super::grouped;
use crate::{Cmd, Device, SHORT};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VolKind {
    /// /data: apps and their data.
    Data,
    /// The shared storage (/storage/emulated: on /data's space).
    Shared,
    /// An SD card or USB stick.
    Removable,
    System,
    Cache,
    Other,
}

impl VolKind {
    pub fn label(self) -> &'static str {
        match self {
            VolKind::Data => "apps and data",
            VolKind::Shared => "shared storage",
            VolKind::Removable => "SD card / USB",
            VolKind::System => "system (read-only)",
            VolKind::Cache => "cache",
            VolKind::Other => "other",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub fs: String,
    pub mount: String,
    pub total_kib: u64,
    pub used_kib: u64,
    pub free_kib: u64,
    pub kind: VolKind,
}

impl Volume {
    /// Shown by default (the user's own volumes and the system's, no
    /// tmpfs, apex or loop images).
    pub fn interesting(&self) -> bool {
        self.kind != VolKind::Other && self.total_kib > 0 && self.fs != "tmpfs"
    }
}

fn kind_of(mount: &str) -> VolKind {
    let removable = |m: &str| {
        m.strip_prefix("/storage/")
            .is_some_and(|r| r.len() == 9 && r.as_bytes()[4] == b'-')
            || m.starts_with("/mnt/media_rw/")
    };
    match mount {
        "/data" => VolKind::Data,
        m if m == "/storage/emulated" || m.starts_with("/storage/emulated/") => VolKind::Shared,
        m if removable(m) => VolKind::Removable,
        "/" | "/system" | "/vendor" | "/product" | "/odm" | "/system_ext" => VolKind::System,
        "/cache" => VolKind::Cache,
        _ => VolKind::Other,
    }
}

/// `df -k` (toybox: `Filesystem 1K-blocks Used Available Use% Mounted
/// on`) or Android 5's toolbox `df` (`Filesystem Size Used Free Blksize`,
/// the mount point first and sizes like `12.5G`).
pub fn parse_df(text: &str) -> Vec<Volume> {
    let mut lines = text.lines();
    let Some(head) = lines.find(|l| l.starts_with("Filesystem")) else {
        return Vec::new();
    };
    let toolbox = head.contains("Blksize");
    let mut out = Vec::new();
    let mut carry: Option<String> = None;
    for l in lines.take(2000) {
        let mut w: Vec<String> = l.split_whitespace().map(str::to_owned).collect();
        // (a long name alone on its line, the numbers on the next)
        if w.len() == 1 && !toolbox {
            carry = w.pop();
            continue;
        }
        if let Some(c) = carry.take() {
            w.insert(0, c);
        }
        let w: Vec<&str> = w.iter().map(String::as_str).collect();
        if toolbox {
            if w.len() < 4 {
                continue;
            }
            let (Some(t), Some(u), Some(f)) = (
                crate::info::df_kib(w[1]),
                crate::info::df_kib(w[2]),
                crate::info::df_kib(w[3]),
            ) else {
                continue;
            };
            out.push(Volume {
                fs: clean_line(w[0], 80),
                mount: clean_line(w[0], 200),
                total_kib: t,
                used_kib: u,
                free_kib: f,
                kind: kind_of(w[0]),
            });
        } else {
            if w.len() < 6 {
                continue;
            }
            let (Ok(t), Ok(u), Ok(f)) = (
                w[1].parse::<u64>(),
                w[2].parse::<u64>(),
                w[3].parse::<u64>(),
            ) else {
                continue;
            };
            let mount = w[5..].join(" ");
            out.push(Volume {
                fs: clean_line(w[0], 80),
                kind: kind_of(&mount),
                mount: clean_line(&mount, 200),
                total_kib: t,
                used_kib: u,
                free_kib: f,
            });
        }
    }
    out
}

/// A folder's size, all told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirSize {
    pub path: Vec<u8>,
    pub kib: u64,
    /// Below the scanned folder (0 = the folder itself).
    pub depth: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSize {
    pub path: Vec<u8>,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanOptions {
    pub root: Vec<u8>,
    /// How deep folders are listed (1..=6; their sizes count everything
    /// below at any depth).
    pub depth: u8,
    /// Files above this are listed (KiB).
    pub big_kib: u64,
}

/// The most folder lines taken from one scan, and files kept.
pub const MAX_DIRS: usize = 100_000;
pub const MAX_FILES: usize = 200;
/// A scan stops when the phone says nothing for this long.
pub const SCAN_STALL: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub root: Vec<u8>,
    pub dirs: Vec<DirSize>,
    /// The largest files, largest first.
    pub files: Vec<FileSize>,
    /// Folders the shell user may not read.
    pub denied: usize,
    /// Stopped at [`MAX_DIRS`].
    pub truncated: bool,
    /// Why there is no file list (no `find` or `stat -c` on this phone).
    pub files_note: Option<String>,
}

/// `a//b/` as `a/b`.
pub fn clean_path(p: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(p.len());
    for &c in p {
        if c == b'/' && out.last() == Some(&b'/') {
            continue;
        }
        out.push(c);
    }
    while out.len() > 1 && out.last() == Some(&b'/') {
        out.pop();
    }
    out
}

/// One `du -k` line: `size<TAB>path`.
pub fn parse_du_line(line: &[u8]) -> Option<(u64, Vec<u8>)> {
    let i = line.iter().position(|&c| c == b'\t' || c == b' ')?;
    let size: u64 = std::str::from_utf8(&line[..i]).ok()?.parse().ok()?;
    let path = &line[i + 1..];
    let path = path.strip_suffix(b"\r").unwrap_or(path);
    if path.first() != Some(&b'/') {
        return None;
    }
    Some((size, clean_path(path)))
}

/// One `stat -c '%s %n'` line.
pub fn parse_stat_line(line: &[u8]) -> Option<(u64, Vec<u8>)> {
    let i = line.iter().position(|&c| c == b' ')?;
    let size: u64 = std::str::from_utf8(&line[..i]).ok()?.parse().ok()?;
    let path = &line[i + 1..];
    (path.first() == Some(&b'/')).then(|| (size, clean_path(path)))
}

/// Depth of `path` below `root` (None when not below it).
fn depth_below(root: &[u8], path: &[u8]) -> Option<u8> {
    if path == root {
        return Some(0);
    }
    let rest = path.strip_prefix(root)?;
    let rest = if root == b"/" {
        rest
    } else {
        rest.strip_prefix(b"/")?
    };
    Some((rest.iter().filter(|&&c| c == b'/').count() + 1).min(255) as u8)
}

/// Streams a command's output a line at a time; false from `line` stops
/// it. Lines on stderr go to `err`.
fn stream_lines(
    dev: &Device,
    cmd: &Cmd,
    ctl: &Ctl,
    line: &mut dyn FnMut(&[u8]) -> bool,
    err: &mut dyn FnMut(&[u8]),
) -> Result<i32> {
    if dev.cost(cmd) > dev.max_cmd() {
        return Err(AdbError::Refused(
            "the folder's name is too long for this phone".into(),
        ));
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut ebuf: Vec<u8> = Vec::new();
    let mut go = true;
    let r = buddy_adb::shell::run_streaming(
        &dev.adb,
        &dev.t,
        &dev.features,
        cmd.bytes(),
        ctl,
        &mut |kind, data| {
            let b = match kind {
                StreamKind::Stdout => &mut buf,
                StreamKind::Stderr => &mut ebuf,
            };
            b.extend_from_slice(data);
            while let Some(i) = b.iter().position(|&c| c == b'\n') {
                let l: Vec<u8> = b.drain(..=i).collect();
                let l = &l[..l.len() - 1];
                match kind {
                    StreamKind::Stdout => {
                        if !line(l) {
                            go = false;
                            return false;
                        }
                    }
                    StreamKind::Stderr => err(l),
                }
            }
            // (a line longer than any path: dropped)
            if b.len() > 64 * 1024 {
                b.clear();
            }
            true
        },
    );
    if go && !buf.is_empty() {
        line(&buf);
    }
    r
}

/// The largest folders below `opts.root` to `opts.depth` (`du`), then its
/// largest files (`find` with `stat -c`). `progress` hears the number of
/// folders so far now and then. Cancelled at once by `cancel`.
pub fn scan(
    dev: &Device,
    opts: &ScanOptions,
    cancel: &Cancel,
    progress: &mut dyn FnMut(usize),
) -> Result<Scan> {
    let root = clean_path(&opts.root);
    if root.first() != Some(&b'/') {
        return Err(AdbError::Refused(
            "a folder on the phone starts with /".into(),
        ));
    }
    let depth = opts.depth.clamp(1, 6);
    // (a trailing / follows a link: /sdcard is one)
    let mut arg = root.clone();
    if arg != b"/" {
        arg.push(b'/');
    }
    let ctl = Ctl::stall(SCAN_STALL).with_cancel(cancel);
    let mut s = Scan {
        root: root.clone(),
        ..Scan::default()
    };
    let du = Cmd::new("du")
        .lit("-x")
        .lit("-k")
        .lit("-d")
        .arg(&depth.to_string())?
        .lit("--")
        .path(&arg)?;
    let mut n = 0usize;
    let mut last = std::time::Instant::now();
    let mut stopped = false;
    let mut denied = 0usize;
    let r = stream_lines(
        dev,
        &du,
        &ctl,
        &mut |l| {
            if let Some((kib, p)) = parse_du_line(l)
                && let Some(d) = depth_below(&root, &p)
            {
                s.dirs.push(DirSize {
                    path: p,
                    kib,
                    depth: d,
                });
                n += 1;
                if last.elapsed() > Duration::from_millis(300) {
                    progress(n);
                    last = std::time::Instant::now();
                }
                if n >= MAX_DIRS {
                    stopped = true;
                    return false;
                }
            }
            true
        },
        &mut |e| {
            if e.windows(17).any(|w| w == b"Permission denied") {
                denied += 1;
            }
        },
    );
    if cancel.is_cancelled() {
        return Err(AdbError::Cancelled);
    }
    s.denied = denied;
    s.truncated = stopped;
    match r {
        Ok(_) => {}
        // (stopped by us: what came is kept)
        Err(_) if stopped => {}
        Err(e) => return Err(e),
    }
    if s.dirs.is_empty() {
        return Err(AdbError::Fail(
            "du listed nothing (no such folder, or none the shell user may read)".into(),
        ));
    }
    s.dirs
        .sort_by(|a, b| b.kib.cmp(&a.kib).then(a.path.cmp(&b.path)));
    progress(n);
    // the largest files
    let find = Cmd::new("find")
        .path(&arg)?
        .lit("-xdev")
        .lit("-type")
        .lit("f")
        .lit("-size")
        .arg(&format!("+{}k", opts.big_kib.max(1)))?
        .lit("-exec")
        .lit("stat")
        .lit("-c")
        .lit("%s %n")
        .lit("{}")
        .lit("+");
    let mut files: Vec<FileSize> = Vec::new();
    let mut seen = 0usize;
    let mut bad = 0usize;
    let r = stream_lines(
        dev,
        &find,
        &ctl,
        &mut |l| {
            match parse_stat_line(l) {
                Some((bytes, path)) => {
                    files.push(FileSize { path, bytes });
                    seen += 1;
                    if files.len() >= MAX_FILES * 4 {
                        files.sort_by_key(|f| std::cmp::Reverse(f.bytes));
                        files.truncate(MAX_FILES);
                    }
                }
                None => bad += 1,
            }
            seen < MAX_DIRS
        },
        &mut |_| {},
    );
    if cancel.is_cancelled() {
        return Err(AdbError::Cancelled);
    }
    files.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
    files.truncate(MAX_FILES);
    s.files = files;
    if s.files.is_empty() {
        match r {
            Ok(st) if st != 0 && bad == 0 && seen == 0 => {
                s.files_note = Some("this phone's find or stat -c could not list files (Android 5 and older have neither)".into());
            }
            Err(e) => s.files_note = Some(format!("the file list failed: {e}")),
            _ => {}
        }
    }
    Ok(s)
}

/// What `dumpsys diskstats` says (the system computes these about once
/// a day while charging - they can be that old).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskStats {
    /// /data: (free, total) KiB.
    pub data: Option<(u64, u64)>,
    /// (category, bytes): Apps, App data, App cache, Photos, Videos,
    /// Audio, Downloads, System, Other.
    pub categories: Vec<(&'static str, u64)>,
    pub apps: Vec<AppSize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppSize {
    pub package: String,
    pub app: u64,
    pub data: u64,
    pub cache: u64,
}

impl AppSize {
    pub fn total(&self) -> u64 {
        self.app
            .saturating_add(self.data)
            .saturating_add(self.cache)
    }
}

/// The groups of the breakdown: media, apps, system, other.
pub fn groups(cats: &[(&'static str, u64)]) -> Vec<(&'static str, u64)> {
    let sum = |names: &[&str]| -> u64 {
        cats.iter()
            .filter(|(n, _)| names.contains(n))
            .map(|(_, v)| *v)
            .sum()
    };
    let g = [
        ("Media", sum(&["Photos", "Videos", "Audio", "Downloads"])),
        ("Apps", sum(&["Apps", "App data", "App cache"])),
        ("System", sum(&["System"])),
        ("Other", sum(&["Other"])),
    ];
    g.into_iter().filter(|(_, v)| *v > 0).collect()
}

const CATEGORIES: &[(&str, &str)] = &[
    ("App Size", "Apps"),
    ("App Data Size", "App data"),
    ("App Cache Size", "App cache"),
    ("Photos Size", "Photos"),
    ("Videos Size", "Videos"),
    ("Audio Size", "Audio"),
    ("Downloads Size", "Downloads"),
    ("System Size", "System"),
    ("Other Size", "Other"),
];

/// The most apps taken.
pub const MAX_APPS: usize = 10_000;

/// `["a","b"]` or `[1,2]` as words.
fn array(v: &str) -> Vec<String> {
    let v = v.trim();
    let Some(inner) = v.strip_prefix('[').and_then(|v| v.strip_suffix(']')) else {
        return Vec::new();
    };
    inner
        .split(',')
        .take(MAX_APPS)
        .map(|x| x.trim().trim_matches('"').to_owned())
        .collect()
}

pub fn parse_diskstats(text: &str) -> DiskStats {
    let mut d = DiskStats::default();
    let mut names = Vec::new();
    let (mut app, mut data, mut cache) = (Vec::new(), Vec::new(), Vec::new());
    for line in text.lines().take(10_000) {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = k.trim();
        if k == "Data-Free" {
            // "53916980K / 115282340K total = 46% free"
            let mut w = v.split_whitespace();
            let free = w.next().and_then(|x| grouped(x.trim_end_matches('K')));
            let total = w.nth(1).and_then(|x| grouped(x.trim_end_matches('K')));
            if let (Some(f), Some(t)) = (free, total)
                && f >= 0
                && t > 0
            {
                d.data = Some((f as u64, t as u64));
            }
        } else if let Some((_, name)) = CATEGORIES.iter().find(|(key, _)| *key == k) {
            if let Some(b) = grouped(v).filter(|&b| b >= 0) {
                d.categories.push((name, b as u64));
            }
        } else if k == "Package Names" {
            names = array(v);
        } else if k == "App Sizes" {
            app = array(v);
        } else if k == "App Data Sizes" {
            data = array(v);
        } else if k == "Cache Sizes" {
            cache = array(v);
        }
    }
    let num = |a: &[String], i: usize| a.get(i).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    for (i, n) in names.iter().enumerate() {
        if !crate::cmd::is_package(n) {
            continue;
        }
        d.apps.push(AppSize {
            package: n.clone(),
            app: num(&app, i),
            data: num(&data, i),
            cache: num(&cache, i),
        });
    }
    d.apps
        .sort_by(|a, b| b.total().cmp(&a.total()).then(a.package.cmp(&b.package)));
    d
}

pub fn diskstats(dev: &Device) -> Result<DiskStats> {
    let out = super::run_capped(
        dev,
        &Cmd::new("dumpsys").lit("diskstats").quiet(),
        &Ctl::timeout(Duration::from_secs(30)),
        8 * 1024 * 1024,
    )?;
    Ok(parse_diskstats(&out.stdout_text()))
}

/// Whether this phone's `pm clear` has `--cache-only` (Android 14 and
/// later): read from `pm help` - never guessed from the version, since
/// an older `pm clear` ignores an option it does not know and clears all
/// of the app's data.
pub fn per_app_cache_supported(dev: &Device) -> Result<bool> {
    let o = dev.run(&Cmd::new("pm").lit("help"), &Ctl::timeout(SHORT))?;
    let all = format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    Ok(all
        .lines()
        .any(|l| l.trim_start().starts_with("clear ") && l.contains("--cache-only")))
}

/// One app's cache cleared (Android 14+, see [`per_app_cache_supported`]).
pub fn clear_app_cache(dev: &Device, package: &str) -> Result<String> {
    let package = crate::cmd::package(package)?;
    if !per_app_cache_supported(dev)? {
        return Err(AdbError::Refused(
            "this Android has no way to clear only an app's cache over ADB (pm clear --cache-only came with Android 14): use \"Free all caches\" or the app's storage page on the phone".into(),
        ));
    }
    let o = dev.run(
        &Cmd::new("pm")
            .lit("clear")
            .lit("--cache-only")
            .arg(package)?,
        &Ctl::timeout(Duration::from_secs(60)),
    )?;
    let t = o.stdout_text();
    if o.status == 0 && t.lines().any(|l| l.trim() == "Success") {
        Ok("cache cleared".into())
    } else {
        Err(AdbError::Fail(clean_line(
            format!("{} {}", t.trim(), String::from_utf8_lossy(&o.stderr).trim()).trim(),
            200,
        )))
    }
}

/// /data's free KiB (`df -k /data`).
pub fn data_free(dev: &Device) -> Option<u64> {
    let t = dev.text(&Cmd::new("df").lit("-k").lit("/data")).ok()?;
    parse_df(&t)
        .into_iter()
        .find(|v| v.mount == "/data")
        .map(|v| v.free_kib)
}

/// Every app's cache freed as far as Android will (`pm trim-caches` with
/// more free space asked than the phone has); /data's free space before
/// and after said.
pub fn trim_caches(dev: &Device) -> Result<String> {
    let before = data_free(dev);
    let o = dev.run(
        &Cmd::new("pm").lit("trim-caches").lit("999G"),
        &Ctl::timeout(Duration::from_secs(180)),
    )?;
    let t = format!(
        "{} {}",
        o.stdout_text().trim(),
        String::from_utf8_lossy(&o.stderr).trim()
    );
    if o.status != 0 || t.contains("Error") || t.contains("Exception") {
        return Err(AdbError::Fail(clean_line(t.trim(), 200)));
    }
    let after = data_free(dev);
    Ok(match (before, after) {
        (Some(b), Some(a)) if a >= b => format!(
            "caches freed: {} more free on /data",
            crate::info::human_kib(a - b)
        ),
        _ => "caches freed".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toybox_df() {
        let v = parse_df(
            "Filesystem     1K-blocks     Used Available Use% Mounted on\n/dev/block/dm-6    5683028  5664916     1728  100% /\ntmpfs              3863268     1404   3861864   1% /dev\n/dev/block/dm-48 115282340 61234560 53916980  54% /data\n/dev/fuse      115282340 61234560 53916980  54% /storage/emulated\n/dev/fuse  62498048 20832682  41665366  34% /storage/1234-ABCD\n/dev/block/loop12 232 232 0 100% /apex/com.android.tzdata@1\n/dev/block/very/long/name\n          1000 500 500 50% /cache\n",
        );
        assert_eq!(v.len(), 7);
        assert_eq!(v[2].kind, VolKind::Data);
        assert_eq!(v[2].free_kib, 53_916_980);
        assert_eq!(v[3].kind, VolKind::Shared);
        assert_eq!(v[4].kind, VolKind::Removable);
        assert_eq!(v[0].kind, VolKind::System);
        assert!(!v[1].interesting());
        assert!(!v[5].interesting());
        assert_eq!(v[6].mount, "/cache");
        assert_eq!(v[6].fs, "/dev/block/very/long/name");
    }

    #[test]
    fn toolbox_df() {
        let v = parse_df(
            "Filesystem               Size     Used     Free   Blksize\n/dev                   925.6M    64.0K   925.5M   4096\n/data                   12.5G     3.2G     9.3G   4096\n/mnt/media_rw/sdcard1    29.7G    10.1G    19.6G   32768\n",
        );
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].kind, VolKind::Data);
        assert_eq!(v[1].total_kib, 13_107_200);
        assert_eq!(v[2].kind, VolKind::Removable);
        assert!(parse_df("df: not found\n").is_empty());
    }

    #[test]
    fn du_lines() {
        assert_eq!(
            parse_du_line(b"3076\t/sdcard//DCIM"),
            Some((3076, b"/sdcard/DCIM".to_vec()))
        );
        assert_eq!(
            parse_du_line(b"12\t/sdcard/a b\tc"),
            Some((12, b"/sdcard/a b\tc".to_vec()))
        );
        assert_eq!(parse_du_line(b"du: /x: Permission denied"), None);
        assert_eq!(parse_du_line(b"12\trelative"), None);
        assert_eq!(
            parse_stat_line(b"3145728 /sdcard/DCIM/a b.mp4"),
            Some((3_145_728, b"/sdcard/DCIM/a b.mp4".to_vec()))
        );
        assert_eq!(depth_below(b"/sdcard", b"/sdcard"), Some(0));
        assert_eq!(depth_below(b"/sdcard", b"/sdcard/DCIM/Camera"), Some(2));
        assert_eq!(depth_below(b"/sdcard", b"/sdcardx"), None);
        assert_eq!(depth_below(b"/", b"/data"), Some(1));
        assert_eq!(clean_path(b"/a//b/"), b"/a/b");
        assert_eq!(clean_path(b"/"), b"/");
    }

    #[test]
    fn diskstats_modern_old_and_odd() {
        let d = parse_diskstats(
            "Data-Free: 53916980K / 115282340K total = 46% free\nApp Size: 100\nApp Data Size: 50\nApp Cache Size: 25\nPhotos Size: 1000\nVideos Size: 2000\nSystem Size: 300\nOther Size: 7\nPackage Names: [\"com.a.b\",\"bad name\",\"org.c.d\"]\nApp Sizes: [10,20,30]\nApp Data Sizes: [1,2,3]\nCache Sizes: [5,6]\n",
        );
        assert_eq!(d.data, Some((53_916_980, 115_282_340)));
        assert_eq!(d.categories.len(), 7);
        let g = groups(&d.categories);
        assert_eq!(g[0], ("Media", 3000));
        assert_eq!(g[1], ("Apps", 175));
        assert_eq!(d.apps.len(), 2);
        assert_eq!(d.apps[0].package, "org.c.d");
        // (a missing cache size counts 0)
        assert_eq!(d.apps[0].cache, 0);
        assert_eq!(d.apps[1].cache, 5);
        // Android 7: no categories, no apps
        let d = parse_diskstats("Data-Free: 9123456K / 25000000K total = 36% free\n");
        assert!(d.categories.is_empty() && d.apps.is_empty());
        assert!(d.data.is_some());
        let d = parse_diskstats("garbage\nApp Sizes: nope\n");
        assert_eq!(d, DiskStats::default());
    }
}
