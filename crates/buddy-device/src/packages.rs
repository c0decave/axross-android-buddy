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
    // (`pm` is a Java tool: each start costs the phone ~150 ms, and adbd
    // serves several shells at once - the three lists are asked together,
    // the answers used in the order they were asked before: the first
    // failure is the one reported)
    let (out, system, disabled) = std::thread::scope(|s| {
        let sys =
            s.spawn(|| dev.run_ok(&Cmd::new("pm").lit("list").lit("packages").lit("-s"), &ctl));
        let dis =
            s.spawn(|| dev.run_ok(&Cmd::new("pm").lit("list").lit("packages").lit("-d"), &ctl));
        let out = dev.run(&full, &ctl);
        let join = |h: std::thread::ScopedJoinHandle<'_, Result<buddy_adb::ShellOutput>>| {
            h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
        };
        (out, join(sys), join(dis))
    });
    let out = out?;
    // (older pm: "Unknown option" - again with fewer flags)
    let text = if out.status == 0 && !out.stdout_text().contains("Unknown option") {
        out.stdout_text()
    } else {
        dev.run_ok(&Cmd::new("pm").lit("list").lit("packages").lit("-f"), &ctl)?
            .stdout_text()
    };
    let system = names(&system?.stdout_text());
    let disabled = names(&disabled?.stdout_text());
    let mut list: Vec<Package> = text.lines().filter_map(parse_line).collect();
    for p in &mut list {
        p.system = system.contains(&p.name);
        p.disabled = disabled.contains(&p.name);
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list.dedup_by(|a, b| a.name == b.name);
    Ok(list)
}

/// pm's answer: "Success", or the failure as an error. `whole`: the
/// answer is known to be complete (a shell's exit status came); an `exec:`
/// answer is whole only up to a line's end. A cut answer ("Succ", nothing
/// at all) is [`AdbError::Lost`] - not known, never a refusal (chaos
/// BUG-03).
fn success(out: &[u8], whole: bool) -> Result<()> {
    let text = String::from_utf8_lossy(out);
    if text
        .lines()
        .any(|l| l.trim() == "Success" || l.trim().starts_with("Success:"))
    {
        Ok(())
    } else if !whole && !out.ends_with(b"\n") {
        Err(AdbError::Lost(
            "the phone's answer was cut off - whether it took effect is not known".into(),
        ))
    } else {
        Err(AdbError::Fail(buddy_adb::text::clean_line(
            text.trim(),
            300,
        )))
    }
}

/// The phone's packages as `pm list packages -f` has them (path=name: an
/// install - new or replaced - changes its line). None when it can't say.
fn snapshot(dev: &Device) -> Option<HashSet<String>> {
    let out = dev
        .run_ok(
            &Cmd::new("pm").lit("list").lit("packages").lit("-f"),
            &Ctl::timeout(SHORT),
        )
        .ok()?;
    Some(
        out.stdout_text()
            .lines()
            .filter(|l| l.starts_with("package:"))
            .map(str::to_owned)
            .collect(),
    )
}

/// An install whose answer was lost: what the phone's package list says
/// now. A new or changed entry: it is installed. Otherwise still not known
/// (pm may be finishing it) - said so, never "failed".
fn settle_install(dev: &Device, before: Option<HashSet<String>>, e: AdbError) -> Result<()> {
    let AdbError::Lost(_) = e else {
        return Err(e);
    };
    let (Some(before), Some(now)) = (before, snapshot(dev)) else {
        return Err(AdbError::Lost(
            "the answer was cut off and the app list can't be read - is it installed? Look at the app list".into(),
        ));
    };
    if now.iter().any(|l| !before.contains(l)) {
        return Ok(());
    }
    Err(AdbError::Lost(
        "the answer was cut off and the app list shows no change yet - look at it again".into(),
    ))
}

/// The phone's users (`pm list users`: `UserInfo{<id>:<name>:<flags>}`).
/// Empty where none reads.
pub fn users(dev: &Device) -> Result<Vec<u32>> {
    let t = dev.text(&Cmd::new("pm").lit("list").lit("users"))?;
    let mut out = Vec::new();
    for l in t.lines() {
        if let Some(rest) = l.split("UserInfo{").nth(1)
            && let Some((n, _)) = rest.split_once(':')
            && let Ok(n) = n.trim().parse::<u32>()
            && !out.contains(&n)
            && out.len() < 64
        {
            out.push(n);
        }
    }
    Ok(out)
}

/// Whether `package` is installed for `user` (`pm list packages --user`).
pub fn installed_for(dev: &Device, package: &str, user: u32) -> Result<bool> {
    let out = dev.run_ok(
        &Cmd::new("pm")
            .lit("list")
            .lit("packages")
            .lit("--user")
            .arg(&user.to_string())?
            // (the package as the list's filter: a few lines, not all -
            // the exact line is still what counts)
            .arg(cmd::package(package)?)?,
        &Ctl::timeout(SHORT),
    )?;
    let want = format!("package:{package}");
    Ok(out.stdout_text().lines().any(|l| l.trim() == want))
}

/// The phone's current user (`am get-current-user`). An error when it
/// can't say: never a guess of 0 - with a second user in front that would
/// uninstall for the owner (review 2, N-L11).
pub fn current_user(dev: &Device) -> Result<u32> {
    let t = dev.text(&Cmd::new("am").lit("get-current-user"))?;
    t.trim()
        .parse()
        .map_err(|_| AdbError::Fail("the phone did not say its current user".into()))
}

/// Uninstalls `package` for `user` only (buddy review 1, M8): other users
/// and a work profile keep it; a system app's update is removed for that
/// user and the app can come back with `cmd package install-existing`.
pub fn uninstall(dev: &Device, package: &str, user: u32) -> Result<()> {
    let out = dev.run(
        &Cmd::new("pm")
            .lit("uninstall")
            .lit("--user")
            .arg(&user.to_string())?
            .arg(cmd::package(package)?)?,
        &Ctl::timeout(Duration::from_secs(120)),
    );
    match out.and_then(|o| success(&o.stdout, true)) {
        // the answer lost (chaos BUG-01): the phone says what happened
        Err(AdbError::Lost(_)) => match installed_for(dev, package, user) {
            Ok(false) => Ok(()),
            Ok(true) => Err(AdbError::Lost(format!(
                "the answer was cut off - the app is still installed for user {user}"
            ))),
            Err(_) => Err(AdbError::Lost(
                "the answer was cut off and the app list can't be read - is it still installed? Look again".into(),
            )),
        },
        r => r,
    }
}

/// `pm clear`: its answer lost, asked once more (clearing twice is the
/// same as once) - that answer is the truth, or it is still not known.
pub fn clear_data(dev: &Device, package: &str) -> Result<()> {
    let once = || {
        dev.run(
            &Cmd::new("pm").lit("clear").arg(cmd::package(package)?)?,
            &Ctl::timeout(Duration::from_secs(120)),
        )
        .and_then(|o| success(&o.stdout, true))
    };
    match once() {
        Err(AdbError::Lost(_)) => once().map_err(|e| match e {
            AdbError::Lost(_) => AdbError::Lost(
                "the answer was cut off twice - whether the data was cleared is not known".into(),
            ),
            e => e,
        }),
        r => r,
    }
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
    let meta = fs::symlink_metadata(apk).map_err(|e| AdbError::Local(e.to_string()))?;
    if !meta.is_file() {
        return Err(AdbError::Refused("not a regular file".into()));
    }
    let size = meta.len();
    if !(4..=MAX_APK).contains(&size) {
        return Err(AdbError::Refused("not an APK (size)".into()));
    }
    let mut f = fs::File::open(apk).map_err(|e| AdbError::Local(e.to_string()))?;
    let mut magic = [0u8; 4];
    std::io::Read::read_exact(&mut f, &mut magic).map_err(|e| AdbError::Local(e.to_string()))?;
    if &magic != b"PK\x03\x04" {
        return Err(AdbError::Refused("not an APK (no ZIP header)".into()));
    }
    let mut f = fs::File::open(apk).map_err(|e| AdbError::Local(e.to_string()))?;
    install_stream(dev, &mut f, size, opts, cancel, progress)
}

/// Installs an APK held in memory: those very bytes are streamed to the
/// phone (`pm install -S`), no file in between that anyone could change
/// or remove (buddy review 8, N8-L4: the companion, checked against its
/// pin, then installed).
pub fn install_bytes(
    dev: &Device,
    apk: &[u8],
    opts: InstallOptions,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let size = apk.len() as u64;
    if !(4..=MAX_APK).contains(&size) {
        return Err(AdbError::Refused("not an APK (size)".into()));
    }
    if !apk.starts_with(b"PK\x03\x04") {
        return Err(AdbError::Refused("not an APK (no ZIP header)".into()));
    }
    install_stream(
        dev,
        &mut std::io::Cursor::new(apk),
        size,
        opts,
        cancel,
        progress,
    )
}

fn install_stream(
    dev: &Device,
    input: &mut dyn std::io::Read,
    size: u64,
    opts: InstallOptions,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    // (Android 6 and older have no `cmd`: the APK is sent to
    // /data/local/tmp and `pm install` reads it there, as adb does -
    // 012-correctness F6)
    if !dev.features.cmd {
        return install_staged(dev, input, size, opts, cancel, progress);
    }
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
    let before = snapshot(dev);
    let ctl = Ctl::stall(files::STALL).with_cancel(cancel);
    shell::exec_with_input(&dev.adb, &dev.t, c.bytes(), &ctl, input, size, &mut |n| {
        progress(n, size)
    })
    .and_then(|out| success(&out, false))
    .or_else(|e| settle_install(dev, before, e))
}

/// The phone's API level (`ro.build.version.sdk`); None where it does not
/// say.
fn sdk(dev: &Device) -> Option<u32> {
    dev.text(&Cmd::new("getprop").lit("ro.build.version.sdk"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// An install through a file in /data/local/tmp (a phone without `cmd`):
/// sent, `pm install <file>`, removed.
fn install_staged(
    dev: &Device,
    input: &mut dyn std::io::Read,
    size: u64,
    opts: InstallOptions,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let path = format!(
        "/data/local/tmp/.buddy-install-{}.apk",
        &buddy_adb::shell::marker()[..12]
    )
    .into_bytes();
    let ctl = Ctl::stall(files::STALL).with_cancel(cancel);
    let mut s = buddy_adb::sync::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let sent = s.send(
        &path,
        0o644,
        buddy_adb::sync::now_mtime(),
        input,
        &mut |n| progress(n, size),
    );
    if s.usable() {
        s.quit();
    }
    let r = sent.and_then(|_| {
        let mut c = Cmd::new("pm").lit("install");
        if opts.replace {
            c = c.lit("-r");
        }
        if opts.downgrade {
            c = c.lit("-d");
        }
        // (`pm install -g` came with Android 6, API 23: Android 5's `pm`
        // refuses the whole install with "Unknown option" - and has no
        // runtime permissions to grant: 012-confirmation N-I7)
        if opts.grant && sdk(dev).is_some_and(|v| v >= 23) {
            c = c.lit("-g");
        }
        let c = c.path(&path)?;
        let before = snapshot(dev);
        dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(300)).with_cancel(cancel),
        )
        .and_then(|o| success(&o.stdout, false))
        .or_else(|e| settle_install(dev, before, e))
    });
    if let Ok(rm) = Cmd::new("rm").lit("-f").lit("--").path(&path) {
        let _ = dev.run(&rm, &Ctl::timeout(SHORT));
    }
    r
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
    fs::create_dir_all(&dir).map_err(|e| AdbError::Local(e.to_string()))?;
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

/// What `dumpsys package` says about one app.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub version_name: String,
    pub version_code: Option<u64>,
    /// The users that have it installed (`User N: ... installed=true`).
    pub installed_users: Vec<u32>,
    /// The phone's current user (filled by [`details`]; None when it can't
    /// be read: then nothing is uninstalled).
    pub current_user: Option<u32>,
    /// Runtime permissions of user 0: (name, granted).
    pub runtime: Vec<(String, bool)>,
    /// Permissions the app asks for.
    pub requested: Vec<String>,
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// `dumpsys package <pkg>`, parsed. A section must be there exactly once,
/// and in it `User 0:` exactly once: a version name can carry lines that
/// imitate dumpsys's (axross `adb_device.py`), which then show as a second
/// one - refused, not guessed.
pub fn parse_details(text: &str, package: &str) -> Result<Details> {
    let header = format!("Package [{package}]");
    let all: Vec<&str> = text.lines().collect();
    // (only the "Packages:" section: an updated system app is listed again
    // under "Hidden system packages:" - review 0.2.2 L-1)
    let tops: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim_end() == "Packages:")
        .map(|(i, _)| i)
        .collect();
    let (from, to) = match tops.as_slice() {
        [] => (0, all.len()),
        [t] => (
            t + 1,
            all[t + 1..]
                .iter()
                .position(|l| !l.trim().is_empty() && indent(l) == 0)
                .map(|n| t + 1 + n)
                .unwrap_or(all.len()),
        ),
        _ => {
            return Err(AdbError::Protocol(
                "dumpsys has its Packages section twice".into(),
            ));
        }
    };
    let starts: Vec<usize> = (from..to)
        .filter(|&i| all[i].trim_start().starts_with(&header))
        .collect();
    let [start] = starts.as_slice() else {
        return Err(AdbError::Protocol(format!(
            "dumpsys has the package {} times",
            starts.len()
        )));
    };
    let lines = &all[..to];
    let base = indent(lines[*start]);
    let section: Vec<&str> = lines[start + 1..]
        .iter()
        .take_while(|l| l.trim().is_empty() || indent(l) > base)
        .copied()
        .collect();
    let users: Vec<usize> = section
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim_start().starts_with("User 0:"))
        .map(|(i, _)| i)
        .collect();
    if users.len() > 1 {
        return Err(AdbError::Protocol(
            "dumpsys has user 0 twice for the package".into(),
        ));
    }
    let mut d = Details::default();
    for l in &section {
        let t = l.trim();
        if let Some(rest) = t.strip_prefix("User ")
            && let Some((n, attrs)) = rest.split_once(':')
            && let Ok(n) = n.trim().parse::<u32>()
            && attrs.split_whitespace().any(|a| a == "installed=true")
            && !d.installed_users.contains(&n)
            && d.installed_users.len() < 64
        {
            d.installed_users.push(n);
        }
        if let Some(v) = t.strip_prefix("versionName=")
            && d.version_name.is_empty()
        {
            d.version_name = buddy_adb::text::clean_line(v, 100);
        }
        if let Some(v) = t.strip_prefix("versionCode=")
            && d.version_code.is_none()
        {
            d.version_code = v.split_whitespace().next().and_then(|n| n.parse().ok());
        }
    }
    // requested permissions: the lines below the header, deeper indented
    if let Some(r) = section
        .iter()
        .position(|l| l.trim() == "requested permissions:")
    {
        let ind = indent(section[r]);
        for l in &section[r + 1..] {
            if indent(l) <= ind {
                break;
            }
            let name = l.trim().split(':').next().unwrap_or("");
            if cmd::is_permission(name) {
                d.requested.push(name.to_owned());
            }
        }
    }
    // runtime permissions: only in user 0's block
    if let Some(&u) = users.first() {
        let uind = indent(section[u]);
        let block: Vec<&str> = section[u + 1..]
            .iter()
            .take_while(|l| indent(l) > uind)
            .copied()
            .collect();
        if let Some(r) = block
            .iter()
            .position(|l| l.trim() == "runtime permissions:")
        {
            let ind = indent(block[r]);
            for l in &block[r + 1..] {
                if indent(l) <= ind {
                    break;
                }
                let t = l.trim();
                let Some((name, rest)) = t.split_once(": granted=") else {
                    continue;
                };
                if cmd::is_permission(name) {
                    d.runtime.push((name.to_owned(), rest.starts_with("true")));
                }
            }
        }
    }
    Ok(d)
}

pub fn details(dev: &Device, package: &str) -> Result<Details> {
    // (`am` and `dumpsys` are Java tools, ~150 ms each to start on the
    // phone: asked together, not one after the other)
    let (current, d) = std::thread::scope(|s| {
        let cur = s.spawn(|| current_user(dev).ok());
        let d = details_as(dev, package, None);
        (
            cur.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            d,
        )
    });
    let mut d = d?;
    d.current_user = current;
    Ok(d)
}

/// [`details`] with the phone's current user read once already (several
/// apps' details: one `am get-current-user` for all of them).
pub fn details_as(dev: &Device, package: &str, current: Option<u32>) -> Result<Details> {
    let out = dev.run_ok(
        &Cmd::new("dumpsys")
            .lit("package")
            .arg(cmd::package(package)?)?,
        &Ctl::timeout(Duration::from_secs(30)),
    )?;
    let mut d = parse_details(&out.stdout_text(), package)?;
    d.current_user = current;
    Ok(d)
}

/// Grants or revokes a runtime permission, then reads it back.
pub fn set_permission(dev: &Device, package: &str, permission: &str, grant: bool) -> Result<bool> {
    if !cmd::is_permission(permission) {
        return Err(AdbError::Refused("not a permission name".into()));
    }
    dev.run_ok(
        &Cmd::new("pm")
            .lit(if grant { "grant" } else { "revoke" })
            .arg(cmd::package(package)?)?
            .arg(permission)?,
        &Ctl::timeout(SHORT),
    )?;
    let now = details(dev, package)?
        .runtime
        .into_iter()
        .find(|(n, _)| n == permission)
        .map(|(_, g)| g)
        .ok_or_else(|| {
            AdbError::NotFound("the permission is not a runtime permission of the app".into())
        })?;
    if now != grant {
        return Err(AdbError::Fail(
            "Android did not change the permission".into(),
        ));
    }
    Ok(now)
}

/// Disables (for user 0) or enables an app.
pub fn set_enabled(dev: &Device, package: &str, enabled: bool) -> Result<()> {
    let c = if enabled {
        Cmd::new("pm").lit("enable").arg(cmd::package(package)?)?
    } else {
        Cmd::new("pm")
            .lit("disable-user")
            .lit("--user")
            .lit("0")
            .arg(cmd::package(package)?)?
    };
    dev.run_ok(&c, &Ctl::timeout(SHORT))?;
    Ok(())
}

/// Installs several APKs of one app (a base and its splits) in one
/// session: install-create, install-write each (streamed), install-commit.
pub fn install_split(
    dev: &Device,
    apks: &[std::path::PathBuf],
    opts: InstallOptions,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let session = stage(dev, apks, opts, cancel, progress)?;
    commit(dev, session)
}

/// An install session with these APKs written to the phone, not committed
/// (0.2.2: everything is on the phone before an uninstall, the commit
/// after it). Its number; on an error it is abandoned.
pub fn stage(
    dev: &Device,
    apks: &[std::path::PathBuf],
    opts: InstallOptions,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<u64> {
    if apks.is_empty() {
        return Err(AdbError::Refused("no APK".into()));
    }
    let mut sizes = Vec::new();
    for apk in apks {
        let meta = fs::symlink_metadata(apk).map_err(|e| AdbError::Local(e.to_string()))?;
        if !meta.is_file() || meta.len() < 4 || meta.len() > MAX_APK {
            return Err(AdbError::Refused(format!(
                "{} is not an APK",
                apk.display()
            )));
        }
        let mut magic = [0u8; 4];
        std::io::Read::read_exact(
            &mut fs::File::open(apk).map_err(|e| AdbError::Local(e.to_string()))?,
            &mut magic,
        )
        .map_err(|e| AdbError::Local(e.to_string()))?;
        if &magic != b"PK\x03\x04" {
            return Err(AdbError::Refused(format!(
                "{} is not an APK (no ZIP header)",
                apk.display()
            )));
        }
        sizes.push(meta.len());
    }
    let total: u64 = sizes.iter().sum();
    let mut create = Cmd::new("pm")
        .lit("install-create")
        .lit("-S")
        .arg(&total.to_string())?;
    // (staged before an uninstall - review 0.2.2 M-1: the app is not
    // there any more when it is committed, -r is harmless then)
    if opts.replace {
        create = create.lit("-r");
    }
    if opts.downgrade {
        create = create.lit("-d");
    }
    if opts.grant {
        create = create.lit("-g");
    }
    let out = dev.run(&create, &Ctl::timeout(SHORT))?.stdout_text();
    let session: u64 = out
        .split('[')
        .nth(1)
        .and_then(|r| r.split(']').next())
        .and_then(|n| n.trim().parse().ok())
        .ok_or_else(|| AdbError::Fail(buddy_adb::text::clean_line(out.trim(), 200)))?;
    let ctl = Ctl::stall(files::STALL).with_cancel(cancel);
    let mut done = 0u64;
    for (i, (apk, size)) in apks.iter().zip(&sizes).enumerate() {
        let mut f = fs::File::open(apk).map_err(|e| AdbError::Local(e.to_string()))?;
        let c = Cmd::new("pm")
            .lit("install-write")
            .lit("-S")
            .arg(&size.to_string())?
            .arg(&session.to_string())?
            .arg(&format!("{i}.apk"))?
            .lit("-");
        let r =
            shell::exec_with_input(&dev.adb, &dev.t, c.bytes(), &ctl, &mut f, *size, &mut |n| {
                progress(done + n, total)
            })
            .and_then(|out| success(&out, false));
        if let Err(e) = r {
            let _ = dev.run(
                &Cmd::new("pm")
                    .lit("install-abandon")
                    .arg(&session.to_string())?,
                &Ctl::timeout(SHORT),
            );
            return Err(e);
        }
        done += size;
    }
    Ok(session)
}

/// A staged session committed: the install itself.
pub fn commit(dev: &Device, session: u64) -> Result<()> {
    let before = snapshot(dev);
    dev.run(
        &Cmd::new("pm")
            .lit("install-commit")
            .arg(&session.to_string())?,
        &Ctl::timeout(Duration::from_secs(300)),
    )
    .and_then(|out| success(&out.stdout, true))
    .or_else(|e| settle_install(dev, before, e))
}

/// A staged session dropped (its files removed by the phone).
pub fn abandon(dev: &Device, session: u64) {
    if let Ok(c) = Cmd::new("pm")
        .lit("install-abandon")
        .arg(&session.to_string())
    {
        let _ = dev.run(&c, &Ctl::timeout(SHORT));
    }
}

/// The staging folder for an APK the package manager can't read where it
/// is (the shell user's own folder; system_server reads it).
pub const STAGE_DIR: &[u8] = b"/data/local/tmp";

/// Whether a failed install from a path failed because the package
/// manager could not read the file there (SELinux keeps system_server out
/// of the shared storage on many phones).
fn unreadable(e: &AdbError) -> bool {
    let t = e.to_string().to_ascii_lowercase();
    [
        "unable to open",
        "permission denied",
        "no such file",
        "failed to stat",
        "install_failed_invalid_uri",
        "can't open",
        "could not access",
    ]
    .iter()
    .any(|k| t.contains(k))
}

/// The APK files on the phone checked: regular files of an APK's size.
fn phone_sizes(dev: &Device, apks: &[Vec<u8>]) -> Result<Vec<u64>> {
    let mut out = Vec::with_capacity(apks.len());
    for a in apks {
        let st = files::stat(dev, a, &Ctl::timeout(SHORT))?
            .ok_or_else(|| AdbError::NotFound(buddy_adb::text::show_bytes(a, 200)))?;
        if !st.is_file() || !(4..=MAX_APK).contains(&st.size) {
            return Err(AdbError::Refused(format!(
                "{} is not an APK",
                buddy_adb::text::show_bytes(a, 200)
            )));
        }
        out.push(st.size);
    }
    Ok(out)
}

/// Installs APKs that are on the phone already: one with `pm install
/// <path>`, several (a base and its splits) in one session with
/// `install-write <path>`. Where the package manager can't read them
/// (shared storage), they are copied to a folder of their own under
/// /data/local/tmp first and that copy is installed and removed after.
pub fn install_phone(
    dev: &Device,
    apks: &[Vec<u8>],
    opts: InstallOptions,
    cancel: &Cancel,
) -> Result<()> {
    if apks.is_empty() {
        return Err(AdbError::Refused("no APK".into()));
    }
    let sizes = phone_sizes(dev, apks)?;
    match install_paths(dev, apks, &sizes, opts, cancel) {
        Err(e) if unreadable(&e) => {}
        other => return other,
    }
    // staged: a folder of its own, the APKs copied in, installed, removed
    let dir = files::join(
        STAGE_DIR,
        format!(".buddy-install-{}", &buddy_adb::shell::marker()[..12]).as_bytes(),
    );
    let mut staged = Vec::with_capacity(apks.len());
    let mut cp = vec![Cmd::new("mkdir").lit("-p").lit("--").path(&dir)?];
    for (i, a) in apks.iter().enumerate() {
        let to = files::join(&dir, format!("{i}.apk").as_bytes());
        cp.push(Cmd::new("cp").lit("--").path(a)?.path(&to)?);
        staged.push(to);
    }
    let r = (|| -> Result<()> {
        for c in dev.joined(cp) {
            dev.run_ok(
                &c,
                &Ctl::timeout(Duration::from_secs(300)).with_cancel(cancel),
            )?;
        }
        let got = phone_sizes(dev, &staged)?;
        if got != sizes {
            return Err(AdbError::Fail(
                "the APK could not be copied for the install".into(),
            ));
        }
        install_paths(dev, &staged, &sizes, opts, cancel)
    })();
    let _ = dev.run(
        &Cmd::new("rm").lit("-rf").lit("--").path(&dir)?,
        &Ctl::timeout(SHORT),
    );
    r
}

fn install_paths(
    dev: &Device,
    apks: &[Vec<u8>],
    sizes: &[u64],
    opts: InstallOptions,
    cancel: &Cancel,
) -> Result<()> {
    let flags = |mut c: Cmd| {
        if opts.replace {
            c = c.lit("-r");
        }
        if opts.downgrade {
            c = c.lit("-d");
        }
        if opts.grant {
            c = c.lit("-g");
        }
        c
    };
    let long = Ctl::timeout(Duration::from_secs(300)).with_cancel(cancel);
    if apks.len() == 1 {
        let c = flags(Cmd::new("pm").lit("install"))
            .lit("--")
            .path(&apks[0])?;
        let before = snapshot(dev);
        return dev
            .run(&c, &long)
            .and_then(|o| {
                let mut all = o.stdout.clone();
                all.extend_from_slice(&o.stderr);
                success(&all, true)
            })
            .or_else(|e| settle_install(dev, before, e));
    }
    let total: u64 = sizes.iter().sum();
    let create = flags(
        Cmd::new("pm")
            .lit("install-create")
            .lit("-S")
            .arg(&total.to_string())?,
    );
    let out = dev.run(&create, &Ctl::timeout(SHORT))?.stdout_text();
    let session: u64 = out
        .split('[')
        .nth(1)
        .and_then(|r| r.split(']').next())
        .and_then(|n| n.trim().parse().ok())
        .ok_or_else(|| AdbError::Fail(buddy_adb::text::clean_line(out.trim(), 200)))?;
    for (i, (apk, size)) in apks.iter().zip(sizes).enumerate() {
        let c = Cmd::new("pm")
            .lit("install-write")
            .lit("-S")
            .arg(&size.to_string())?
            .arg(&session.to_string())?
            .arg(&format!("{i}.apk"))?
            .path(apk)?;
        let r = dev.run(&c, &long).and_then(|o| {
            let mut all = o.stdout.clone();
            all.extend_from_slice(&o.stderr);
            success(&all, true)
        });
        if let Err(e) = r {
            let _ = dev.run(
                &Cmd::new("pm")
                    .lit("install-abandon")
                    .arg(&session.to_string())?,
                &Ctl::timeout(SHORT),
            );
            return Err(e);
        }
    }
    let before = snapshot(dev);
    dev.run(
        &Cmd::new("pm")
            .lit("install-commit")
            .arg(&session.to_string())?,
        &Ctl::timeout(Duration::from_secs(300)),
    )
    .and_then(|out| success(&out.stdout, true))
    .or_else(|e| settle_install(dev, before, e))
}

/// A local file's SHA-256 (hex).
fn local_sha256(p: &Path) -> Result<String> {
    let mut f = fs::File::open(p).map_err(|e| AdbError::Local(format!("{}: {e}", p.display())))?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n =
            std::io::Read::read(&mut f, &mut buf).map_err(|e| AdbError::Local(e.to_string()))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(ctx
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// An app's backup: its APKs and a `meta.json` (version, SHA-256 of each
/// APK). Into a folder of its own, `<package>-<versionCode>` (or `-2`,
/// `-3`, ... where that is there: never mixed with an older backup's
/// files - review 0.2.2 M-2); each APK pulled is checked against the
/// phone's SHA-256 of it (its `sha256sum`, toybox's, or the file read
/// back), a difference an error.
pub fn backup(
    dev: &Device,
    package: &str,
    into: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&files::Progress),
) -> Result<PathBuf> {
    // (two Java tools on the phone, asked together)
    let (d, paths) = std::thread::scope(|s| {
        let d = s.spawn(|| details(dev, package).unwrap_or_default());
        let paths = apk_paths(dev, package);
        (
            d.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            paths,
        )
    });
    let paths = paths?;
    let stem = format!(
        "{}-{}",
        cmd::package(package)?,
        d.version_code
            .map(|v| v.to_string())
            .unwrap_or_else(|| "unknown".into())
    );
    fs::create_dir_all(into).map_err(|e| AdbError::Local(e.to_string()))?;
    let mut dir = None;
    for n in 1..1000 {
        let name = if n == 1 {
            stem.clone()
        } else {
            format!("{stem}-{n}")
        };
        let p = into.join(name);
        match fs::create_dir(&p) {
            Ok(()) => {
                dir = Some(p);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(AdbError::Local(format!("{}: {e}", p.display()))),
        }
    }
    let dir = dir.ok_or_else(|| AdbError::Local("no free backup folder name".into()))?;
    // (a backup that failed leaves no folder that looks like one)
    let r = backup_into(dev, &d, &paths, package, &dir, cancel, on_progress);
    if r.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    r.map(|_| dir)
}

fn backup_into(
    dev: &Device,
    d: &Details,
    paths: &[Vec<u8>],
    package: &str,
    dir: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&files::Progress),
) -> Result<()> {
    let phone = crate::between::sums_on(dev, paths, cancel)?;
    let mut sums = Vec::new();
    for (p, want) in paths.iter().zip(phone) {
        files::pull(dev, p, dir, files::Conflict::Overwrite, cancel, on_progress)?;
        let name = String::from_utf8_lossy(files::base_name(p)).into_owned();
        let (local, _) = files::local_name(files::base_name(p));
        let got = local_sha256(&dir.join(local))?;
        match want {
            Some(w) if w.eq_ignore_ascii_case(&got) => {}
            Some(_) => {
                return Err(AdbError::Fail(format!(
                    "{name} in the backup is not the phone's (its SHA-256 differs): the backup is not usable"
                )));
            }
            None => {
                return Err(AdbError::Fail(format!(
                    "the phone's SHA-256 of {name} could not be read: the backup is not checked"
                )));
            }
        }
        sums.push((name, got));
    }
    let json = format!(
        "{{\n  \"package\": \"{}\",\n  \"version_name\": {},\n  \"version_code\": {},\n  \"apks\": [\n{}\n  ]\n}}\n",
        package,
        json_string(&d.version_name),
        d.version_code
            .map(|v| v.to_string())
            .unwrap_or_else(|| "null".into()),
        sums.iter()
            .map(|(n, s)| format!(
                "    {{\"file\": {}, \"sha256\": {}}}",
                json_string(n),
                json_string(s)
            ))
            .collect::<Vec<_>>()
            .join(",\n")
    );
    fs::write(dir.join("meta.json"), json).map_err(|e| AdbError::Local(e.to_string()))?;
    Ok(())
}

fn json_string(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Whether the phone gives root: `su` asked (it may ask on the phone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    /// adbd itself runs as root (userdebug builds).
    Adbd,
    Su,
    No,
}

pub fn detect_root(dev: &Device) -> Result<Root> {
    let uid = dev.text(&Cmd::new("id").lit("-u"))?;
    if uid.trim() == "0" {
        return Ok(Root::Adbd);
    }
    let ctl = Ctl::timeout(Duration::from_secs(10));
    for c in [
        Cmd::new("su").lit("-c").lit("id -u"),
        Cmd::new("su").lit("0").lit("id").lit("-u"),
    ] {
        if let Ok(o) = dev.run(&c, &ctl)
            && o.status == 0
            && o.stdout_text().trim() == "0"
        {
            return Ok(Root::Su);
        }
    }
    Ok(Root::No)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_answer_is_lost_not_refused() {
        assert_eq!(success(b"Success\n", false), Ok(()));
        assert_eq!(success(b"Success", true), Ok(()));
        assert!(matches!(success(b"S", false), Err(AdbError::Lost(_))));
        assert!(matches!(success(b"", false), Err(AdbError::Lost(_))));
        assert!(matches!(
            success(b"Failure [INSTALL_FAILED_X]\n", false),
            Err(AdbError::Fail(_))
        ));
        assert!(matches!(success(b"Failed", true), Err(AdbError::Fail(_))));
    }

    #[test]
    fn details_and_an_imitation() {
        let real = "Packages:
  Package [org.x.y] (abc):
    userId=10123
    versionCode=42 minSdk=24 targetSdk=34
    versionName=1.2
    requested permissions:
      android.permission.CAMERA
      android.permission.INTERNET
    install permissions:
      android.permission.INTERNET: granted=true
    User 0: ceDataInode=1 installed=true
      gids=[3003]
      runtime permissions:
        android.permission.CAMERA: granted=false, flags=[ USER_SENSITIVE ]
        android.permission.READ_CONTACTS: granted=true
    User 10: ceDataInode=2 installed=true
    User 11: ceDataInode=0 installed=false
  Package [org.other] (def):
    versionName=9
";
        let d = parse_details(real, "org.x.y").unwrap();
        assert_eq!(d.version_name, "1.2");
        // the users that have it (review 1, M8: named in the question)
        assert_eq!(d.installed_users, vec![0, 10]);
        assert_eq!(d.version_code, Some(42));
        assert_eq!(
            d.requested,
            vec!["android.permission.CAMERA", "android.permission.INTERNET"]
        );
        assert_eq!(
            d.runtime,
            vec![
                ("android.permission.CAMERA".into(), false),
                ("android.permission.READ_CONTACTS".into(), true)
            ]
        );
        // a version name that imitates a user block: refused
        let fake = real.replace(
            "versionName=1.2",
            "versionName=1.2
    User 0: x
      runtime permissions:
        android.permission.CAMERA: granted=true",
        );
        assert!(parse_details(&fake, "org.x.y").is_err());
        // a second section of the same package: refused
        let twice = format!(
            "{real}  Package [org.x.y] (zzz):
    versionName=evil
"
        );
        assert!(parse_details(&twice, "org.x.y").is_err());
        assert!(parse_details(real, "org.absent").is_err());
    }

    /// Review 0.2.2 L-1: an updated system app is listed twice - under
    /// "Packages:" and "Hidden system packages:"; the first is the one.
    #[test]
    fn an_updated_system_app() {
        let text = "Packages:
  Package [com.android.chrome] (a):
    versionCode=700 minSdk=29 targetSdk=35
    versionName=131.0
    User 0: ceDataInode=1 installed=true

Hidden system packages:
  Package [com.android.chrome] (b):
    versionCode=500 minSdk=29 targetSdk=34
    versionName=120.0
";
        let d = parse_details(text, "com.android.chrome").unwrap();
        assert_eq!(d.version_code, Some(700));
        assert_eq!(d.version_name, "131.0");
        // twice in the Packages section: still refused
        let twice = text.replace(
            "\nHidden system packages:",
            "  Package [com.android.chrome] (c):\n    versionName=x\nHidden system packages:",
        );
        assert!(parse_details(&twice, "com.android.chrome").is_err());
    }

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
