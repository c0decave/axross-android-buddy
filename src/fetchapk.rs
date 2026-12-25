//! Fetch APK: an app that is not on the phone, taken from Google Play
//! through the connected phone and exported as APK files to this
//! computer - the app is never started and does not stay on the phone.
//! See docs/FETCH-APK.md for the user's side; here is the flow.
//!
//! 1. Checks: the phone answers, the Play Store is there, the app is not
//!    installed (for any user: if it is, only "Export APK" is offered - a
//!    plain pull, no install, no uninstall, never a removal of an app that
//!    was there), the screen is on and not locked (waited for, never
//!    bypassed: no wake, no dismiss-keyguard, no PIN).
//! 2. `am start -a android.intent.action.VIEW -d market://details?id=PKG
//!    -p com.android.vending`: the store's page for the app.
//! 3. `uiautomator dump`, read by [`crate::playstore`]: only a free Install
//!    button is pressed (`input tap` at its centre; the node is logged),
//!    then at most one safely identified "Got it" / "Continue" sheet. A
//!    price, an installed app, an update, "not compatible", a sign-in, an
//!    age or parental gate, a payment or permission sheet end the job with
//!    nothing pressed. A page this program can't read: the user is asked
//!    to tap Install themselves and the job goes on when the app appears.
//! 4. The journal ([`journal_add`]) is written BEFORE the first tap; it is
//!    cleared after the uninstall is verified. A start that finds an entry
//!    asks about the leftover ([`leftovers`], [`resolve_leftover`]).
//! 5. `pm path` until the app is there; the APKs (base and splits) pulled
//!    and verified against the phone's SHA-256 ([`packages::backup`]).
//! 6. `pm uninstall` for every user that has it, verified, the phone back
//!    to the home screen. This runs in every error path and on Cancel;
//!    a Cancel before the app appears also force-stops the store (its
//!    download) and looks once more.
//! 7. `PKG-VERSIONNAME-VERSIONCODE/` with the APKs, `info.json` and
//!    optionally one `.apks` ZIP.
//!
//! Never: a purchase, a lock bypass, a credential, an intent to the
//! fetched app (no `am start`, `monkey`, `am broadcast` of it: a freshly
//! installed app is "stopped" and runs no code until its first launch).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_device::{Cmd, Device, SHORT, cmd, info, packages};

use crate::appbatch::RowState;
use crate::jobs::{DeviceKey, Event, Jobs};
use crate::playstore::{self, Screen, Stop, UiNode};

/// How long the flow waits for what.
#[derive(Clone, Debug)]
pub struct Timing {
    /// Between two looks at the phone.
    pub poll: Duration,
    /// The phone's lock screen, waited for.
    pub unlock_wait: Duration,
    /// The store's page to show a button this program knows.
    pub page_wait: Duration,
    /// The download, after the tap.
    pub install_wait: Duration,
    /// The user's own tap, when the page was not readable.
    pub manual_wait: Duration,
    /// A look at the screen every this many polls while downloading.
    pub ui_every: u32,
    /// After the app appeared: wait, check its files stay the same.
    pub settle: Duration,
    /// After a Cancel before the app appeared: look once more this long.
    pub grace: Duration,
    /// Install taps (the first and its retries).
    pub max_taps: u32,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            poll: Duration::from_secs(1),
            unlock_wait: Duration::from_secs(120),
            page_wait: Duration::from_secs(25),
            install_wait: Duration::from_secs(900),
            manual_wait: Duration::from_secs(300),
            ui_every: 4,
            settle: Duration::from_millis(1500),
            grace: Duration::from_secs(8),
            max_taps: 3,
        }
    }
}

impl Timing {
    /// The tests': milliseconds.
    pub fn fast() -> Timing {
        Timing {
            poll: Duration::from_millis(5),
            unlock_wait: Duration::from_millis(400),
            page_wait: Duration::from_millis(600),
            install_wait: Duration::from_secs(8),
            manual_wait: Duration::from_millis(900),
            ui_every: 1,
            settle: Duration::from_millis(5),
            grace: Duration::from_millis(60),
            max_taps: 3,
        }
    }
}

/// What to fetch and where it goes.
#[derive(Clone, Debug)]
pub struct Request {
    pub serial: String,
    /// The packages, one after another.
    pub packages: Vec<String>,
    pub dest: PathBuf,
    /// Also one `.apks` ZIP of the APKs.
    pub zip: bool,
    /// The pending journal's file.
    pub journal: PathBuf,
    pub timing: Timing,
    /// A page this program can't read: ask the user to tap Install and go
    /// on (else the job ends with "not recognised").
    pub manual_fallback: bool,
}

/// What a job says while it runs (Event::Fetch).
#[derive(Clone, Debug)]
pub enum FetchEv {
    /// One row per package.
    Rows(Vec<String>),
    Row(usize, RowState),
    /// A line of the job log.
    Log(String),
    /// The download's progress shown by the store (None: unknown).
    Progress(Option<u8>),
    /// The user is asked to tap Install on the phone (why).
    Manual(String),
    /// This app is on the phone already: "Export APK" is offered.
    Installed(String),
    /// The end, and its summary.
    Done(String),
}

/// Why a package was not fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// Nothing was done: why (the store's state, a lock, no store).
    Refused(String),
    /// The app is on the phone already: only an export is possible.
    Installed,
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Refused(m) | FetchError::Failed(m) => f.write_str(m),
            FetchError::Installed => f.write_str("the app is on the phone already: use Export APK"),
            FetchError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl From<AdbError> for FetchError {
    fn from(e: AdbError) -> FetchError {
        match e {
            AdbError::Cancelled => FetchError::Cancelled,
            e => FetchError::Failed(e.to_string()),
        }
    }
}

/// A finished export.
#[derive(Clone, Debug)]
pub struct Exported {
    pub dir: PathBuf,
    pub zip: Option<PathBuf>,
    pub package: String,
    pub version_name: String,
    pub version_code: Option<u64>,
    pub files: usize,
    /// The signing certificate's SHA-256 (hex), as read.
    pub cert: Option<String>,
}

// ---------------------------------------------------------------- journal

/// One app buddy started to fetch and has not yet removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub serial: String,
    pub package: String,
    pub started: u64,
    pub buddy: String,
}

const MAX_JOURNAL: u64 = 64 * 1024;
const MAX_ENTRIES: usize = 64;

/// The journal's file next to the settings.
pub fn journal_path() -> PathBuf {
    crate::settings::path().with_file_name("fetch-pending.json")
}

// gui-worker: the journal's reads and writes
fn journal_read(path: &Path) -> Vec<Pending> {
    let Ok(Some(b)) = crate::settings::read_regular(path, MAX_JOURNAL as usize) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b) else {
        return Vec::new();
    };
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let package = e.get("package")?.as_str()?.to_owned();
                    cmd::is_package(&package).then_some(())?;
                    Some(Pending {
                        serial: e.get("serial")?.as_str()?.to_owned(),
                        package,
                        started: e.get("started")?.as_u64()?,
                        buddy: e
                            .get("buddy")
                            .and_then(|b| b.as_str())
                            .unwrap_or("")
                            .to_owned(),
                    })
                })
                .take(MAX_ENTRIES)
                .collect()
        })
        .unwrap_or_default()
}

// gui-worker: the journal's reads and writes
fn journal_write(path: &Path, list: &[Pending]) -> std::io::Result<()> {
    if list.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let v: Vec<serde_json::Value> = list
        .iter()
        .map(|p| {
            serde_json::json!({"serial": p.serial, "package": p.package, "started": p.started, "buddy": p.buddy})
        })
        .collect();
    let tmp = path.with_extension("json.tmp");
    let mut f = fs::File::create(&tmp)?;
    f.write_all(
        serde_json::to_string_pretty(&v)
            .unwrap_or_default()
            .as_bytes(),
    )?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)
}

/// Records that `package` is about to be installed on `serial`. Before the
/// first tap; an error stops the job (no record, no install).
// gui-worker: the fetch job
pub fn journal_add(path: &Path, serial: &str, package: &str) -> std::io::Result<()> {
    let mut l = journal_read(path);
    l.retain(|p| !(p.serial == serial && p.package == package));
    l.push(Pending {
        serial: serial.to_owned(),
        package: package.to_owned(),
        started: now_unix(),
        buddy: env!("CARGO_PKG_VERSION").to_owned(),
    });
    journal_write(path, &l)
}

/// Clears the record once the uninstall is verified.
// gui-worker: the fetch job
pub fn journal_clear(path: &Path, serial: &str, package: &str) -> std::io::Result<()> {
    let mut l = journal_read(path);
    let n = l.len();
    l.retain(|p| !(p.serial == serial && p.package == package));
    if l.len() == n && !path.exists() {
        return Ok(());
    }
    journal_write(path, &l)
}

/// What an earlier run left on `serial`'s account.
// gui-worker: the leftover check
pub fn leftovers(path: &Path, serial: &str) -> Vec<Pending> {
    journal_read(path)
        .into_iter()
        .filter(|p| p.serial == serial)
        .collect()
}

/// Settles a leftover: `remove` uninstalls the app (only if it is there)
/// and verifies; otherwise the record is only forgotten (the user keeps
/// the app: they may have installed it themselves since).
// gui-worker: the leftover job
pub fn resolve_leftover(
    dev: &Device,
    journal: &Path,
    p: &Pending,
    remove: bool,
) -> Result<String, String> {
    if remove {
        dev.still_same(&Cancel::new()).map_err(|e| e.to_string())?;
        match uninstall_everywhere(dev, &p.package) {
            Ok(true) => {}
            Ok(false) => {
                journal_clear(journal, &p.serial, &p.package).map_err(|e| e.to_string())?;
                return Ok(format!(
                    "{} is not on the phone: nothing to remove.",
                    p.package
                ));
            }
            Err(e) => return Err(e),
        }
    }
    journal_clear(journal, &p.serial, &p.package).map_err(|e| e.to_string())?;
    Ok(if remove {
        format!("{} was removed from the phone.", p.package)
    } else {
        format!(
            "{} stays on the phone; the note about it is gone.",
            p.package
        )
    })
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Seconds since 1970 as `2026-12-25T10:30:00Z`.
pub fn iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // (civil from days, H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

// -------------------------------------------------------------- the phone

type Emit<'a> = &'a mut dyn FnMut(FetchEv);

struct Flow<'a> {
    dev: &'a Device,
    req: &'a Request,
    cancel: &'a Cancel,
    emit: Emit<'a>,
}

impl Flow<'_> {
    fn log(&mut self, s: impl Into<String>) {
        (self.emit)(FetchEv::Log(s.into()));
    }

    /// Sleeps `d` in slices; false when cancelled.
    // gui-worker: the fetch job
    fn nap(&self, d: Duration) -> bool {
        let end = Instant::now() + d;
        loop {
            if self.cancel.is_cancelled() {
                return false;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(25)));
        }
    }

    fn check(&self) -> Result<(), FetchError> {
        if self.cancel.is_cancelled() {
            Err(FetchError::Cancelled)
        } else {
            Ok(())
        }
    }

    // gui-worker: the fetch job
    fn text(&self, c: &Cmd) -> Result<String, AdbError> {
        self.dev
            .run(c, &Ctl::timeout(SHORT).with_cancel(self.cancel))
            .map(|o| o.stdout_text())
    }

    /// The package is installed for any user.
    // gui-worker: the fetch job
    fn installed_anywhere(&self, pkg: &str) -> Result<bool, FetchError> {
        if !paths_of(self.dev, pkg)?.is_empty() {
            return Ok(true);
        }
        // (`pm path` says the current user's; the others' by their lists)
        for u in packages::users(self.dev).unwrap_or_default() {
            if packages::installed_for(self.dev, pkg, u)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The screen is on and the lock screen is not up; None: not readable.
    // gui-worker: the fetch job
    fn unlocked(&self) -> Option<bool> {
        let on = self
            .text(&Cmd::new("dumpsys").lit("power"))
            .ok()
            .and_then(|t| crate::unlock::parse_wakefulness(&t));
        let showing = self
            .text(&Cmd::new("dumpsys").lit("window").lit("policy"))
            .ok()
            .and_then(|t| crate::unlock::parse_keyguard(&t))
            .map(|(showing, _)| showing);
        match (on, showing) {
            (Some(false), _) | (_, Some(true)) => Some(false),
            (Some(true), Some(false)) => Some(true),
            _ => None,
        }
    }

    // gui-worker: the fetch job
    fn wait_unlocked(&mut self) -> Result<(), FetchError> {
        let t = &self.req.timing;
        let end = Instant::now() + t.unlock_wait;
        let mut said = false;
        loop {
            self.check()?;
            if self.unlocked() != Some(false) {
                if said {
                    self.log("The phone is unlocked: going on.");
                }
                return Ok(());
            }
            if !said {
                said = true;
                self.log(format!(
                    "The phone's screen is off or locked. Unlock it now (buddy never unlocks it); waiting up to {} s.",
                    self.req.timing.unlock_wait.as_secs().max(1)
                ));
            }
            if Instant::now() >= end {
                return Err(FetchError::Refused(Stop::Locked.say()));
            }
            if !self.nap(self.req.timing.poll) {
                return Err(FetchError::Cancelled);
            }
        }
    }

    /// `uiautomator dump`, parsed.
    // gui-worker: the fetch job
    fn dump(&self) -> Result<Vec<UiNode>, String> {
        let path = "/data/local/tmp/buddy-fetch-ui.xml";
        let c = Cmd::new("uiautomator")
            .lit("dump")
            .lit(path)
            .then(Cmd::new("cat").lit(path))
            .then(Cmd::new("rm").lit("-f").lit(path));
        let out = self
            .dev
            .run(
                &c,
                &Ctl::timeout(Duration::from_secs(25)).with_cancel(self.cancel),
            )
            .map_err(|e| e.to_string())?;
        let t = out.stdout_text();
        let Some(at) = t.find("<?xml").or_else(|| t.find("<hierarchy")) else {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(buddy_adb::text::clean_line(
                if why.trim().is_empty() {
                    t.trim()
                } else {
                    why.trim()
                },
                160,
            ));
        };
        Ok(playstore::parse_dump(&t[at..]))
    }

    // gui-worker: the fetch job
    fn key(&self, k: &'static str) {
        let _ = self.dev.run(
            &Cmd::new("input").lit("keyevent").lit(k),
            &Ctl::timeout(SHORT),
        );
    }

    // gui-worker: the fetch job
    fn tap(&self, x: i32, y: i32) -> Result<(), FetchError> {
        let c = Cmd::new("input")
            .lit("tap")
            .arg(&x.to_string())?
            .arg(&y.to_string())?;
        let o = self
            .dev
            .run(&c, &Ctl::timeout(SHORT).with_cancel(self.cancel))?;
        if o.status != 0 {
            return Err(FetchError::Failed(format!(
                "the tap was refused by the phone: {}",
                buddy_adb::text::clean_line(String::from_utf8_lossy(&o.stderr).trim(), 160)
            )));
        }
        Ok(())
    }

    /// Opens the store's page for `pkg`.
    // gui-worker: the fetch job
    fn open_page(&self, pkg: &str) -> Result<(), FetchError> {
        let c = Cmd::new("am")
            .lit("start")
            .lit("-a")
            .lit("android.intent.action.VIEW")
            .lit("-d")
            .arg(&format!("market://details?id={}", cmd::package(pkg)?))?
            .lit("-p")
            .lit("com.android.vending");
        let o = self.dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(20)).with_cancel(self.cancel),
        )?;
        let all = format!("{}{}", o.stdout_text(), String::from_utf8_lossy(&o.stderr));
        if o.status != 0 || all.contains("Error") {
            return Err(FetchError::Failed(format!(
                "the Play Store's page did not open: {}",
                buddy_adb::text::clean_line(all.trim(), 200)
            )));
        }
        Ok(())
    }

    fn stop_error(s: Stop) -> FetchError {
        FetchError::Refused(s.say())
    }

    /// The app is there for the current user (`pm path`: one cheap ask).
    // gui-worker: the fetch job
    fn appeared(&self, pkg: &str) -> Result<bool, FetchError> {
        Ok(!paths_of(self.dev, pkg)?.is_empty())
    }
}

/// The APK files `pm path` names for the current user; none when the
/// package is not there (`pm path` says nothing and ends with status 1).
/// Any other failure is an error: never taken for "not installed".
// gui-worker: the fetch job
fn paths_of(dev: &Device, pkg: &str) -> Result<Vec<Vec<u8>>, AdbError> {
    let o = dev.run(
        &Cmd::new("pm").lit("path").arg(cmd::package(pkg)?)?,
        &Ctl::timeout(SHORT),
    )?;
    let v: Vec<Vec<u8>> = o
        .stdout
        .split(|&c| c == b'\n')
        .filter_map(|l| l.strip_prefix(b"package:"))
        .map(|p| p.strip_suffix(b"\r").unwrap_or(p).to_vec())
        .collect();
    if !v.is_empty() {
        return Ok(v);
    }
    if o.status == 0 || (o.status == 1 && o.stdout.iter().all(u8::is_ascii_whitespace)) {
        return Ok(Vec::new());
    }
    Err(AdbError::Fail(format!(
        "pm path ended with status {} and no package line",
        o.status
    )))
}

/// Uninstalls `pkg` for every user that has it and checks it is gone:
/// Ok(true) it was there and is gone, Ok(false) it was not there.
// gui-worker: the fetch job
fn uninstall_everywhere(dev: &Device, pkg: &str) -> Result<bool, String> {
    let mut had = false;
    // (a second round: a download that lands between the two looks)
    for round in 0..2 {
        let users = packages::users(dev).map_err(|e| e.to_string())?;
        let mut users = if users.is_empty() {
            vec![packages::current_user(dev).map_err(|e| e.to_string())?]
        } else {
            users
        };
        users.sort_unstable();
        for u in &users {
            if packages::installed_for(dev, pkg, *u).map_err(|e| e.to_string())? {
                had = true;
                packages::uninstall(dev, pkg, *u)
                    .map_err(|e| format!("{pkg} could not be uninstalled for user {u}: {e}"))?;
            }
        }
        for u in &users {
            if packages::installed_for(dev, pkg, *u).map_err(|e| e.to_string())? {
                return Err(format!("{pkg} is still installed for user {u}"));
            }
        }
        match paths_of(dev, pkg) {
            Ok(v) if v.is_empty() => return Ok(had),
            Ok(_) if round == 0 => {}
            Ok(_) => return Err(format!("{pkg} is still on the phone (pm path)")),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!("{pkg} is still on the phone"))
}

/// What to do when a package's job ends.
struct Mark {
    /// The journal's entry is written (the first tap is near).
    journaled: bool,
    /// Install was tapped (or the user was asked to): a download may run.
    tapped: bool,
    /// The store's page was opened.
    opened: bool,
}

/// The job: each package one after another; the rows, the log and the
/// summary go to `emit`. Never panics on a phone that vanishes.
// gui-worker: the fetch job
pub fn run(
    dev: &Device,
    req: &Request,
    cancel: &Cancel,
    emit: &mut dyn FnMut(FetchEv),
) -> Vec<Result<Exported, FetchError>> {
    emit(FetchEv::Rows(req.packages.clone()));
    let mut results: Vec<Result<Exported, FetchError>> = Vec::new();
    let mut stopped = false;
    for (i, pkg) in req.packages.iter().enumerate() {
        if stopped || cancel.is_cancelled() {
            stopped = true;
            emit(FetchEv::Row(i, RowState::Skipped("cancelled".into())));
            results.push(Err(FetchError::Cancelled));
            continue;
        }
        emit(FetchEv::Row(i, RowState::Running("checking")));
        emit(FetchEv::Log(format!("== {pkg}")));
        let mut f = Flow {
            dev,
            req,
            cancel,
            emit: &mut *emit,
        };
        let r = fetch_one(&mut f, pkg, i);
        let row = match &r {
            Ok(x) => RowState::Done(format!(
                "exported to {} ({} file{})",
                x.dir.display(),
                x.files,
                if x.files == 1 { "" } else { "s" }
            )),
            Err(FetchError::Installed) => {
                emit(FetchEv::Installed(pkg.clone()));
                RowState::Asked
            }
            Err(FetchError::Cancelled) => {
                stopped = true;
                RowState::Skipped("cancelled".into())
            }
            Err(FetchError::Refused(m)) => RowState::Skipped(m.clone()),
            Err(FetchError::Failed(m)) => RowState::Failed(m.clone()),
        };
        emit(FetchEv::Row(i, row));
        if let Err(e) = &r {
            emit(FetchEv::Log(format!("{pkg}: {e}")));
        }
        results.push(r);
    }
    let ok = results.iter().filter(|r| r.is_ok()).count();
    let summary = if results.len() == 1 {
        match &results[0] {
            Ok(x) => format!("Fetched {} to {}", x.package, x.dir.display()),
            Err(e) => format!("Not fetched: {e}"),
        }
    } else {
        format!("{ok} of {} apps fetched", results.len())
    };
    emit(FetchEv::Done(summary));
    results
}

// gui-worker: the fetch job
fn fetch_one(f: &mut Flow<'_>, pkg: &str, row: usize) -> Result<Exported, FetchError> {
    // 1. the checks
    cmd::package(pkg)?;
    f.dev.still_same(f.cancel)?;
    if paths_of(f.dev, playstore::VENDING)?.is_empty() {
        return Err(FetchError::Refused(
            "The Play Store (com.android.vending) is not on this phone.".into(),
        ));
    }
    if f.installed_anywhere(pkg)? {
        return Err(FetchError::Installed);
    }
    let user = packages::current_user(f.dev).map_err(|_| {
        FetchError::Failed("The phone did not say its current user: nothing was done.".into())
    })?;
    (f.emit)(FetchEv::Row(
        row,
        RowState::Running("waiting for the unlocked screen"),
    ));
    f.wait_unlocked()?;
    f.log(format!(
        "The phone is ready (user {user}); {pkg} is not installed."
    ));

    let mut mark = Mark {
        journaled: false,
        tapped: false,
        opened: false,
    };
    let started = now_unix();
    let r = acquire(f, pkg, row, &mut mark);
    // 6. back to the home screen and the app off the phone, whatever
    // happened above
    let cleaned = restore(f, pkg, &mark, r.is_ok());
    let got = match (r, cleaned) {
        (Ok(staged), Ok(())) => staged,
        (Ok(staged), Err(why)) => {
            // (the APKs are safe on this computer; the phone still has it)
            let dir = write_export_for(f, pkg, staged, started);
            return Err(FetchError::Failed(format!(
                "{why} - the APKs were pulled{}, but {pkg} is STILL ON THE PHONE: uninstall it in the Apps tab",
                match dir {
                    Ok(x) => format!(" and exported to {}", x.dir.display()),
                    Err(_) => String::new(),
                }
            )));
        }
        (Err(e), Ok(())) => return Err(e),
        (Err(e), Err(why)) => {
            return Err(match e {
                FetchError::Cancelled => FetchError::Failed(format!(
                    "cancelled, but {why}: remove {pkg} from the phone yourself"
                )),
                e => FetchError::Failed(format!(
                    "{e}; and {why}: remove {pkg} from the phone yourself"
                )),
            });
        }
    };
    (f.emit)(FetchEv::Row(row, RowState::Running("writing the export")));
    write_export_for(f, pkg, got, started)
}

/// What was pulled while the app was on the phone.
struct Staged {
    dir: PathBuf,
    staging: PathBuf,
    details: packages::Details,
    installer: Option<String>,
    props: Vec<(String, String)>,
    density: String,
    installed_at: u64,
}

/// Steps 2 to 5: the page, the tap, the wait, the pull.
// gui-worker: the fetch job
fn acquire(f: &mut Flow<'_>, pkg: &str, row: usize, mark: &mut Mark) -> Result<Staged, FetchError> {
    let t = f.req.timing.clone();
    (f.emit)(FetchEv::Row(
        row,
        RowState::Running("opening the Play page"),
    ));
    f.log(format!(
        "am start -a android.intent.action.VIEW -d market://details?id={pkg} -p com.android.vending"
    ));
    mark.opened = true;
    f.open_page(pkg)?;
    // 3. the Install button
    let mut manual: Option<String> = None;
    let mut taps = 0u32;
    let page_end = Instant::now() + t.page_wait;
    let mut last = String::from("the page did not show");
    let button = loop {
        f.check()?;
        match f.dump() {
            Ok(nodes) => match playstore::classify(&nodes, false) {
                Screen::Install(h) => break Some(h),
                Screen::Stop(Stop::Elsewhere(p)) => {
                    last = format!("another app ({p}) is on the screen")
                }
                Screen::Stop(s) => return Err(Flow::stop_error(s)),
                Screen::Unclear(w) | Screen::Confirm(crate::playstore::Hit { label: w, .. }) => {
                    last = w
                }
            },
            Err(e) => last = format!("the screen could not be read ({e})"),
        }
        if Instant::now() >= page_end {
            break None;
        }
        if !f.nap(t.poll) {
            return Err(FetchError::Cancelled);
        }
    };
    // (the journal first: from here an app may land on the phone)
    journal_add(&f.req.journal, &f.req.serial, pkg).map_err(|e| {
        FetchError::Failed(format!(
            "the pending note could not be written ({e}): nothing was installed"
        ))
    })?;
    mark.journaled = true;
    if let Some(h) = &button {
        (f.emit)(FetchEv::Row(row, RowState::Running("pressing Install")));
        f.log(format!(
            "tap Install at {:?}: node {}",
            h.centre(),
            h.describe()
        ));
        mark.tapped = true;
        let (x, y) = h.centre();
        f.tap(x, y)?;
        taps = 1;
    } else if f.req.manual_fallback {
        manual = Some(format!("the store's page was not recognised ({last})"));
    } else {
        return Err(FetchError::Refused(format!(
            "The store's page was not recognised ({last}): nothing was tapped. Install the app yourself or try again."
        )));
    }
    // 4. wait for the package
    (f.emit)(FetchEv::Row(row, RowState::Running("downloading")));
    let start = Instant::now();
    let mut confirm_done = false;
    let mut gone_quiet = 0u32;
    let mut polls = 0u32;
    let mut shown: Option<u8> = None;
    let mut manual_started: Option<Instant> = None;
    loop {
        f.check()?;
        if f.appeared(pkg)? {
            break;
        }
        if manual.is_some() && manual_started.is_none() {
            let why = manual.clone().unwrap_or_default();
            f.log(format!(
                "Please tap Install on the phone yourself ({why}). Buddy taps nothing now and goes on when the app appears (up to {} s).",
                t.manual_wait.as_secs().max(1)
            ));
            (f.emit)(FetchEv::Manual(why));
            (f.emit)(FetchEv::Row(
                row,
                RowState::Running("waiting for your tap on the phone"),
            ));
            mark.tapped = true;
            manual_started = Some(Instant::now());
        }
        let limit = if manual_started.is_some() {
            t.manual_wait
        } else {
            t.install_wait
        };
        let since = manual_started.unwrap_or(start);
        if since.elapsed() >= limit {
            return Err(FetchError::Failed(if manual_started.is_some() {
                "no app appeared after the wait: Install was not tapped on the phone".into()
            } else {
                format!(
                    "the download did not finish within {:.1} s",
                    t.install_wait.as_secs_f32()
                )
            }));
        }
        polls += 1;
        if manual_started.is_none() && (polls - 1).is_multiple_of(t.ui_every.max(1)) {
            match f.dump() {
                Ok(nodes) => {
                    let p = playstore::progress(&nodes);
                    if p != shown {
                        shown = p;
                        (f.emit)(FetchEv::Progress(p));
                    }
                    match playstore::classify(&nodes, true) {
                        Screen::Confirm(h) if !confirm_done => {
                            confirm_done = true;
                            f.log(format!(
                                "tap confirmation at {:?}: node {}",
                                h.centre(),
                                h.describe()
                            ));
                            let (x, y) = h.centre();
                            f.tap(x, y)?;
                        }
                        Screen::Confirm(_) => {
                            return Err(FetchError::Refused(
                                "A second confirmation sheet appeared: buddy answers one only. Nothing more was tapped.".into(),
                            ));
                        }
                        Screen::Stop(Stop::Installed | Stop::Update | Stop::Elsewhere(_)) => {}
                        Screen::Stop(s) => return Err(Flow::stop_error(s)),
                        Screen::Install(h) => {
                            // (the tap did not take)
                            gone_quiet += 1;
                            if gone_quiet >= 3 {
                                gone_quiet = 0;
                                if taps < t.max_taps {
                                    taps += 1;
                                    f.log(format!(
                                        "Install is still shown; tap {taps} at {:?}: node {}",
                                        h.centre(),
                                        h.describe()
                                    ));
                                    let (x, y) = h.centre();
                                    f.tap(x, y)?;
                                } else if f.req.manual_fallback {
                                    manual =
                                        Some("the Install button did not react to the taps".into());
                                } else {
                                    return Err(FetchError::Failed(
                                        "The Install button did not react to the taps.".into(),
                                    ));
                                }
                            }
                        }
                        Screen::Unclear(_) => {}
                    }
                }
                Err(e) => f.log(format!("(the screen could not be read: {e})")),
            }
        }
        if !f.nap(t.poll) {
            return Err(FetchError::Cancelled);
        }
    }
    let installed_at = now_unix();
    f.log("The app is on the phone; it was not started.");
    (f.emit)(FetchEv::Progress(None));
    // (every part landed: the same files twice, a moment apart)
    let first = paths_of(f.dev, pkg)?;
    if !f.nap(t.settle) {
        return Err(FetchError::Cancelled);
    }
    if paths_of(f.dev, pkg)? != first {
        f.nap(t.settle);
    }
    // 5. the pull
    (f.emit)(FetchEv::Row(row, RowState::Running("pulling the APKs")));
    let details = packages::details(f.dev, pkg).unwrap_or_default();
    let installer = installer_of(f.dev, pkg);
    let props = read_props(f.dev);
    let density = read_density(f.dev);
    fs::create_dir_all(&f.req.dest)
        .map_err(|e| FetchError::Failed(format!("{}: {e}", f.req.dest.display())))?;
    let staging = unique_dir(&f.req.dest, &format!(".buddy-fetch-{pkg}"))
        .map_err(|e| FetchError::Failed(e.to_string()))?;
    let r = packages::backup(f.dev, pkg, &staging, f.cancel, &mut |_| {});
    // (a Cancel that came while the files were copied: not exported)
    let r = r.and_then(|dir| match f.check() {
        Ok(()) => Ok(dir),
        Err(_) => Err(AdbError::Cancelled),
    });
    match r {
        Ok(dir) => {
            f.log(format!(
                "{} APK file(s) pulled and checked against the phone's SHA-256.",
                count_apks(&dir)
            ));
            Ok(Staged {
                dir,
                staging,
                details,
                installer,
                props,
                density,
                installed_at,
            })
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            Err(e.into())
        }
    }
}

// gui-worker: the fetch job
fn count_apks(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|d| {
            d.filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "apk"))
                .count()
        })
        .unwrap_or(0)
}

/// Step 6. Whatever happened: the home screen, the store's download
/// ended, the app off the phone, the note cleared when that is verified.
// gui-worker: the fetch job
fn restore(f: &mut Flow<'_>, pkg: &str, mark: &Mark, fetched: bool) -> Result<(), String> {
    let t = f.req.timing.clone();
    if mark.opened {
        f.key("KEYCODE_HOME");
        f.log("Back to the home screen.");
    }
    // (only an app this job's note covers is ever removed)
    if !mark.journaled {
        return Ok(());
    }
    // (a download may still be running: the store is stopped, not the app)
    let mut stopped_store = fetched || !mark.tapped;
    if mark.tapped && !fetched {
        let ok = f
            .dev
            .run(
                &Cmd::new("am").lit("force-stop").lit(playstore::VENDING),
                &Ctl::timeout(SHORT),
            )
            .is_ok_and(|o| o.status == 0);
        stopped_store = ok;
        f.log(if ok {
            "The Play Store was stopped (its download ends)."
        } else {
            "The Play Store could not be stopped."
        });
    }
    // (this phone, not another one on a changed connection)
    if let Err(e) = f.dev.still_same(&Cancel::new()) {
        return Err(format!(
            "the phone could not be confirmed ({e}) - nothing was uninstalled"
        ));
    }
    // (a download that finished just now: looked for during the grace)
    let grace_end = Instant::now()
        + if mark.tapped && !fetched {
            t.grace
        } else {
            Duration::ZERO
        };
    let mut was_there = false;
    loop {
        match uninstall_everywhere(f.dev, pkg) {
            Ok(true) => {
                was_there = true;
                f.log(format!(
                    "{pkg} was uninstalled and the phone confirms it is gone."
                ));
                break;
            }
            Ok(false) => {}
            Err(e) => return Err(e),
        }
        if Instant::now() >= grace_end {
            break;
        }
        std::thread::sleep(t.poll.min(Duration::from_millis(100)));
    }
    if !was_there {
        f.log(format!("{pkg} is not on the phone."));
    }
    if stopped_store {
        journal_clear(&f.req.journal, &f.req.serial, pkg)
            .map_err(|e| format!("the pending note could not be cleared: {e}"))?;
    }
    Ok(())
}

// gui-worker: the fetch job
fn installer_of(dev: &Device, pkg: &str) -> Option<String> {
    let out = dev
        .run(
            &Cmd::new("pm")
                .lit("list")
                .lit("packages")
                .lit("-i")
                .arg(pkg)
                .ok()?,
            &Ctl::timeout(SHORT),
        )
        .ok()?
        .stdout_text();
    let head = format!("package:{pkg}");
    out.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(&head)?;
        let v = rest.trim().strip_prefix("installer=")?.trim();
        (!v.is_empty() && v != "null").then(|| v.to_owned())
    })
}

// gui-worker: the fetch job
fn read_props(dev: &Device) -> Vec<(String, String)> {
    info::props(
        dev,
        &[
            "ro.product.manufacturer",
            "ro.product.model",
            "ro.product.device",
            "ro.build.version.release",
            "ro.build.version.sdk",
            "ro.product.cpu.abilist",
            "ro.product.cpu.abi",
            "persist.sys.locale",
            "ro.product.locale",
        ],
    )
    .unwrap_or_default()
}

// gui-worker: the fetch job
fn read_density(dev: &Device) -> String {
    let t = dev
        .run(&Cmd::new("wm").lit("density"), &Ctl::timeout(SHORT))
        .map(|o| o.stdout_text())
        .unwrap_or_default();
    let mut phys = String::new();
    let mut over = String::new();
    for l in t.lines() {
        if let Some(v) = l.trim().strip_prefix("Physical density:") {
            phys = v.trim().to_owned();
        } else if let Some(v) = l.trim().strip_prefix("Override density:") {
            over = v.trim().to_owned();
        }
    }
    if over.is_empty() { phys } else { over }
}

// gui-worker: the fetch job
fn unique_dir(parent: &Path, stem: &str) -> std::io::Result<PathBuf> {
    for n in 1..1000 {
        let name = if n == 1 {
            stem.to_owned()
        } else {
            format!("{stem}-{n}")
        };
        let p = parent.join(name);
        match fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free folder name"))
}

/// A version name safe as part of a folder name.
pub fn safe_part(s: &str) -> String {
    let t: String = s
        .chars()
        .take(40)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let t = t.trim_matches(['.', '-']).to_owned();
    if t.is_empty() { "unknown".into() } else { t }
}

// gui-worker: the fetch job
fn sha256_file(p: &Path) -> std::io::Result<(String, u64)> {
    let mut f = fs::File::open(p)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        ctx.update(&buf[..k]);
        n += k as u64;
    }
    Ok((hex(ctx.finish().as_ref()), n))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// gui-worker: the fetch job
fn write_export_for(
    f: &mut Flow<'_>,
    pkg: &str,
    s: Staged,
    started: u64,
) -> Result<Exported, FetchError> {
    let r = write_export(f.req, pkg, &s, started);
    let _ = fs::remove_dir_all(&s.staging);
    match r {
        Ok(x) => {
            f.log(format!("Exported to {}", x.dir.display()));
            Ok(x)
        }
        Err(e) => Err(FetchError::Failed(format!(
            "the export could not be written: {e}"
        ))),
    }
}

/// The folder, `info.json` and the optional `.apks`.
// gui-worker: the fetch job
fn write_export(req: &Request, pkg: &str, s: &Staged, started: u64) -> std::io::Result<Exported> {
    let d = &s.details;
    let stem = format!(
        "{pkg}-{}-{}",
        safe_part(&d.version_name),
        d.version_code
            .map(|v| v.to_string())
            .unwrap_or_else(|| "unknown".into())
    );
    let dir = unique_dir(&req.dest, &stem)?;
    let r = write_into(req, pkg, s, started, &dir, &stem);
    if r.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    r
}

// gui-worker: the fetch job
fn write_into(
    req: &Request,
    pkg: &str,
    s: &Staged,
    started: u64,
    dir: &Path,
    stem: &str,
) -> std::io::Result<Exported> {
    let mut names: Vec<String> = fs::read_dir(&s.dir)?
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "apk"))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    // (the base first)
    names.sort_by(|a, b| (a != "base.apk", a).cmp(&(b != "base.apk", b)));
    let mut files = Vec::new();
    for n in &names {
        fs::rename(s.dir.join(n), dir.join(n))
            .or_else(|_| fs::copy(s.dir.join(n), dir.join(n)).map(|_| ()))?;
        let (sha, size) = sha256_file(&dir.join(n))?;
        files.push(serde_json::json!({"file": n, "size": size, "sha256": sha}));
    }
    // the signing certificate: the APK Signature Scheme v2/v3 block of the
    // base APK (buddy_cert), parsed here - never the phone's digest
    let base = dir.join(names.first().map(String::as_str).unwrap_or("base.apk"));
    let meta = crate::apkinfo::inspect_local(&base).ok();
    let (cert_current, cert_all, source, v1) = match meta.as_ref().and_then(|m| m.certs.as_ref()) {
        Some(c) => (
            c.current.map(|h| hex(&h)),
            c.all.iter().map(|h| hex(h)).collect::<Vec<_>>(),
            "APK Signature Scheme v2/v3 block of the base APK, parsed by buddy",
            meta.as_ref().is_some_and(|m| m.v1),
        ),
        None => (
            None,
            Vec::new(),
            "none: the base APK has no readable v2/v3 signature block",
            meta.as_ref().is_some_and(|m| m.v1),
        ),
    };
    let prop = |k: &str| {
        s.props
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty())
    };
    let finished = now_unix();
    let zip_name = format!("{stem}.apks");
    let (zip_path, zip_info) = if req.zip {
        let p = dir.join(&zip_name);
        write_apks(&p, dir, &names)?;
        let (sha, size) = sha256_file(&p)?;
        (
            Some(p),
            serde_json::json!({"file": zip_name, "size": size, "sha256": sha}),
        )
    } else {
        (None, serde_json::Value::Null)
    };
    let info = serde_json::json!({
        "package": pkg,
        "version_name": s.details.version_name,
        "version_code": s.details.version_code,
        "apks": files,
        "apks_zip": zip_info,
        "signing_certificate_sha256": cert_current,
        "signing_certificates_sha256_all": cert_all,
        "signing_certificate_source": source,
        "v1_signature_present": v1,
        "installer": s.installer,
        "installer_source": "pm list packages -i (the installer recorded by the package manager)",
        "built_for": {
            "manufacturer": prop("ro.product.manufacturer"),
            "model": prop("ro.product.model"),
            "device": prop("ro.product.device"),
            "android_release": prop("ro.build.version.release"),
            "sdk": prop("ro.build.version.sdk"),
            "abis": prop("ro.product.cpu.abilist").or_else(|| prop("ro.product.cpu.abi")),
            "density_dpi": if s.density.is_empty() { None } else { Some(s.density.clone()) },
            "locale": prop("persist.sys.locale").or_else(|| prop("ro.product.locale")),
            "note": "Google Play delivers the variant (splits) that fits this phone",
        },
        "fetch_started": iso_utc(started),
        "installed_on_phone": iso_utc(s.installed_at),
        "exported": iso_utc(finished),
        "buddy_version": env!("CARGO_PKG_VERSION"),
        "method": "Google Play on the connected phone (installed, pulled, uninstalled; never started)",
    });
    fs::write(
        dir.join("info.json"),
        serde_json::to_string_pretty(&info).unwrap_or_default() + "\n",
    )?;
    Ok(Exported {
        dir: dir.to_path_buf(),
        zip: zip_path,
        package: pkg.to_owned(),
        version_name: s.details.version_name.clone(),
        version_code: s.details.version_code,
        files: names.len(),
        cert: cert_current,
    })
}

/// A ZIP (stored, no compression; `.apks` as split installers read it) of
/// the APKs.
// gui-worker: the fetch job
pub fn write_apks(out: &Path, dir: &Path, names: &[String]) -> std::io::Result<()> {
    use buddy_fastboot::zip::Crc32;
    let mut w = std::io::BufWriter::new(fs::File::create(out)?);
    let mut central: Vec<u8> = Vec::new();
    let mut at: u64 = 0;
    let too_big = || std::io::Error::other("an APK is 4 GiB or more: no ZIP made");
    for n in names {
        let p = dir.join(n);
        let mut crc = Crc32::new();
        let mut size = 0u64;
        {
            let mut f = fs::File::open(&p)?;
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let k = f.read(&mut buf)?;
                if k == 0 {
                    break;
                }
                crc.update(&buf[..k]);
                size += k as u64;
            }
        }
        if size >= u64::from(u32::MAX) || at >= u64::from(u32::MAX) - size {
            return Err(too_big());
        }
        let (crc, size32, off) = (crc.finish(), size as u32, at as u32);
        let nb = n.as_bytes();
        let mut h = Vec::new();
        h.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        h.extend_from_slice(&[20, 0, 0, 8, 0, 0]); // version, flags (UTF-8), stored
        h.extend_from_slice(&[0, 0, 0x21, 0]); // time 0:00, date 1980-01-01
        h.extend_from_slice(&crc.to_le_bytes());
        h.extend_from_slice(&size32.to_le_bytes());
        h.extend_from_slice(&size32.to_le_bytes());
        h.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes());
        h.extend_from_slice(nb);
        w.write_all(&h)?;
        let mut f = fs::File::open(&p)?;
        let copied = std::io::copy(&mut f, &mut w)?;
        if copied != size {
            return Err(std::io::Error::other("an APK changed while it was zipped"));
        }
        at += h.len() as u64 + size;
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&[20, 0, 20, 0, 0, 8, 0, 0, 0, 0, 0x21, 0]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size32.to_le_bytes());
        central.extend_from_slice(&size32.to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 8]); // extra, comment, disk, internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(nb);
    }
    let cd_off = at as u32;
    w.write_all(&central)?;
    let mut e = Vec::new();
    e.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    e.extend_from_slice(&[0, 0, 0, 0]);
    e.extend_from_slice(&(names.len() as u16).to_le_bytes());
    e.extend_from_slice(&(names.len() as u16).to_le_bytes());
    e.extend_from_slice(&(central.len() as u32).to_le_bytes());
    e.extend_from_slice(&cd_off.to_le_bytes());
    e.extend_from_slice(&0u16.to_le_bytes());
    w.write_all(&e)?;
    w.flush()
}

/// "Export APK" of an app that is on the phone: a plain pull of its APKs
/// into the same export folder and `info.json` - no install, no uninstall,
/// no store, no screen.
// gui-worker: the export job
pub fn export_installed(
    dev: &Device,
    req: &Request,
    pkg: &str,
    cancel: &Cancel,
    emit: &mut dyn FnMut(FetchEv),
) -> Result<Exported, FetchError> {
    cmd::package(pkg)?;
    dev.still_same(cancel)?;
    let mut f = Flow {
        dev,
        req,
        cancel,
        emit,
    };
    if !f.installed_anywhere(pkg)? {
        return Err(FetchError::Failed(format!(
            "{pkg} is not installed on the phone"
        )));
    }
    f.log(format!(
        "Exporting {pkg}: a plain pull; nothing is installed or uninstalled."
    ));
    let details = packages::details(dev, pkg).unwrap_or_default();
    let installer = installer_of(dev, pkg);
    let props = read_props(dev);
    let density = read_density(dev);
    fs::create_dir_all(&req.dest)
        .map_err(|e| FetchError::Failed(format!("{}: {e}", req.dest.display())))?;
    let staging = unique_dir(&req.dest, &format!(".buddy-fetch-{pkg}"))
        .map_err(|e| FetchError::Failed(e.to_string()))?;
    let started = now_unix();
    let dir = match packages::backup(dev, pkg, &staging, cancel, &mut |_| {}) {
        Ok(d) => d,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e.into());
        }
    };
    let staged = Staged {
        dir,
        staging,
        details,
        installer,
        props,
        density,
        installed_at: started,
    };
    write_export_for(&mut f, pkg, staged, started)
}

// ------------------------------------------------------------ the job (GUI)

/// Starts the job on a worker; its events arrive as `Event::Fetch`.
pub fn start(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    req: Request,
    cancel: Cancel,
    export_only: bool,
) {
    jobs.spawn("fetch-apk", move |jobs| {
        // (quitting asks first: an app may be on the phone)
        let _guard = jobs.critical_guard();
        let mut emit = |ev: FetchEv| {
            jobs.send(
                Event::Fetch {
                    key: key.clone(),
                    id,
                    ev,
                },
                None,
            );
        };
        if export_only {
            let pkg = req.packages.first().cloned().unwrap_or_default();
            emit(FetchEv::Rows(vec![pkg.clone()]));
            emit(FetchEv::Row(0, RowState::Running("pulling the APKs")));
            let r = export_installed(&dev, &req, &pkg, &cancel, &mut emit);
            let (row, sum) = match &r {
                Ok(x) => (
                    RowState::Done(format!("exported to {}", x.dir.display())),
                    format!("Exported {pkg} to {}", x.dir.display()),
                ),
                Err(FetchError::Cancelled) => {
                    (RowState::Skipped("cancelled".into()), "Cancelled".into())
                }
                Err(e) => (
                    RowState::Failed(e.to_string()),
                    format!("Not exported: {e}"),
                ),
            };
            emit(FetchEv::Row(0, row));
            emit(FetchEv::Done(sum));
        } else {
            run(&dev, &req, &cancel, &mut emit);
        }
    });
}

/// Settles a leftover on a worker; the answer is `Event::FetchLeftover`.
pub fn start_leftover(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    journal: PathBuf,
    p: Pending,
    remove: bool,
) {
    jobs.spawn("fetch-leftover", move |jobs| {
        let result = resolve_leftover(&dev, &journal, &p, remove);
        jobs.send(
            Event::FetchLeftover {
                key,
                package: p.package,
                result,
            },
            None,
        );
    });
}

/// Looks for leftovers of `serial` on a worker (`Event::FetchLeftovers`).
pub fn start_leftover_check(jobs: &Jobs, key: DeviceKey, dev: Device, journal: PathBuf) {
    jobs.spawn("fetch-leftover-check", move |jobs| {
        let mut found = Vec::new();
        for p in leftovers(&journal, &key.serial) {
            // (not on the phone: the note is stale, gone silently)
            match packages::users(&dev).and_then(|us| {
                let mut any = false;
                for u in us {
                    any |= packages::installed_for(&dev, &p.package, u)?;
                }
                Ok(any)
            }) {
                Ok(false) => {
                    let _ = journal_clear(&journal, &p.serial, &p.package);
                }
                Ok(true) => found.push(p),
                Err(_) => found.push(p),
            }
        }
        if !found.is_empty() {
            jobs.send(Event::FetchLeftovers { key, found }, None);
        }
    });
}
