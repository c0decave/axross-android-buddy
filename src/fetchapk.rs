//! Fetch APK: an app taken straight from Google Play on this computer, no
//! phone needed - see docs/FETCH_APK_PLAY.md for the design and the threat
//! model; here is the flow.
//!
//! 1. Checks that need no network: the terms were accepted for this tool
//!    version, the pinned apkeep is installed and verified ([`crate::apkeep`]),
//!    an account is signed in ([`crate::playacct`]), the state file reads.
//! 2. apkeep runs in a private staging folder below `<dest>/google-play/`
//!    (private HOME, minimal environment, own process group, time limit);
//!    the address and the AAS token go to it through standard input.
//! 3. Its output is judged strictly (exit 0 and the exact success line);
//!    only the file names it is known to make are taken.
//! 4. Every APK is verified (signature v2/v3, [`buddy_cert::apk`]), the
//!    manifests name the asked package, all parts have one signer, and the
//!    signer is the one pinned for the package (first use and a change are
//!    refused until the user accepts the fingerprint).
//! 5. `<dest>/google-play/PKG-VERSION+CODE/` with `base.apk`, `split_*.apk`
//!    and `info.json`; the staging folder is always removed.
//!
//! Names on disk come from here, never from the tool. Whatever fails a
//! check is deleted. A phone, when one is connected, only supplies the
//! device profile ([`probe_phone`]): its properties are read, nothing is
//! installed and nothing is tapped.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_device::Device;

use crate::apkeep::{
    self, Judged, RunError, RunOut, RunSpec, Tool, ToolError, ToolState, Unsupported,
};
use crate::companion_get::{Allowed, Fetch};
use crate::jobs::{Event, Jobs};
use crate::nextstep::{Msg, Next};
use crate::playacct::{self, Accounts, State, TokenKind, Where};
use crate::secret::Secret;

/// What a package fetch can fail on. Every failure has a [`Msg`] with a
/// next step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// apkeep is not installed.
    ToolMissing,
    /// No apkeep for this system (macOS, an old glibc, no build).
    ToolUnsupported(Unsupported),
    /// The tool on disk is not the pinned one, or its folder is unsafe.
    ToolChanged(String),
    /// The tool could not be started or installed.
    ToolFailed(String),
    TermsNotAccepted,
    NotSignedIn,
    /// Google refused the token.
    TokenRejected,
    /// The cookie could not be traded for an AAS token.
    ExchangeFailed,
    /// The app is paid, not owned, not in this country or for this device.
    NotAvailable(String),
    /// Google wants the account to accept its terms.
    GoogleTerms,
    Network(String),
    TimedOut(u64),
    /// The tool's output is not what it says when it works or fails.
    Garbage,
    /// The tool wrote something that is not an APK of this app (a name, a
    /// link, a size).
    BadOutput(String),
    /// An APK that does not verify.
    BadSignature(String),
    /// The APK is not the requested app.
    WrongApp(String),
    /// The first fetch of this app: its signer, to be accepted.
    SignerUnknown {
        fingerprint: String,
    },
    /// The signer is not the one pinned before.
    SignerChanged {
        old: String,
        new: String,
    },
    /// The state file is damaged: nothing can be checked against it.
    StateDamaged(String),
    /// The user did not confirm that this app joins the account's library.
    LibraryNotConfirmed,
    /// Another window changed the signer of this app while this one ran.
    StateChanged(String),
    /// The state file could not be written.
    StateWrite(String),
    /// Something typed is not right (an address, a token, a locale).
    Input(String),
    /// The keyring would not answer.
    Keyring(String),
    /// The destination or a file could not be written.
    Destination(String),
    Cancelled,
}

impl Failure {
    /// What the user is told, and what to do next.
    pub fn msg(&self) -> Msg {
        match self {
            Failure::ToolMissing => Msg::new(
                "apkeep, the program that talks to Google Play, is not installed.",
                Next::InstallTool,
            ),
            Failure::ToolUnsupported(Unsupported::NoMacBuild) => Msg::new(
                "apkeep has no macOS build (upstream publishes none), so apps cannot be fetched from Google Play on this Mac.",
                Next::ExportFromPhone,
            ),
            Failure::ToolUnsupported(u @ (Unsupported::GlibcOld { .. } | Unsupported::NotGlibc)) => {
                Msg::new(
                    format!("{u}."),
                    Next::Outside(
                        "update the system (or use a newer distribution), or export an app from a phone on the Apps tab".into(),
                    ),
                )
            }
            Failure::ToolUnsupported(u) => Msg::new(format!("{u}."), Next::ExportFromPhone),
            Failure::ToolChanged(why) => Msg::new(
                format!("{why}. Buddy did not run it."),
                Next::InstallTool,
            ),
            Failure::ToolFailed(why) => Msg::new(format!("apkeep: {why}."), Next::InstallTool),
            Failure::TermsNotAccepted => Msg::new(
                "The terms of use of this feature were not accepted yet.",
                Next::AcceptTerms,
            ),
            Failure::NotSignedIn => Msg::new("No Google account is signed in.", Next::SignIn),
            Failure::TokenRejected => Msg::new(
                "Google Play refused the sign-in: the token is invalid or expired, or the account is locked.",
                Next::SignIn,
            ),
            Failure::ExchangeFailed => Msg::new(
                "Google did not hand out a token for that cookie. The oauth_token cookie works once and for a short time.",
                Next::Fix(
                    "log in again at accounts.google.com/EmbeddedSetup, copy a fresh cookie and press Sign in".into(),
                ),
            ),
            Failure::NotAvailable(pkg) => Msg::new(
                format!(
                    "Google Play did not hand {pkg} out to this account: it is paid and not owned, not available for the account's country or for the device profile, or the package name is wrong. Nothing is ever bought."
                ),
                Next::Fix(
                    "check the package name, choose another device profile, or use an account that owns the app".into(),
                ),
            ),
            Failure::GoogleTerms => Msg::new(
                "Google Play wants the account to accept its Terms of Service.",
                Next::Fix(
                    "accept them for this account in a browser (or tick Accept Google's terms) and fetch again".into(),
                ),
            ),
            Failure::Network(why) => Msg::new(
                format!("The download did not work: {why}."),
                Next::Retry,
            ),
            Failure::TimedOut(s) => Msg::new(
                format!("apkeep did not finish within {s} s and was stopped."),
                Next::Retry,
            ),
            Failure::Garbage => Msg::new(
                "apkeep ended with output buddy does not understand; nothing was kept.",
                Next::Retry,
            ),
            Failure::BadOutput(why) => Msg::new(
                format!("apkeep wrote something that is not accepted ({why}); everything it wrote was deleted."),
                Next::Retry,
            ),
            Failure::BadSignature(why) => Msg::new(
                format!("A downloaded APK did not pass the signature check ({why}); it was deleted."),
                Next::Retry,
            ),
            Failure::WrongApp(why) => Msg::new(
                format!("The downloaded APK is not the app asked for ({why}); it was deleted."),
                Next::Fix("check the package name and fetch again".into()),
            ),
            Failure::SignerUnknown { fingerprint } => Msg::new(
                format!(
                    "First fetch of this app: its signing certificate has the SHA-256 {fingerprint}. Google Play does not vouch for it per user."
                ),
                Next::AcceptSigner,
            ),
            Failure::SignerChanged { old, new } => Msg::new(
                format!(
                    "The signer changed: pinned before {old}, this download {new}. That can mean another developer or a tampered app. The APK was deleted."
                ),
                Next::AcceptSigner,
            ),
            Failure::StateDamaged(why) => Msg::new(
                format!("The file that holds the signer pins is damaged ({why}); a signer cannot be checked, so nothing is fetched."),
                Next::Fix("press Reset the signer list on the Fetch APK page (or run fetch-apk --reset-state): the damaged file is kept as a copy next to it, and every app asks for its signer again. Repair it by hand first if you can".into()),
            ),
            Failure::StateChanged(why) => Msg::new(
                format!("{why}."),
                Next::Fix("press Fetch again: the signer is compared with what the other window pinned".into()),
            ),
            Failure::StateWrite(why) => Msg::new(
                format!("The signer pins could not be saved ({why}); the app was not kept."),
                Next::Fix("free disk space or fix the permissions of the settings folder, then fetch again".into()),
            ),
            Failure::Input(why) => Msg::new(
                format!("That input is not accepted: {why}."),
                Next::Fix("correct that field and try again".into()),
            ),
            Failure::Keyring(why) => Msg::new(
                format!("The system keyring did not answer ({why})."),
                Next::Fix("unlock or start the keyring (Secret Service, Keychain, Credential Manager), or sign in again".into()),
            ),
            Failure::LibraryNotConfirmed => Msg::new(
                "A free app fetched from Google Play is added to the account's Google Play library, and this app was not confirmed.",
                Next::Fix("press Fetch and tick this app in the list that asks; nothing was fetched".into()),
            ),
            Failure::Destination(why) => Msg::new(
                format!("The folder could not be written: {why}."),
                Next::Fix("choose another folder (a full path you can write to)".into()),
            ),
            Failure::Cancelled => Msg::new("Cancelled; nothing was kept.", Next::Retry),
        }
    }

    pub fn text(&self) -> String {
        self.msg().with_next()
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg().text())
    }
}

impl From<ToolError> for Failure {
    fn from(e: ToolError) -> Failure {
        match e {
            ToolError::Unsupported(u) => Failure::ToolUnsupported(u),
            ToolError::NotInstalled => Failure::ToolMissing,
            ToolError::Changed(s) | ToolError::Unsafe(s) => Failure::ToolChanged(s),
            ToolError::Download(s) | ToolError::Io(s) => Failure::ToolFailed(s),
            ToolError::Cancelled => Failure::Cancelled,
        }
    }
}

// --------------------------------------------------------------- the profile

/// The device profile apkeep presents to Google Play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abi {
    Arm64,
    X86_64,
}

impl Abi {
    /// apkeep's profile id.
    pub fn device(self) -> &'static str {
        match self {
            Abi::Arm64 => "px_9a",
            Abi::X86_64 => "google_kiwi_x86_64",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Abi::Arm64 => "arm64-v8a",
            Abi::X86_64 => "x86_64",
        }
    }
}

/// What a connected phone said about itself (shown, and kept in
/// `info.json`; apkeep's profiles are presets, so only the ABI, locale and
/// time zone change what is asked for).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhoneHint {
    pub sdk: Option<u32>,
    pub density: Option<u32>,
    pub abis: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub abi: Abi,
    pub locale: String,
    pub timezone: String,
    pub hint: Option<PhoneHint>,
}

impl Default for Profile {
    fn default() -> Profile {
        Profile {
            abi: Abi::Arm64,
            locale: "en_US".into(),
            timezone: "UTC".into(),
            hint: None,
        }
    }
}

pub fn valid_locale(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 5 || b.len() == 6)
        && s.split_once('_').is_some_and(|(l, r)| {
            (2..=3).contains(&l.len())
                && l.bytes().all(|c| c.is_ascii_lowercase())
                && r.len() == 2
                && r.bytes().all(|c| c.is_ascii_uppercase())
        })
}

pub fn valid_timezone(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.contains("..")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_+-/".contains(&c))
}

impl Profile {
    /// apkeep's `-o` text.
    pub fn apkeep_o(&self, splits: bool) -> String {
        format!(
            "device={},locale={},timezone={},split_apk={}",
            self.abi.device(),
            self.locale,
            self.timezone,
            splits
        )
    }

    pub fn check(&self) -> Result<(), String> {
        if !valid_locale(&self.locale) {
            return Err("the locale looks like en_US".into());
        }
        if !valid_timezone(&self.timezone) {
            return Err("the time zone looks like Europe/Berlin or UTC".into());
        }
        Ok(())
    }
}

/// The profile a phone suggests: read-only `getprop` and `wm density`; no
/// tap, nothing installed.
// gui-worker: asks the phone
pub fn probe_phone(dev: &Device) -> Result<Profile, String> {
    use buddy_device::{Cmd, info};
    let keys = [
        "ro.product.cpu.abilist",
        "ro.product.cpu.abi",
        "ro.build.version.sdk",
        "persist.sys.locale",
        "ro.product.locale",
        "persist.sys.timezone",
    ];
    let props = info::props(dev, &keys).map_err(|e| e.to_string())?;
    let get = |k: &str| {
        props
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.trim().to_owned())
            .unwrap_or_default()
    };
    let abis: Vec<String> = [get("ro.product.cpu.abilist"), get("ro.product.cpu.abi")]
        .iter()
        .find(|l| !l.is_empty())
        .cloned()
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let abi = match abis.first().map(String::as_str) {
        Some("x86_64") => Abi::X86_64,
        _ => Abi::Arm64,
    };
    let locale = [get("persist.sys.locale"), get("ro.product.locale")]
        .into_iter()
        .map(|l| l.replace('-', "_"))
        .map(|l| l.split('_').take(2).collect::<Vec<_>>().join("_"))
        .find(|l| valid_locale(l))
        .unwrap_or_else(|| "en_US".into());
    let tz = get("persist.sys.timezone");
    let timezone = if valid_timezone(&tz) {
        tz
    } else {
        "UTC".into()
    };
    // ("Physical density: 420", maybe "Override density: 380")
    let density = dev.text(&Cmd::new("wm").lit("density")).ok().and_then(|t| {
        t.lines()
            .rev()
            .find_map(|l| l.rsplit(':').next()?.trim().parse::<u32>().ok())
    });
    Ok(Profile {
        abi,
        locale,
        timezone,
        hint: Some(PhoneHint {
            sdk: get("ro.build.version.sdk").parse().ok(),
            density,
            abis,
        }),
    })
}

// ------------------------------------------------------------ the environment

/// Everything a job needs and a test replaces.
#[derive(Clone)]
pub struct PlayEnv {
    pub tool: Tool,
    pub state_file: PathBuf,
    pub accounts: Arc<Accounts>,
    pub http: Arc<dyn Fetch + Send + Sync>,
    pub allowed: Allowed,
    pub limits: apkeep::Limits,
    /// One package's download.
    pub timeout: Duration,
    pub exchange_timeout: Duration,
}

/// No network in this build.
#[cfg(not(feature = "net"))]
struct NoNet;

#[cfg(not(feature = "net"))]
impl Fetch for NoNet {
    fn get(&self, _url: &str) -> Result<crate::companion_get::Reply, String> {
        Err(
            "this build of buddy has no network access (it was built without the net feature)"
                .into(),
        )
    }
}

impl PlayEnv {
    /// The real one; `state_file` is `fetch-play.json` beside the settings.
    pub fn system(state_file: PathBuf) -> PlayEnv {
        #[cfg(feature = "net")]
        let http: Arc<dyn Fetch + Send + Sync> = Arc::new(crate::companion_get::Web::with_limits(
            true,
            Duration::from_secs(30),
            Duration::from_secs(900),
        ));
        #[cfg(not(feature = "net"))]
        let http: Arc<dyn Fetch + Send + Sync> = Arc::new(NoNet);
        PlayEnv {
            tool: Tool::system(),
            state_file,
            accounts: Arc::new(Accounts::new(buddy_cache::keyring::system())), // gui-ok: makes the keyring's handle, calls nothing
            http,
            allowed: Allowed::github(),
            limits: apkeep::Limits::default(),
            timeout: Duration::from_secs(1800),
            exchange_timeout: apkeep::EXCHANGE_TIMEOUT,
        }
    }
}

/// What the page shows about the setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub tool: ToolState,
    pub terms: bool,
    /// The masked address when signed in, and where the token is kept.
    pub account: Option<(String, Where)>,
    /// Why the account could not be read (a locked keyring).
    pub account_problem: Option<String>,
    pub pinned: usize,
    pub damaged: Option<String>,
    pub keyring: &'static str,
    pub exposure_note: String,
    pub download: Option<apkeep::DownloadInfo>,
}

// gui-worker: files and the keyring
pub fn status(env: &PlayEnv) -> Status {
    let st = State::load(&env.state_file);
    let (account, problem) = match env.accounts.held() {
        Ok(Some(h)) => {
            let w = if env.accounts.in_memory_only() {
                Where::Session("no usable keyring".into())
            } else {
                Where::Keyring(env.accounts.keyring_name())
            };
            (Some((playacct::mask_email(&h.email), w)), None)
        }
        Ok(None) => (None, None),
        Err(e) => (None, Some(e.0)),
    };
    Status {
        tool: apkeep::status(&env.tool),
        terms: st.terms_accepted(&env.tool.pin.version),
        account,
        account_problem: problem,
        pinned: st.pinned_count(),
        damaged: st.damaged.clone(),
        keyring: env.accounts.keyring_name(),
        exposure_note: apkeep::argv_exposure_note(),
        download: apkeep::download_info(&env.tool).ok(),
    }
}

// ------------------------------------------------------------------ the job

/// One row of a job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowState {
    Waiting,
    Running(String),
    Done { dir: PathBuf, note: String },
    Failed(Failure),
    Cancelled,
}

/// What a job says while it runs.
#[derive(Clone, Debug)]
pub enum PlayEv {
    Status(Box<Status>),
    Rows(Vec<String>),
    Row(usize, RowState),
    Log(String),
    /// Bytes written so far by the running download.
    Progress(u64),
    Done(String),
    ToolProgress(u64, u64),
    ToolInstalled(Result<(), Failure>),
    SignedIn(Result<Where, Failure>),
    SignedOut(Result<(), String>),
    TermsAccepted(Result<(), String>),
    /// The damaged state file was moved aside (to where) or could not be.
    StateReset(Result<String, String>),
    Phone {
        serial: String,
        result: Result<Profile, String>,
    },
}

/// What to fetch.
#[derive(Clone, Debug)]
pub struct Request {
    pub packages: Vec<String>,
    pub dest: PathBuf,
    pub profile: Profile,
    pub splits: bool,
    /// The apps the user confirmed one by one: a free app fetched from
    /// Google Play joins the account's library. An app the account got
    /// before needs no question; every other one needs its own yes.
    pub library_confirmed: BTreeSet<String>,
    /// package -> the signer fingerprint the user accepted.
    pub accept_signers: BTreeMap<String, String>,
    /// Pass `--accept-tos` (Google's terms, accepted by the user).
    pub accept_google_terms: bool,
    /// Also one `PKG-VERSION.apks`: a plain ZIP of base.apk and the splits.
    pub apks: bool,
    /// The most a plain `.apks` file may hold (ZIP32: 4 GiB; the tests
    /// lower it). Past it the `.apks` is not made, the folder is kept.
    pub apks_max: u64,
}

impl Request {
    pub fn new(packages: Vec<String>, dest: PathBuf) -> Request {
        Request {
            packages,
            dest,
            profile: Profile::default(),
            splits: true,
            library_confirmed: BTreeSet::new(),
            accept_signers: BTreeMap::new(),
            accept_google_terms: false,
            apks: false,
            apks_max: u64::from(u32::MAX),
        }
    }

    /// Says yes for every package of this request (the command line asks
    /// for one package at a time, with `--add-to-library`; the tests).
    pub fn confirm_library_for_all(&mut self) {
        self.library_confirmed = self.packages.iter().cloned().collect();
    }
}

/// A finished fetch.
#[derive(Clone, Debug)]
pub struct Fetched {
    pub dir: PathBuf,
    /// The `.apks` file, when asked for.
    pub apks: Option<PathBuf>,
    pub package: String,
    pub version_name: String,
    pub version_code: u64,
    pub files: Vec<String>,
    pub signer: String,
    pub note: String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// gui-worker: reads a file
fn sha256_file(p: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(p)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex(ctx.finish().as_ref()))
}

// gui-worker: reads a folder
fn dir_size(p: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![p.to_owned()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_dir() {
                    stack.push(e.path());
                } else {
                    total += m.len();
                }
            }
        }
    }
    total
}

/// The staging folders of the jobs running now (so quitting can remove
/// them at once).
static LIVE_STAGES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// The file in a staging folder that its owner holds locked for as long
/// as the folder is in use (review 2, L-F): a process that ends, however
/// it ends, releases it. What the lock says is truer than a process number
/// (which is recycled, and means nothing on another machine that shares
/// the folder).
const OWNER: &str = ".owner";

/// Removes a folder when dropped (the staging folder, whatever happens).
struct Staging {
    path: PathBuf,
    /// (the lock lives as long as this)
    owner: Option<std::fs::File>, // gui-ok: a type only (the staging is the worker's)
}

impl Staging {
    /// Makes the folder and takes its owner lock, which says "in use".
    // gui-worker: a folder and a lock file
    fn create(p: PathBuf) -> std::io::Result<Staging> {
        private_dir(&p)?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(p.join(OWNER))?;
        f.lock()?;
        // (written after the lock: a folder whose owner file is still empty
        // is a new one, not an abandoned one)
        std::io::Write::write_all(&mut f, format!("{}\n", std::process::id()).as_bytes())?;
        LIVE_STAGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(p.clone());
        Ok(Staging {
            path: p,
            owner: Some(f),
        })
    }
}

impl Drop for Staging {
    // gui-worker: removes files
    fn drop(&mut self) {
        // (the lock file closes first: a folder with an open file cannot go on Windows)
        self.owner.take();
        let _ = std::fs::remove_dir_all(&self.path);
        LIVE_STAGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|p| *p != self.path);
    }
}

/// How long quitting waits for the folders to go.
const QUIT_REMOVE_BUDGET: Duration = Duration::from_millis(500);

/// Ends every download now: apkeep and what it started are killed (their
/// process groups, which is quick) and the staging folders are removed -
/// by another thread, which quitting waits for only briefly: a folder of
/// gigabytes on a slow disk is not worth a frozen window, and what is left
/// is swept at the next start. Called when buddy quits; a job that is
/// still running then ends as cancelled.
// gui-worker: kills processes; the folders go on a thread of their own
pub fn abort_all() {
    apkeep::kill_live();
    remove_stages(
        &live_stages(),
        |d| {
            let _ = std::fs::remove_dir_all(d);
        },
        QUIT_REMOVE_BUDGET,
    );
}

fn live_stages() -> Vec<PathBuf> {
    LIVE_STAGES
        .lock() // gui-ok: held for a copy only, by either side
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Removes the folders on a thread of their own; waits for it `budget` at
/// most.
// gui-worker: waits a little at most
fn remove_stages(stages: &[PathBuf], remove: impl Fn(PathBuf) + Send + 'static, budget: Duration) {
    if stages.is_empty() {
        return;
    }
    let stages = stages.to_vec();
    let h = std::thread::spawn(move || {
        for d in stages {
            remove(d);
        }
    });
    let t = Instant::now();
    while !h.is_finished() && t.elapsed() < budget {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Removes staging folders a dead buddy left behind: those whose owner
/// lock nobody holds. A folder without a written owner file (just being
/// made, or from an older version) goes only when it is older than an
/// hour. A live fetch of another window or machine holds its lock and is
/// never touched, whatever its age or process number.
// gui-worker: files
fn clean_stale_staging(root: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with(".fetch-") {
            continue;
        }
        let path = e.path();
        if live_stages().contains(&path) || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if abandoned(&path) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// Nobody holds this staging folder.
// gui-worker: files
fn abandoned(dir: &Path) -> bool {
    let old = || {
        std::fs::metadata(dir)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a > Duration::from_secs(3600))
    };
    let Ok(f) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(OWNER))
    else {
        return old();
    };
    match f.try_lock() {
        // (held by a live owner)
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(_) => old(),
        Ok(()) => {
            // (the owner writes its token after it locks: an empty file is a
            // folder in the making)
            f.metadata().is_ok_and(|m| m.len() > 0) || old()
        }
    }
}

// gui-worker: makes a folder
fn private_dir(p: &Path) -> std::io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(p)
}

fn safe_part(s: &str, max: usize) -> String {
    let t: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._+-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(max)
        .collect();
    let t = t.trim_start_matches('.').to_owned();
    if t.is_empty() { "unknown".into() } else { t }
}

fn map_run_error(e: RunError) -> Failure {
    match e {
        RunError::Cancelled => Failure::Cancelled,
        RunError::TimedOut(s) => Failure::TimedOut(s),
        RunError::Stopped => Failure::BadOutput("larger than the limit".into()),
        RunError::Start(s) => Failure::ToolFailed(format!(
            "it could not be started: {}",
            apkeep::scrub(&s, &[])
        )),
    }
}

/// The checks that need no network, shared by sign-in and fetch.
// gui-worker: files
fn ready(env: &PlayEnv, state: &State) -> Result<(), Failure> {
    if let Some(d) = &state.damaged {
        return Err(Failure::StateDamaged(d.clone()));
    }
    // (a system with no build is told first: no terms, no sign-in)
    if let Some(f) = unsupported(env) {
        return Err(f);
    }
    if !state.terms_accepted(&env.tool.pin.version) {
        return Err(Failure::TermsNotAccepted);
    }
    match apkeep::status(&env.tool) {
        ToolState::Ready => Ok(()),
        ToolState::NotInstalled => Err(Failure::ToolMissing),
        ToolState::Unsupported(u) => Err(Failure::ToolUnsupported(u)),
    }
}

/// The failure for a system that has no apkeep build.
// gui-worker: reads the system
pub fn unsupported(env: &PlayEnv) -> Option<Failure> {
    env.tool.support().err().map(Failure::ToolUnsupported)
}

fn state_failure(e: playacct::StateError) -> Failure {
    match e {
        playacct::StateError::Damaged(s) => Failure::StateDamaged(s),
        playacct::StateError::Changed(s) => Failure::StateChanged(s),
        playacct::StateError::Write(s) => Failure::StateWrite(s),
    }
}

/// Fetches one package. The staging folder is gone when this returns.
// gui-worker: runs a process and writes files
pub fn fetch_one(
    env: &PlayEnv,
    state: &mut State,
    req: &Request,
    package: &str,
    cancel: &Cancel,
    emit: &mut dyn FnMut(PlayEv),
) -> Result<Fetched, Failure> {
    // (what another window pinned meanwhile is seen before anything is compared)
    state.refresh();
    ready(env, state)?;
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    req.profile.check().map_err(Failure::Input)?;
    if !req.dest.is_absolute() {
        return Err(Failure::Destination("not a full path".into()));
    }
    let held = match env.accounts.held() {
        Ok(Some(h)) => h,
        Ok(None) => return Err(Failure::NotSignedIn),
        Err(e) => return Err(Failure::Keyring(e.0)),
    };
    // (the question is per app; an app this account got before is in its
    // library already)
    if !req.library_confirmed.contains(package) && !state.in_library(&held.email, package) {
        return Err(Failure::LibraryNotConfirmed);
    }
    let root = req.dest.join("google-play");
    std::fs::create_dir_all(&root).map_err(|e| Failure::Destination(e.to_string()))?;
    clean_stale_staging(&root);
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stage = root.join(format!(
        ".fetch-{}-{}-{:x}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _stage = Staging::create(stage.clone()).map_err(|e| Failure::Destination(e.to_string()))?;
    let (drop_dir, home) = (stage.join("drop"), stage.join("home"));
    for d in [&drop_dir, &home] {
        private_dir(d).map_err(|e| Failure::Destination(e.to_string()))?;
    }
    // the tool, verified and run from what was hashed
    emit(PlayEv::Log(format!(
        "Checking {} {}",
        env.tool.pin.name, env.tool.pin.version
    )));
    let mut prep = apkeep::prepare(&env.tool)?;
    let mut args = vec![
        "-a".to_owned(),
        package.to_owned(),
        "-d".into(),
        "google-play".into(),
        "-o".into(),
        req.profile.apkeep_o(req.splits),
        "--sleep-duration".into(),
        "3000".into(),
        "-r".into(),
        "1".into(),
    ];
    if req.accept_google_terms {
        args.push("--accept-tos".into());
    }
    args.push(drop_dir.display().to_string());
    emit(PlayEv::Log(format!(
        "Asking Google Play for {package} ({} profile)",
        req.profile.abi.label()
    )));
    // (the address and the token go through standard input: not on the
    // command line, not in the environment, not in a file)
    let stdin = format!("{}\n{}\n", held.email, held.token.expose()).into_bytes();
    let secrets = [held.email.as_str(), held.token.expose()];
    let mut last = u64::MAX;
    let max_total = env.limits.max_total;
    let mut tick = || {
        let n = dir_size(&drop_dir);
        if n != last {
            last = n;
            emit(PlayEv::Progress(n));
        }
        // (a tool that floods the disk is stopped at the limit, not when it ends)
        n > max_total
    };
    let out = apkeep::run_or_copy(
        &env.tool,
        &mut prep,
        RunSpec {
            args,
            env: apkeep::minimal_env(&home),
            cwd: &stage,
            stdin,
            timeout: env.timeout,
        },
        cancel,
        &mut tick,
        None,
    )
    .map_err(map_run_error)?;
    let tool_sha = prep.sha256.clone();
    drop(prep);
    judge_out(&out, package, &secrets)?;
    // (Google Play handed the app to this account: it is in its library now)
    if let Err(e) = state.note_library(&held.email, package) {
        emit(PlayEv::Log(format!("The library note was not saved: {e}")));
    }
    emit(PlayEv::Log("Checking what was downloaded".into()));
    let found = apkeep::collect(&drop_dir, package, env.limits).map_err(|e| match e {
        apkeep::CollectError::BadEntry(s) => Failure::BadOutput(s),
        apkeep::CollectError::TooBig => Failure::BadOutput("larger than the limit".into()),
        apkeep::CollectError::NoBase => Failure::BadOutput("no base APK".into()),
    })?;
    // every APK: signature, package, one signer
    let mut signer: Option<String> = None;
    let mut base_meta = None;
    let mut files = Vec::new();
    // (the base APK first: every part is compared with it)
    let mut order: Vec<&apkeep::Found> = found.iter().collect();
    order.sort_by_key(|f| !f.base);
    for f in order {
        if cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        let path = drop_dir.join(&f.rel);
        let file = std::fs::File::open(&path).map_err(|e| Failure::Destination(e.to_string()))?;
        let s = buddy_cert::apk::verify_file(file).map_err(Failure::BadSignature)?;
        let fp = hex(&s.cert_sha256);
        match &signer {
            None => signer = Some(fp.clone()),
            Some(prev) if *prev != fp => {
                return Err(Failure::BadSignature(
                    "the parts of the app are signed by different certificates".into(),
                ));
            }
            _ => {}
        }
        let meta = crate::apkinfo::inspect_local(&path)
            .map_err(|e| Failure::WrongApp(format!("its manifest does not read: {e}")))?;
        if meta.manifest.package != package {
            return Err(Failure::WrongApp(
                "its manifest names another package".into(),
            ));
        }
        if f.base == meta.manifest.split.is_some() {
            return Err(Failure::WrongApp(
                "a base APK that is a split, or a split that is not".into(),
            ));
        }
        if let Some((_, code)) = &base_meta
            && *code != meta.manifest.version_code
        {
            return Err(Failure::WrongApp(
                "the parts have different version codes".into(),
            ));
        }
        if f.base {
            base_meta = Some((meta.manifest.clone(), meta.manifest.version_code));
        }
        let sha = sha256_file(&path).map_err(|e| Failure::Destination(e.to_string()))?;
        files.push((f.clone(), sha, s.scheme));
    }
    let signer = signer.ok_or(Failure::Garbage)?;
    let (manifest, _) = base_meta.ok_or(Failure::Garbage)?;
    // the signer, pinned per package on first use
    let accepted = req
        .accept_signers
        .get(package)
        .map(|s| s.to_lowercase().replace(':', ""));
    let (first_use, changed) = match state.signer(package).map(str::to_owned) {
        None => {
            if accepted.as_deref() != Some(signer.as_str()) {
                return Err(Failure::SignerUnknown {
                    fingerprint: signer,
                });
            }
            (true, false)
        }
        Some(old) if old != signer => {
            if accepted.as_deref() != Some(signer.as_str()) {
                return Err(Failure::SignerChanged { old, new: signer });
            }
            (false, true)
        }
        Some(_) => (false, false),
    };
    if first_use || changed {
        state.pin_signer(package, &signer).map_err(state_failure)?;
    }
    // the folder
    let version = safe_part(manifest.version_name.as_deref().unwrap_or("unknown"), 60);
    let code = manifest.version_code.unwrap_or(0);
    let stem = format!("{package}-{version}+{code}");
    let apks_name = format!("{stem}.apks");
    let names: Vec<String> = files.iter().map(|(f, _, _)| f.name.clone()).collect();
    let mut final_dir = None;
    for n in 1..100 {
        let p = root.join(if n == 1 {
            stem.clone()
        } else {
            format!("{stem}-{n}")
        });
        if p.is_dir() && same_set(&p, &files) {
            // (the same app with the same parts, fetched before: the folder
            // already holds exactly this set, which is what is reported)
            let (apks, note) = apks_or_note(req, &p, &apks_name, &names);
            return Ok(Fetched {
                apks,
                dir: p,
                package: package.to_owned(),
                version_name: version,
                version_code: code,
                files: names,
                signer,
                note: join_notes(
                    "this version was fetched before; the folder is unchanged",
                    &note,
                ),
            });
        }
        match std::fs::create_dir(&p) {
            Ok(()) => {
                final_dir = Some(p);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Failure::Destination(e.to_string())),
        }
    }
    let dir =
        final_dir.ok_or_else(|| Failure::Destination("too many folders of this version".into()))?;
    let moved = (|| -> Result<(), String> {
        for (f, _, _) in &files {
            std::fs::rename(drop_dir.join(&f.rel), dir.join(&f.name)).map_err(|e| e.to_string())?;
        }
        let info = serde_json::json!({
            "source": "google-play",
            "package": package,
            "version_name": manifest.version_name,
            "version_code": code,
            "source_url": format!("https://play.google.com/store/apps/details?id={package}"),
            "files": files.iter().map(|(f, sha, _)| serde_json::json!({
                "name": f.name, "size": f.size, "sha256": sha,
                "role": if f.base { "base" } else { "split" },
            })).collect::<Vec<_>>(),
            "signer_sha256": signer,
            "signature_schemes": files.iter().map(|(_, _, s)| *s).collect::<std::collections::BTreeSet<_>>(),
            "verified": {
                "apk_signature": true,
                "one_signer": true,
                "signer_pinned": !first_use && !changed,
                "signer_first_use_accepted": first_use,
                "signer_change_accepted": changed,
                "note": "Google Play publishes no hash; the APK signatures were verified and all parts share one signer",
            },
            "tool": {
                "name": env.tool.pin.name, "version": env.tool.pin.version,
                "sha256": tool_sha, "licence": env.tool.pin.licence,
            },
            "account": { "kind": "google-account-aas-token" },
            "device_profile": {
                "id": req.profile.abi.device(), "abi": req.profile.abi.label(),
                "locale": req.profile.locale, "timezone": req.profile.timezone,
                "phone": req.profile.hint.as_ref().map(|h| serde_json::json!({
                    "sdk": h.sdk, "density": h.density, "abis": h.abis,
                })),
            },
        });
        std::fs::write(
            dir.join("info.json"),
            serde_json::to_vec_pretty(&info).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = moved {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(Failure::Destination(e));
    }
    // (the .apks is an extra: when it cannot be made, what was fetched and
    // verified stays, and the note says so)
    let (apks, note) = apks_or_note(req, &dir, &apks_name, &names);
    Ok(Fetched {
        apks,
        dir,
        package: package.to_owned(),
        version_name: version,
        version_code: code,
        files: names,
        signer,
        note,
    })
}

fn join_notes(a: &str, b: &str) -> String {
    if b.is_empty() {
        a.to_owned()
    } else {
        format!("{a}; {b}")
    }
}

/// The `.apks`, when asked for; else (or when it cannot be made) a note.
// gui-worker: writes files
fn apks_or_note(
    req: &Request,
    dir: &Path,
    name: &str,
    parts: &[String],
) -> (Option<PathBuf>, String) {
    if !req.apks {
        return (None, String::new());
    }
    match make_apks(dir, name, parts, req.apks_max) {
        Ok(p) => (Some(p), String::new()),
        Err(e) => (
            None,
            format!("the .apks file was not made ({e}); the APK files are kept"),
        ),
    }
}

/// Whether `dir` holds exactly the parts just fetched (same names, sizes
/// and SHA-256), not only the same base APK.
// gui-worker: reads files
fn same_set(dir: &Path, files: &[(apkeep::Found, String, u8)]) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut on_disk: BTreeSet<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| n.ends_with(".apk"))
        .collect();
    for (f, sha, _) in files {
        let p = dir.join(&f.name);
        let size_ok = std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && m.len() == f.size);
        if !on_disk.remove(&f.name) || !size_ok || sha256_file(&p).ok().as_deref() != Some(sha) {
            return false;
        }
    }
    on_disk.is_empty()
}

// ------------------------------------------------------------ the .apks file

fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    })
}

/// CRC-32 (ZIP's) of `data` continued from `crc` (start: 0).
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let t = crc_table();
    let mut c = !crc;
    for b in data {
        c = t[((c ^ u32::from(*b)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// `<dir>/<name>`: a plain ZIP with the given files of `dir` stored at its
/// root (APKs are compressed already): what installers that take a split
/// APK set from a ZIP (SAI and the like) accept. It has no `toc.pb`, so it
/// is not a bundletool `.apks` set. An existing file is replaced.
// gui-worker: writes files
pub fn make_apks(dir: &Path, name: &str, parts: &[String], max: u64) -> Result<PathBuf, String> {
    let out = dir.join(name);
    let part = dir.join(format!("{name}.part"));
    let r = write_zip(&part, dir, parts, max)
        .and_then(|()| std::fs::rename(&part, &out).map_err(|e| e.to_string()));
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r.map(|()| out)
}

// gui-worker: writes files
fn write_zip(out: &Path, dir: &Path, parts: &[String], max: u64) -> Result<(), String> {
    use std::io::Write;
    let big = "too large for a plain .apks file (4 GiB)";
    let max = max.min(u64::from(u32::MAX));
    let mut w = std::io::BufWriter::new(std::fs::File::create(out).map_err(|e| e.to_string())?);
    let mut central = Vec::new();
    let mut at: u64 = 0;
    for name in parts {
        let path = dir.join(name);
        let (mut crc, mut size) = (0u32, 0u64);
        let mut f = std::fs::File::open(&path).map_err(|e| format!("{name}: {e}"))?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            crc = crc32(crc, &buf[..n]);
            size += n as u64;
        }
        if at.saturating_add(size) > max {
            return Err(big.to_owned());
        }
        let size32 = u32::try_from(size).map_err(|_| big.to_owned())?;
        let off32 = u32::try_from(at).map_err(|_| big.to_owned())?;
        let nlen = u16::try_from(name.len()).map_err(|_| "a name too long".to_owned())?;
        let mut h = Vec::new();
        h.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        h.extend_from_slice(&[20, 0, 0, 0, 0, 0]); // version, flags, stored
        h.extend_from_slice(&0u16.to_le_bytes()); // time
        h.extend_from_slice(&0x0021u16.to_le_bytes()); // date: 1980-01-01
        h.extend_from_slice(&crc.to_le_bytes());
        h.extend_from_slice(&size32.to_le_bytes());
        h.extend_from_slice(&size32.to_le_bytes());
        h.extend_from_slice(&nlen.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes());
        h.extend_from_slice(name.as_bytes());
        w.write_all(&h).map_err(|e| e.to_string())?;
        f = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        let mut left = size;
        while left > 0 {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 || n as u64 > left {
                return Err(format!("{name} changed while it was packed"));
            }
            w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            left -= n as u64;
        }
        at += h.len() as u64 + size;
        let mut c = Vec::new();
        c.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        c.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0]);
        c.extend_from_slice(&0u16.to_le_bytes());
        c.extend_from_slice(&0x0021u16.to_le_bytes());
        c.extend_from_slice(&crc.to_le_bytes());
        c.extend_from_slice(&size32.to_le_bytes());
        c.extend_from_slice(&size32.to_le_bytes());
        c.extend_from_slice(&nlen.to_le_bytes());
        // extra, comment, disk, internal attributes (2 each), external (4)
        c.extend_from_slice(&[0u8; 12]);
        c.extend_from_slice(&off32.to_le_bytes());
        c.extend_from_slice(name.as_bytes());
        central.extend_from_slice(&c);
    }
    let cd_off = u32::try_from(at).map_err(|_| big.to_owned())?;
    let cd_len = u32::try_from(central.len()).map_err(|_| big.to_owned())?;
    let count = u16::try_from(parts.len()).map_err(|_| "too many files".to_owned())?;
    w.write_all(&central).map_err(|e| e.to_string())?;
    let mut e = Vec::new();
    e.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    e.extend_from_slice(&[0, 0, 0, 0]);
    e.extend_from_slice(&count.to_le_bytes());
    e.extend_from_slice(&count.to_le_bytes());
    e.extend_from_slice(&cd_len.to_le_bytes());
    e.extend_from_slice(&cd_off.to_le_bytes());
    e.extend_from_slice(&0u16.to_le_bytes());
    w.write_all(&e).map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())
}

fn judge_out(out: &RunOut, package: &str, secrets: &[&str]) -> Result<(), Failure> {
    apkeep::judge(out, package).map_err(|j| match j {
        Judged::NotAvailable => Failure::NotAvailable(package.to_owned()),
        Judged::LoginRefused => Failure::TokenRejected,
        Judged::GoogleTerms => Failure::GoogleTerms,
        Judged::Network => {
            Failure::Network("Google Play or the network reported an error for this app".to_owned())
        }
        Judged::Garbage => {
            let _ = secrets;
            Failure::Garbage
        }
    })
}

/// The whole job: one row per package, one after another.
// gui-worker: runs processes
pub fn run_job(env: &PlayEnv, req: &Request, cancel: &Cancel, emit: &mut dyn FnMut(PlayEv)) {
    emit(PlayEv::Rows(req.packages.clone()));
    let mut state = State::load(&env.state_file);
    let (mut ok, mut failed) = (0, 0);
    for (i, pkg) in req.packages.iter().enumerate() {
        if cancel.is_cancelled() {
            emit(PlayEv::Row(i, RowState::Cancelled));
            continue;
        }
        emit(PlayEv::Row(
            i,
            RowState::Running("fetching from Google Play".into()),
        ));
        let r = fetch_one(env, &mut state, req, pkg, cancel, emit);
        let row = match r {
            Ok(f) => {
                ok += 1;
                emit(PlayEv::Log(format!("{pkg}: saved to {}", f.dir.display())));
                RowState::Done {
                    note: match &f.apks {
                        Some(a) => format!(
                            "{} (and {})",
                            f.note,
                            a.file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("the .apks")
                        )
                        .trim()
                        .to_owned(),
                        None => f.note,
                    },
                    dir: f.dir,
                }
            }
            Err(Failure::Cancelled) => RowState::Cancelled,
            Err(e) => {
                failed += 1;
                emit(PlayEv::Log(format!("{pkg}: {}", e.text())));
                RowState::Failed(e)
            }
        };
        emit(PlayEv::Row(i, row));
    }
    emit(PlayEv::Done(if cancel.is_cancelled() {
        format!("Cancelled. {ok} fetched, {failed} failed.")
    } else {
        format!("{ok} fetched, {failed} failed.")
    }));
}

/// Signs in: an AAS token is kept as it is; the one-time cookie is traded
/// for one first.
// gui-worker: runs a process and the keyring
pub fn sign_in(
    env: &PlayEnv,
    email: &str,
    token: &Secret,
    cancel: &Cancel,
) -> Result<Where, Failure> {
    // (no build for this system: nothing to sign in for)
    if let Some(f) = unsupported(env) {
        return Err(f);
    }
    let email = playacct::check_email(email).map_err(Failure::Input)?;
    let kind = playacct::token_kind(token.expose()).map_err(Failure::Input)?;
    let state = State::load(&env.state_file);
    if let Some(d) = &state.damaged {
        return Err(Failure::StateDamaged(d.clone()));
    }
    if !state.terms_accepted(&env.tool.pin.version) {
        return Err(Failure::TermsNotAccepted);
    }
    let aas = match kind {
        TokenKind::Aas => token.expose().trim().to_owned(),
        TokenKind::Cookie => {
            ready(env, &state)?;
            let scratch = std::env::temp_dir().join(format!(
                "buddy-apkeep-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let _s = Staging::create(scratch.clone())
                .map_err(|e| Failure::Destination(e.to_string()))?;
            let home = scratch.join("home");
            private_dir(&home).map_err(|e| Failure::Destination(e.to_string()))?;
            let mut prep = apkeep::prepare(&env.tool)?;
            // (the one place a secret is on a command line: apkeep reads
            // --oauth-token from nowhere else; see docs/FETCH_APK_PLAY.md)
            let out = apkeep::run_or_copy(
                &env.tool,
                &mut prep,
                RunSpec {
                    args: vec![
                        "-e".into(),
                        email.clone(),
                        "--oauth-token".into(),
                        token.expose().trim().to_owned(),
                    ],
                    env: apkeep::minimal_env(&home),
                    cwd: &scratch,
                    stdin: Vec::new(),
                    timeout: env.exchange_timeout,
                },
                cancel,
                &mut || false,
                Some(&|so_far: &str| apkeep::find_aas(so_far).is_some()),
            )
            .map_err(map_run_error)?;
            apkeep::find_aas(&format!("{}\n{}", out.stdout, out.stderr))
                .ok_or(Failure::ExchangeFailed)?
        }
    };
    env.accounts.sign_in(&email, &aas).map_err(Failure::Input)
}

// ------------------------------------------------------------------ workers

fn send(jobs: &Jobs, id: u64, ev: PlayEv) {
    jobs.send(Event::Play { id, ev }, None);
}

/// The status page's facts, on a worker.
pub fn start_status(jobs: &Jobs, env: PlayEnv, id: u64) {
    jobs.spawn("play-status", move |jobs| {
        send(jobs, id, PlayEv::Status(Box::new(status(&env))));
    });
}

/// The fetch job.
pub fn start_fetch(jobs: &Jobs, env: PlayEnv, id: u64, req: Request, cancel: Cancel) {
    jobs.spawn("play-fetch", move |jobs| {
        let mut emit = |ev: PlayEv| send(jobs, id, ev);
        run_job(&env, &req, &cancel, &mut emit);
        send(jobs, id, PlayEv::Status(Box::new(status(&env))));
    });
}

/// The tool's install (call only after the user confirmed the download).
pub fn start_install(jobs: &Jobs, env: PlayEnv, id: u64, cancel: Cancel) {
    jobs.spawn("play-install", move |jobs| {
        let mut last = 0u64;
        let r = apkeep::install(&env.tool, &*env.http, &env.allowed, &cancel, &mut |d, t| {
            if d == t || d >= last + (256 << 10) {
                last = d;
                send(jobs, id, PlayEv::ToolProgress(d, t));
            }
        });
        send(
            jobs,
            id,
            PlayEv::ToolInstalled(r.map(|_| ()).map_err(Failure::from)),
        );
        send(jobs, id, PlayEv::Status(Box::new(status(&env))));
    });
}

/// Signs in on a worker; the token is wiped when the job ends.
pub fn start_sign_in(
    jobs: &Jobs,
    env: PlayEnv,
    id: u64,
    email: String,
    token: Secret,
    cancel: Cancel,
) {
    jobs.spawn("play-signin", move |jobs| {
        let r = sign_in(&env, &email, &token, &cancel);
        drop(token);
        send(jobs, id, PlayEv::SignedIn(r));
        send(jobs, id, PlayEv::Status(Box::new(status(&env))));
    });
}

pub fn start_sign_out(jobs: &Jobs, env: PlayEnv, id: u64) {
    jobs.spawn("play-signout", move |jobs| {
        send(jobs, id, PlayEv::SignedOut(env.accounts.sign_out()));
        send(jobs, id, PlayEv::Status(Box::new(status(&env))));
    });
}

pub fn start_accept_terms(jobs: &Jobs, env: PlayEnv, id: u64) {
    jobs.spawn("play-terms", move |jobs| {
        let r = match unsupported(&env) {
            Some(f) => Err(f.text()),
            None => State::load(&env.state_file)
                .accept_terms(&env.tool.pin.version)
                .map_err(|e| e.to_string()),
        };
        send(jobs, id, PlayEv::TermsAccepted(r));
        send(jobs, id, PlayEv::Status(Box::new(status(&env))));
    });
}

/// Moves a damaged state file aside, on the user's word (the signer pins
/// are forgotten; the file is kept as a copy).
pub fn start_reset_state(jobs: &Jobs, env: PlayEnv, id: u64) {
    jobs.spawn("play-reset-state", move |jobs| {
        let r = State::reset_damaged(&env.state_file)
            .map(|p| p.display().to_string())
            .map_err(|e| e.to_string());
        send(jobs, id, PlayEv::StateReset(r));
        send(jobs, id, PlayEv::Status(Box::new(status(&env))));
    });
}

/// Reads the connected phone's device profile (no tap, nothing installed).
pub fn start_probe(jobs: &Jobs, dev: Device, serial: String, id: u64) {
    jobs.spawn("play-probe", move |jobs| {
        let result = probe_phone(&dev);
        send(jobs, id, PlayEv::Phone { serial, result });
    });
}

#[cfg(test)]
mod quit_tests {
    use super::*;

    /// Review 2, L-F: quitting does not wait for a slow removal of the
    /// staging folders (they are on a thread of their own).
    #[test]
    fn quitting_does_not_wait_for_a_slow_removal() {
        let t = Instant::now();
        remove_stages(
            &[PathBuf::from("/nonexistent/a")],
            |_| std::thread::sleep(Duration::from_secs(4)),
            Duration::from_millis(300),
        );
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "waited {:?}",
            t.elapsed()
        );
    }

    /// ... and a quick one is done when it returns.
    #[test]
    fn a_quick_removal_is_done_when_quitting_goes_on() {
        let d = buddy_fake::scratch::shared(format!("buddy-quit-{}", std::process::id()));
        std::fs::create_dir_all(d.join("x")).unwrap();
        remove_stages(
            std::slice::from_ref(&d),
            |p| {
                let _ = std::fs::remove_dir_all(p);
            },
            Duration::from_secs(5),
        );
        assert!(!d.exists());
    }
}
