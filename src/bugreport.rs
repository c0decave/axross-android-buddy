//! One-click bug report (the Tools tab): `bugreportz -p` on the phone -
//! what `adb bugreport <file.zip>` runs - its progress protocol read as it
//! comes (`BEGIN:<path>`, `PROGRESS:<done>/<total>`, then `OK:<path>` or
//! `FAIL:<why>`), the ZIP then pulled to a folder on this computer, written
//! 0600 under a part name and renamed when whole and checked (a ZIP, the
//! phone's size). Android 7 and newer (bugreportz).
//!
//! **Privacy.** A bug report holds personal data: the system log, the
//! accounts' names, the phone's location history, Wi-Fi networks, installed
//! apps, notifications, sometimes messages' text in apps' logs. buddy never
//! uploads it anywhere, never logs its content or path, and keeps it only
//! where the user chose. The phone's own copy (dumpstate keeps the last
//! ones in the shell's bug report folder) is deleted after the pull when
//! the user chose so (on by default).
//!
//! **Cancel** ends the run on this computer at once: the stream is closed
//! (bugreportz ends with it), a partial file is removed. Android's
//! dumpstate may still finish the report in the background and keep it in
//! its folder - only the shell and the system can read it there - so the
//! cancel also deletes a report it knew the path of, when the user chose
//! to delete the phone's copy.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Ctl, shell::StreamKind};
use buddy_device::{Cmd, Device};

/// The oldest Android with bugreportz (7.0).
pub const MIN_SDK: u32 = 24;
/// What a report usually is, when the phone has no earlier one to tell.
pub const TYPICAL: (u64, u64) = (10 << 20, 40 << 20);
/// The largest report pulled (a phone's full one is far below).
pub const MAX_ZIP: u64 = 2 << 30;
/// The longest the phone may stay silent while it gathers (dumpstate's
/// slow sections say nothing for minutes on old phones).
pub const SILENCE: Duration = Duration::from_secs(300);

/// One line of bugreportz's progress protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Begin(String),
    Progress(u64, u64),
    Ok(String),
    Fail(String),
    Other,
}

pub fn parse_line(l: &str) -> Line {
    let l = l.trim();
    if let Some(p) = l.strip_prefix("BEGIN:") {
        Line::Begin(p.to_owned())
    } else if let Some(p) = l.strip_prefix("OK:") {
        Line::Ok(p.to_owned())
    } else if let Some(p) = l.strip_prefix("FAIL:") {
        Line::Fail(buddy_adb::text::clean_line(p, 200))
    } else if let Some(p) = l.strip_prefix("PROGRESS:") {
        match p.split_once('/') {
            Some((a, b)) => match (a.trim().parse(), b.trim().parse()) {
                (Ok(a), Ok(b)) => Line::Progress(a, b),
                _ => Line::Other,
            },
            None => Line::Other,
        }
    } else {
        Line::Other
    }
}

/// A path on the phone buddy pulls and deletes: a ZIP in the shell's bug
/// report folder, nothing else.
pub fn phone_path_ok(p: &str) -> bool {
    let dirs = [
        "/bugreports/",
        "/data/user_de/0/com.android.shell/files/bugreports/",
        "/data/data/com.android.shell/files/bugreports/",
    ];
    dirs.iter().any(|d| {
        p.strip_prefix(d).is_some_and(|name| {
            name.ends_with(".zip")
                && !name.contains('/')
                && !name.contains("..")
                && name.len() < 200
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
        })
    })
}

/// What the run tells the window.
#[derive(Clone, Debug, PartialEq)]
pub enum BugEvent {
    /// The size estimate: (low, high) bytes and where it came from.
    Estimate(Result<(u64, u64, String), String>),
    /// The phone gathers: done of total (bugreportz's numbers).
    Gathering(u64, u64),
    /// The ZIP comes over: bytes of the phone's size.
    Pulling(u64, u64),
    /// Saved here (and the phone's copy deleted, or why not).
    Done {
        path: PathBuf,
        size: u64,
        note: Option<String>,
    },
    Failed(String),
    Cancelled(String),
}

/// The size of the phone's earlier reports in `ls -l` of its folder: the
/// newest's size.
pub fn parse_ls_sizes(out: &str) -> Vec<u64> {
    out.lines()
        .filter(|l| l.trim_end().ends_with(".zip"))
        .filter_map(|l| {
            let cols: Vec<&str> = l.split_whitespace().collect();
            // perms links owner group size date time name
            cols.get(4).and_then(|s| s.parse().ok())
        })
        .collect()
}

/// The estimate: from the phone's earlier reports, else the usual range.
// gui-worker: the estimate's job
pub fn estimate(dev: &Device) -> Result<(u64, u64, String), String> {
    let sdk: u32 = crate::switches::sdk(dev)?;
    if sdk < MIN_SDK {
        return Err(format!(
            "bug reports as a ZIP need Android 7 or newer (this phone: API {sdk})"
        ));
    }
    let out = dev
        .run(
            &Cmd::new("ls").lit("-l").lit("/bugreports/"),
            &Ctl::timeout(buddy_device::SHORT),
        )
        .map(|o| o.stdout_text())
        .unwrap_or_default();
    let sizes = parse_ls_sizes(&out);
    Ok(match sizes.iter().max() {
        Some(&m) if m > 0 => (
            m * 8 / 10,
            m * 13 / 10,
            "from this phone's earlier reports".into(),
        ),
        _ => (TYPICAL.0, TYPICAL.1, "what a report usually is".into()),
    })
}

/// Part files of this program's bug reports (`.bugreport-….zip.part`)
/// older than `age` in `dir`, removed: what a quit or a crash left
/// mid-pull (review 020-robustness I3). Only regular files of that form;
/// how many went.
// gui-worker: the bug report's job
pub fn sweep_parts(dir: &Path, age: std::time::Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut gone = 0;
    for e in entries.flatten().take(100_000) {
        let name = e.file_name();
        let Some(n) = name.to_str() else { continue };
        if !(n.starts_with(".bugreport-") && n.ends_with(".zip.part")) {
            continue;
        }
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        let old = m
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a >= age);
        if m.file_type().is_file() && old && std::fs::remove_file(e.path()).is_ok() {
            gone += 1;
        }
    }
    gone
}

/// A free name in `dir` for the report: `<stem>.zip`, `<stem>-1.zip`, ...
// gui-worker: the bug report's job
fn create_target(dir: &Path, stem: &str) -> Result<(PathBuf, PathBuf, std::fs::File), String> {
    let meta = std::fs::metadata(dir).map_err(|e| format!("the folder {}: {e}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    // (an earlier run's leftovers out first)
    let swept = sweep_parts(dir, std::time::Duration::from_secs(3600));
    if swept > 0 {
        log::info!("bug report: {swept} part files of earlier runs removed");
    }
    for n in 0..1000 {
        let name = if n == 0 {
            format!("{stem}.zip")
        } else {
            format!("{stem}-{n}.zip")
        };
        let target = dir.join(&name);
        if std::fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        let part = dir.join(format!(".{name}.part"));
        match crate::ops::private_create_new(&part) {
            Ok(f) => return Ok((target, part, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("the folder {}: {e}", dir.display())),
        }
    }
    Err("no free file name in the folder".into())
}

/// What a run is given.
#[derive(Clone, Debug)]
pub struct Params {
    pub dir: PathBuf,
    /// The file's name without .zip (the phone's hashed serial and the time).
    pub stem: String,
    pub delete_phone_copy: bool,
}

/// A run: gathers, pulls, saves. Events through `tell`; the cancel ends it
/// at once.
// gui-worker: the bug report's job
pub fn run(dev: &Device, p: &Params, cancel: &Cancel, tell: &mut dyn FnMut(BugEvent)) {
    match run_inner(dev, p, cancel, tell) {
        Ok(ev) => tell(ev),
        Err(_) if cancel.is_cancelled() => {}
        Err(e) => tell(BugEvent::Failed(e)),
    }
}

// gui-worker: the bug report's job
fn run_inner(
    dev: &Device,
    p: &Params,
    cancel: &Cancel,
    tell: &mut dyn FnMut(BugEvent),
) -> Result<BugEvent, String> {
    let sdk = crate::switches::sdk(dev)?;
    if sdk < MIN_SDK {
        return Err(format!(
            "bug reports as a ZIP need Android 7 or newer (this phone: API {sdk})"
        ));
    }
    // the folder first: a report gathered for minutes and then not
    // writable would be lost
    let (target, part, mut file) = create_target(&p.dir, &p.stem)?;
    let cleanup = |part: &Path| {
        let _ = std::fs::remove_file(part);
    };
    // gather
    let mut begin: Option<String> = None;
    let mut result: Option<Result<String, String>> = None;
    let mut line = Vec::new();
    let mut last_tell = Instant::now() - Duration::from_secs(1);
    let status = buddy_adb::shell::run_streaming(
        &dev.adb,
        &dev.t,
        &dev.features,
        Cmd::new("bugreportz").lit("-p").bytes(),
        &Ctl::stall(SILENCE).with_cancel(cancel),
        &mut |kind, data| {
            if cancel.is_cancelled() {
                return false;
            }
            if kind == StreamKind::Stderr {
                return true;
            }
            for &c in data {
                if c != b'\n' {
                    if line.len() < 4096 {
                        line.push(c);
                    }
                    continue;
                }
                let l = String::from_utf8_lossy(&line).into_owned();
                line.clear();
                match parse_line(&l) {
                    Line::Begin(path) => begin = Some(path),
                    Line::Progress(a, b) => {
                        // (at most ten a second to the window)
                        if last_tell.elapsed() >= Duration::from_millis(100) || a >= b {
                            last_tell = Instant::now();
                            tell(BugEvent::Gathering(a, b));
                        }
                    }
                    Line::Ok(path) => result = Some(Ok(path)),
                    Line::Fail(why) => result = Some(Err(why)),
                    Line::Other => {}
                }
            }
            true
        },
    );
    if cancel.is_cancelled() {
        cleanup(&part);
        let note = cancelled_note(dev, begin.as_deref(), p.delete_phone_copy);
        return Ok(BugEvent::Cancelled(note));
    }
    let path = match (result, status) {
        (Some(Ok(path)), _) => path,
        (Some(Err(why)), _) => {
            cleanup(&part);
            return Err(format!("the phone could not make the report: {why}"));
        }
        (None, Err(e)) => {
            cleanup(&part);
            return Err(format!("the report stopped: {e}"));
        }
        (None, Ok(127)) => {
            cleanup(&part);
            return Err("this phone has no bugreportz (Android 7 or newer needed)".into());
        }
        (None, Ok(code)) => {
            cleanup(&part);
            return Err(format!("bugreportz ended without a report (status {code})"));
        }
    };
    if !phone_path_ok(&path) {
        cleanup(&part);
        return Err("the phone named a report outside its bug report folder: not taken".into());
    }
    // pull
    let pulled = pull(dev, &path, &mut file, cancel, tell);
    drop(file);
    let size = match pulled {
        Ok(n) => n,
        Err(e) => {
            cleanup(&part);
            if cancel.is_cancelled() {
                let note = cancelled_note(dev, Some(&path), p.delete_phone_copy);
                return Ok(BugEvent::Cancelled(note));
            }
            return Err(e);
        }
    };
    if let Err(e) = check_zip(&part) {
        cleanup(&part);
        return Err(e);
    }
    // (the name was free when chosen; another program may have taken it
    // since: never overwritten)
    if std::fs::symlink_metadata(&target).is_ok() {
        cleanup(&part);
        return Err(format!(
            "{} appeared meanwhile: not overwritten",
            target.display()
        ));
    }
    std::fs::rename(&part, &target).map_err(|e| {
        cleanup(&part);
        format!("saving {}: {e}", target.display())
    })?;
    let note = if p.delete_phone_copy {
        delete_on_phone(dev, &path).err()
    } else {
        Some("the phone keeps its copy in its bug report folder".into())
    };
    Ok(BugEvent::Done {
        path: target,
        size,
        note,
    })
}

// gui-worker: the bug report's job
fn pull(
    dev: &Device,
    path: &str,
    file: &mut File,
    cancel: &Cancel,
    tell: &mut dyn FnMut(BugEvent),
) -> Result<u64, String> {
    let ctl = Ctl::stall(Duration::from_secs(30)).with_cancel(cancel);
    let mut sync = buddy_adb::sync::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)
        .map_err(|e| format!("copying the report: {e}"))?;
    let size = match sync.stat(path.as_bytes()) {
        Ok(Some(st)) => st.size,
        Ok(None) => return Err("the phone's report is gone".into()),
        Err(e) => return Err(format!("copying the report: {e}")),
    };
    if size > MAX_ZIP {
        return Err("the report is larger than 2 GiB: not taken".into());
    }
    tell(BugEvent::Pulling(0, size));
    let mut last = Instant::now();
    let mut w = std::io::BufWriter::new(file);
    let got = sync
        .recv(path.as_bytes(), &mut w, &mut |n| {
            if last.elapsed() >= Duration::from_millis(100) {
                last = Instant::now();
                tell(BugEvent::Pulling(n, size));
            }
        })
        .map_err(|e| format!("copying the report: {e}"))?;
    w.flush().map_err(|e| format!("writing the report: {e}"))?;
    let f = w
        .into_inner()
        .map_err(|e| format!("writing the report: {e}"))?;
    f.sync_all()
        .map_err(|e| format!("writing the report: {e}"))?;
    let complete = sync.size_is(size, got);
    sync.quit();
    if !complete {
        return Err(format!(
            "the report came over incomplete ({got} of {size} bytes)"
        ));
    }
    tell(BugEvent::Pulling(got, size));
    Ok(got)
}

/// The file starts as a ZIP and ends with its directory's end record.
// gui-worker: the bug report's job
pub fn check_zip(p: &Path) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut head = [0u8; 4];
    f.read_exact(&mut head)
        .map_err(|_| "the report is not a ZIP (too short)".to_owned())?;
    if &head != b"PK\x03\x04" {
        return Err("the report is not a ZIP".into());
    }
    let tail_len = len.min(66_000);
    f.seek(SeekFrom::Start(len - tail_len))
        .map_err(|e| e.to_string())?;
    let mut tail = vec![0u8; tail_len as usize];
    f.read_exact(&mut tail).map_err(|e| e.to_string())?;
    if !tail.windows(4).any(|w| w == b"PK\x05\x06") {
        return Err("the report is cut off (no ZIP directory at its end)".into());
    }
    Ok(())
}

// gui-worker: the bug report's job
fn delete_on_phone(dev: &Device, path: &str) -> Result<(), String> {
    if !phone_path_ok(path) {
        return Err("not deleted on the phone: an unexpected path".into());
    }
    let cmd = Cmd::new("rm")
        .lit("-f")
        .path(path.as_bytes())
        .map_err(|e| e.to_string())?;
    match dev.run(&cmd, &Ctl::timeout(buddy_device::SHORT)) {
        Ok(o) if o.status == 0 => Ok(()),
        Ok(_) | Err(_) => Err(
            "the phone's copy could not be deleted (it stays in the phone's bug report folder)"
                .into(),
        ),
    }
}

/// What a cancel leaves: said honestly.
// gui-worker: the bug report's job
fn cancelled_note(dev: &Device, begun: Option<&str>, delete: bool) -> String {
    let base = "Cancelled: nothing was saved on this computer.";
    match begun {
        Some(p) if delete && phone_path_ok(p) => {
            // (a report finished in the meantime goes; one still being
            // written may be finished by Android later)
            let _ = delete_on_phone(dev, p);
            format!(
                "{base} Android may still finish the report in the background and keep it in its bug report folder (only the shell and the system can read it there)."
            )
        }
        Some(_) => format!(
            "{base} Android may still finish the report in the background and keep it in its bug report folder."
        ),
        None => base.to_owned(),
    }
}

/// The file name's stem: `bugreport-<hashed serial>-<UTC date and time>`.
pub fn stem(serial: &str, unix_secs: u64) -> String {
    let (y, mo, d, h, mi, s) = civil(unix_secs);
    format!(
        "bugreport-{}-{y:04}-{mo:02}-{d:02}-{h:02}{mi:02}{s:02}",
        crate::logfile::serial(serial)
    )
}

/// Seconds since 1970 as a UTC date and time (Howard Hinnant's days
/// algorithm).
fn civil(t: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (t / 86_400) as i64;
    let rem = t % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (
        if m <= 2 { y + 1 } else { y },
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

/// A size for people.
pub fn mb(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GB", n as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.0} MB", (n as f64 / (1u64 << 20) as f64).max(1.0))
    }
}

/// The privacy notice shown before the button (and in SECURITY.md).
pub const PRIVACY: &str = "A bug report contains personal data: the phone's system and app logs (which may hold parts of messages, e-mail addresses and phone numbers), the names of its accounts, recent locations, Wi-Fi networks, Bluetooth devices, installed apps and running processes. buddy never uploads it anywhere: it is saved only in the folder chosen here, readable by you alone (0600 on Linux and macOS). Share it only with people you trust, and only when needed.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_progress_protocol() {
        assert_eq!(
            parse_line("BEGIN:/bugreports/b.zip"),
            Line::Begin("/bugreports/b.zip".into())
        );
        assert_eq!(parse_line("PROGRESS:25/100\r"), Line::Progress(25, 100));
        assert_eq!(parse_line("PROGRESS:x/100"), Line::Other);
        assert_eq!(
            parse_line("OK:/bugreports/b.zip"),
            Line::Ok("/bugreports/b.zip".into())
        );
        assert_eq!(parse_line("FAIL:no space"), Line::Fail("no space".into()));
        assert_eq!(parse_line("hello"), Line::Other);
    }

    #[test]
    fn only_the_bug_report_folder() {
        assert!(phone_path_ok("/bugreports/bugreport-x-2026-12-04.zip"));
        assert!(phone_path_ok(
            "/data/user_de/0/com.android.shell/files/bugreports/bugreport-a.zip"
        ));
        assert!(!phone_path_ok("/bugreports/../../data/x.zip"));
        assert!(!phone_path_ok("/bugreports/a/b.zip"));
        assert!(!phone_path_ok("/sdcard/b.zip"));
        assert!(!phone_path_ok("/bugreports/b.txt"));
        assert!(!phone_path_ok("/bugreports/b c.zip"));
    }

    #[test]
    fn earlier_sizes() {
        let out = "total 2\n-rw------- 1 shell shell 23456789 2026-12-01 10:00 bugreport-a.zip\n-rw------- 1 shell shell 120 2026-12-01 10:00 dumpstate.txt\n";
        assert_eq!(parse_ls_sizes(out), vec![23_456_789]);
    }

    /// (review 020-robustness I3) a part file a quit left is removed at
    /// the next report - only this program's form, only when old.
    #[test]
    fn old_part_files_are_swept() {
        let d = buddy_fake::scratch::shared(format!("buddy-bugparts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for n in [
            ".bugreport-abc-2026-01-01-000000.zip.part",
            ".other.zip.part",
            "bugreport-abc.zip",
        ] {
            std::fs::write(d.join(n), b"x").unwrap();
        }
        assert_eq!(
            sweep_parts(&d, std::time::Duration::from_secs(3600)),
            0,
            "young"
        );
        assert_eq!(sweep_parts(&d, std::time::Duration::ZERO), 1);
        assert!(!d.join(".bugreport-abc-2026-01-01-000000.zip.part").exists());
        assert!(d.join(".other.zip.part").exists());
        assert!(d.join("bugreport-abc.zip").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn names() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(1_764_844_800), (2025, 12, 4, 10, 40, 0));
        let s = stem("R58M", 1_764_844_800);
        assert!(
            s.starts_with("bugreport-phone-") && s.ends_with("-2025-12-04-104000"),
            "{s}"
        );
        assert!(!s.contains("R58M"));
        assert_eq!(mb(5 << 20), "5 MB");
        assert_eq!(mb(3 << 30), "3.0 GB");
    }
}
