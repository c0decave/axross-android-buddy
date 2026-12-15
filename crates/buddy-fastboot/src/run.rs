//! Running `fastboot`: found by absolute path, argv only, `-s <serial>`
//! always, a process group of its own, output capped, a deadline, Stop as
//! TERM to the group then KILL. Changes go through a journal.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::{Change, Error, FbDevice, Result, clean, parse_devices, parse_vars, valid_serial};

/// The most output kept from one run.
pub const MAX_OUTPUT: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub status: Option<i32>,
    /// stdout and stderr, cleaned (fastboot writes most to stderr).
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fastboot {
    pub path: PathBuf,
    /// A change past its deadline is stopped after this much quiet ...
    pub quiet: Duration,
    /// ... and any after this much (a hang).
    pub hang: Duration,
}

impl Fastboot {
    pub fn at(path: PathBuf) -> Fastboot {
        Fastboot {
            path,
            quiet: QUIET_PAST_DEADLINE,
            hang: HANG,
        }
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// Where `fastboot` may be (absolute folders only).
fn candidates(setting: Option<&Path>) -> Vec<PathBuf> {
    tool_candidates("fastboot", "BUDDY_FASTBOOT", setting)
}

/// Where the platform-tools program `tool` (`adb`, `fastboot`) may be, in
/// the order it is looked for: the user's chosen path, the variable
/// `env_var` names it by, absolute `PATH` entries, the Android SDK, the
/// Homebrew and the usual home folders. Absolute paths only - never the
/// current folder - so the one list serves every tool that runs one.
pub fn tool_candidates(tool: &str, env_var: &str, setting: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(s) = setting {
        out.push(s.to_path_buf());
    }
    if let Some(p) = std::env::var_os(env_var) {
        out.push(PathBuf::from(p));
    }
    let name = exe(tool);
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            // (never "." or a relative entry: the current folder is not
            // where a program is taken from - axross review A1:L16)
            if dir.is_absolute() {
                out.push(dir.join(&name));
            }
        }
    }
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(sdk) = std::env::var_os(var) {
            out.push(PathBuf::from(sdk).join("platform-tools").join(&name));
        }
    }
    // (started from the Finder, PATH is /usr/bin:/bin:/usr/sbin:/sbin:
    // Homebrew's folders are looked at by name - 012-ui L8)
    if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/opt/homebrew/bin").join(&name));
        out.push(PathBuf::from("/usr/local/bin").join(&name));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = PathBuf::from(home);
        out.push(home.join("Android/Sdk/platform-tools").join(&name));
        out.push(home.join("Library/Android/sdk/platform-tools").join(&name));
        out.push(
            home.join("AppData/Local/Android/Sdk/platform-tools")
                .join(&name),
        );
    }
    out.retain(|p| p.is_absolute());
    out
}

pub(crate) fn command(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // its own group: Stop reaches what it started; this program's end
        // does not end a flash
        c.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        c.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    c
}

/// Ends a child: TERM to its group, KILL after two seconds.
pub(crate) fn stop(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        // SAFETY: a signal to the process group this program made
        unsafe { libc::kill(-pid, libc::SIGTERM) };
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // SAFETY: as above
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn capped<R: Read + Send + 'static>(r: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = r.take(MAX_OUTPUT as u64).read_to_end(&mut out);
        out
    })
}

/// Past its deadline, a change is stopped once its output has been quiet
/// this long (chaos BUG-12) ...
pub const QUIET_PAST_DEADLINE: Duration = Duration::from_secs(5 * 60);
/// ... and before it, only after this long without a line (a real hang:
/// one sparse chunk of 256 MiB at 256 KiB/s takes 17 minutes).
pub const HANG: Duration = Duration::from_secs(30 * 60);

/// Waits for `child`, whose output grows `progress`: never stopped while it
/// makes progress. Stopped (Timeout) when, past `deadline`, nothing came
/// for `quiet`, or nothing came for `hang` at all; or on `cancel`.
pub fn wait_progress(
    child: &mut Child,
    progress: &Path,
    deadline: Duration,
    quiet: Duration,
    hang: Duration,
    cancel: &AtomicBool,
) -> Result<Option<i32>> {
    let start = Instant::now();
    let mut size = fs::metadata(progress).map(|m| m.len()).unwrap_or(0);
    let mut last = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s.code()),
            Ok(None) => {}
            Err(e) => return Err(Error::Io(e.to_string())),
        }
        if cancel.load(Ordering::SeqCst) {
            stop(child);
            return Err(Error::Cancelled);
        }
        let now = fs::metadata(progress).map(|m| m.len()).unwrap_or(size);
        if now != size {
            size = now;
            last = Instant::now();
        }
        let silent = last.elapsed();
        if silent >= hang || (start.elapsed() >= deadline && silent >= quiet) {
            stop(child);
            return Err(Error::Timeout);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits for `child` until `timeout` or `cancel`.
pub(crate) fn wait(
    child: &mut Child,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Option<i32>> {
    let until = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s.code()),
            Ok(None) => {}
            Err(e) => return Err(Error::Io(e.to_string())),
        }
        if cancel.load(Ordering::SeqCst) {
            stop(child);
            return Err(Error::Cancelled);
        }
        if Instant::now() >= until {
            stop(child);
            return Err(Error::Timeout);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The first of [`tool_candidates`] that is a file, or None.
pub fn find_tool(tool: &str, env_var: &str, setting: Option<&Path>) -> Option<PathBuf> {
    tool_candidates(tool, env_var, setting)
        .into_iter()
        .find(|p| p.is_file())
}

impl Fastboot {
    /// The program, by a setting or the usual places; None when not found.
    pub fn find(setting: Option<&Path>) -> Option<Fastboot> {
        candidates(setting)
            .into_iter()
            .find(|p| p.is_file())
            .map(Fastboot::at)
    }

    /// Runs with `args` (already checked), to its end.
    pub fn run(&self, args: &[String], timeout: Duration, cancel: &AtomicBool) -> Result<Output> {
        let mut child = command(&self.path)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Error::Io(format!("{}: {e}", self.path.display())))?;
        let out = capped(child.stdout.take().unwrap());
        let err = capped(child.stderr.take().unwrap());
        let status = wait(&mut child, timeout, cancel);
        let mut bytes = out.join().unwrap_or_default();
        bytes.extend(err.join().unwrap_or_default());
        let text = clean(&String::from_utf8_lossy(&bytes), MAX_OUTPUT);
        let status = status?;
        Ok(Output { status, text })
    }

    fn with_serial(serial: &str, rest: &[&str]) -> Result<Vec<String>> {
        if !valid_serial(serial) {
            return Err(Error::Refused("not a valid serial".into()));
        }
        let mut v = vec!["-s".to_owned(), serial.to_owned()];
        v.extend(rest.iter().map(|s| (*s).to_owned()));
        Ok(v)
    }

    pub fn devices(&self) -> Result<Vec<FbDevice>> {
        let o = self.run(
            &["devices".into(), "-l".into()],
            Duration::from_secs(10),
            &AtomicBool::new(false),
        )?;
        Ok(parse_devices(&o.text))
    }

    pub fn getvar_all(&self, serial: &str) -> Result<BTreeMap<String, String>> {
        let o = self.run(
            &Self::with_serial(serial, &["getvar", "all"])?,
            Duration::from_secs(20),
            &AtomicBool::new(false),
        )?;
        if o.status != Some(0) {
            return Err(Error::Failed {
                status: o.status,
                output: tail(&o.text),
            });
        }
        Ok(parse_vars(&o.text))
    }

    /// Whether the bootloader lets itself be unlocked (`fastboot flashing
    /// get_unlock_ability`, else the variable `unlock_ability`): Some(true)
    /// 1, Some(false) 0 - "OEM unlocking" is off, or the carrier forbids
    /// it; None when the phone does not say.
    pub fn unlock_ability(&self, serial: &str) -> Result<Option<bool>> {
        let o = self.run(
            &Self::with_serial(serial, &["flashing", "get_unlock_ability"])?,
            Duration::from_secs(20),
            &AtomicBool::new(false),
        )?;
        let parsed = parse_vars(&o.text);
        let said = parsed
            .get("get_unlock_ability")
            .or_else(|| parsed.get("unlock_ability"))
            .cloned();
        let said = match said {
            Some(v) => Some(v),
            None => self.getvar_all(serial)?.get("unlock_ability").cloned(),
        };
        Ok(match said.as_deref().map(str::trim) {
            Some("1") => Some(true),
            Some("0") => Some(false),
            _ => None,
        })
    }

    /// `fastboot fetch <partition> <out>` (fastbootd, unlocked, and only
    /// where the phone allows it): a partition's content into `out`. Not a
    /// change: nothing on the phone is written.
    pub fn fetch(
        &self,
        serial: &str,
        partition: &str,
        out: &Path,
        cancel: &AtomicBool,
    ) -> Result<()> {
        if !crate::valid_partition(partition) {
            return Err(Error::Refused("not a partition name".into()));
        }
        if !out.is_absolute() {
            return Err(Error::Refused("the output needs an absolute path".into()));
        }
        let o = self.run(
            &Self::with_serial(serial, &["fetch", partition, &out.display().to_string()])?,
            Duration::from_secs(600),
            cancel,
        )?;
        if o.status != Some(0) {
            return Err(Error::Failed {
                status: o.status,
                output: tail(&o.text),
            });
        }
        Ok(())
    }

    /// A change, written to a journal in `journal_dir`.
    pub fn change(
        &self,
        serial: &str,
        change: &Change,
        journal_dir: &Path,
        cancel: &AtomicBool,
    ) -> Result<(Output, PathBuf)> {
        let mut args = Self::with_serial(serial, &[])?;
        args.extend(change.args()?);
        let (path, token) = journal::create(journal_dir, serial, &args)?;
        let status = self.run_journaled(&args, &path, &token, change.timeout(), cancel);
        let text = journal::read(&path);
        // (chaos BUG-11) a failure says what may be left on the phone and
        // where the journal is; the journal's own marks are not shown
        let failed = |status: Option<i32>, why: &str| {
            let shown = without_marks(&text);
            let mut output = String::new();
            if let Some(w) = partly_done(&shown) {
                output.push_str(&w);
                output.push_str(" - ");
            }
            output.push_str(why);
            output.push_str(&tail(&shown));
            output.push_str(&format!(" (journal: {})", path.display()));
            Error::Failed { status, output }
        };
        let status = match status {
            Ok(s) => s,
            Err(Error::Timeout) => {
                return Err(failed(
                    None,
                    "stopped: no progress for a long time past the expected time: ",
                ));
            }
            Err(e) => return Err(e),
        };
        let out = Output {
            status,
            text: text.clone(),
        };
        if status != Some(0) {
            return Err(failed(status, ""));
        }
        Ok((out, path))
    }

    #[cfg(unix)]
    fn run_journaled(
        &self,
        args: &[String],
        journal: &Path,
        token: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Option<i32>> {
        // sh writes the end mark: also when this program is gone by then.
        // The script is fixed; the program, the journal and the token are
        // its arguments, never text in it.
        let script = r#"j="$1"; t="$2"; shift 2; "$@" >>"$j" 2>&1; rc=$?; printf 'BUDDY-EXIT %s %s\n' "$t" "$rc" >>"$j"; exit $rc"#;
        let mut child = command(Path::new("/bin/sh"))
            .arg("-c")
            .arg(script)
            .arg("buddy-fastboot")
            .arg(journal)
            .arg(token)
            .arg(&self.path)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::Io(e.to_string()))?;
        wait_progress(&mut child, journal, timeout, self.quiet, self.hang, cancel)
    }

    #[cfg(not(unix))]
    fn run_journaled(
        &self,
        args: &[String],
        journal: &Path,
        token: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Option<i32>> {
        let f = fs::OpenOptions::new()
            .append(true)
            .open(journal)
            .map_err(|e| Error::Io(e.to_string()))?;
        let f2 = f.try_clone().map_err(|e| Error::Io(e.to_string()))?;
        let mut child = command(&self.path)
            .args(args)
            .stdout(Stdio::from(f))
            .stderr(Stdio::from(f2))
            .spawn()
            .map_err(|e| Error::Io(e.to_string()))?;
        let r = wait_progress(&mut child, journal, timeout, self.quiet, self.hang, cancel);
        if let Ok(rc) = &r {
            let mut f = fs::OpenOptions::new()
                .append(true)
                .open(journal)
                .map_err(|e| Error::Io(e.to_string()))?;
            let _ = writeln!(f, "BUDDY-EXIT {token} {}", rc.unwrap_or(-1));
        }
        r
    }
}

/// The journal's text without its own BUDDY-JOURNAL / BUDDY-EXIT lines.
pub fn without_marks(text: &str) -> String {
    text.lines()
        .filter(|l| !l.starts_with("BUDDY-JOURNAL ") && !l.starts_with("BUDDY-EXIT "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a failed change may have left (chaos BUG-11): a write or erase
/// begun and not answered OKAY.
pub fn partly_done(text: &str) -> Option<String> {
    for l in text.lines().rev() {
        let begun = |verb: &str| {
            l.split_once(&format!("{verb} '"))
                .and_then(|(_, r)| r.split_once('\''))
                .map(|(p, _)| p.to_owned())
        };
        if let Some(p) = begun("Writing").filter(|_| !l.contains("OKAY")) {
            return Some(format!(
                "the partition {p} may be partly written: flash it again before restarting the phone"
            ));
        }
        if let Some(p) = begun("Erasing").filter(|_| !l.contains("OKAY")) {
            return Some(format!(
                "the partition {p} may be partly erased: erase or flash it again before restarting the phone"
            ));
        }
    }
    None
}

/// The end of an output, for an error message.
pub fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(4)..].join(" / ")
}

/// The journal of changes: one file per change, 0600 in a 0700 folder; the
/// first line names the change and a random token, the last the end mark.
pub mod journal {
    use super::*;

    /// The most bytes of a journal read back.
    pub const MAX: u64 = 2 * 1024 * 1024;

    fn token() -> String {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        let mut s = String::new();
        for i in 0..2u64 {
            let mut h = RandomState::new().build_hasher();
            h.write_u64(i);
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0),
            );
            s.push_str(&format!("{:016x}", h.finish()));
        }
        s
    }

    /// How long a journal of a change that ended is kept: they name a
    /// serial and the image paths (012-privacy I3). One that never ended
    /// (the cable, a crash) stays until the user has seen it.
    pub const KEEP: std::time::Duration = std::time::Duration::from_secs(30 * 86_400);

    /// Journals of changes that ended, older than [`KEEP`], removed.
    /// Returns how many went.
    pub fn prune(dir: &Path) -> usize {
        let Ok(rd) = fs::read_dir(dir) else {
            return 0;
        };
        let mut gone = 0;
        for e in rd.flatten() {
            let p = e.path();
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|d| d > KEEP);
            if old
                && e.file_type().is_ok_and(|t| t.is_file())
                && outcome(&read(&p)).is_some()
                && fs::remove_file(&p).is_ok()
            {
                gone += 1;
            }
        }
        gone
    }

    pub fn create(dir: &Path, serial: &str, args: &[String]) -> Result<(PathBuf, String)> {
        fs::create_dir_all(dir).map_err(|e| Error::Io(format!("{}: {e}", dir.display())))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
        let token = token();
        let when = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let path = dir.join(format!("change-{when}-{}.log", &token[..8]));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&path)
            .map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        writeln!(f, "BUDDY-JOURNAL {token} {serial} {}", args.join(" "))
            .map_err(|e| Error::Io(e.to_string()))?;
        Ok((path, token))
    }

    pub fn read(path: &Path) -> String {
        let mut b = Vec::new();
        if let Ok(f) = fs::File::open(path) {
            let _ = f.take(MAX).read_to_end(&mut b);
        }
        clean(&String::from_utf8_lossy(&b), MAX as usize)
    }

    /// How a change ended: Some(status) by its end mark (with the token of
    /// its first line), None while it runs or when it never ended.
    pub fn outcome(text: &str) -> Option<i32> {
        let first = text.lines().next()?;
        let token = first.strip_prefix("BUDDY-JOURNAL ")?.split(' ').next()?;
        let mark = format!("BUDDY-EXIT {token} ");
        text.lines()
            .rev()
            .find_map(|l| l.strip_prefix(&mark))
            .and_then(|rc| rc.trim().parse().ok())
    }

    /// The journals in `dir`, newest first, with how each ended.
    pub fn recent(dir: &Path, max: usize) -> Vec<(PathBuf, Option<i32>)> {
        let mut v: Vec<PathBuf> = fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "log"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v.truncate(max);
        v.into_iter()
            .map(|p| {
                let o = outcome(&read(&p));
                (p, o)
            })
            .collect()
    }
}

/// Shared cancel flag.
pub type CancelFlag = Arc<AtomicBool>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_mark_needs_the_token() {
        let t =
            "BUDDY-JOURNAL abc123 S1 -s S1 erase x\nfaked: BUDDY-EXIT abc 0\nBUDDY-EXIT wrong 0\n";
        assert_eq!(journal::outcome(t), None);
        let t = "BUDDY-JOURNAL abc123 S1 -s S1 erase x\nBUDDY-EXIT abc123 0\n";
        assert_eq!(journal::outcome(t), Some(0));
        let t = "BUDDY-JOURNAL abc123 S1 x\nout\nBUDDY-EXIT abc123 1\n";
        assert_eq!(journal::outcome(t), Some(1));
    }

    #[test]
    fn no_relative_candidates() {
        assert!(
            candidates(Some(Path::new("relative/fastboot")))
                .iter()
                .all(|p| p.is_absolute())
        );
    }
}
