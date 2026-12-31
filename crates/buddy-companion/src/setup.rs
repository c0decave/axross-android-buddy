//! Finding the companion on the phone, checking it is a known release
//! (its APK's SHA-256 pinned - never "signed with the right key", axross
//! review M2:N-H1 - or listed in a newer release's `SHA256SUMS` signed
//! with the companion release key, [`VerifiedRelease`]), starting it with
//! a token (only the shell can), and connecting with retries.

use std::time::{Duration, Instant};

use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_device::{Cmd, Device, SHORT};

use crate::auth::Token;
use crate::session::{Error, Session};

pub const PACKAGE: &str = "io.github.c0decave.axross.companion";
pub const DEBUG_PACKAGE: &str = "io.github.c0decave.axross.companion.debug";
/// The classes keep the release's names in the debug build too.
pub const CLASS_PREFIX: &str = "io.github.c0decave.axross.companion";

/// Released companion APKs (their SHA256SUMS), newest first. A phone with
/// any other build (a development build) is trusted only by the user's
/// explicit, per-phone, per-run acceptance of that one digest
/// ([`Trust::accept`]).
pub const PINNED: &[(&str, &str)] = &[
    (
        "0.5.0",
        "fb2dd3b3d87dd25314166d6c351f14cb102171118ca3da2182990b3e53e022d3",
    ),
    (
        "0.4.1",
        "ab44300fc3f1600793270efc514c1e601d97563a178ab56f820b6244ccdd9c16",
    ),
    (
        "0.4.0",
        "24a71b7e1e2d9ca92e6499e64986fcba3fcc3b133297e9bf5a162bbfc026f5c6",
    ),
    (
        "0.3.1",
        "5dd9c76e8e9de04f2ba7663b2669294a6c73b511d186ee8bcb7a4310766501ec",
    ),
    (
        "0.3.0",
        "4c045e0b84cd19efa99c5774bac26ad33abd76992affb894cca6b5891d092a96",
    ),
    (
        "0.2.1",
        "d66ccee8439594c6f1ec503477e4c537f3869d1104ef8c3bc04b8f55d8bd40f0",
    ),
    (
        "0.2.0",
        "37f2b3c3f44d72d987f307e29465ec3ea1e5f2191e0ef6461212b9417cd992f9",
    ),
    (
        "0.1.3",
        "e8c52d166c996033ddad355e4a9ff7f029a6a4a8fb3ac1cc862f614815177812",
    ),
    (
        "0.1.2",
        "4f71cf5d99f28029d3097103f6ad6494d2864764752518fee98999e09416c03d",
    ),
    (
        "0.1.1",
        "19469d969201beece1a0611c6bd9596fa9ac1eb631019d6de7b41c2f498fa582",
    ),
];

/// The companion release the live view needs (protocol 2, revisions 3 to
/// 5: the screen, input and the messenger apps; 0.2.1 added `optins.show`,
/// the one tap that opens a switch that is off; 0.3.0 revision 5 -
/// `telephony.info` for the Modem tab, `messages.stats` and the chat copy -
/// and the ADB helpers; 0.3.1 the reviews' fixes, `mms.thumbnail` and
/// `thread.open`; 0.5.0 the sealed channel and
/// the adb relay). A release of the buddy is refused while it is not in
/// [`PINNED`] (review 2, N-M4): `cargo build --release --features release`
/// fails then, and so does CI's release gate.
pub const NEEDED_RELEASE: &str = "0.5.0";

/// The SHA-256 of the certificate the companion's release APKs are signed
/// with (APK Signature Scheme v2/v3; `apksigner verify --print-certs`, the
/// companion's `COMPANION_CERT_SHA256`). A newer release delivered from the
/// computer (src/companion_update.rs) is installed only when its APK is
/// signed with it, and only over an installed companion signed with it.
pub const CERT_SHA256: &str = "fa7336c9bd014dc7f9e88f01d28cd7c0b928f9f5f2e2af3edf7d6315187b110d";

/// A companion release verified at run time: its `SHA256SUMS` signed with
/// the companion release key, its APK's certificate the pinned one
/// (src/companion_update.rs). Trusted beside [`PINNED`] - the hash pins
/// stay a trusted set of their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedRelease {
    pub version: &'static str,
    /// The APK's SHA-256.
    pub apk: [u8; 32],
    /// Every file the signed `SHA256SUMS` lists (the helpers' jars too).
    pub files: Vec<(String, [u8; 32])>,
    /// Its APK's certificate checked against the pin (downloaded and
    /// verified). False: only its signed `SHA256SUMS` was verified (the
    /// daily check) - its APK on a phone is trusted only once that APK's
    /// certificate is checked there ([`set_cert_check`]): the release key
    /// and the APK's signing key, both (review 0.2.2 confirmation, C-3).
    pub cert_checked: bool,
}

static VERIFIED: std::sync::RwLock<Vec<VerifiedRelease>> = std::sync::RwLock::new(Vec::new());
static LOADER: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
static LOADED: std::sync::Once = std::sync::Once::new();
/// Checks the certificate of the APK at `path` on a phone (digest
/// `sha256`) against the pin: set once at the start by the program (it
/// reads the APK back); without it a release known by its sums only is
/// never trusted. It stops when the caller's cancel is set, and within a
/// deadline of its own (review 0.2.2 confirmation 2, C2-4).
type CertCheck = fn(&Device, &[u8], &[u8; 32], &Cancel) -> bool;
static CERT_CHECK: std::sync::OnceLock<CertCheck> = std::sync::OnceLock::new();

/// Sets the check of an installed APK's certificate ([`CertCheck`]).
pub fn set_cert_check(check: CertCheck) {
    let _ = CERT_CHECK.set(check);
}

/// Whether an APK digest (hex) is denied (the program's deny-list): such a
/// companion is never trusted, pinned or not (review 0.2.2 confirmation,
/// L-f). Set once at the start.
static DENIED: std::sync::OnceLock<fn(&str) -> bool> = std::sync::OnceLock::new();

/// Sets the deny-list's check ([`DENIED`]).
pub fn set_denied(denied: fn(&str) -> bool) {
    let _ = DENIED.set(denied);
}
/// At most this many releases are kept (each one's version string lives
/// as long as the program).
const MAX_VERIFIED: usize = 64;

/// What reads the verified releases kept on this computer (the cache,
/// signatures checked again): run once, on the first lookup - a worker's,
/// never the window's. Set once at the start.
pub fn set_loader(load: fn()) {
    let _ = LOADER.set(load);
}

fn ensure_loaded() {
    if let Some(load) = LOADER.get() {
        LOADED.call_once(*load);
    }
}

/// Adds (or replaces) a verified release: its sums signed, its APK's
/// certificate the pinned one.
pub fn add_verified(version: &str, apk: [u8; 32], files: Vec<(String, [u8; 32])>) {
    add(version, apk, files, true);
}

/// Adds a release whose signed `SHA256SUMS` alone were verified (its APK's
/// certificate not yet): its APK is trusted on a phone only once its
/// certificate is checked there. Never takes a checked one back.
pub fn add_verified_sums(version: &str, apk: [u8; 32], files: Vec<(String, [u8; 32])>) {
    add(version, apk, files, false);
}

fn add(version: &str, apk: [u8; 32], files: Vec<(String, [u8; 32])>, cert_checked: bool) {
    let mut list = VERIFIED.write().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = list.iter_mut().find(|r| r.version == version) {
        // (a version is one APK: one checked stays checked only as itself)
        let same = r.apk == apk;
        r.apk = apk;
        r.files = files;
        r.cert_checked = cert_checked || (same && r.cert_checked);
        return;
    }
    if list.len() >= MAX_VERIFIED {
        return;
    }
    // (bounded above: a few strings for the program's life)
    let version: &'static str = Box::leak(version.to_owned().into_boxed_str());
    list.push(VerifiedRelease {
        version,
        apk,
        files,
        cert_checked,
    });
}

/// The verified releases known now (the cache read first, once).
pub fn verified() -> Vec<VerifiedRelease> {
    ensure_loaded();
    VERIFIED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The release an APK digest (hex) is: pinned, else verified - its
/// certificate checked too (C-3).
pub fn release_of(sha256: &str) -> Option<&'static str> {
    if let Some((v, _)) = PINNED.iter().find(|(_, d)| *d == sha256) {
        return Some(v);
    }
    let digest = digest_bytes(sha256)?;
    verified()
        .iter()
        .find(|r| r.apk == digest && r.cert_checked)
        .map(|r| r.version)
}

/// The release an APK digest (hex) is by its signed `SHA256SUMS` only (its
/// APK's certificate still to be checked where it is installed).
pub fn release_by_sums(sha256: &str) -> Option<&'static str> {
    let digest = digest_bytes(sha256)?;
    verified()
        .iter()
        .find(|r| r.apk == digest && !r.cert_checked)
        .map(|r| r.version)
}

/// A file's digest in the signed `SHA256SUMS` of verified release
/// `version` (a helper's jar).
pub fn verified_file(version: &str, name: &str) -> Option<[u8; 32]> {
    verified()
        .iter()
        .find(|r| r.version == version)?
        .files
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, d)| *d)
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether `version` has a pinned digest (a 64-hex SHA-256).
pub const fn pinned(version: &str) -> bool {
    let mut i = 0;
    while i < PINNED.len() {
        if same(PINNED[i].0, version) && PINNED[i].1.len() == 64 {
            return true;
        }
        i += 1;
    }
    false
}

/// The tests' fakes: `BUDDY_COMPANION_UNPINNED` trusts any APK - in a
/// debug build only; a release build ignores it (review 2, N-L9).
pub fn test_unpinned() -> bool {
    cfg!(debug_assertions) && std::env::var_os("BUDDY_COMPANION_UNPINNED").is_some()
}

/// A tester's: `BUDDY_COMPANION_DEBUG` takes the `.debug` package and
/// only that one, so that a test build is tried beside the installed release
/// companion, which stays as it is. In a debug build only.
pub fn test_debug_package() -> bool {
    cfg!(debug_assertions) && std::env::var_os("BUDDY_COMPANION_DEBUG").is_some()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trust {
    /// Accept any APK whose digest is not a known release (the tests'
    /// fakes; never set from the window).
    pub allow_unpinned: bool,
    /// Accept the debug package.
    pub allow_debug: bool,
    /// Accept this one APK (its SHA-256) though it is not a known
    /// release: what the user accepted for one phone, for this run only
    /// (buddy review 1, M3).
    pub accept: Option<[u8; 32]>,
}

impl Trust {
    /// Whether an APK with `sha256` (hex) that is not a release is taken.
    pub fn takes_unpinned(&self, sha256: &str) -> bool {
        self.allow_unpinned
            || self.accept.is_some_and(|d| {
                let hex: String = d.iter().map(|b| format!("{b:02x}")).collect();
                hex == sha256
            })
    }
}

/// A SHA-256 in hex as bytes (None when it is not one).
pub fn digest_bytes(hex: &str) -> Option<[u8; 32]> {
    if !crate::auth::is_hex(hex, 64) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub package: String,
    pub apk: Vec<u8>,
    pub sha256: String,
    /// The release it is, when the digest is pinned.
    pub release: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SetupError {
    NotInstalled,
    /// An APK that is not a known release (its digest, for the user).
    NotTrusted {
        sha256: String,
    },
    Adb(AdbError),
    Companion(Error),
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SetupError::NotInstalled => {
                f.write_str("the axross companion is not installed on the phone")
            }
            SetupError::NotTrusted { sha256 } => write!(
                f,
                "the installed companion is not a known release (SHA-256 {sha256}): it is used only if you accept this build for this phone"
            ),
            SetupError::Adb(e) => write!(f, "{e}"),
            SetupError::Companion(e) => write!(f, "{e}"),
        }
    }
}

impl From<AdbError> for SetupError {
    fn from(e: AdbError) -> Self {
        SetupError::Adb(e)
    }
}

impl From<Error> for SetupError {
    fn from(e: Error) -> Self {
        SetupError::Companion(e)
    }
}

/// The installed companion, its digest checked against the pins.
pub fn find(dev: &Device, trust: Trust) -> Result<Installed, SetupError> {
    find_with(dev, trust, &Cancel::new())
}

/// [`find`], stopped when *cancel* is set (the caller's: a live view
/// stopped ends the read-back of a certificate too - C2-4).
pub fn find_with(dev: &Device, trust: Trust, cancel: &Cancel) -> Result<Installed, SetupError> {
    let mut packages = vec![PACKAGE];
    if trust.allow_debug {
        packages.push(DEBUG_PACKAGE);
    }
    if test_debug_package() {
        packages = vec![DEBUG_PACKAGE];
    }
    for package in packages {
        let out = dev.run(
            &Cmd::new("pm").lit("path").arg(package)?,
            &Ctl::timeout(SHORT).with_cancel(cancel),
        )?;
        let Some(apk) = out
            .stdout
            .split(|&c| c == b'\n')
            .filter_map(|l| l.strip_prefix(b"package:"))
            .map(|p| p.strip_suffix(b"\r").unwrap_or(p))
            .find(|p| p.starts_with(b"/") && p.ends_with(b"/base.apk"))
        else {
            continue;
        };
        let sums = dev.run_ok(
            &Cmd::new("sha256sum").lit("--").path(apk)?,
            &Ctl::timeout(Duration::from_secs(30)).with_cancel(cancel),
        )?;
        let sha256: String = sums
            .stdout_text()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !crate::auth::is_hex(&sha256, 64) {
            return Err(SetupError::Adb(AdbError::Protocol(
                "sha256sum gave no digest".into(),
            )));
        }
        // (a denied release: never - L-f)
        if DENIED.get().is_some_and(|d| d(&sha256)) {
            return Err(SetupError::NotTrusted { sha256 });
        }
        // (a pinned release, or one verified by its signed SHA256SUMS and
        // its certificate; one known by its sums only: its certificate
        // checked here first - both keys, always: C-3)
        let release = release_of(&sha256).or_else(|| {
            let v = release_by_sums(&sha256)?;
            let digest = digest_bytes(&sha256)?;
            CERT_CHECK
                .get()
                .is_some_and(|check| check(dev, apk, &digest, cancel))
                .then_some(v)
        });
        if release.is_none() && !trust.takes_unpinned(&sha256) {
            return Err(SetupError::NotTrusted { sha256 });
        }
        return Ok(Installed {
            package: package.to_owned(),
            apk: apk.to_vec(),
            sha256,
            release,
        });
    }
    Err(SetupError::NotInstalled)
}

fn component(i: &Installed, class: &str) -> String {
    format!("{}/{CLASS_PREFIX}.{class}", i.package)
}

/// Starts (or nudges) the service with `token`: the shell starts it (it is
/// guarded by DUMP); where Android refuses, ShellStartActivity does.
pub fn start(dev: &Device, i: &Installed, token: &Token) -> Result<(), SetupError> {
    let out = dev.run(
        &Cmd::new("am")
            .lit("start-foreground-service")
            .lit("-n")
            .arg(&component(i, "CompanionService"))?
            .lit("--es")
            .lit("token")
            .arg(token.hex())?,
        &Ctl::timeout(SHORT),
    )?;
    let text = out.stdout_text() + &String::from_utf8_lossy(&out.stderr);
    if out.status == 0 && !text.contains("Error") {
        return Ok(());
    }
    dev.run_ok(
        &Cmd::new("am")
            .lit("start")
            .lit("-n")
            .arg(&component(i, "ShellStartActivity"))?
            .lit("--es")
            .lit("token")
            .arg(token.hex())?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

/// Opens Android's screen-capture consent (the user answers on the phone).
pub fn ask_screen_consent(dev: &Device, i: &Installed) -> Result<(), SetupError> {
    dev.run_ok(
        &Cmd::new("am")
            .lit("start")
            .lit("-n")
            .arg(&component(i, "ScreenCaptureActivity"))?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

/// Revision 4: puts the companion's clipboard reader in front for a
/// waiting `clipboard.get` (Android 10+ lets only the app in front read
/// the clipboard; the activity is the shell's only, DUMP).
pub fn ask_clipboard_read(dev: &Device, i: &Installed) -> Result<(), SetupError> {
    dev.run_ok(
        &Cmd::new("am")
            .lit("start")
            .lit("-n")
            .arg(&component(i, "ClipboardReadActivity"))?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

/// The phone-side switches, by their names in `optins` (PROTOCOL.md,
/// section 11).
pub const SWITCHES: &[&str] = &[
    "screen",
    "control",
    "clipboard",
    "clipboard_read",
    "share",
    "notifications",
    "keep_awake",
    // revision 5: the SMS apps' chats (RCS) kept from their notifications
    "chat_copy",
];

/// The switch of the sealed adb relay (revision 6). Not in [`SWITCHES`]:
/// it belongs to no view, only to the encrypted connection's setup.
pub const RELAY_SWITCH: &str = "relay";

/// The companion's own screen, opened at one of its switches and that
/// switch marked, for the phone's user to tap (`ShellStartActivity --es
/// show_optin <switch>`; the capability `optins.show` - an older companion
/// ignores the extra). It never changes a switch: the user taps it, or
/// not. No token goes with it, so it starts nothing else.
pub fn show_optin(dev: &Device, i: &Installed, switch: &str) -> Result<(), SetupError> {
    if !SWITCHES.contains(&switch) && switch != RELAY_SWITCH {
        return Err(SetupError::Companion(Error::Protocol(format!(
            "{switch:?} is not a switch of the companion"
        ))));
    }
    dev.run_ok(
        &Cmd::new("am")
            .lit("start")
            .lit("-n")
            .arg(&component(i, "ShellStartActivity"))?
            .lit("--es")
            .lit("show_optin")
            .arg(switch)?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

/// Opens Settings → Accessibility for the user (never changes it).
pub fn open_accessibility_settings(dev: &Device) -> Result<(), SetupError> {
    dev.run_ok(
        &Cmd::new("am")
            .lit("start")
            .lit("-a")
            .lit("android.settings.ACCESSIBILITY_SETTINGS"),
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

/// A session: the service started with the token, then connected - while
/// it does not listen yet, again every 200 ms for `wait`; an unknown token
/// is given once more.
pub fn connect(
    dev: &Device,
    i: &Installed,
    token: &Token,
    client_version: &str,
    wait: Duration,
) -> Result<Session, SetupError> {
    connect_as(dev, i, token, client_version, wait, true)
}

/// [`connect`] for a pairing: without the authenticated exchange
/// ([`Session::open_unauthenticated`]).
pub fn connect_unauthenticated(
    dev: &Device,
    i: &Installed,
    token: &Token,
    client_version: &str,
    wait: Duration,
) -> Result<Session, SetupError> {
    connect_as(dev, i, token, client_version, wait, false)
}

fn connect_as(
    dev: &Device,
    i: &Installed,
    token: &Token,
    client_version: &str,
    wait: Duration,
    authenticated: bool,
) -> Result<Session, SetupError> {
    let until = Instant::now() + wait;
    let mut gave_again = false;
    loop {
        let opened = if authenticated {
            Session::open(&dev.adb, &dev.t, token, client_version)
        } else {
            Session::open_unauthenticated(&dev.adb, &dev.t, token, client_version)
        };
        match opened {
            Ok(s) => return Ok(s),
            Err(Error::UnknownToken) if !gave_again => {
                gave_again = true;
                start(dev, i, token)?;
            }
            Err(Error::Adb(AdbError::Fail(_))) | Err(Error::Closed(_))
                if Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(e.into()),
        }
    }
}
