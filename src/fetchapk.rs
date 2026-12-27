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
//!    --activity-clear-task`: the store's page for the
//!    app, in a task that starts new.
//! 3. The page is CHECKED before any tap ([`Flow::prove`]) - what that
//!    proves, and what it does not: the resumed activity is the store's
//!    and its intent names this package (`dumpsys activity activities`;
//!    exactly one resumed activity, the phone's current user), its window
//!    has the focus (`dumpsys window windows`, read again right before and
//!    right after the tap), the page's title is not the previous app's, and
//!    two looks (`uiautomator dump`, read by [`crate::playstore`]) a moment
//!    apart, with the same proof around them, show the same free Install
//!    button in the page's header - not in a list or carousel, not near an
//!    advertisement's marker. That is the store being SENT to the package;
//!    it is not the drawn page being read as the package's (a redirect to
//!    a successor app can look the same). So the package list (trusted
//!    only when `pm` ended with status 0 and two reads agree; else there is
//!    no snapshot and no conclusion about other packages at all) and the
//!    phone's clock are taken right before the tap ([`Flow::arm`]), and
//!    afterwards any new package the store installed besides the requested
//!    one is REPORTED ("also installed during this fetch"), journaled and
//!    offered for a per-package Remove - never removed by buddy and never
//!    exported as the requested app ([`Flow::strays`]; a dependency, a
//!    queued download of the user's, a redirect all look the same).
//!    Only the REQUESTED package is ever removed by the job. Only the button is
//!    pressed (`input tap` at its centre; the node is logged), then at
//!    most one safely identified "Got it" / "Continue" sheet under the same
//!    proof, refused when any text of the screen has a price, a currency, a
//!    trial, a subscription or a payment word. A price, an installed app,
//!    an update, "not compatible", a sign-in, an age or parental gate, a
//!    payment or permission sheet end the job with nothing pressed. A page
//!    that can't be proved: the user is asked to tap Install themselves and
//!    the job goes on when the app appears (buddy taps nothing then).
//! 4. The journal ([`journal_add`]) is written BEFORE the first tap, keyed
//!    by the phone's serial and android_id and locked against a second
//!    writer; it is cleared after the uninstall is verified. A start that
//!    finds an entry asks about the leftover ([`leftovers`],
//!    [`resolve_leftover`]).
//! 5. `pm path` until the app is there - no screen needed, a lock during
//!    the download changes nothing; the APKs (base and splits) pulled and
//!    verified against the phone's SHA-256 ([`packages::backup`]).
//! 6. `pm uninstall --user N` for the phone's current (foreground) user
//!    ONLY, verified (copies of other users and profiles are left alone and
//!    said), the phone back to the home screen - only if buddy's own tap (or the one it asked
//!    the user for) started the install, the package manager names the
//!    store as its installer and its install time is not before the phone's
//!    clock read right before the tap (the user's own manual Play install
//!    of the same app in the wait can not be told apart: it counts as
//!    buddy's). This runs in every error path and on Cancel;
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
    /// The times for a phone on a link with this factor (review net-1 N5:
    /// every look at the phone - a UI dump and its pull - takes seconds on
    /// a Bluetooth link, and the page, the settle and the grace waits were
    /// counted in looks that never came). What the phone does by itself
    /// (the download, the user's own tap) is not stretched.
    pub fn for_link(self, factor: u32) -> Timing {
        let f = |d: Duration| buddy_adb::ctl::stretch(d, factor);
        Timing {
            poll: f(self.poll),
            page_wait: f(self.page_wait),
            settle: f(self.settle),
            grace: f(self.grace),
            ..self
        }
    }

    /// The tests': milliseconds.
    pub fn fast() -> Timing {
        Timing {
            poll: Duration::from_millis(5),
            unlock_wait: Duration::from_millis(400),
            page_wait: Duration::from_millis(600),
            install_wait: Duration::from_secs(30),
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
    /// A package the store installed during this fetch besides the
    /// requested one (a dependency, a queued download, a redirect): kept on
    /// the phone, journaled; the window offers Remove / Keep for it.
    Stray(Pending),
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
    /// The connection to the phone was lost (a typed kind: the words
    /// about reconnecting are for this, not for any text that happens to
    /// contain "connection" - review net-5 R5-7).
    LinkLost(String),
}

impl FetchError {
    /// The same kind of failure with other words.
    fn with_text(&self, t: String) -> FetchError {
        match self {
            FetchError::LinkLost(_) => FetchError::LinkLost(t),
            _ => FetchError::Failed(t),
        }
    }
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Refused(m) | FetchError::Failed(m) | FetchError::LinkLost(m) => f.write_str(m),
            FetchError::Installed => f.write_str("the app is on the phone already: use Export APK"),
            FetchError::Cancelled => f.write_str("cancelled"),
        }
    }
}

/// Why a look at the phone (a window or activity dump, a screen dump)
/// gave nothing: the phone's command failed (`Adb`: a cancel or a lost
/// connection is never evidence about the phone's state), or its text was
/// not understood (`Text`: a domain conclusion, no proof).
#[derive(Debug)]
enum ReadErr {
    Adb(AdbError),
    Text(String),
}

impl std::fmt::Display for ReadErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadErr::Adb(e) => write!(f, "{e}"),
            ReadErr::Text(t) => f.write_str(t),
        }
    }
}

impl From<AdbError> for ReadErr {
    fn from(e: AdbError) -> ReadErr {
        ReadErr::Adb(e)
    }
}

impl From<String> for ReadErr {
    fn from(e: String) -> ReadErr {
        ReadErr::Text(e)
    }
}

impl From<AdbError> for FetchError {
    fn from(e: AdbError) -> FetchError {
        match e {
            AdbError::Cancelled => FetchError::Cancelled,
            e if e.is_connection() || matches!(e, AdbError::Timeout) => {
                FetchError::LinkLost(e.to_string())
            }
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
    /// The base APK's own manifest names the requested package. False: it
    /// could not be read - the folder is named UNVERIFIED-... and
    /// `info.json` does not say it is the requested package.
    pub verified: bool,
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
    /// The phone's own clock (`2026-12-25 10:30:00`, its local time, as
    /// `dumpsys package` prints install times) read right BEFORE buddy's
    /// tap - or the moment it asked the user to tap. None: the job never
    /// got that far, so nothing of buddy's can be on the phone.
    pub tapped_at: Option<String>,
    /// The version code the install showed once it landed (None: not seen).
    pub version_code: Option<u64>,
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

    fn is(&self, serial: &str, android_id: &str, package: &str) -> bool {
        self.serial == serial && self.android_id == android_id && self.package == package
    }
}

const MAX_JOURNAL: u64 = 64 * 1024;
const MAX_ENTRIES: usize = 64;

/// The journal's file next to the settings.
pub fn journal_path() -> PathBuf {
    crate::settings::path().with_file_name("fetch-pending.json")
}

/// What the journal file held.
struct Loaded {
    list: Vec<Pending>,
    /// What the user must be told (a damaged file was set aside).
    warning: Option<String>,
    /// The damaged file could not be moved aside: it is never written over.
    blocked: bool,
    /// Entries of the file that could not be read: the whole file is kept
    /// as a copy once, right before a write drops them.
    dropped: usize,
}

/// The first free `<name>.corrupt`, `.corrupt.1` ... beside the journal.
fn aside_name(path: &Path) -> Option<PathBuf> {
    let base = path.as_os_str().to_owned();
    (0..100)
        .map(|n| {
            let mut name = base.clone();
            name.push(if n == 0 {
                ".corrupt".to_owned()
            } else {
                format!(".corrupt.{n}")
            });
            PathBuf::from(name)
        })
        .find(|p| !p.exists())
}

/// Moves a damaged journal aside, never over an earlier one.
// gui-worker: the journal's reads and writes
fn set_aside(path: &Path) -> Result<PathBuf, std::io::Error> {
    let to = aside_name(path).ok_or_else(|| std::io::Error::other("too many .corrupt files"))?;
    fs::rename(path, &to)?;
    Ok(to)
}

// gui-worker: the journal's reads and writes
fn journal_load(path: &Path) -> Loaded {
    let blocked = Cell::new(false);
    let bad = |why: &str| {
        // (kept, never overwritten: the notes in it may still matter)
        let kept = match set_aside(path) {
            Ok(to) => format!("It was kept as {}.", to.display()),
            Err(e) => {
                blocked.set(true);
                format!(
                    "It could not be moved aside ({e}), so it is NOT written over and no new fetch starts until you move or fix it."
                )
            }
        };
        format!(
            "The file of pending Fetch APK notes ({}) {why}. {kept} Notes in it are not asked about: check it by hand for an app buddy may have left on a phone.",
            path.display()
        )
    };
    let none = |warning| Loaded {
        list: Vec::new(),
        warning,
        blocked: blocked.get(),
        dropped: 0,
    };
    let b = match crate::settings::read_regular(path, MAX_JOURNAL as usize) {
        Ok(Some(b)) => b,
        Ok(None) => return none(None),
        Err(e) => return none(Some(bad(&format!("could not be read ({e})")))),
    };
    if b.iter().all(u8::is_ascii_whitespace) {
        return none(None);
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b) else {
        return none(Some(bad("is not valid JSON")));
    };
    let Some(a) = v.as_array() else {
        return none(Some(bad("is not a list")));
    };
    let mut list = Vec::new();
    let mut dropped = 0usize;
    for e in a {
        let one = (|| {
            let package = e.get("package")?.as_str()?.to_owned();
            cmd::is_package(&package).then_some(())?;
            let text = |k: &str| e.get(k).and_then(|b| b.as_str()).unwrap_or("").to_owned();
            Some(Pending {
                serial: e.get("serial")?.as_str()?.to_owned(),
                android_id: text("android_id"),
                package,
                started: e.get("started")?.as_u64()?,
                buddy: text("buddy"),
                tapped_at: e
                    .get("tapped_at")
                    .and_then(|t| t.as_str())
                    .filter(|t| parse_phone_time(t).is_some())
                    .map(str::to_owned),
                version_code: e.get("version_code").and_then(|t| t.as_u64()),
            })
        })();
        match one {
            Some(p) => list.push(p),
            None => dropped += 1,
        }
    }
    // (some entries unreadable: the original is copied whole - once, right
    // before a write drops them - and the ones that read are carried on)
    let warning = (dropped > 0).then(|| {
        format!(
            "{dropped} note(s) in the pending Fetch APK file ({}) could not be read. The whole file is kept as a .corrupt copy when the file is next written. Check it by hand for an app buddy may have left on a phone.",
            path.display()
        )
    });
    Loaded {
        list,
        warning,
        blocked: false,
        dropped,
    }
}

/// Writes the journal after a change - never over a file that could not be
/// set aside, and never before the entries it drops are copied.
// gui-worker: the journal's reads and writes
fn journal_save(path: &Path, loaded: &Loaded, list: &[Pending]) -> std::io::Result<Option<String>> {
    if loaded.blocked {
        return Err(std::io::Error::other(
            loaded.warning.clone().unwrap_or_else(|| {
                format!(
                    "the damaged file of pending notes ({}) could not be moved aside",
                    path.display()
                )
            }),
        ));
    }
    let mut warning = loaded.warning.clone();
    if loaded.dropped > 0 {
        let to = aside_name(path).ok_or_else(|| {
            std::io::Error::other(format!(
                "the pending notes ({}) hold unreadable entries and too many .corrupt copies exist: the file is not written over",
                path.display()
            ))
        })?;
        fs::copy(path, &to).map_err(|e| {
            std::io::Error::other(format!(
                "the pending notes ({}) hold unreadable entries that could not be copied aside ({e}): the file is not written over",
                path.display()
            ))
        })?;
        warning = Some(format!(
            "{} note(s) in the pending Fetch APK file could not be read and are dropped from it; the whole file was kept as {}. Check it by hand for an app buddy may have left on a phone.",
            loaded.dropped,
            to.display()
        ));
    }
    journal_write(path, list)?;
    Ok(warning)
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
            serde_json::json!({"serial": p.serial, "android_id": p.android_id, "package": p.package, "started": p.started, "buddy": p.buddy, "tapped_at": p.tapped_at, "version_code": p.version_code})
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
/// no install). Ok(Some(text)): a damaged file was set aside (tell the
/// user).
// gui-worker: the fetch job
pub fn journal_add(
    path: &Path,
    serial: &str,
    android_id: &str,
    package: &str,
) -> std::io::Result<Option<String>> {
    journal_locked(path, || {
        let loaded = journal_load(path);
        let mut list = loaded.list.clone();
        list.retain(|p| !p.is(serial, android_id, package));
        if list.len() >= MAX_ENTRIES {
            return Err(std::io::Error::other(format!(
                "{MAX_ENTRIES} pending notes are in {} already: settle them first",
                path.display()
            )));
        }
        list.push(Pending {
            serial: serial.to_owned(),
            android_id: android_id.to_owned(),
            package: package.to_owned(),
            started: now_unix(),
            buddy: env!("CARGO_PKG_VERSION").to_owned(),
            tapped_at: None,
            version_code: None,
        });
        journal_save(path, &loaded, &list)
    })
}

/// Changes this phone's note about `package` (the tap time, the version).
// gui-worker: the fetch job
fn journal_update(
    path: &Path,
    serial: &str,
    android_id: &str,
    package: &str,
    f: impl FnOnce(&mut Pending),
) -> std::io::Result<()> {
    journal_locked(path, || {
        let loaded = journal_load(path);
        let mut list = loaded.list.clone();
        match list.iter_mut().find(|p| p.is(serial, android_id, package)) {
            Some(p) => f(p),
            None => return Err(std::io::Error::other("the pending note is gone")),
        }
        journal_save(path, &loaded, &list).map(|_| ())
    })
}

/// Writes the phone's clock at buddy's tap into the note (see
/// [`Pending::tapped_at`]).
// gui-worker: the fetch job
pub fn journal_tapped(
    path: &Path,
    serial: &str,
    android_id: &str,
    package: &str,
    phone_time: &str,
) -> std::io::Result<()> {
    journal_update(path, serial, android_id, package, |p| {
        p.tapped_at = Some(phone_time.to_owned());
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
) -> std::io::Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    journal_locked(path, || {
        let loaded = journal_load(path);
        let mut list = loaded.list.clone();
        let n = list.len();
        list.retain(|p| !p.is(serial, android_id, package));
        if list.len() != n {
            return journal_save(path, &loaded, &list);
        }
        Ok(loaded.warning.clone())
    })
}

/// What an earlier run left on this phone's account: the notes of this
/// serial whose android_id is this phone's (or unknown on a side).
// gui-worker: the leftover check
pub fn leftovers(path: &Path, serial: &str, android_id: &str) -> Vec<Pending> {
    leftovers_checked(path, serial, android_id).0
}

/// [`leftovers`] and what the user must be told about the file (a damaged
/// one is set aside as `.corrupt`, never read as empty and written over).
// gui-worker: the leftover check
pub fn leftovers_checked(
    path: &Path,
    serial: &str,
    android_id: &str,
) -> (Vec<Pending>, Option<String>) {
    if !path.exists() {
        return (Vec::new(), None);
    }
    match journal_locked(path, || Ok(journal_load(path))) {
        Ok(l) => (
            l.list
                .into_iter()
                .filter(|p| p.may_be(serial, android_id))
                .collect(),
            l.warning,
        ),
        Err(e) => (
            Vec::new(),
            Some(format!(
                "The file of pending Fetch APK notes ({}) could not be read ({e}): an app buddy left on a phone would not be asked about.",
                path.display()
            )),
        ),
    }
}

/// What to do with a leftover note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settle {
    /// Only forget the note: the app stays.
    Forget,
    /// Remove the app, if it is provably what buddy's own tap installed.
    Remove,
    /// Remove the app although it is not provably buddy's: only after the
    /// user read why and said so in a second, separate step - and only when
    /// the phone's identity is known and matches the note's.
    RemoveEvenIfDifferent,
    /// The third step: the phone's identity (android_id) could not be
    /// confirmed, the user was told so and confirmed once more.
    RemoveUnconfirmedPhone,
}

/// The start of the message that says a leftover looks like a different
/// install (the window then asks the second question).
pub const DIFFERENT_INSTALL: &str = "This looks like a different install";

/// The start of the message that says the phone's identity is not known or
/// does not match the note's (the window then asks a third question).
pub const IDENTITY_UNCONFIRMED: &str = "The phone's identity could not be confirmed";

/// Settles a leftover. `Settle::Remove` uninstalls the app only when the
/// same checks hold as in a job's own cleanup: this phone (the android_id
/// of the note is the phone's), the app is installed by the store, its
/// install time (the phone's clock) is not before the note's tap time and
/// its version is the recorded one. Otherwise nothing is removed and the
/// answer is "This looks like a different install ..." until the user
/// confirms with `RemoveEvenIfDifferent`.
// gui-worker: the leftover job
pub fn resolve_leftover(
    dev: &Device,
    journal: &Path,
    p: &Pending,
    how: Settle,
) -> Result<String, String> {
    let mine = dev.android_id.clone().unwrap_or_default();
    if !p.android_id.is_empty() && !mine.is_empty() && p.android_id != mine {
        return Err(format!(
            "The note about {} is another phone's (a different android_id): nothing was done.",
            p.package
        ));
    }
    let cleared = |p: &Pending| match journal_clear(journal, &p.serial, &p.android_id, &p.package) {
        Ok(_) => String::new(),
        Err(e) => format!(
            " The note could not be cleared ({e}): the question may come again; the phone is as described."
        ),
    };
    if how == Settle::RemoveEvenIfDifferent
        && (p.android_id.is_empty() || mine.is_empty() || p.android_id != mine)
    {
        return Err(format!(
            "{IDENTITY_UNCONFIRMED}: the note has {} and the phone says {}. Nothing was removed. Only if you are sure this is the right phone and the right app, confirm a third time.",
            if p.android_id.is_empty() {
                "no android_id"
            } else {
                "an android_id"
            },
            if mine.is_empty() {
                "no android_id"
            } else {
                "an android_id"
            },
        ));
    }
    if how != Settle::Forget {
        dev.still_same(&Cancel::new()).map_err(|e| e.to_string())?;
        if !installed_for_any(dev, &p.package)? {
            let c = cleared(p);
            return Ok(format!(
                "{} is not on the phone: nothing to remove.{c}",
                p.package
            ));
        }
        if how == Settle::Remove {
            let mut why: Vec<String> = Vec::new();
            if p.android_id.is_empty() || mine.is_empty() {
                why.push("the phone's identity could not be confirmed (no android_id on the note or the phone)".into());
            }
            let by = installer_of(dev, &p.package);
            if by.as_deref() != Some(playstore::VENDING) {
                why.push(format!(
                    "it was installed by {}, not by the Play Store",
                    by.as_deref().unwrap_or("an unknown installer")
                ));
            }
            let facts = package_facts(dev, &p.package);
            match (
                &p.tapped_at,
                facts.as_ref().and_then(PackageFacts::installed_at),
            ) {
                (None, _) => why.push("the note says buddy never got as far as the tap".into()),
                (Some(_), None) => why.push("its install time could not be read".into()),
                (Some(t), Some(first)) => {
                    if parse_phone_time(t).is_none_or(|tap| first < tap) {
                        why.push(format!(
                            "it was installed at {} (the phone's clock), before buddy's tap at {t}",
                            fmt_phone_time(first)
                        ));
                    }
                }
            }
            if let (Some(want), Some(now)) =
                (p.version_code, facts.as_ref().and_then(|f| f.version_code))
                && want != now
            {
                why.push(format!(
                    "its version is {now}, not the {want} the install showed"
                ));
            }
            if !why.is_empty() {
                return Err(format!(
                    "{DIFFERENT_INSTALL} from the one buddy's tap made: {}. Nothing was removed.",
                    why.join("; ")
                ));
            }
        }
        let gone = uninstall_current(dev, &p.package)?;
        let c = cleared(p);
        let others = gone.others_text(&p.package);
        return Ok(if gone.had {
            format!(
                "{} was removed from the phone for user {}.{others}{c}",
                p.package, gone.user
            )
        } else {
            format!(
                "{} is not installed for the phone's current user {}: nothing was removed.{others}{c}",
                p.package, gone.user
            )
        });
    }
    let c = cleared(p);
    Ok(format!(
        "{} stays on the phone; the note about it is gone.{c}",
        p.package
    ))
}

/// The package is installed for any user of the phone.
// gui-worker: the leftover job
fn installed_for_any(dev: &Device, pkg: &str) -> Result<bool, String> {
    if !paths_of(dev, pkg, 0).map_err(|e| e.to_string())?.is_empty() {
        return Ok(true);
    }
    for u in packages::users(dev).unwrap_or_default() {
        if packages::installed_for(dev, pkg, u).map_err(|e| e.to_string())? {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------- phone's facts

/// `2026-12-25 10:30:00` (an optional `.123` after the seconds) as seconds
/// of that wall-clock time since 1970-01-01 00:00:00 - no zone: both the
/// phone's clock and its install times are the phone's local time, so
/// they compare with each other and with nothing else.
pub fn parse_phone_time(s: &str) -> Option<i64> {
    let s = s.trim();
    let (d, t) = s.split_once([' ', 'T'])?;
    let mut dp = d.split('-');
    let (y, m, day): (i64, i64, i64) = (
        dp.next()?.parse().ok()?,
        dp.next()?.parse().ok()?,
        dp.next()?.parse().ok()?,
    );
    if dp.next().is_some()
        || !(1970..=2200).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&day)
    {
        return None;
    }
    let t = t.split(['.', '+', 'Z']).next()?;
    let mut tp = t.split(':');
    let (h, mi, se): (i64, i64, i64) = (
        tp.next()?.parse().ok()?,
        tp.next()?.parse().ok()?,
        tp.next()?.parse().ok()?,
    );
    if tp.next().is_some()
        || !(0..24).contains(&h)
        || !(0..60).contains(&mi)
        || !(0..61).contains(&se)
    {
        return None;
    }
    // (days from civil, H. Hinnant)
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + mi * 60 + se)
}

/// [`parse_phone_time`]'s inverse, for messages.
pub fn fmt_phone_time(v: i64) -> String {
    iso_utc(v.max(0) as u64)
        .replace('T', " ")
        .trim_end_matches('Z')
        .to_owned()
}

/// What `dumpsys package PKG` says of one package.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageFacts {
    pub first_install: Option<i64>,
    pub last_update: Option<i64>,
    pub version_code: Option<u64>,
    pub installer: Option<String>,
}

impl PackageFacts {
    /// When the package came to the phone: the first install, else the
    /// last update (an OEM build that prints only one).
    pub fn installed_at(&self) -> Option<i64> {
        self.first_install.or(self.last_update)
    }
}

/// The block of `Package [PKG]` in `dumpsys package PKG` (Android 10 to
/// 15: `firstInstallTime=`, `lastUpdateTime=`, `versionCode=N`,
/// `installerPackageName=`), taken from the "Packages:" section only and
/// only up to the next package - never the "Hidden system packages" copy,
/// never another package's lines. None when the package block is not found.
pub fn parse_package_facts(text: &str, pkg: &str) -> Option<PackageFacts> {
    let head = format!("Package [{pkg}]");
    let mut in_packages = false;
    let mut facts: Option<PackageFacts> = None;
    let mut indent = 0usize;
    let mut seen = [false; 4];
    for l in text.lines() {
        let t = l.trim_start();
        let ind = l.len() - t.len();
        if ind == 0 && !t.is_empty() {
            // (a section: only "Packages:" is read)
            if facts.is_some() {
                break;
            }
            in_packages = t == "Packages:";
            continue;
        }
        if !in_packages {
            continue;
        }
        let Some(f) = facts.as_mut() else {
            if t.starts_with(&head) {
                facts = Some(PackageFacts::default());
                indent = ind;
            }
            continue;
        };
        if ind <= indent && t.starts_with("Package [") {
            break;
        }
        let word = |k: &str| {
            t.strip_prefix(k)
                .map(|v| v.split_whitespace().next().unwrap_or("").to_owned())
        };
        // (the first line of each kind decides, readable or not: a copy
        // further down - a per-user one - is never taken instead)
        if !seen[0]
            && let Some(rest) = t.strip_prefix("firstInstallTime=")
        {
            seen[0] = true;
            // (Android 14 prints it per user, under `User N:`; the first
            // user's block of an app that is not installed for them reads
            // 1970-01-01 - a time before the year 2000 is no time)
            f.first_install = parse_phone_time(rest).filter(|t| *t >= 946_684_800);
        } else if !seen[1]
            && let Some(rest) = t.strip_prefix("lastUpdateTime=")
        {
            seen[1] = true;
            f.last_update = parse_phone_time(rest);
        } else if !seen[2]
            && let Some(v) = word("versionCode=")
        {
            seen[2] = true;
            f.version_code = v.parse().ok();
        } else if !seen[3]
            && let Some(v) = word("installerPackageName=")
        {
            seen[3] = true;
            f.installer = Some(v).filter(|v| !v.is_empty() && v != "null");
        }
    }
    facts
}

/// The facts of `pkg` from the phone; None when they can not be read.
// gui-worker: the fetch job
fn package_facts(dev: &Device, pkg: &str) -> Option<PackageFacts> {
    let out = dev
        .run(
            &Cmd::new("dumpsys").lit("package").arg(pkg).ok()?,
            &Ctl::timeout(SHORT),
        )
        .ok()?
        .stdout_text();
    parse_package_facts(&out, pkg)
}

/// The phone's wall clock now: its text and [`parse_phone_time`]'s value.
// gui-worker: the fetch job
fn phone_clock(dev: &Device, cancel: &Cancel) -> Option<(String, i64)> {
    let c = Cmd::new("date").arg("+%Y-%m-%d %H:%M:%S").ok()?;
    let o = dev.run(&c, &Ctl::timeout(SHORT).with_cancel(cancel)).ok()?;
    let t = o.stdout_text().trim().to_owned();
    let v = parse_phone_time(&t)?;
    Some((t, v))
}

/// The package names of `pm list packages -3 -i [--user N]` with their
/// installer (None: "null" or none shown).
pub fn parse_packages_i(text: &str) -> std::collections::BTreeMap<String, Option<String>> {
    let mut m = std::collections::BTreeMap::new();
    for l in text.lines() {
        let Some(rest) = l.trim().strip_prefix("package:") else {
            continue;
        };
        let mut w = rest.split_whitespace();
        let Some(name) = w.next().filter(|n| cmd::is_package(n)) else {
            continue;
        };
        let installer = w
            .find_map(|x| x.strip_prefix("installer="))
            .filter(|v| !v.is_empty() && *v != "null")
            .map(str::to_owned);
        m.insert(name.to_owned(), installer);
    }
    m
}

/// The third-party packages of the phone's user and their installers, as
/// ONE read - None when it can not be trusted: `pm` ended with a status
/// other than 0, the list is empty, or its last line is cut off.
// gui-worker: the fetch job
fn third_party_once(
    dev: &Device,
    user: u32,
    cancel: &Cancel,
) -> Result<Option<std::collections::BTreeMap<String, Option<String>>>, AdbError> {
    let c = Cmd::new("pm")
        .lit("list")
        .lit("packages")
        .lit("-3")
        .lit("-i")
        .lit("--user")
        .arg(&user.to_string())?;
    let o = dev.run(
        &c,
        &Ctl::timeout(Duration::from_secs(15)).with_cancel(cancel),
    )?;
    let m = parse_packages_i(&o.stdout_text());
    let whole = o.stdout.last().is_none_or(|b| *b == b'\n');
    Ok((o.status == 0 && !m.is_empty() && whole).then_some(m))
}

/// The packages of the snapshot: two reads in a row must be trusted AND
/// equal (three tries); anything else is no snapshot (None) - then nothing
/// is concluded about other new packages.
// gui-worker: the fetch job
fn snapshot(
    dev: &Device,
    user: u32,
    cancel: &Cancel,
) -> Result<Option<std::collections::BTreeMap<String, Option<String>>>, AdbError> {
    let mut prev: Option<std::collections::BTreeMap<String, Option<String>>> = None;
    for attempt in 0..3 {
        match third_party_once(dev, user, cancel) {
            Ok(Some(m)) => {
                if prev.as_ref().is_some_and(|p| *p == m) {
                    return Ok(Some(m));
                }
                prev = Some(m);
            }
            Ok(None) => prev = None,
            Err(AdbError::Cancelled) => return Err(AdbError::Cancelled),
            Err(e) if e.is_connection() => return Err(e),
            Err(_) => prev = None,
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(None)
}

/// More new third-party packages than this since the snapshot: the
/// snapshot was probably cut short, nothing is concluded.
const MAX_NEW_PACKAGES: usize = 5;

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
    /// The phone's current user (set by the job's first checks).
    user: Option<u32>,
}

/// What a proof of the screen came to.
enum Proof {
    /// The button, proved twice with the same page around it.
    Hit(Hit),
    /// A screen this program never presses (why).
    Stop(Stop),
    /// Not proved (why): nothing is tapped.
    Not(String),
    /// The look itself failed (a cancel, a lost connection): the job ends.
    Abort(FetchError),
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
            user: None,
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
        if !paths_of(self.dev, pkg, self.user.unwrap_or(0))?.is_empty() {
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
    fn dump(&self, tag: &str) -> Result<Vec<UiNode>, ReadErr> {
        let (xml, nodes) = self.dump_raw()?;
        // (kept only when it is the store's screen: the launcher's, the
        // lock screen's and any other app's is never written down)
        if nodes.iter().any(|n| n.package == playstore::VENDING) {
            self.save_dump(tag, &xml);
        }
        Ok(nodes)
    }

    /// A dump, parsed, never saved (the home screen's before the store's
    /// page is up, for one).
    // gui-worker: the fetch job
    fn dump_raw(&self) -> Result<(String, Vec<UiNode>), ReadErr> {
        let c = Cmd::new("uiautomator")
            .lit("dump")
            .lit(DUMP_FILE)
            .then(Cmd::new("cat").lit(DUMP_FILE))
            .then(Cmd::new("rm").lit("-f").lit(DUMP_FILE));
        let out = self.dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(25)).with_cancel(self.cancel),
        )?;
        let t = out.stdout_text();
        let Some(at) = t.find("<?xml").or_else(|| t.find("<hierarchy")) else {
            let why = format!("{t} {}", String::from_utf8_lossy(&out.stderr)).to_lowercase();
            return Err(ReadErr::Text(if why.contains("idle state") {
                "uiautomator could not get an idle state (the screen keeps changing)".into()
            } else if why.contains("null root") {
                "uiautomator found no screen (null root node)".into()
            } else if why.contains("already registered") || why.contains("not connected") {
                "another tool is using the phone's accessibility / UI Automator service (close it: uiautomator, Appium, a test runner, a screen reader helper) - the screen can not be read".into()
            } else if why.contains("securityexception") || why.contains("permission denied") {
                "the phone does not let USB debugging read the screen (on Xiaomi: Developer options > USB debugging (Security settings); on Oppo / Realme / OnePlus: turn off Disable permission monitoring)".into()
            } else if why.contains("not found") || why.contains("inaccessible") {
                "this phone has no uiautomator tool (the screen can not be read): tap Install yourself".into()
            } else {
                format!("no screen dump came back ({} bytes)", t.len())
            }));
        };
        Ok((t[at..].to_owned(), playstore::parse_dump(&t[at..])))
    }

    /// The debug option: the dump's structure (every text but buddy's own
    /// labels replaced), in a folder of its own.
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
    /// focused window, each with its user. A format that is not understood
    /// (several resumed activities, several focused windows) is recorded
    /// in `unreadable`: no proof.
    // gui-worker: the fetch job
    fn foreground(&self) -> Result<playstore::Foreground, ReadErr> {
        let act = self
            .text(&Cmd::new("dumpsys").lit("activity").lit("activities"))
            .map_err(|e| match e {
                AdbError::Cancelled => ReadErr::Adb(e),
                e if e.is_connection() => ReadErr::Adb(e),
                e => ReadErr::Text(format!("the front activity could not be read ({e})")),
            })?;
        let win = self
            .text(&Cmd::new("dumpsys").lit("window").lit("windows"))
            .map_err(|e| match e {
                e if e == AdbError::Cancelled || e.is_connection() => ReadErr::Adb(e),
                e => ReadErr::Text(format!("the focused window could not be read ({e})")),
            })?;
        let mut fg = playstore::Foreground::default();
        match playstore::parse_resumed_full(&act) {
            Ok(r) => {
                fg.resumed = Some(r.pkg);
                fg.resumed_user = r.user;
                fg.intent_id = r.intent_id;
            }
            Err(e) => fg.unreadable = Some(e),
        }
        match playstore::parse_focus_full(&win) {
            Ok((u, p)) => {
                fg.focus_user = u;
                fg.focus = Some(p);
            }
            Err(e) => {
                fg.unreadable.get_or_insert(e);
            }
        }
        Ok(fg)
    }

    /// The focused window now, right before and right after a tap:
    /// (user, package).
    // gui-worker: the fetch job
    fn focus_now(&self) -> Result<(Option<u32>, String), ReadErr> {
        let win = self
            .text(&Cmd::new("dumpsys").lit("window").lit("windows"))
            .map_err(|e| match e {
                e if e == AdbError::Cancelled || e.is_connection() => ReadErr::Adb(e),
                e => ReadErr::Text(format!("the focused window could not be read ({e})")),
            })?;
        Ok(playstore::parse_focus_full(&win)?)
    }

    /// A failed look is never evidence about the phone: a cancel (also one
    /// that raced the command) is [`FetchError::Cancelled`], a lost
    /// connection ends the job as its own error (the cleanup still runs
    /// and keeps the note when it can not confirm the phone). None: a
    /// real answer that could not be understood - the caller concludes.
    fn read_abort(&self, e: &ReadErr) -> Option<FetchError> {
        match e {
            ReadErr::Adb(AdbError::Cancelled) => Some(FetchError::Cancelled),
            ReadErr::Adb(e) if e.is_connection() => Some(FetchError::LinkLost(format!(
                "The connection to the phone was lost ({e}): what happened on the phone is unknown."
            ))),
            _ if self.cancel.is_cancelled() => Some(FetchError::Cancelled),
            _ => None,
        }
    }

    /// Proves the screen before a tap: the front page is the store's page
    /// of `pkg` (activity, intent, focus), and two looks a moment apart,
    /// each inside the same proof, give the same button. Nothing is
    /// tapped here.
    // gui-worker: the fetch job
    fn prove(&self, pkg: &str, mode: Mode<'_>, tag: &str) -> Result<Proof, FetchError> {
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
            // (a sheet over the page gets the same proof as the page: the
            // store's record under it still carries this package's intent)
            playstore::page_proof_for(fg, pkg, self.user).map_err(Proof::Not)
        };
        let look = |n: u32| -> Result<(playstore::Foreground, Vec<UiNode>), Proof> {
            let fg = self.foreground().map_err(|e| {
                self.read_abort(&e)
                    .map_or_else(|| Proof::Not(e.to_string()), Proof::Abort)
            })?;
            proof(&fg)?;
            let nodes = self.dump(&format!("{tag}-{n}")).map_err(|e| {
                self.read_abort(&e).map_or_else(
                    || Proof::Not(format!("the screen could not be read ({e})")),
                    Proof::Abort,
                )
            })?;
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
                (Screen::Stop(Stop::Elsewhere(p)), _) => Err(Proof::Not(format!(
                    "another app ({}) is on the screen",
                    playstore::plain(&p)
                ))),
                (Screen::Stop(s), _) => Err(Proof::Stop(s)),
                (Screen::Unclear(w), _) => Err(Proof::Not(w)),
                (Screen::Install(h), _) | (Screen::Confirm(h), _) => Err(Proof::Not(format!(
                    "{} is on the screen, not what is looked for",
                    h.role()
                ))),
            }
        };
        let first = match look(1).and_then(|(fg, n)| pick(&n).map(|h| (fg, h))) {
            Ok(x) => x,
            Err(Proof::Abort(e)) => return Err(e),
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
            Err(Proof::Abort(e)) => Err(e),
            Err(p) => Ok(p),
        }
    }

    /// A key press. Err: the phone refused to inject it (see
    /// [`input_refusal`]); a lost connection or a cancel is no refusal.
    // gui-worker: the fetch job
    fn key(&self, k: &'static str) -> Result<(), FetchError> {
        match self.dev.run(
            &Cmd::new("input").lit("keyevent").lit(k),
            &Ctl::timeout(SHORT).with_cancel(self.cancel),
        ) {
            Ok(o) => match input_refusal(o.status, &o.stderr, &o.stdout) {
                Some(why) => Err(FetchError::Refused(format!(
                    "the key {k} was refused: {why}"
                ))),
                None => Ok(()),
            },
            Err(AdbError::Cancelled) => Err(FetchError::Cancelled),
            Err(e) if e.is_connection() => Err(FetchError::LinkLost(format!(
                "The connection to the phone was lost ({e})."
            ))),
            Err(_) => Ok(()),
        }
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
        if let Some(why) = input_refusal(o.status, &o.stderr, &o.stdout) {
            return Err(FetchError::Refused(format!("the tap was refused: {why}")));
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
            // (`am start` adds FLAG_ACTIVITY_NEW_TASK itself; it has no
            // `--activity-new-task` option - a real phone refuses it)
            .lit("--activity-clear-task");
        let o = self.dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(20)).with_cancel(self.cancel),
        )?;
        let all = format!("{}{}", o.stdout_text(), String::from_utf8_lossy(&o.stderr));
        // (what `am start` prints on a failure: a line of its own that
        // begins with `Error` - never the echoed intent, which carries the
        // package's name, and a package may well be called "...error..."; or
        // the shell command's `Exception occurred while executing 'start':`)
        let failed = all.lines().any(|l| {
            let l = l.trim_start();
            l.starts_with("Error")
                || l.starts_with("Exception occurred")
                || l.starts_with("java.lang.")
        });
        if o.status != 0 || failed {
            return Err(FetchError::Failed(open_page_failure(&all)));
        }
        Ok(())
    }

    fn stop_error(s: Stop) -> FetchError {
        FetchError::Refused(s.say())
    }

    /// The app is there for the current user (`pm path`: one cheap ask).
    // gui-worker: the fetch job
    fn appeared(&self, pkg: &str) -> Result<bool, FetchError> {
        Ok(!paths_of(self.dev, pkg, self.user.unwrap_or(0))?.is_empty())
    }
}

/// What a failed `am start` of the store's page means, and what to do
/// (the texts are the ones ActivityManagerShellCommand prints, Android 10
/// to 15).
fn open_page_failure(all: &str) -> String {
    let said = buddy_adb::text::clean_line(all.trim(), 200);
    let low = all.to_lowercase();
    let next = if low.contains("unable to resolve") || low.contains("does not exist") {
        " The Play Store is disabled or cannot open store links: enable it (Settings > Apps > Google Play Store > Enable) and try again."
    } else if low.contains("permission") || low.contains("securityexception") {
        " The phone refused the start: check the phone's screen for a USB-debugging prompt, and on Xiaomi / Redmi / POCO turn on Developer options > USB debugging (Security settings)."
    } else if low.contains("unknown option") {
        " This is a bug in buddy (a command option the phone does not know): please report it with this text."
    } else {
        ""
    };
    format!("the Play Store's page did not open: {said}.{next}")
}

/// Whether the phone's answer to `input` says Android refused to inject
/// the event, and the concrete next step. `input` ends with status 1 and a
/// Java stack trace for a SecurityException, but status 0 with a usage
/// text and `Error: ...` for a bad argument (BaseCommand.run), so the text
/// is read as well as the status.
fn input_refusal(status: i32, stderr: &[u8], stdout: &[u8]) -> Option<String> {
    let text = format!(
        "{} {}",
        String::from_utf8_lossy(stderr),
        String::from_utf8_lossy(stdout)
    );
    let low = text.to_lowercase();
    let denied = low.contains("securityexception")
        || low.contains("inject_events")
        || low.contains("injecting to another application")
        || low.contains("injecting input events");
    let bad = text
        .lines()
        .any(|l| l.trim_start().starts_with("Error:") || l.contains("Exception"));
    if !denied && !bad && status == 0 {
        return None;
    }
    let first = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let said = buddy_adb::text::clean_line(first, 160);
    Some(if denied {
        format!(
            "the phone refuses taps and keys sent over USB debugging ({said}). \
             On Xiaomi / Redmi / POCO (MIUI, HyperOS): Settings > Additional settings > Developer options > turn on \"USB debugging (Security settings)\" \
             (it asks for a Mi account and a SIM or mobile data once), then reconnect the phone. \
             On Oppo / Realme / OnePlus (ColorOS): Developer options > turn off \"Disable permission monitoring\" (\"Permission control\"). \
             On any phone: unplug and plug in again and accept the USB-debugging prompt. Or tap Install yourself - buddy offers that"
        )
    } else {
        format!("the phone did not take the input command ({said}; status {status})")
    })
}

/// The APK files `pm path` names for the current user; none when the
/// package is not there (`pm path` says nothing and ends with status 1).
/// Any other failure is an error: never taken for "not installed".
// gui-worker: the fetch job
fn paths_of(dev: &Device, pkg: &str, user: u32) -> Result<Vec<Vec<u8>>, AdbError> {
    // (`pm path` without --user asks for user 0 - USER_SYSTEM in
    // PackageManagerShellCommand.runPath, Android 10 to 15 - not for the
    // phone's current user: a second user or a headless-system-user phone
    // would be asked the wrong question)
    let o = dev.run(
        &Cmd::new("pm")
            .lit("path")
            .lit("--user")
            .arg(&user.to_string())?
            .arg(cmd::package(pkg)?)?,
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

/// What [`uninstall_current`] found.
struct Gone {
    /// It was there for the current user and is gone for them.
    had: bool,
    /// The user buddy operated on (the current foreground user).
    user: u32,
    /// Other users or profiles that still have the package: not touched.
    others: Vec<u32>,
}

impl Gone {
    fn others_text(&self, pkg: &str) -> String {
        if self.others.is_empty() {
            return String::new();
        }
        let list: Vec<String> = self.others.iter().map(u32::to_string).collect();
        format!(
            " {pkg} also exists for user/profile {}: buddy left those copies alone (it removes only for the current user, {}).",
            list.join(", "),
            self.user
        )
    }
}

/// Uninstalls `pkg` for the phone's CURRENT user only (`pm uninstall --user
/// N`) and checks it is gone for them. Other users and profiles keep their
/// copies - never touched, only named.
// gui-worker: the fetch job
fn uninstall_current(dev: &Device, pkg: &str) -> Result<Gone, String> {
    let user = packages::current_user(dev).map_err(|e| e.to_string())?;
    let mut had = false;
    // (a second round: a download that lands between the two looks)
    for round in 0..2 {
        if packages::installed_for(dev, pkg, user).map_err(|e| e.to_string())? {
            had = true;
            packages::uninstall(dev, pkg, user)
                .map_err(|e| format!("{pkg} could not be uninstalled for user {user}: {e}"))?;
        }
        if !packages::installed_for(dev, pkg, user).map_err(|e| e.to_string())? {
            break;
        }
        if round == 1 {
            return Err(format!("{pkg} is still installed for user {user}"));
        }
    }
    let mut others = Vec::new();
    for u in packages::users(dev).unwrap_or_default() {
        if u != user && packages::installed_for(dev, pkg, u).map_err(|e| e.to_string())? {
            others.push(u);
        }
    }
    others.sort_unstable();
    Ok(Gone { had, user, others })
}

/// A package the store installed during the fetch besides the requested
/// one.
#[derive(Clone, Debug)]
struct Also {
    name: String,
    installer: String,
    /// Its install time on the phone's clock (text), where readable.
    at: Option<String>,
}

impl Also {
    fn text(&self) -> String {
        format!(
            "{} (installer {}, {})",
            self.name,
            self.installer,
            self.at
                .as_deref()
                .map_or("install time unreadable".to_owned(), |t| format!(
                    "installed {t}"
                ))
        )
    }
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
    /// The third-party packages (with their installers) just before the
    /// tap: whatever is new afterwards, installed by the store, is reported
    /// ("also installed during this fetch"). None: no trusted snapshot, no
    /// conclusion about other packages.
    snapshot: Option<std::collections::BTreeMap<String, Option<String>>>,
    /// The phone's clock right before the tap (text, value).
    tap_clock: Option<(String, i64)>,
    /// The requested package was seen on the phone.
    requested_seen: bool,
    /// New packages the store installed that are not the one asked for:
    /// reported, journaled, kept.
    also: Vec<Also>,
    /// Packages said once (another installer, a list that can not be
    /// trusted, an install before the tap).
    said: std::collections::BTreeSet<String>,
}

impl Mark {
    fn new() -> Mark {
        Mark {
            journaled: false,
            tapped: false,
            opened: false,
            snapshot: None,
            tap_clock: None,
            requested_seen: false,
            also: Vec::new(),
            said: std::collections::BTreeSet::new(),
        }
    }
}

impl Flow<'_> {
    /// Right before the tap (or the moment the user is asked to tap): the
    /// packages that are there, the phone's own clock, and the clock in
    /// the note. An error here means nothing is tapped - except the
    /// package list: when it can not be trusted there is no snapshot and
    /// no conclusion about other packages, the job goes on.
    // gui-worker: the fetch job
    fn arm(&mut self, pkg: &str, mark: &mut Mark) -> Result<(), FetchError> {
        let user = self.user.ok_or_else(|| {
            FetchError::Failed("the phone's current user is unknown: nothing was tapped".into())
        })?;
        let snap = match snapshot(self.dev, user, self.cancel) {
            Ok(m) => m,
            Err(AdbError::Cancelled) => return Err(FetchError::Cancelled),
            Err(e) if e.is_connection() => return Err(e.into()),
            Err(_) => None,
        };
        let Some((text, value)) = phone_clock(self.dev, self.cancel) else {
            if self.cancel.is_cancelled() {
                return Err(FetchError::Cancelled);
            }
            return Err(FetchError::Failed(
                "the phone's clock could not be read: nothing was tapped".into(),
            ));
        };
        let phone_id = self.dev.android_id.clone().unwrap_or_default();
        journal_tapped(&self.req.journal, &self.req.serial, &phone_id, pkg, &text).map_err(
            |e| {
                FetchError::Failed(format!(
                    "the pending note could not be updated ({e}): nothing was tapped"
                ))
            },
        )?;
        match &snap {
            Some(m) => self.log(format!(
                "Before the tap: the phone's clock reads {text}; {} third-party packages are there.",
                m.len()
            )),
            None => self.log(format!(
                "Before the tap: the phone's clock reads {text}. The package list could not be trusted (pm did not end with status 0, the list was empty or cut off, or two reads differed): NO snapshot - buddy draws no conclusion about other new packages."
            )),
        }
        mark.snapshot = snap;
        mark.tap_clock = Some((text, value));
        Ok(())
    }

    /// Packages that are new since [`Flow::arm`] and that the store
    /// installed, other than `pkg`: they are REPORTED (a log line, a
    /// journal note, [`FetchEv::Stray`]) and kept - a dependency of the
    /// app, a download the user queued, a redirect all look like this.
    /// Nothing is removed here.
    // gui-worker: the fetch job
    fn strays(&mut self, pkg: &str, mark: &mut Mark) -> Result<(), FetchError> {
        let (Some(snap), Some(user)) = (mark.snapshot.clone(), self.user) else {
            return Ok(());
        };
        let now = match third_party_once(self.dev, user, self.cancel) {
            Ok(Some(m)) => m,
            Ok(None) | Err(_) if self.cancel.is_cancelled() => return Err(FetchError::Cancelled),
            other => {
                if mark.said.insert("(list)".into()) {
                    let why = match other {
                        Err(e) => e.to_string(),
                        _ => "status other than 0, empty or cut off".into(),
                    };
                    self.log(format!(
                        "(the package list could not be trusted just now ({why}): no conclusion about other new apps)"
                    ));
                }
                return Ok(());
            }
        };
        let new: Vec<(String, Option<String>)> = now
            .into_iter()
            .filter(|(n, _)| n != pkg && !snap.contains_key(n))
            .collect();
        if new.len() > MAX_NEW_PACKAGES {
            if mark.said.insert("(many)".into()) {
                self.log(format!(
                    "({} new third-party packages since the snapshot: it was probably cut short - no conclusion about other new apps)",
                    new.len()
                ));
            }
            return Ok(());
        }
        let phone_id = self.dev.android_id.clone().unwrap_or_default();
        for (name, installer) in new {
            if mark.also.iter().any(|a| a.name == name) || mark.said.contains(&name) {
                continue;
            }
            if installer.as_deref() != Some(playstore::VENDING) {
                mark.said.insert(name.clone());
                self.log(format!(
                    "A new package appeared that the store did not install: {name} (installer {}). It is not buddy's: left alone.",
                    installer.as_deref().unwrap_or("none")
                ));
                continue;
            }
            let at = package_facts(self.dev, &name).and_then(|x| x.installed_at());
            if let (Some(a), Some((_, tap))) = (at, mark.tap_clock.as_ref())
                && a < *tap
            {
                mark.said.insert(name.clone());
                self.log(format!(
                    "{name} is new in the package list but its install time ({}) is before buddy's tap: not from this fetch, left alone.",
                    fmt_phone_time(a)
                ));
                continue;
            }
            let also = Also {
                name: name.clone(),
                installer: playstore::VENDING.to_owned(),
                at: at.map(fmt_phone_time),
            };
            // (the note stays: a later connect asks about it, and the
            // result window offers Remove / Keep now)
            let tapped = mark.tap_clock.as_ref().map(|(t, _)| t.clone());
            let noted = journal_add(&self.req.journal, &self.req.serial, &phone_id, &name)
                .map(|_| ())
                .and_then(|()| match &tapped {
                    Some(t) => {
                        journal_tapped(&self.req.journal, &self.req.serial, &phone_id, &name, t)
                    }
                    None => Ok(()),
                });
            self.log(format!(
                "Also installed during this fetch: {} - it is not {pkg}. Buddy keeps it on the phone (only {pkg} is removed by the job); Remove is offered in the result.",
                also.text()
            ));
            if let Err(e) = &noted {
                self.log(format!(
                    "(no pending note could be written for {name}: {e})"
                ));
            }
            (self.emit)(FetchEv::Stray(Pending {
                serial: self.req.serial.clone(),
                android_id: phone_id.clone(),
                package: name,
                started: now_unix(),
                buddy: env!("CARGO_PKG_VERSION").to_owned(),
                tapped_at: tapped,
                version_code: None,
            }));
            mark.also.push(also);
        }
        Ok(())
    }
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
                "exported to {} ({} file{}){}",
                x.dir.display(),
                x.files,
                if x.files == 1 { "" } else { "s" },
                if x.verified {
                    ""
                } else {
                    " - UNVERIFIED: the manifest could not be read"
                }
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
            Err(FetchError::LinkLost(m)) => RowState::LinkLost(m.clone()),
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
    let user = packages::current_user(f.dev).map_err(|_| {
        FetchError::Failed("The phone did not say its current user: nothing was done.".into())
    })?;
    f.user = Some(user);
    if paths_of(f.dev, playstore::VENDING, user)?.is_empty() {
        return Err(FetchError::Refused(
            "The Play Store (com.android.vending) is not on this phone (or is disabled for the current user: Settings > Apps > Google Play Store).".into(),
        ));
    }
    if f.installed_anywhere(pkg)? {
        return Err(FetchError::Installed);
    }
    (f.emit)(FetchEv::Row(
        row,
        RowState::Running("waiting for the unlocked screen"),
    ));
    f.wait_unlocked()?;
    f.log(format!(
        "The phone is ready (user {user}); {pkg} is not installed."
    ));

    let mut mark = Mark::new();
    let started = now_unix();
    let r = acquire(f, pkg, row, &mut mark);
    // 6. back to the home screen and the app off the phone, whatever
    // happened above
    let cleaned = restore(f, pkg, &mut mark, r.is_ok());
    // (what the store installed besides the app: in the log, the notes and
    // - for a lone package while the app never appeared - the error)
    let also: Option<String> = (!mark.also.is_empty()).then(|| {
        format!(
            "also installed during this fetch: {} - kept on the phone, not removed by buddy (it is not {pkg}); Remove it in the result window if you did not want it.",
            mark.also.iter().map(Also::text).collect::<Vec<_>>().join("; ")
        )
    });
    if let Some(a) = &also {
        f.log(a.clone());
    }
    let redirect = !mark.requested_seen && mark.also.len() == 1;
    let tail = |e: &FetchError| -> String {
        match (&also, e) {
            (Some(a), FetchError::Cancelled) => format!("cancelled; {a}"),
            (Some(_), e) if redirect => format!(
                "LIKELY REDIRECT: {pkg} did not appear, but the Play Store installed {} right after buddy's tap (the page may not have been {pkg}'s, or the store redirected it). It was NOT removed and NOT exported: use Remove in this window if it is not what you wanted. ({e})",
                mark.also[0].text()
            ),
            (Some(a), e) => format!("{e}; {a}"),
            (None, e) => e.to_string(),
        }
    };
    let mut notes: Vec<String> = Vec::new();
    let got = match (r, cleaned) {
        (Ok(staged), Ok(n)) => {
            notes.extend(n);
            notes.extend(also.clone());
            staged
        }
        (Ok(staged), Err(why)) => {
            // (the APKs are safe on this computer; the phone still has it)
            let dir = write_export_for(f, pkg, staged, started);
            return Err(FetchError::Failed(format!(
                "{why} - the APKs were pulled{}, but {pkg} is STILL ON THE PHONE: uninstall it in the Apps tab{}",
                match dir {
                    Ok(x) => format!(" and exported to {}", x.dir.display()),
                    Err(_) => String::new(),
                },
                also.as_ref().map(|a| format!("; {a}")).unwrap_or_default()
            )));
        }
        (Err(FetchError::Cancelled), Ok(_)) if also.is_none() => {
            return Err(FetchError::Cancelled);
        }
        // (what the cleanup found is part of the answer: a note that
        // stayed, a package the store also installed)
        (Err(e), Ok(n)) => {
            let head = tail(&e);
            return Err(if n.is_empty() {
                if also.is_none() {
                    e
                } else {
                    e.with_text(head)
                }
            } else {
                e.with_text(format!("{head}; {}", n.join("; ")))
            });
        }
        (Err(e), Err(why)) => {
            return Err(match e {
                FetchError::Cancelled => FetchError::Failed(format!(
                    "cancelled, but {why}: remove {pkg} from the phone yourself"
                )),
                e => e.with_text(format!(
                    "{}; and {why}: remove {pkg} from the phone yourself",
                    tail(&e)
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
    /// The base APK's manifest names the requested package.
    verified: bool,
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
    // (a phone that refuses injected input - MIUI without "USB debugging
    // (Security settings)" - is told right here, with the next step; the
    // manual way needs no input from buddy and stays open)
    let mut input_denied: Option<String> = None;
    match f.key("KEYCODE_HOME") {
        Ok(()) => {}
        Err(FetchError::Refused(why)) => {
            f.log(format!("(input is refused: {why})"));
            input_denied = Some(why);
        }
        Err(e) => return Err(e),
    }
    if !f.nap(t.poll.min(Duration::from_millis(300))) {
        return Err(FetchError::Cancelled);
    }
    f.avoid.clear();
    if let Some(p) = f.prev_title.clone() {
        f.avoid.push(p);
    }
    // (the home screen is looked at, never written down: it can show
    // widgets, notifications and the names in them)
    if let Ok((_, nodes)) = f.dump_raw()
        && nodes.iter().any(|n| n.package == playstore::VENDING)
        && let Some(title) = playstore::page_title(&nodes)
    {
        f.avoid.push(title);
    }
    f.log(format!(
        "am start -a android.intent.action.VIEW -d market://details?id={pkg} -p com.android.vending --activity-clear-task"
    ));
    f.open_page(pkg)?;
    // 3. the page, proved, and its Install button
    let mut manual: Option<String> = None;
    let mut taps = 0u32;
    let mut first: Option<Hit> = None;
    if f.req.manual_only {
        manual = Some("you chose to tap Install yourself".into());
    } else if let Some(why) = input_denied.clone() {
        if f.req.manual_fallback {
            manual = Some(why);
        } else {
            f.can_continue = true;
            return Err(FetchError::Refused(why));
        }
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
                Proof::Abort(e) => return Err(e),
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
    let warn = journal_add(&f.req.journal, &f.req.serial, &phone_id, pkg).map_err(|e| {
        FetchError::Failed(format!(
            "the pending note could not be written ({e}): nothing was installed"
        ))
    })?;
    if let Some(w) = warn {
        f.log(w);
    }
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
                // (what is there before the tap, and the phone's clock: the
                // evidence of what the tap installed)
                f.arm(pkg, mark)?;
                // (the very last look: the store's window still has the
                // focus - one cheap read right before the tap)
                match f.focus_now() {
                    Ok((u, p)) if p == playstore::VENDING && u == f.user => {}
                    Ok((_, p)) => {
                        f.can_continue = true;
                        return Err(FetchError::Refused(format!(
                            "The focus moved to {p} just before the tap: nothing was tapped."
                        )));
                    }
                    Err(e) => {
                        if let Some(a) = f.read_abort(&e) {
                            return Err(a);
                        }
                        f.can_continue = true;
                        return Err(FetchError::Refused(format!(
                            "The focused window could not be read just before the tap ({e}): nothing was tapped."
                        )));
                    }
                }
                f.log(format!(
                    "tap Install at {:?}: node {}",
                    h.centre(),
                    h.describe()
                ));
                mark.tapped = true;
                f.last_title = Some(h.title.clone());
                let (x, y) = h.centre();
                let mut taken = true;
                match f.tap(x, y) {
                    Ok(()) => {}
                    // (the phone refused the injected tap: nothing was
                    // pressed; the user presses Install themselves)
                    Err(FetchError::Refused(why)) if f.req.manual_fallback => {
                        f.log(format!("(the tap was not taken: {why})"));
                        manual = Some(why);
                        first = None;
                        taken = false;
                    }
                    Err(e) => return Err(e),
                }
                taps = u32::from(taken);
                // (and right after it: if the focus left the store, the tap
                // may have hit something else - nothing more is tapped, the
                // job ends and cleans up; the package check is the net)
                if taken {
                    match f.focus_now() {
                        Ok((u, p)) if p == playstore::VENDING && u == f.user => {}
                        other => {
                            let now = match other {
                                Ok((_, p)) => p,
                                Err(e) => {
                                    // (a cancel or a lost connection is no
                                    // evidence of where the focus is)
                                    if let Some(a) = f.read_abort(&e) {
                                        return Err(a);
                                    }
                                    format!("unreadable ({e})")
                                }
                            };
                            return Err(FetchError::Failed(format!(
                                "The focus left the store right after the tap (now: {now}): the tap may have landed on something else. Buddy stopped and cleans up."
                            )));
                        }
                    }
                    first = Some(h);
                }
            }
            Proof::Stop(s) => {
                f.can_continue = !matches!(s, Stop::Locked | Stop::Elsewhere(_));
                return Err(Flow::stop_error(s));
            }
            Proof::Abort(e) => return Err(e),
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
        // (anything else the store installed meanwhile is reported and
        // kept, never removed and never exported as the requested app)
        f.strays(pkg, mark)?;
        if f.appeared(pkg)? {
            mark.requested_seen = true;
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
            f.arm(pkg, mark)?;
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
                            // (the sheet, under the same proof as the Install)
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
                                Proof::Abort(e) => return Err(e),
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
                                        Proof::Abort(e) => return Err(e),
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
                Err(e) => {
                    if let Some(a) = f.read_abort(&e) {
                        return Err(a);
                    }
                    f.log(format!("(the screen could not be read: {e})"))
                }
            }
        }
        if !f.nap(t.poll) {
            return Err(FetchError::Cancelled);
        }
    }
    // (the last look for other packages, now that the right one is there
    // too: a dependency may land with it)
    f.strays(pkg, mark)?;
    let installed_at = now_unix();
    f.log("The app is on the phone; buddy did not start it.");
    (f.emit)(FetchEv::Progress(None));
    // (every part landed: the same files twice, a moment apart)
    let first_paths = paths_of(f.dev, pkg, f.user.unwrap_or(0))?;
    if !f.nap(t.settle) {
        return Err(FetchError::Cancelled);
    }
    if paths_of(f.dev, pkg, f.user.unwrap_or(0))? != first_paths {
        f.nap(t.settle);
    }
    // 5. the pull
    (f.emit)(FetchEv::Row(row, RowState::Running("pulling the APKs")));
    let details = packages::details(f.dev, pkg).unwrap_or_default();
    if let Some(v) = details.version_code {
        // (the version the install showed: the note knows it, a leftover
        // check compares)
        let phone_id = f.dev.android_id.clone().unwrap_or_default();
        let _ = journal_update(&f.req.journal, &f.req.serial, &phone_id, pkg, |p| {
            p.version_code = Some(v);
        });
    }
    let installer = installer_of(f.dev, pkg);
    let props = read_props(f.dev);
    let density = read_density(f.dev);
    fs::create_dir_all(&f.req.dest)
        .map_err(|e| FetchError::Failed(format!("{}: {e}", f.req.dest.display())))?;
    // (a crash or a failed export leaves a hidden staging folder with a
    // whole app in it: never deleted, said)
    if let Ok(d) = fs::read_dir(&f.req.dest) {
        let stale: Vec<String> = d
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with(".buddy-fetch-"))
            .collect();
        for n in stale {
            f.log(format!(
                "A staging folder of an earlier run is in {}: {n} (pulled APKs; delete it when you do not need them).",
                f.req.dest.display()
            ));
        }
    }
    let staging = unique_dir(&f.req.dest, &staging_stem(pkg))
        .map_err(|e| FetchError::Failed(e.to_string()))?;
    let r = packages::backup(f.dev, pkg, &staging, f.cancel, &mut |_| {});
    // (a Cancel that came while the files were copied: not exported)
    let r = r.and_then(|dir| match f.check() {
        Ok(()) => Ok(dir),
        Err(_) => Err(AdbError::Cancelled),
    });
    // (what was pulled must be the app asked for: the base APK's own
    // manifest names its package)
    let mut verified = true;
    let r = r.and_then(|dir| match pulled_package(&dir) {
        Some(got) if got != pkg => {
            let _ = fs::remove_dir_all(&staging);
            Err(AdbError::Fail(format!(
                "the pulled base APK is the package {got}, not {pkg}: nothing was exported"
            )))
        }
        Some(_) => Ok(dir),
        None => {
            verified = false;
            Ok(dir)
        }
    });
    match r {
        Ok(dir) => {
            if !verified {
                f.log(format!(
                    "WARNING: the pulled base APK's manifest could not be read, so it is NOT proved to be {pkg}. It is exported into an UNVERIFIED-... folder and is not labelled as {pkg}."
                ));
            }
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
                verified,
            })
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            Err(e.into())
        }
    }
}

/// The package the base APK in `dir` names in its manifest (None where it
/// can not be read).
// gui-worker: the fetch job
fn pulled_package(dir: &Path) -> Option<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "apk"))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort_by(|a, b| (a != "base.apk", a).cmp(&(b != "base.apk", b)));
    let meta = crate::apkinfo::inspect_local(&dir.join(names.first()?)).ok()?;
    Some(meta.manifest.package).filter(|p| !p.is_empty())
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
    /// Removed for the current user (other users' copies: named, left).
    Removed(Vec<u32>),
    /// Not installed for the current user (only other users have it:
    /// named, left).
    Absent(Vec<u32>),
    /// On the phone, but not provably what buddy's tap installed (why):
    /// not buddy's to remove. `keep_note`: buddy's own install can not be
    /// excluded (the clock or the time is unclear): the note stays, the
    /// next connect asks.
    NotBuddys { why: String, keep_note: bool },
}

/// Removes `pkg` for the current user only, and only if it is provably what
/// buddy's own tap (or the tap it asked the user for) installed: the
/// package manager names the store as its installer, AND its install time
/// on the phone's clock is not before the clock read right before the tap.
/// What this cannot tell apart: the user installing the same app through
/// the store by hand during the wait - that is taken as buddy's install,
/// because buddy asked for it (the not-installed check right before the
/// tap is what guards the time before it).
// gui-worker: the fetch job
fn guarded_uninstall(f: &Flow<'_>, pkg: &str, mark: &Mark) -> Result<Removal, String> {
    if !f.installed_anywhere(pkg).map_err(|e| e.to_string())? {
        return Ok(Removal::Absent(Vec::new()));
    }
    let user = packages::current_user(f.dev).map_err(|e| e.to_string())?;
    if !packages::installed_for(f.dev, pkg, user).map_err(|e| e.to_string())? {
        let others = uninstall_current(f.dev, pkg)?.others;
        return Ok(Removal::Absent(others));
    }
    let by = installer_of(f.dev, pkg);
    if by.as_deref() != Some(playstore::VENDING) {
        return Ok(Removal::NotBuddys {
            why: format!(
                "installed by {}, not by the Play Store",
                by.as_deref().unwrap_or("an unknown installer")
            ),
            keep_note: false,
        });
    }
    let Some((tap_text, tap)) = mark.tap_clock.clone() else {
        return Ok(Removal::NotBuddys {
            why: "the phone's clock at the tap was never read".into(),
            keep_note: true,
        });
    };
    match package_facts(f.dev, pkg).and_then(|x| x.installed_at()) {
        None => {
            return Ok(Removal::NotBuddys {
                why: "its install time could not be read from the phone".into(),
                keep_note: true,
            });
        }
        Some(at) if at < tap => {
            return Ok(Removal::NotBuddys {
                why: format!(
                    "installed at {} (the phone's clock), before buddy's tap at {tap_text} - or the phone's clock went back meanwhile",
                    fmt_phone_time(at)
                ),
                keep_note: true,
            });
        }
        Some(_) => {}
    }
    let gone = uninstall_current(f.dev, pkg)?;
    Ok(if gone.had {
        Removal::Removed(gone.others)
    } else {
        Removal::Absent(gone.others)
    })
}

/// Step 6. Whatever happened: the home screen, the store's download
/// ended, the app off the phone - only an app buddy's own tap started and
/// the store installed - the note cleared when that is verified. Returns
/// what the user should know. Err only when something of buddy's is still
/// on the phone (a note that could not be cleared is a note, not an error).
// gui-worker: the fetch job
fn restore(
    f: &mut Flow<'_>,
    pkg: &str,
    mark: &mut Mark,
    fetched: bool,
) -> Result<Vec<String>, String> {
    let t = f.req.timing.clone();
    let mut notes = Vec::new();
    f.clean_dump_file();
    if mark.opened {
        let _ = f.key("KEYCODE_HOME");
        f.log("Back to the home screen.");
    }
    // (only an app this job's note covers is ever removed)
    if !mark.journaled {
        return Ok(notes);
    }
    let phone_id = f.dev.android_id.clone().unwrap_or_default();
    // (the note goes; if it can not be cleared, that is said as a note)
    let clear = |f: &mut Flow<'_>, notes: &mut Vec<String>| match journal_clear(
        &f.req.journal,
        &f.req.serial,
        &phone_id,
        pkg,
    ) {
        Ok(Some(w)) => notes.push(w),
        Ok(None) => {}
        Err(e) => {
            let n = format!(
                "The pending note about {pkg} could not be cleared ({e}); the phone itself is as described above. The next connect may ask about it once more."
            );
            f.log(n.clone());
            notes.push(n);
        }
    };
    // (never tapped: nothing of buddy's is on the phone; only the note goes)
    if !mark.tapped {
        f.log(format!(
            "Nothing was tapped: {pkg} is not buddy's to remove, nothing is uninstalled."
        ));
        clear(f, &mut notes);
        return Ok(notes);
    }
    // (a download may still be running: the store is stopped, not the app)
    let mut stopped_store = fetched;
    if !fetched {
        let ok = f
            .dev
            .run(
                // (for the current user only: `am force-stop` without
                // --user stops the package for ALL users, USER_ALL in
                // ActivityManagerShellCommand.runForceStop)
                &match f.user {
                    Some(u) => Cmd::new("am")
                        .lit("force-stop")
                        .lit("--user")
                        .arg(&u.to_string())
                        .map_err(|e| e.to_string())?
                        .lit(playstore::VENDING),
                    None => Cmd::new("am").lit("force-stop").lit(playstore::VENDING),
                },
                &Ctl::timeout(SHORT),
            )
            .is_ok_and(|o| o.status == 0);
        stopped_store = ok;
        f.log(if ok {
            "The Play Store was force-stopped for the current user (its download ends - and any other download or update running in it)."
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
    let mut keep_note = false;
    loop {
        let others_note = |f: &mut Flow<'_>, notes: &mut Vec<String>, others: &[u32]| {
            if !others.is_empty() {
                let list: Vec<String> = others.iter().map(u32::to_string).collect();
                let n = format!(
                    "{pkg} also exists for user/profile {}: buddy removes only for the current user and left those copies alone.",
                    list.join(", ")
                );
                f.log(n.clone());
                notes.push(n);
            }
        };
        match guarded_uninstall(f, pkg, mark) {
            Ok(Removal::Removed(others)) => {
                was_there = true;
                f.log(format!(
                    "{pkg} was uninstalled for the current user and the phone confirms it is gone."
                ));
                others_note(f, &mut notes, &others);
                break;
            }
            Ok(Removal::Absent(others)) => {
                if !others.is_empty() {
                    was_there = true;
                    others_note(f, &mut notes, &others);
                    break;
                }
            }
            Ok(Removal::NotBuddys { why, keep_note: k }) => {
                was_there = true;
                keep_note = k;
                let n = format!(
                    "{pkg} is on the phone, {why}: it is not provably buddy's install, so it was left on the phone.{}",
                    if k {
                        " The note about it stays: the next connect asks what to do."
                    } else {
                        ""
                    }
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
    // (anything else the store installed because of the tap: the last look;
    // reported and kept, never removed here)
    if mark.snapshot.is_some() {
        let _ = f.strays(pkg, mark);
    }
    // (never a note cleared while the app is still on the phone and may be
    // buddy's: a clock that went back, an install time that can't be read)
    if stopped_store && !keep_note {
        clear(f, &mut notes);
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
    // (a pulled APK whose manifest could not be read is never filed as the
    // requested package)
    let stem = if s.verified {
        export_stem(pkg, &d.version_name, d.version_code, &req.dest)
    } else {
        export_stem(
            &format!("UNVERIFIED-{pkg}"),
            &d.version_name,
            d.version_code,
            &req.dest,
        )
    };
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
    if !s.verified {
        notes.push(format!(
            "UNVERIFIED: the base APK's manifest could not be read, so these files are NOT proved to be {pkg}. They are in a folder named UNVERIFIED-...; check them before you rely on them."
        ));
    }
    let info = serde_json::json!({
        "package": if s.verified { serde_json::json!(pkg) } else { serde_json::Value::Null },
        "requested_package": pkg,
        "package_verified": s.verified,
        "warning": if s.verified {
            serde_json::Value::Null
        } else {
            serde_json::json!("UNVERIFIED: the base APK's manifest could not be read; these files are not proved to be the requested package")
        },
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
    // (written whole or not at all: a crash never leaves half a file)
    {
        let tmp = dir.join("info.json.tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all((serde_json::to_string_pretty(&info).unwrap_or_default() + "\n").as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, dir.join("info.json"))?;
    }
    Ok(Exported {
        dir: dir.to_path_buf(),
        zip: zip_path,
        package: pkg.to_owned(),
        version_name: s.details.version_name.clone(),
        version_code: s.details.version_code,
        files: names.len(),
        cert: cert_current,
        notes,
        verified: s.verified,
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
    let verified = match pulled_package(&dir) {
        Some(got) if got != pkg => {
            let _ = fs::remove_dir_all(&staging);
            return Err(FetchError::Failed(format!(
                "the pulled base APK is the package {got}, not {pkg}: nothing was exported"
            )));
        }
        Some(_) => true,
        None => false,
    };
    let staged = Staged {
        dir,
        staging,
        details,
        installer,
        props,
        density,
        installed_at: started,
        verified,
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
    how: Settle,
) {
    jobs.spawn("fetch-leftover", move |jobs| {
        let result = resolve_leftover(&dev, &journal, &p, how);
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
        let (notes, warning) = leftovers_checked(&journal, &key.serial, &mine);
        for p in notes {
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
        if !found.is_empty() || warning.is_some() {
            jobs.send(
                Event::FetchLeftovers {
                    key,
                    found,
                    warning,
                },
                None,
            );
        }
    });
}
