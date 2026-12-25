//! Fetch APK: an app that is not on the phone, taken from Google Play
//! through the connected phone and exported as APK files to this
//! computer - the app is never started by buddy and does not stay on the
//! phone. See docs/APPS.md for the user's side; here is the flow.
//!
//! 1. Checks: the phone answers, the Play Store is there, the app is not
//!    installed (for any user: if it is, only "Export APK" is offered - a
//!    plain pull, no install, no uninstall, never a removal of an app that
//!    was there), the screen is on and not locked (waited for, never
//!    bypassed: no wake, no dismiss-keyguard, no PIN).
//! 2. HOME, then `am start -a android.intent.action.VIEW -d
//!    market://details?id=PKG -p com.android.vending
//!    --activity-clear-task --activity-new-task`: the store's page for the
//!    app, in a task that starts new.
//! 3. The page is PROVED before any tap ([`Flow::prove`]): the resumed
//!    activity is the store's, its intent names this package
//!    (`dumpsys activity activities`), its window has the focus
//!    (`dumpsys window windows`), the page's title is not the previous
//!    app's, and two looks (`uiautomator dump`, read by
//!    [`crate::playstore`]) a moment apart, with the same proof around
//!    them, show the same free Install button in the page's header - not
//!    in a list or carousel, not near an advertisement's marker. Only that
//!    button is pressed (`input tap` at its centre; the node is logged),
//!    then at most one safely identified "Got it" / "Continue" sheet,
//!    proved the same way. A price, an installed app, an update, "not
//!    compatible", a sign-in, an age or parental gate, a payment or
//!    permission sheet end the job with nothing pressed. A page that can't
//!    be proved: the user is asked to tap Install themselves and the job
//!    goes on when the app appears (buddy taps nothing then).
//! 4. The journal ([`journal_add`]) is written BEFORE the first tap, keyed
//!    by the phone's serial and android_id and locked against a second
//!    writer; it is cleared after the uninstall is verified. A start that
//!    finds an entry asks about the leftover ([`leftovers`],
//!    [`resolve_leftover`]).
//! 5. `pm path` until the app is there - no screen needed, a lock during
//!    the download changes nothing; the APKs (base and splits) pulled and
//!    verified against the phone's SHA-256 ([`packages::backup`]).
//! 6. `pm uninstall` for every user that has it, verified, the phone back
//!    to the home screen - only if buddy's own tap (or the one it asked
//!    the user for) started the install and the package manager names the
//!    store as its installer. This runs in every error path and on Cancel;
//!    a Cancel before the app appears also force-stops the store (its
//!    download; that ends the user's other downloads in it too) and looks
//!    once more.
//! 7. `PKG-VERSIONNAME-VERSIONCODE/` with the APKs, `info.json` and
//!    optionally one `.apks` ZIP.
//!
//! Never: a purchase, a lock bypass, a credential, an intent to the
//! fetched app (no `am start`, `monkey`, `am broadcast` of it: buddy never
//! launches it; Android keeps a freshly installed app in the stopped
//! state until something starts it).

use std::cell::{Cell, RefCell};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_device::{Cmd, Device, SHORT, cmd, info, packages};

use crate::appbatch::RowState;
use crate::jobs::{DeviceKey, Event, Jobs};
use crate::playstore::{self, Ctx, Hit, Screen, Stop, UiNode};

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
    /// A page this program can't prove: ask the user to tap Install and go
    /// on (else the job ends with "not recognised").
    pub manual_fallback: bool,
    /// Open the page and tap nothing at all: the user taps Install
    /// ("continue anyway" after a refusal the user thinks is wrong).
    pub manual_only: bool,
    /// Debug: save every screen dump, redacted ([`playstore::redact`]), in
    /// a folder of its own below this one.
    pub debug_dumps: Option<PathBuf>,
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
    /// The job ended on a screen it would not press: "continue anyway, I
    /// tap myself" is offered for this package.
    CanContinue(String),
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
    /// What the user should know (no ZIP made, the app left on the phone).
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- journal

/// One app buddy started to fetch and has not yet removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub serial: String,
    /// The phone's android_id as read when the job began ("" where the
    /// phone gave none): twin serials are told apart by it.
    pub android_id: String,
    pub package: String,
    pub started: u64,
    pub buddy: String,
}

impl Pending {
    /// This note is the phone's: the serial is the same and the android_ids
    /// are the same - or one side has none (then the user is asked; see
    /// [`Pending::surely`]).
    fn may_be(&self, serial: &str, android_id: &str) -> bool {
        self.serial == serial
            && (self.android_id == android_id
                || self.android_id.is_empty()
                || android_id.is_empty())
    }

    /// Certain: both android_ids are known and equal (only then may a note
    /// be dropped without asking).
    pub fn surely(&self, serial: &str, android_id: &str) -> bool {
        self.serial == serial && !android_id.is_empty() && self.android_id == android_id
    }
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
                    let text = |k: &str| e.get(k).and_then(|b| b.as_str()).unwrap_or("").to_owned();
                    Some(Pending {
                        serial: e.get("serial")?.as_str()?.to_owned(),
                        android_id: text("android_id"),
                        package,
                        started: e.get("started")?.as_u64()?,
                        buddy: text("buddy"),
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
            serde_json::json!({"serial": p.serial, "android_id": p.android_id, "package": p.package, "started": p.started, "buddy": p.buddy})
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

static JOURNAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs a read-change-write of the journal alone: one at a time in this
/// process (a mutex) and in all of them (an OS lock on a file beside the
/// journal), so two phones' jobs, or two buddy windows, can't lose each
/// other's entries. The write itself is a write-and-rename.
// gui-worker: the journal's reads and writes
fn journal_locked<R>(path: &Path, f: impl FnOnce() -> std::io::Result<R>) -> std::io::Result<R> {
    let _g = JOURNAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("json.lock"))?;
    lock.lock()?;
    let r = f();
    let _ = lock.unlock();
    r
}

/// Records that `package` is about to be installed on the phone `serial` /
/// `android_id`. Before the first tap; an error stops the job (no record,
/// no install).
// gui-worker: the fetch job
pub fn journal_add(
    path: &Path,
    serial: &str,
    android_id: &str,
    package: &str,
) -> std::io::Result<()> {
    journal_locked(path, || {
        let mut l = journal_read(path);
        l.retain(|p| !(p.serial == serial && p.android_id == android_id && p.package == package));
        l.push(Pending {
            serial: serial.to_owned(),
            android_id: android_id.to_owned(),
            package: package.to_owned(),
            started: now_unix(),
            buddy: env!("CARGO_PKG_VERSION").to_owned(),
        });
        journal_write(path, &l)
    })
}

/// Clears this phone's record once the uninstall is verified. Only the
/// entry with exactly this serial AND android_id: another phone's note is
/// never touched.
// gui-worker: the fetch job
pub fn journal_clear(
    path: &Path,
    serial: &str,
    android_id: &str,
    package: &str,
) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    journal_locked(path, || {
        let mut l = journal_read(path);
        let n = l.len();
        l.retain(|p| !(p.serial == serial && p.android_id == android_id && p.package == package));
        if l.len() == n {
            return Ok(());
        }
        journal_write(path, &l)
    })
}

/// What an earlier run left on this phone's account: the notes of this
/// serial whose android_id is this phone's (or unknown on a side).
// gui-worker: the leftover check
pub fn leftovers(path: &Path, serial: &str, android_id: &str) -> Vec<Pending> {
    journal_read(path)
        .into_iter()
        .filter(|p| p.may_be(serial, android_id))
        .collect()
}

/// Settles a leftover: `remove` uninstalls the app (only if it is there,
/// and only on the phone the note is about) and verifies; otherwise the
/// record is only forgotten (the user keeps the app: they may have
/// installed it themselves since).
// gui-worker: the leftover job
pub fn resolve_leftover(
    dev: &Device,
    journal: &Path,
    p: &Pending,
    remove: bool,
) -> Result<String, String> {
    let mine = dev.android_id.clone().unwrap_or_default();
    if !p.android_id.is_empty() && !mine.is_empty() && p.android_id != mine {
        return Err(format!(
            "The note about {} is another phone's (a different android_id): nothing was done.",
            p.package
        ));
    }
    if remove {
        dev.still_same(&Cancel::new()).map_err(|e| e.to_string())?;
        match uninstall_everywhere(dev, &p.package) {
            Ok(true) => {}
            Ok(false) => {
                journal_clear(journal, &p.serial, &p.android_id, &p.package)
                    .map_err(|e| e.to_string())?;
                return Ok(format!(
                    "{} is not on the phone: nothing to remove.",
                    p.package
                ));
            }
            Err(e) => return Err(e),
        }
    }
    journal_clear(journal, &p.serial, &p.android_id, &p.package).map_err(|e| e.to_string())?;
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
    /// The package of this job (for the debug folder's name).
    job: String,
    /// In: the title of the page the job before this one tapped on.
    prev_title: Option<String>,
    /// Out: the title of the page this job tapped on.
    last_title: Option<String>,
    /// Titles the page must NOT show (the previous app's, still drawn).
    avoid: Vec<String>,
    /// The job ended on a screen it would not press: "continue" is offered.
    can_continue: bool,
    dumps_n: Cell<u32>,
    dump_dir: RefCell<Option<PathBuf>>,
}

/// What a proof of the screen came to.
enum Proof {
    /// The button, proved twice with the same page around it.
    Hit(Hit),
    /// A screen this program never presses (why).
    Stop(Stop),
    /// Not proved (why): nothing is tapped.
    Not(String),
}

/// What [`Flow::prove`] looks for.
enum Mode<'a> {
    /// The page's Install button, first sight.
    First,
    /// The same button as before, right before the tap.
    Same(&'a Hit),
    /// After the tap: the same button again (a retry).
    Retry(&'a Hit),
    /// After the tap: the one sheet to answer, on the page of this title.
    Confirm(&'a str),
}

const DUMP_FILE: &str = "/data/local/tmp/buddy-fetch-ui.xml";

impl<'a> Flow<'a> {
    fn new(
        dev: &'a Device,
        req: &'a Request,
        cancel: &'a Cancel,
        emit: Emit<'a>,
        job: &str,
        prev_title: Option<String>,
    ) -> Flow<'a> {
        Flow {
            dev,
            req,
            cancel,
            emit,
            job: job.to_owned(),
            prev_title,
            last_title: None,
            avoid: Vec::new(),
            can_continue: false,
            dumps_n: Cell::new(0),
            dump_dir: RefCell::new(None),
        }
    }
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

    /// `uiautomator dump`, parsed. The file on the phone is removed in the
    /// same command (and again at the job's start and end); nothing of the
    /// dump's text goes to the log or to an error: it can hold the
    /// account's name or address.
    // gui-worker: the fetch job
    fn dump(&self, tag: &str) -> Result<Vec<UiNode>, String> {
        let c = Cmd::new("uiautomator")
            .lit("dump")
            .lit(DUMP_FILE)
            .then(Cmd::new("cat").lit(DUMP_FILE))
            .then(Cmd::new("rm").lit("-f").lit(DUMP_FILE));
        let out = self
            .dev
            .run(
                &c,
                &Ctl::timeout(Duration::from_secs(25)).with_cancel(self.cancel),
            )
            .map_err(|e| e.to_string())?;
        let t = out.stdout_text();
        let Some(at) = t.find("<?xml").or_else(|| t.find("<hierarchy")) else {
            let why = format!("{t} {}", String::from_utf8_lossy(&out.stderr)).to_lowercase();
            return Err(if why.contains("idle state") {
                "uiautomator could not get an idle state (the screen keeps changing)".into()
            } else if why.contains("null root") {
                "uiautomator found no screen (null root node)".into()
            } else {
                format!("no screen dump came back ({} bytes)", t.len())
            });
        };
        self.save_dump(tag, &t[at..]);
        Ok(playstore::parse_dump(&t[at..]))
    }

    /// The debug option: the dump, redacted, in a folder of its own.
    // gui-worker: the fetch job
    fn save_dump(&self, tag: &str, xml: &str) {
        let Some(base) = &self.req.debug_dumps else {
            return;
        };
        let mut dir = self.dump_dir.borrow_mut();
        if dir.is_none() {
            let made = fs::create_dir_all(base)
                .and_then(|()| unique_dir(base, &format!("dumps-{}", safe_part(&self.job))));
            *dir = made.ok();
        }
        let Some(d) = dir.as_ref() else {
            return;
        };
        let n = self.dumps_n.get() + 1;
        self.dumps_n.set(n);
        let _ = fs::write(
            d.join(format!("{n:03}-{}.xml", safe_part(tag))),
            playstore::redact(xml),
        );
    }

    /// Removes the dump file from the phone.
    // gui-worker: the fetch job
    fn clean_dump_file(&self) {
        let _ = self.dev.run(
            &Cmd::new("rm").lit("-f").lit(DUMP_FILE),
            &Ctl::timeout(SHORT),
        );
    }

    /// What is in front: the resumed activity, its intent's package and the
    /// focused window.
    // gui-worker: the fetch job
    fn foreground(&self) -> Result<playstore::Foreground, String> {
        let act = self
            .text(&Cmd::new("dumpsys").lit("activity").lit("activities"))
            .map_err(|e| format!("the front activity could not be read ({e})"))?;
        let win = self
            .text(&Cmd::new("dumpsys").lit("window").lit("windows"))
            .map_err(|e| format!("the focused window could not be read ({e})"))?;
        let (resumed, intent_id) = playstore::parse_resumed(&act);
        Ok(playstore::Foreground {
            resumed,
            intent_id,
            focus: playstore::parse_focus(&win),
        })
    }

    /// Proves the screen before a tap: the front page is the store's page
    /// of `pkg` (activity, intent, focus), and two looks a moment apart,
    /// each inside the same proof, give the same button. Nothing is
    /// tapped here.
    // gui-worker: the fetch job
    fn prove(&self, pkg: &str, mode: Mode<'_>, tag: &str) -> Result<Proof, FetchError> {
        let confirm = matches!(mode, Mode::Confirm(_));
        let after_tap = !matches!(mode, Mode::First | Mode::Same(_));
        let want_title = match &mode {
            Mode::Confirm(t) => Some(*t),
            Mode::Retry(h) => Some(h.title.as_str()),
            _ => None,
        };
        let ctx = Ctx {
            title: want_title,
            ..Ctx::new(pkg, after_tap)
        };
        let proof = |fg: &playstore::Foreground| -> Result<(), Proof> {
            if fg
                .resumed
                .as_deref()
                .is_some_and(|p| p == "com.android.systemui" || p.contains("keyguard"))
            {
                return Err(Proof::Stop(Stop::Locked));
            }
            if confirm {
                // (a sheet: the store's window, in front, on no other app's page)
                let ok = fg.resumed.as_deref() == Some(playstore::VENDING)
                    && fg.focus.as_deref() == Some(playstore::VENDING)
                    && fg.intent_id.as_deref().is_none_or(|id| id == pkg);
                return if ok {
                    Ok(())
                } else {
                    Err(Proof::Not(
                        "the store's sheet is not provably in front".into(),
                    ))
                };
            }
            playstore::page_proof(fg, pkg).map_err(Proof::Not)
        };
        let look = |n: u32| -> Result<(playstore::Foreground, Vec<UiNode>), Proof> {
            let fg = self.foreground().map_err(Proof::Not)?;
            proof(&fg)?;
            let nodes = self
                .dump(&format!("{tag}-{n}"))
                .map_err(|e| Proof::Not(format!("the screen could not be read ({e})")))?;
            // (the previous app's page, still drawn: never read)
            if let Some(t) = playstore::page_title(&nodes)
                && self.avoid.contains(&t)
            {
                return Err(Proof::Not(
                    "the page still shows the previous app (the store has not repainted)".into(),
                ));
            }
            Ok((fg, nodes))
        };
        let pick = |nodes: &[UiNode]| -> Result<Hit, Proof> {
            match (playstore::classify(nodes, &ctx), &mode) {
                (Screen::Install(h), Mode::First | Mode::Same(_) | Mode::Retry(_)) => Ok(h),
                (Screen::Confirm(h), Mode::Confirm(_)) => Ok(h),
                (Screen::Stop(Stop::Elsewhere(p)), _) => {
                    Err(Proof::Not(format!("another app ({p}) is on the screen")))
                }
                (Screen::Stop(s), _) => Err(Proof::Stop(s)),
                (Screen::Unclear(w), _) => Err(Proof::Not(w)),
                (Screen::Install(h), _) | (Screen::Confirm(h), _) => Err(Proof::Not(format!(
                    "{} is on the screen, not what is looked for",
                    h.label
                ))),
            }
        };
        let first = match look(1).and_then(|(fg, n)| pick(&n).map(|h| (fg, h))) {
            Ok(x) => x,
            Err(p) => return Ok(p),
        };
        let (fg1, h1) = first;
        if let Mode::Same(h) | Mode::Retry(h) = &mode
            && !h1.same_node(h)
        {
            return Ok(Proof::Not(
                "the button on the screen is not the one tapped before".into(),
            ));
        }
        if !self.nap((self.req.timing.poll / 2).max(Duration::from_millis(2))) {
            return Err(FetchError::Cancelled);
        }
        let second = look(2).and_then(|(fg, n)| pick(&n).map(|h| (fg, h)));
        match second {
            Ok((fg2, h2)) if fg2 == fg1 && h2 == h1 => Ok(Proof::Hit(h1)),
            Ok(_) => Ok(Proof::Not(
                "the screen changed between two looks: nothing was tapped".into(),
            )),
            Err(p) => Ok(p),
        }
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
            .lit("com.android.vending")
            .lit("--activity-clear-task")
            .lit("--activity-new-task");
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
    /// Buddy tapped Install (or asked the user to, in the manual way): the
    /// install is buddy's. Only then may anything be removed.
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
    let mut prev_title: Option<String> = None;
    for (i, pkg) in req.packages.iter().enumerate() {
        if stopped || cancel.is_cancelled() {
            stopped = true;
            emit(FetchEv::Row(i, RowState::Skipped("cancelled".into())));
            results.push(Err(FetchError::Cancelled));
            continue;
        }
        emit(FetchEv::Row(i, RowState::Running("checking")));
        emit(FetchEv::Log(format!("== {pkg}")));
        let mut f = Flow::new(dev, req, cancel, &mut *emit, pkg, prev_title.clone());
        let r = fetch_one(&mut f, pkg, i);
        let (can_continue, last_title) = (f.can_continue, f.last_title.take());
        drop(f);
        if last_title.is_some() {
            prev_title = last_title;
        }
        if can_continue {
            emit(FetchEv::CanContinue(pkg.clone()));
        }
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
    let mut notes: Vec<String> = Vec::new();
    let got = match (r, cleaned) {
        (Ok(staged), Ok(n)) => {
            notes.extend(n);
            staged
        }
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
        (Err(e), Ok(_)) => return Err(e),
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
    let mut x = write_export_for(f, pkg, got, started)?;
    x.notes.extend(notes);
    Ok(x)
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

/// Steps 2 to 5: the page, the proof, the tap, the wait, the pull.
// gui-worker: the fetch job
fn acquire(f: &mut Flow<'_>, pkg: &str, row: usize, mark: &mut Mark) -> Result<Staged, FetchError> {
    let t = f.req.timing.clone();
    (f.emit)(FetchEv::Row(
        row,
        RowState::Running("opening the Play page"),
    ));
    f.clean_dump_file();
    // (a clean state: the home screen first, and what the store still
    // draws of an earlier page is never taken for this one)
    mark.opened = true;
    f.key("KEYCODE_HOME");
    if !f.nap(t.poll.min(Duration::from_millis(300))) {
        return Err(FetchError::Cancelled);
    }
    f.avoid.clear();
    if let Some(p) = f.prev_title.clone() {
        f.avoid.push(p);
    }
    if let Ok(nodes) = f.dump("before")
        && nodes.iter().any(|n| n.package == playstore::VENDING)
        && let Some(title) = playstore::page_title(&nodes)
    {
        f.avoid.push(title);
    }
    f.log(format!(
        "am start -a android.intent.action.VIEW -d market://details?id={pkg} -p com.android.vending --activity-clear-task --activity-new-task"
    ));
    f.open_page(pkg)?;
    // 3. the page, proved, and its Install button
    let mut manual: Option<String> = None;
    let mut taps = 0u32;
    let mut first: Option<Hit> = None;
    if f.req.manual_only {
        manual = Some("you chose to tap Install yourself".into());
    } else {
        let page_end = Instant::now() + t.page_wait;
        let mut last = String::from("the page did not show");
        loop {
            f.check()?;
            match f.prove(pkg, Mode::First, "page")? {
                Proof::Hit(h) => {
                    first = Some(h);
                    break;
                }
                Proof::Stop(s) => {
                    f.can_continue = !matches!(s, Stop::Locked | Stop::Elsewhere(_));
                    return Err(Flow::stop_error(s));
                }
                Proof::Not(w) => last = w,
            }
            if Instant::now() >= page_end {
                break;
            }
            if !f.nap(t.poll) {
                return Err(FetchError::Cancelled);
            }
        }
        if first.is_none() {
            if f.req.manual_fallback {
                manual = Some(format!("the store's page could not be proved ({last})"));
            } else {
                f.can_continue = true;
                return Err(FetchError::Refused(format!(
                    "The store's page was not recognised ({last}): nothing was tapped. Install the app yourself or try again."
                )));
            }
        }
    }
    // (the journal first: from here an app may land on the phone)
    let phone_id = f.dev.android_id.clone().unwrap_or_default();
    journal_add(&f.req.journal, &f.req.serial, &phone_id, pkg).map_err(|e| {
        FetchError::Failed(format!(
            "the pending note could not be written ({e}): nothing was installed"
        ))
    })?;
    mark.journaled = true;
    // (the app must still be absent right before the tap: if it came in
    // meanwhile - the user, an update, a restore - it is not buddy's to
    // remove, and nothing is tapped)
    if f.installed_anywhere(pkg)? {
        f.log(format!(
            "{pkg} is on the phone now (installed since the check): nothing is tapped and nothing will be removed."
        ));
        return Err(FetchError::Installed);
    }
    if let Some(h0) = first.clone() {
        // (the last look: the same page, the same button)
        match f.prove(pkg, Mode::Same(&h0), "tap")? {
            Proof::Hit(h) => {
                (f.emit)(FetchEv::Row(row, RowState::Running("pressing Install")));
                f.log(format!(
                    "tap Install at {:?}: node {}",
                    h.centre(),
                    h.describe()
                ));
                mark.tapped = true;
                f.last_title = Some(h.title.clone());
                let (x, y) = h.centre();
                f.tap(x, y)?;
                taps = 1;
                first = Some(h);
            }
            Proof::Stop(s) => {
                f.can_continue = !matches!(s, Stop::Locked | Stop::Elsewhere(_));
                return Err(Flow::stop_error(s));
            }
            Proof::Not(w) => {
                first = None;
                if f.req.manual_fallback {
                    manual = Some(format!("the page changed before the tap ({w})"));
                } else {
                    f.can_continue = true;
                    return Err(FetchError::Refused(format!(
                        "The store's page changed before the tap ({w}): nothing was tapped."
                    )));
                }
            }
        }
    }
    // 4. wait for the package (no screen needed from here: a lock does
    // not stop this)
    (f.emit)(FetchEv::Row(row, RowState::Running("downloading")));
    let start = Instant::now();
    let mut confirm_done = false;
    let mut gone_quiet = 0u32;
    let mut polls = 0u32;
    let mut shown: Option<u8> = None;
    let mut manual_started: Option<Instant> = None;
    let mut said_locked = false;
    let mut said_other = false;
    loop {
        f.check()?;
        if f.appeared(pkg)? {
            break;
        }
        if manual.is_some() && manual_started.is_none() {
            let why = manual.clone().unwrap_or_default();
            f.log(format!(
                "Please tap Install on the phone yourself ({why}). Buddy taps nothing now, goes on when the app appears (up to {} s), and then removes the app again after the export.",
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
            match f.dump("wait") {
                Ok(nodes) => {
                    let p = playstore::progress(&nodes);
                    if p != shown {
                        shown = p;
                        (f.emit)(FetchEv::Progress(p));
                    }
                    let title = first.as_ref().map(|h| h.title.clone());
                    let ctx = Ctx {
                        title: title.as_deref(),
                        ..Ctx::new(pkg, true)
                    };
                    match playstore::classify(&nodes, &ctx) {
                        Screen::Confirm(_) if !confirm_done => {
                            // (the sheet, proved like the Install)
                            match f.prove(
                                pkg,
                                Mode::Confirm(title.as_deref().unwrap_or("")),
                                "confirm",
                            )? {
                                Proof::Hit(h) => {
                                    confirm_done = true;
                                    f.log(format!(
                                        "tap confirmation at {:?}: node {}",
                                        h.centre(),
                                        h.describe()
                                    ));
                                    let (x, y) = h.centre();
                                    f.tap(x, y)?;
                                }
                                Proof::Stop(Stop::Locked) => {}
                                Proof::Stop(s) => return Err(Flow::stop_error(s)),
                                Proof::Not(w) => f.log(format!(
                                    "(a sheet is on the screen but not proved: not answered - {w})"
                                )),
                            }
                        }
                        Screen::Confirm(_) => {
                            return Err(FetchError::Refused(
                                "A second confirmation sheet appeared: buddy answers one only. Nothing more was tapped.".into(),
                            ));
                        }
                        // (no screen is needed from here: a lock or another
                        // app in front only means no information)
                        Screen::Stop(Stop::Locked) => {
                            if !said_locked {
                                said_locked = true;
                                f.log("The screen is locked: waiting for the download without it (buddy taps nothing).");
                            }
                        }
                        Screen::Stop(Stop::Installed | Stop::Update | Stop::Elsewhere(_)) => {}
                        Screen::Stop(s) => return Err(Flow::stop_error(s)),
                        Screen::Install(h) => {
                            // (an Install on the screen: the first button
                            // again - then the tap did not take; any other
                            // Install is not ours and never tapped)
                            let same = first.as_ref().is_some_and(|f0| f0.same_node(&h));
                            if !same {
                                if !said_other {
                                    said_other = true;
                                    f.log(format!(
                                        "Another Install is on the screen ({}): it is not the button tapped, not tapped.",
                                        h.describe()
                                    ));
                                }
                            } else {
                                gone_quiet += 1;
                            }
                            if same && gone_quiet >= 3 {
                                gone_quiet = 0;
                                if taps < t.max_taps {
                                    let again = first.clone().unwrap_or(h);
                                    match f.prove(pkg, Mode::Retry(&again), "retry")? {
                                        Proof::Hit(h) => {
                                            taps += 1;
                                            f.log(format!(
                                                "Install is still shown; tap {taps} at {:?}: node {}",
                                                h.centre(),
                                                h.describe()
                                            ));
                                            let (x, y) = h.centre();
                                            f.tap(x, y)?;
                                        }
                                        Proof::Stop(Stop::Locked) => {}
                                        Proof::Stop(s) => return Err(Flow::stop_error(s)),
                                        Proof::Not(w) => f.log(format!(
                                            "(the first button is not provably the one on the screen: not tapped again - {w})"
                                        )),
                                    }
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
    f.log("The app is on the phone; buddy did not start it.");
    (f.emit)(FetchEv::Progress(None));
    // (every part landed: the same files twice, a moment apart)
    let first_paths = paths_of(f.dev, pkg)?;
    if !f.nap(t.settle) {
        return Err(FetchError::Cancelled);
    }
    if paths_of(f.dev, pkg)? != first_paths {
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
    let staging = unique_dir(&f.req.dest, &staging_stem(pkg))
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

/// What the guarded uninstall found.
enum Removal {
    Removed,
    Absent,
    /// On the phone, installed by someone else than the store (who): not
    /// buddy's to remove.
    Foreign(String),
}

/// Removes `pkg` only if the package manager names the store as its
/// installer (the user's own `adb install`, another store, a restore of
/// the user's are left alone).
// gui-worker: the fetch job
fn guarded_uninstall(f: &Flow<'_>, pkg: &str) -> Result<Removal, String> {
    if !f.installed_anywhere(pkg).map_err(|e| e.to_string())? {
        return Ok(Removal::Absent);
    }
    let by = installer_of(f.dev, pkg);
    if by.as_deref() != Some(playstore::VENDING) {
        return Ok(Removal::Foreign(by.unwrap_or_else(|| "unknown".into())));
    }
    uninstall_everywhere(f.dev, pkg).map(|had| {
        if had {
            Removal::Removed
        } else {
            Removal::Absent
        }
    })
}

/// Step 6. Whatever happened: the home screen, the store's download
/// ended, the app off the phone - only an app buddy's own tap started and
/// the store installed - the note cleared when that is verified. Returns
/// what the user should know.
// gui-worker: the fetch job
fn restore(f: &mut Flow<'_>, pkg: &str, mark: &Mark, fetched: bool) -> Result<Vec<String>, String> {
    let t = f.req.timing.clone();
    let mut notes = Vec::new();
    f.clean_dump_file();
    if mark.opened {
        f.key("KEYCODE_HOME");
        f.log("Back to the home screen.");
    }
    // (only an app this job's note covers is ever removed)
    if !mark.journaled {
        return Ok(notes);
    }
    let phone_id = f.dev.android_id.clone().unwrap_or_default();
    // (never tapped: nothing of buddy's is on the phone; only the note goes)
    if !mark.tapped {
        f.log(format!(
            "Nothing was tapped: {pkg} is not buddy's to remove, nothing is uninstalled."
        ));
        journal_clear(&f.req.journal, &f.req.serial, &phone_id, pkg)
            .map_err(|e| format!("the pending note could not be cleared: {e}"))?;
        return Ok(notes);
    }
    // (a download may still be running: the store is stopped, not the app)
    let mut stopped_store = fetched;
    if !fetched {
        let ok = f
            .dev
            .run(
                &Cmd::new("am").lit("force-stop").lit(playstore::VENDING),
                &Ctl::timeout(SHORT),
            )
            .is_ok_and(|o| o.status == 0);
        stopped_store = ok;
        f.log(if ok {
            "The Play Store was force-stopped (its download ends - and any other download or update running in it)."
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
    let grace_end = Instant::now() + if !fetched { t.grace } else { Duration::ZERO };
    let mut was_there = false;
    loop {
        match guarded_uninstall(f, pkg) {
            Ok(Removal::Removed) => {
                was_there = true;
                f.log(format!(
                    "{pkg} was uninstalled and the phone confirms it is gone."
                ));
                break;
            }
            Ok(Removal::Absent) => {}
            Ok(Removal::Foreign(by)) => {
                was_there = true;
                let n = format!(
                    "{pkg} is on the phone, installed by {by} and not by the Play Store: it is not buddy's, it was left on the phone."
                );
                f.log(n.clone());
                notes.push(n);
                break;
            }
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
        journal_clear(&f.req.journal, &f.req.serial, &phone_id, pkg)
            .map_err(|e| format!("the pending note could not be cleared: {e}"))?;
    }
    Ok(notes)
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

/// The most of a folder name this program makes (bytes).
const MAX_STEM: usize = 120;

/// Names Windows keeps for devices: a file called `con` or `con.txt` is
/// the console there, whatever follows the first dot.
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    "conin$", "conout$",
];

/// A package name cut to `max` bytes with a short hash of the whole name
/// (two long names stay two names).
fn shorten(pkg: &str, max: usize) -> String {
    if pkg.len() <= max {
        return pkg.to_owned();
    }
    let h = ring::digest::digest(&ring::digest::SHA256, pkg.as_bytes());
    let tag = hex(&h.as_ref()[..4]);
    let keep = max.saturating_sub(tag.len() + 1).max(8);
    format!("{}~{tag}", &pkg[..keep.min(pkg.len())])
}

/// A name no file system refuses: no Windows device name before the first
/// dot, no trailing dot or space.
fn fs_safe(name: String) -> String {
    let base = name.split('.').next().unwrap_or("").to_lowercase();
    let mut n = if WINDOWS_RESERVED.contains(&base.as_str()) {
        format!("_{name}")
    } else {
        name
    };
    while n.ends_with(['.', ' ']) {
        n.pop();
    }
    if n.is_empty() { "_".into() } else { n }
}

/// The export folder's name, `PKG-VERSIONNAME-VERSIONCODE`, kept to a
/// length every file system takes, its package part shortened (with a
/// hash) where needed, and never a device name of Windows.
pub fn export_stem(
    pkg: &str,
    version_name: &str,
    version_code: Option<u64>,
    dest: &Path,
) -> String {
    let tail = format!(
        "-{}-{}",
        safe_part(version_name),
        version_code
            .map(|v| v.to_string())
            .unwrap_or_else(|| "unknown".into())
    );
    // (Windows' 260 characters for a whole path: the destination, a
    // separator, the folder, a file name of up to 64)
    let room = 240usize
        .saturating_sub(dest.as_os_str().len() + 66)
        .clamp(40, MAX_STEM);
    let head = shorten(pkg, room.saturating_sub(tail.len()).max(16));
    fs_safe(format!("{head}{tail}"))
}

/// The staging folder's name.
fn staging_stem(pkg: &str) -> String {
    format!(".buddy-fetch-{}", shorten(pkg, 80))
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
    match r {
        Ok(x) => {
            let _ = fs::remove_dir_all(&s.staging);
            f.log(format!("Exported to {}", x.dir.display()));
            Ok(x)
        }
        // (the pulled files are all there is of the app now: kept)
        Err(e) => Err(FetchError::Failed(format!(
            "the export could not be written: {e}. The pulled APKs are kept in {}",
            s.staging.display()
        ))),
    }
}

/// The folder, `info.json` and the optional `.apks`.
// gui-worker: the fetch job
fn write_export(req: &Request, pkg: &str, s: &Staged, started: u64) -> std::io::Result<Exported> {
    let d = &s.details;
    let stem = export_stem(pkg, &d.version_name, d.version_code, &req.dest);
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
    let mut notes: Vec<String> = Vec::new();
    let (zip_path, zip_info) = if req.zip {
        let p = dir.join(&zip_name);
        // (a ZIP that can't be made is a note, not the loss of the export)
        match write_apks(&p, dir, &names).and_then(|()| sha256_file(&p)) {
            Ok((sha, size)) => (
                Some(p),
                serde_json::json!({"file": zip_name, "size": size, "sha256": sha}),
            ),
            Err(e) => {
                let _ = fs::remove_file(&p);
                notes.push(format!(
                    "No .apks file was made: {e}. The APK files are in the folder."
                ));
                (None, serde_json::json!({"skipped": e.to_string()}))
            }
        }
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
        notes,
    })
}

/// The plain ZIP's limits (no zip64): at most 65 535 entries of names up to
/// 65 535 bytes, every size and the whole file below 4 GiB. `entries`:
/// (name length, size). Err: what is too big, as the user reads it.
pub fn check_zip_limits(entries: &[(usize, u64)]) -> Result<(), String> {
    const LOCAL: u64 = 30;
    const CENTRAL: u64 = 46;
    const END: u64 = 22;
    let max = u64::from(u32::MAX);
    if entries.len() > usize::from(u16::MAX) {
        return Err("too many files for a plain ZIP".into());
    }
    let mut total = END;
    for (name, size) in entries {
        if *name > usize::from(u16::MAX) {
            return Err("a file name is too long for a ZIP".into());
        }
        if *size >= max {
            return Err(
                "an APK is 4 GiB or more: a plain ZIP can't hold it (zip64 is not written)".into(),
            );
        }
        total = total.saturating_add(LOCAL + CENTRAL + 2 * (*name as u64) + *size);
    }
    if total >= max {
        return Err("the APKs together are 4 GiB or more: a plain ZIP can't hold them (zip64 is not written)".into());
    }
    Ok(())
}

/// A ZIP (stored, no compression; `.apks` as a plain ZIP of the APKs - not
/// checked against any particular split installer) of the APKs.
// gui-worker: the fetch job
pub fn write_apks(out: &Path, dir: &Path, names: &[String]) -> std::io::Result<()> {
    let sizes = names
        .iter()
        .map(|n| Ok((n.len(), fs::metadata(dir.join(n))?.len())))
        .collect::<std::io::Result<Vec<_>>>()?;
    check_zip_limits(&sizes).map_err(std::io::Error::other)?;
    use buddy_fastboot::zip::Crc32;
    let mut w = std::io::BufWriter::new(fs::File::create(out)?);
    let mut central: Vec<u8> = Vec::new();
    let mut at: u64 = 0;
    let too_big = || std::io::Error::other("an APK grew past 4 GiB while it was zipped");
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
    let cd_off = u32::try_from(at).map_err(|_| too_big())?;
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
    let mut f = Flow::new(dev, req, cancel, emit, pkg, None);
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
    let staging =
        unique_dir(&req.dest, &staging_stem(pkg)).map_err(|e| FetchError::Failed(e.to_string()))?;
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

/// Looks for leftovers of this phone on a worker (`Event::FetchLeftovers`).
/// A note is dropped without asking only when it is surely this phone's
/// (serial and android_id both known and equal) and the app is not on it;
/// any other note is shown to the user (or, for another phone's, left alone).
pub fn start_leftover_check(jobs: &Jobs, key: DeviceKey, dev: Device, journal: PathBuf) {
    jobs.spawn("fetch-leftover-check", move |jobs| {
        let mut found = Vec::new();
        let mine = dev.android_id.clone().unwrap_or_default();
        for p in leftovers(&journal, &key.serial, &mine) {
            // (not on the phone: the note is stale, gone silently - when
            // it is surely this phone's)
            match packages::users(&dev).and_then(|us| {
                let mut any = false;
                for u in us {
                    any |= packages::installed_for(&dev, &p.package, u)?;
                }
                Ok(any)
            }) {
                Ok(false) if p.surely(&key.serial, &mine) => {
                    let _ = journal_clear(&journal, &p.serial, &p.android_id, &p.package);
                }
                Ok(false) | Ok(true) | Err(_) => found.push(p),
            }
        }
        if !found.is_empty() {
            jobs.send(Event::FetchLeftovers { key, found }, None);
        }
    });
}
