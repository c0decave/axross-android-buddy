//! Apps: the list (`pm list packages`), install (streamed, no temp file on
//! the phone), uninstall, clear data, force stop, APK export.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use buddy_adb::{AdbError, Cancel, Ctl, Result, shell};

use crate::cmd::{self, Cmd};
use crate::{Device, SHORT, files};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// The base APK's path (empty where pm did not say).
    pub path: String,
    pub version_code: Option<u64>,
    pub uid: Option<u32>,
    pub system: bool,
    pub disabled: bool,
}

/// The largest APK installed (axross's limit).
pub const MAX_APK: u64 = 4 << 30;

/// One line of `pm list packages -f -U --show-versioncode`:
/// `package:<path>=<name> versionCode:<n> uid:<n>` (the path may hold `=`).
pub fn parse_line(line: &str) -> Option<Package> {
    let rest = line.trim_end().strip_prefix("package:")?;
    let mut version_code = None;
    let mut uid = None;
    let mut head = rest;
    // the fields at the end, from the right
    while let Some((before, last)) = head.rsplit_once(' ') {
        if let Some(v) = last.strip_prefix("versionCode:") {
            version_code = v.parse().ok();
        } else if let Some(v) = last.strip_prefix("uid:") {
            uid = v.parse().ok();
        } else {
            break;
        }
        head = before;
    }
    let (path, name) = match head.rsplit_once('=') {
        Some((p, n)) => (p.to_owned(), n.to_owned()),
        None => (String::new(), head.to_owned()),
    };
    if !cmd::is_package(&name) {
        return None;
    }
    Some(Package {
        name,
        path,
        version_code,
        uid,
        system: false,
        disabled: false,
    })
}

fn names(text: &str) -> HashSet<String> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(|n| n.rsplit_once('=').map(|x| x.1).unwrap_or(n).to_owned())
        .collect()
}

/// Every package, with system and disabled flags.
pub fn list(dev: &Device, cancel: &Cancel) -> Result<Vec<Package>> {
    let ctl = Ctl::timeout(Duration::from_secs(30)).with_cancel(cancel);
    let full = Cmd::new("pm")
        .lit("list")
        .lit("packages")
        .lit("-f")
        .lit("-U")
        .lit("--show-versioncode");
    let out = dev.run(&full, &ctl)?;
    // (older pm: "Unknown option" - again with fewer flags)
    let text = if out.status == 0 && !out.stdout_text().contains("Unknown option") {
        out.stdout_text()
    } else {
        dev.run_ok(&Cmd::new("pm").lit("list").lit("packages").lit("-f"), &ctl)?
            .stdout_text()
    };
    let system = names(
        &dev.run_ok(&Cmd::new("pm").lit("list").lit("packages").lit("-s"), &ctl)?
            .stdout_text(),
    );
    let disabled = names(
        &dev.run_ok(&Cmd::new("pm").lit("list").lit("packages").lit("-d"), &ctl)?
            .stdout_text(),
    );
    let mut list: Vec<Package> = text.lines().filter_map(parse_line).collect();
    for p in &mut list {
        p.system = system.contains(&p.name);
        p.disabled = disabled.contains(&p.name);
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list.dedup_by(|a, b| a.name == b.name);
    Ok(list)
}

/// pm's answer: "Success", or the failure as an error.
fn success(out: &[u8]) -> Result<()> {
    let text = String::from_utf8_lossy(out);
    if text.lines().any(|l| l.trim() == "Success") {
        Ok(())
    } else {
        Err(AdbError::Fail(buddy_adb::text::clean_line(
            text.trim(),
            300,
        )))
    }
}

pub fn uninstall(dev: &Device, package: &str) -> Result<()> {
    let out = dev.run(
        &Cmd::new("pm")
            .lit("uninstall")
            .arg(cmd::package(package)?)?,
        &Ctl::timeout(Duration::from_secs(120)),
    )?;
    success(&out.stdout)
}

pub fn clear_data(dev: &Device, package: &str) -> Result<()> {
    let out = dev.run(
        &Cmd::new("pm").lit("clear").arg(cmd::package(package)?)?,
        &Ctl::timeout(Duration::from_secs(120)),
    )?;
    success(&out.stdout)
}

pub fn force_stop(dev: &Device, package: &str) -> Result<()> {
    dev.run_ok(
        &Cmd::new("am")
            .lit("force-stop")
            .arg(cmd::package(package)?)?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstallOptions {
    /// `-r`: replace an installed app.
    pub replace: bool,
    /// `-d`: allow a lower version (gate B).
    pub downgrade: bool,
    /// `-g`: grant the runtime permissions.
    pub grant: bool,
}

/// Installs an APK file, streamed to `cmd package install -S <size>`.
/// The file: a regular file (not followed if a link), a ZIP's magic, at most
/// 4 GiB, and it must not grow while it is sent.
pub fn install(
    dev: &Device,
    apk: &Path,
    opts: InstallOptions,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let meta = fs::symlink_metadata(apk).map_err(|e| AdbError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(AdbError::Refused("not a regular file".into()));
    }
    let size = meta.len();
    if !(4..=MAX_APK).contains(&size) {
        return Err(AdbError::Refused("not an APK (size)".into()));
    }
    let mut f = fs::File::open(apk).map_err(|e| AdbError::Io(e.to_string()))?;
    let mut magic = [0u8; 4];
    std::io::Read::read_exact(&mut f, &mut magic).map_err(|e| AdbError::Io(e.to_string()))?;
    if &magic != b"PK\x03\x04" {
        return Err(AdbError::Refused("not an APK (no ZIP header)".into()));
    }
    let mut f = fs::File::open(apk).map_err(|e| AdbError::Io(e.to_string()))?;
    let mut c = Cmd::new("cmd")
        .lit("package")
        .lit("install")
        .lit("-S")
        .arg(&size.to_string())?;
    if opts.replace {
        c = c.lit("-r");
    }
    if opts.downgrade {
        c = c.lit("-d");
    }
    if opts.grant {
        c = c.lit("-g");
    }
    let ctl = Ctl::stall(files::STALL).with_cancel(cancel);
    let out = shell::exec_with_input(&dev.adb, &dev.t, c.bytes(), &ctl, &mut f, size, &mut |n| {
        progress(n, size)
    })?;
    success(&out)
}

/// The APK files of a package (base and splits), from `pm path`.
pub fn apk_paths(dev: &Device, package: &str) -> Result<Vec<Vec<u8>>> {
    let out = dev.run_ok(
        &Cmd::new("pm").lit("path").arg(cmd::package(package)?)?,
        &Ctl::timeout(SHORT),
    )?;
    let paths: Vec<Vec<u8>> = out
        .stdout
        .split(|&c| c == b'\n')
        .filter_map(|l| l.strip_prefix(b"package:"))
        .map(|p| p.strip_suffix(b"\r").unwrap_or(p).to_vec())
        .filter(|p| p.starts_with(b"/") && p.ends_with(b".apk"))
        .collect();
    if paths.is_empty() {
        return Err(AdbError::NotFound("no APK for this package".into()));
    }
    Ok(paths)
}

/// Copies a package's APKs into `<into>/<package>/`.
pub fn export(
    dev: &Device,
    package: &str,
    into: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&files::Progress),
) -> Result<PathBuf> {
    let paths = apk_paths(dev, package)?;
    let dir = into.join(cmd::package(package)?);
    fs::create_dir_all(&dir).map_err(|e| AdbError::Io(e.to_string()))?;
    for p in paths {
        files::pull(
            dev,
            &p,
            &dir,
            files::Conflict::Overwrite,
            cancel,
            on_progress,
        )?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        let p = parse_line(
            "package:/data/app/~~x==/org.example.notes-y==/base.apk=org.example.notes versionCode:42 uid:10123",
        )
        .unwrap();
        assert_eq!(p.name, "org.example.notes");
        assert_eq!(p.path, "/data/app/~~x==/org.example.notes-y==/base.apk");
        assert_eq!(p.version_code, Some(42));
        assert_eq!(p.uid, Some(10123));
        let q = parse_line("package:com.android.settings").unwrap();
        assert_eq!(q.version_code, None);
        assert!(parse_line("package:/x=bad name").is_none());
        assert!(parse_line("garbage").is_none());
    }
}
