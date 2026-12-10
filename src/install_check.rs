//! An install whose app is on the phone already (0.2.2): before anything
//! is sent, the APK's package, version and signer are read
//! ([`crate::apkinfo`]) and compared with the installed app's - its
//! version (`dumpsys package`), the SHA-256 of its APKs (`sha256sum` on the
//! phone, toybox's, or the files read back), its signing certificates (its
//! base APK's signing block, read in place). And when Android refuses an
//! install for that reason (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`,
//! `..._VERSION_DOWNGRADE`, `..._ALREADY_EXISTS`), the same is read then.
//!
//! What can't simply go on is held, never done here: the question
//! ([`Held`], asked in the window) says what is installed and what is new,
//! whether the signer differs, and that an uninstall deletes the app's
//! data. Nothing is ever uninstalled without the user's click, only for
//! the phone's current user, never a system app, never while another user
//! (a work profile) has the app - nor where which users have it can't be
//! read. The answer is carried out by [`carry_out`] only once the phone,
//! the installed app and the APK are read again and are still what the
//! question showed; before an uninstall the new APK is checked (its
//! signature, its minimum Android version, its native code) and sent to
//! the phone (an install session, committed after the uninstall), and
//! the backup checked against the phone's SHA-256 (review 0.2.2 M-1, M-2).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_cert::apk::BlockCerts;
use buddy_device::cmd::{self, Cmd};
use buddy_device::identity::Identity;
use buddy_device::{Device, files, packages};

use crate::apkinfo::{self, PhoneFile};
use crate::ops::ApkSource;

/// The APK(s) to install, as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewApp {
    pub package: String,
    pub version_code: Option<u64>,
    pub version_name: Option<String>,
    pub certs: Option<BlockCerts>,
    /// Each file's SHA-256 (hex), sorted; empty where not read.
    pub sha256: Vec<String>,
    /// `<uses-sdk android:minSdkVersion>` of the base.
    pub min_sdk: Option<u32>,
    /// The ABIs of its native code, all files told (empty: none).
    pub abis: Vec<String>,
    /// `<uses-sdk android:targetSdkVersion>` of the base.
    pub target_sdk: Option<u32>,
    /// The base is a test build (`android:testOnly`).
    pub test_only: bool,
}

/// The app on the phone, as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OldApp {
    pub version_code: Option<u64>,
    pub version_name: String,
    pub certs: Option<BlockCerts>,
    /// Its APKs' SHA-256 (hex), sorted; empty where the phone gave none
    /// (then the files are not compared - and the question says so).
    pub sha256: Vec<String>,
    pub paths: Vec<Vec<u8>>,
    /// Its APKs' size, all told (the backup).
    pub bytes: u64,
    /// Part of the phone's system (`pm list packages -s`).
    pub system: bool,
    /// The users that have it installed (`pm list users`, then `pm list
    /// packages --user` each); empty where that does not read.
    pub users: Vec<u32>,
    /// The phone's current user: the one an uninstall would be for.
    pub user: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signer {
    Same,
    Differs,
    /// One side's certificates could not be read (a v1-only APK).
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Newer,
    Same,
    Older,
    Unknown,
}

/// What the question offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The same file once more (`-r`): the data stays.
    Reinstall,
    /// An update over the installed app (`-r`): the data stays.
    InPlace,
    /// Over it with "allow older version" (`-r -d`): the data stays, but
    /// Android takes it only for a debuggable app or phone.
    AllowOlder,
    /// `pm uninstall --user N`, then the install: the data is gone.
    UninstallFirst,
}

impl Choice {
    /// The radio button's words.
    pub fn label(self, user: u32) -> String {
        match self {
            Choice::Reinstall => "Reinstall the same file - keeps the app's data".into(),
            Choice::InPlace => "Update in place - keeps the app's data".into(),
            Choice::AllowOlder => "Install over it with \"allow older version\" - keeps the data; most phones refuse this for an app that is not debuggable".into(),
            Choice::UninstallFirst => format!(
                "Uninstall the old version for user {user}, then install - deletes the app's data"
            ),
        }
    }

    /// The confirming button's words.
    pub fn button(self) -> &'static str {
        match self {
            Choice::Reinstall => "Reinstall",
            Choice::InPlace => "Update",
            Choice::AllowOlder => "Install older version",
            Choice::UninstallFirst => "Uninstall old, then install",
        }
    }

    /// Whether its button is the red one: the uninstall deletes the data;
    /// an older version keeps it but can break the app or bring back a
    /// fixed security problem (review I-2).
    pub fn destructive(self) -> bool {
        matches!(self, Choice::UninstallFirst | Choice::AllowOlder)
    }
}

/// An install held back for the user's answer.
#[derive(Clone, Debug)]
pub struct Held {
    /// The APK(s) of this one app.
    pub src: ApkSource,
    pub new: NewApp,
    pub old: OldApp,
    pub signer: Signer,
    /// Same: one signer line through a rotated key (a lineage), not the
    /// very same certificate.
    pub rotated: bool,
    /// Android said `INSTALL_FAILED_UPDATE_INCOMPATIBLE` (another signer -
    /// or another reason it names: then no update in place either).
    pub incompatible: bool,
    pub version: Version,
    /// Every file the same as installed (SHA-256).
    pub same_file: bool,
    /// Android's refusal, when the install was tried (cleaned, short).
    pub refused: Option<String>,
    /// What can be offered: never empty; the first is the default - a
    /// choice that deletes data only where it is the only one.
    pub choices: Vec<Choice>,
    /// The phone the installed app was read on (review L-7): the answer
    /// goes to that phone only.
    pub identity: Option<Identity>,
}

impl Held {
    pub fn package(&self) -> &str {
        &self.new.package
    }
}

/// The install's own settings the check goes by.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flags {
    /// "replace": an update in place (same signer, not older) goes on
    /// without a question.
    pub replace: bool,
    /// "allow older version" (asked already): an older version of the
    /// same signer goes on.
    pub allow_older: bool,
}

/// What [`decide`] makes of it.
#[derive(Debug)]
pub enum Verdict {
    /// Install (not there, or what the settings allow).
    Go,
    /// Ask first (the held install, its `src` still to be set).
    Ask(Box<Held>),
    /// Nothing can be offered: why.
    Refuse(String),
}

/// Android's refusals the question answers.
pub const REFUSALS: [&str; 3] = [
    "INSTALL_FAILED_UPDATE_INCOMPATIBLE",
    "INSTALL_FAILED_VERSION_DOWNGRADE",
    "INSTALL_FAILED_ALREADY_EXISTS",
];

/// The refusal in an install's error, if it is one the question answers.
pub fn refusal(e: &AdbError) -> Option<&'static str> {
    let AdbError::Fail(t) = e else { return None };
    REFUSALS.into_iter().find(|c| t.contains(c))
}

/// The package an error names ("Existing package org.x signatures do not
/// match", "Package org.x signatures do not match ...", "Attempt to
/// re-install org.x without first uninstalling").
pub fn package_in(text: &str) -> Option<String> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || "[]:;,()".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    words
        .windows(2)
        .find(|w| {
            (w[0].eq_ignore_ascii_case("package") || w[0].eq_ignore_ascii_case("re-install"))
                && cmd::is_package(w[1])
        })
        .map(|w| w[1].to_owned())
}

/// The signers compared: (same line, through a rotated key).
fn signer(new: &NewApp, old: &OldApp) -> (Signer, bool) {
    match (&new.certs, &old.certs) {
        (Some(n), Some(o)) if n.current.is_some() && n.current == o.current => {
            (Signer::Same, false)
        }
        (Some(n), Some(o)) if n.all.iter().any(|c| o.all.contains(c)) => (Signer::Same, true),
        (Some(_), Some(_)) => (Signer::Differs, false),
        _ => (Signer::Unknown, false),
    }
}

fn version(new: &NewApp, old: &OldApp) -> Version {
    match (new.version_code, old.version_code) {
        (Some(n), Some(o)) if n > o => Version::Newer,
        (Some(n), Some(o)) if n == o => Version::Same,
        (Some(_), Some(_)) => Version::Older,
        _ => Version::Unknown,
    }
}

/// The install against the installed app. `refused`: Android's refusal
/// when the install was tried already (then never [`Verdict::Go`], and
/// what just failed is not offered again).
pub fn decide(new: &NewApp, old: Option<&OldApp>, flags: Flags, refused: Option<&str>) -> Verdict {
    let Some(old) = old else {
        return match refused {
            None => Verdict::Go,
            Some(r) => Verdict::Refuse(format!(
                "Android refused it ({r}), and {} is not on the phone for this user to compare with",
                new.package
            )),
        };
    };
    let (signer, rotated) = signer(new, old);
    let code = refused.and_then(|r| REFUSALS.into_iter().find(|c| r.contains(c)));
    // (Android's word: no update in place, whatever the certificates say -
    // "Signer: DIFFERENT" only where they were read and differ: review L-5)
    let incompatible = code == Some(REFUSALS[0]);
    let mut version = version(new, old);
    if code == Some(REFUSALS[1]) {
        version = Version::Older;
    }
    let same_file = !new.sha256.is_empty() && new.sha256 == old.sha256;
    if refused.is_none() {
        let go = match (signer, version) {
            _ if same_file => false,
            (Signer::Differs, _) => false,
            (_, Version::Older) => flags.allow_older,
            _ => flags.replace,
        };
        if go {
            return Verdict::Go;
        }
    }
    let in_place_ok = signer != Signer::Differs && !incompatible;
    let others = old.users.iter().any(|u| *u != old.user);
    // (fail closed: the users must read, the current one among them -
    // review L-2)
    let users_known = old.users.contains(&old.user);
    let uninstall_ok = !old.system && !others && users_known;
    let mut choices = Vec::new();
    if same_file && refused.is_none() {
        choices.push(Choice::Reinstall);
    } else {
        // (what Android refused is not offered again)
        let tried_older = code == Some(REFUSALS[1]) && flags.allow_older;
        match version {
            // (the data kept first: review M-4)
            Version::Older if in_place_ok && !tried_older => choices.push(Choice::AllowOlder),
            Version::Older => {}
            _ if in_place_ok && (refused.is_none() || code == Some(REFUSALS[2])) => {
                choices.push(Choice::InPlace)
            }
            _ => {}
        }
        if uninstall_ok {
            choices.push(Choice::UninstallFirst);
        }
    }
    if choices.is_empty() {
        let why = if old.system {
            format!(
                "{} is part of the phone's system: it is never uninstalled here (that would only hide it or remove its updates, and the new APK still could not go over the system's copy). Only an APK of the same signer, not older, can update it",
                new.package
            )
        } else if others {
            let users: Vec<String> = old
                .users
                .iter()
                .filter(|u| **u != old.user)
                .map(|u| u.to_string())
                .collect();
            format!(
                "{} is installed for user {} too (another user or a work profile), and Android keeps one copy for all of them: uninstalling it for user {} alone would not make room for the new APK. Remove it for the other user(s) on the phone first, then install again",
                new.package,
                users.join(", "),
                old.user
            )
        } else if !users_known {
            format!(
                "which users have {} could not be read on this phone, so it is not uninstalled here (it could be another user's or a work profile's too). Uninstall it on the phone, then install again",
                new.package
            )
        } else {
            format!("{} can't be replaced", new.package)
        };
        return Verdict::Refuse(match refused {
            Some(r) => format!("Android refused it ({r}). {why}"),
            None => why,
        });
    }
    Verdict::Ask(Box::new(Held {
        src: ApkSource::Pc(Vec::new()),
        new: new.clone(),
        old: old.clone(),
        signer,
        rotated,
        incompatible,
        version,
        same_file: same_file && refused.is_none(),
        refused: refused.map(|r| buddy_adb::text::clean_line(r, 300)),
        choices,
        identity: None,
    }))
}

fn hex(b: &[u8]) -> String {
    buddy_fastboot::zip::hex(b)
}

/// The SHA-256 of files on `on`, in the paths' order: `sha256sum`,
/// toybox's, or each file read back and hashed here (review L-3). None
/// where one of them could not be had - then nothing is compared by it,
/// and that is said.
// gui-worker: the install's check
fn phone_sums(
    on: &Device,
    paths: &[Vec<u8>],
    cancel: &Cancel,
) -> Result<Option<Vec<String>>, AdbError> {
    let sums = buddy_device::between::sums_on(on, paths, cancel)?;
    Ok(sums
        .into_iter()
        .map(|s| s.map(|h| h.to_ascii_lowercase()))
        .collect())
}

/// The APK(s) of one app read: the base's manifest and signers, every
/// file's SHA-256. An error where they do not read (then nothing is
/// compared before the install; Android's refusal still is).
// gui-worker: the install's check
pub fn read_new(dev: &Device, src: &ApkSource, cancel: &Cancel) -> Result<NewApp, String> {
    let (metas, sums) = match src {
        ApkSource::Pc(v) => {
            let stop = AtomicBool::new(false);
            let mut metas = Vec::new();
            let mut sums = Vec::new();
            for p in v {
                metas.push(apkinfo::inspect_local(p)?);
                sums.push(hex(
                    &buddy_fastboot::zip::sha256_file(p, &stop).map_err(|e| e.to_string())?
                ));
            }
            (metas, Some(sums))
        }
        ApkSource::Phone { paths, from } => {
            let on = from.as_ref().unwrap_or(dev);
            let mut metas = Vec::new();
            for p in paths {
                metas.push(apkinfo::inspect(PhoneFile::open(on, p, cancel)?)?);
            }
            (
                metas,
                phone_sums(on, paths, cancel).map_err(|e| e.to_string())?,
            )
        }
    };
    let bases: Vec<&apkinfo::ApkMeta> = metas
        .iter()
        .filter(|m| m.manifest.split.is_none())
        .collect();
    let [base] = bases.as_slice() else {
        return Err("not one base APK".into());
    };
    if metas
        .iter()
        .any(|m| m.manifest.package != base.manifest.package)
    {
        return Err("the APKs are not of one app".into());
    }
    let mut sums = sums.unwrap_or_default();
    sums.sort();
    let mut abis: Vec<String> = Vec::new();
    for a in metas.iter().flat_map(|m| &m.abis) {
        if !abis.contains(a) {
            abis.push(a.clone());
        }
    }
    Ok(NewApp {
        package: base.manifest.package.clone(),
        version_code: base.manifest.version_code,
        version_name: base.manifest.version_name.clone(),
        certs: base.certs.clone(),
        sha256: sums,
        min_sdk: base.manifest.min_sdk,
        abis,
        target_sdk: base.manifest.target_sdk,
        test_only: base.manifest.test_only,
    })
}

/// The users that have `package` installed: each of `pm list users`
/// asked with `pm list packages --user` (never dumpsys's text, which a
/// version name can imitate). Empty where the users do not read.
// gui-worker: the install's check
fn users_of(dev: &Device, package: &str) -> Result<Vec<u32>, AdbError> {
    let all = match packages::users(dev) {
        Ok(u) => u,
        Err(e) if e.is_connection() => return Err(e),
        Err(_) => return Ok(Vec::new()),
    };
    let mut out = Vec::new();
    for u in all {
        match packages::installed_for(dev, package, u) {
            Ok(true) => out.push(u),
            Ok(false) => {}
            Err(e) if e.is_connection() => return Err(e),
            // (one user that does not read: none is known)
            Err(_) => return Ok(Vec::new()),
        }
    }
    Ok(out)
}

/// The installed app `package` (None: not installed - `pm path` names no
/// APK).
// gui-worker: the install's check
pub fn read_installed(
    dev: &Device,
    package: &str,
    cancel: &Cancel,
) -> Result<Option<OldApp>, AdbError> {
    let out = dev.run(
        &Cmd::new("pm").lit("path").arg(cmd::package(package)?)?,
        &Ctl::timeout(buddy_device::SHORT).with_cancel(cancel),
    )?;
    let paths: Vec<Vec<u8>> = out
        .stdout
        .split(|&c| c == b'\n')
        .filter_map(|l| l.strip_prefix(b"package:"))
        .map(|p| p.strip_suffix(b"\r").unwrap_or(p).to_vec())
        .filter(|p| p.starts_with(b"/") && p.ends_with(b".apk"))
        .collect();
    if paths.is_empty() {
        return Ok(None);
    }
    let d = packages::details(dev, package)?;
    let user = d
        .current_user
        .ok_or_else(|| AdbError::Fail("the phone did not say its current user".into()))?;
    let system = dev
        .run_ok(
            &Cmd::new("pm")
                .lit("list")
                .lit("packages")
                .lit("-s")
                .arg(cmd::package(package)?)?,
            &Ctl::timeout(Duration::from_secs(30)).with_cancel(cancel),
        )?
        .stdout_text()
        .lines()
        .any(|l| l.trim() == format!("package:{package}"));
    let mut sha256 = phone_sums(dev, &paths, cancel)?.unwrap_or_default();
    sha256.sort();
    let mut bytes = 0u64;
    for p in &paths {
        if let Some(st) = files::stat(dev, p, &Ctl::timeout(buddy_device::SHORT))? {
            bytes += st.size;
        }
    }
    let base = paths
        .iter()
        .find(|p| p.ends_with(b"/base.apk"))
        .unwrap_or(&paths[0]);
    let certs = PhoneFile::open(dev, base, cancel)
        .ok()
        .and_then(|f| apkinfo::block_certs_of(f).ok().flatten());
    Ok(Some(OldApp {
        version_code: d.version_code,
        version_name: d.version_name,
        certs,
        sha256,
        paths,
        bytes,
        system,
        users: users_of(dev, package)?,
        user,
    }))
}

/// The answers being carried out: (serial, package) - one at a time for
/// an app (review L-6).
static RUNNING: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

/// An answer's place in [`RUNNING`], given up when it ends.
struct Running((String, String));

impl Running {
    // gui-worker: carry_out's (the lock is held for an insert only)
    fn take(serial: &str, package: &str) -> Option<Running> {
        let k = (serial.to_owned(), package.to_owned());
        let mut r = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        r.insert(k.clone()).then(|| Running(k))
    }
}

impl Drop for Running {
    // gui-worker: carry_out's
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// A signature check that could not be made here - not a bad APK: only
/// the v1 scheme, more than one signer, an algorithm ring does not have.
fn unverifiable(e: &str) -> bool {
    [
        "no APK Signing Block",
        "exactly one is accepted",
        "is not verified here",
        "no signature with an algorithm verified here",
        "no v2 or v3 signature",
        "the signing block is too large",
        "an APK over 4 GiB",
    ]
    .iter()
    .any(|k| e.contains(k))
}

/// The new APK(s) on this computer: those given, or another phone's (or
/// this one's) copied into a private folder, removed with it.
struct Local {
    files: Vec<PathBuf>,
    dir: Option<PathBuf>,
}

impl Drop for Local {
    // gui-worker: carry_out's
    fn drop(&mut self) {
        if let Some(d) = &self.dir {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

// gui-worker: carry_out's
fn local(dev: &Device, src: &ApkSource, cancel: &Cancel) -> Result<Local, AdbError> {
    match src {
        ApkSource::Pc(v) => Ok(Local {
            files: v.clone(),
            dir: None,
        }),
        ApkSource::Phone { paths, from } => {
            let on = from.as_ref().unwrap_or(dev);
            let dir = crate::ops::staging("buddy-apk-")?;
            let mut l = Local {
                files: Vec::new(),
                dir: Some(dir.clone()),
            };
            for (i, p) in paths.iter().enumerate() {
                let sub = dir.join(i.to_string());
                std::fs::create_dir_all(&sub).map_err(|e| AdbError::Local(e.to_string()))?;
                files::pull(on, p, &sub, files::Conflict::Overwrite, cancel, &mut |_| {})?;
                let (name, _) = files::local_name(files::base_name(p));
                l.files.push(sub.join(name));
            }
            Ok(l)
        }
    }
}

/// Before an uninstall: the APK(s) here checked - each one's SHA-256 the
/// one asked about, its signature (where it can be checked here), its
/// minimum Android version and native code against the phone's. Why not,
/// where it could not install (review M-1).
// gui-worker: carry_out's
fn check_new(dev: &Device, l: &Local, new: &NewApp, asked: &NewApp) -> Result<Vec<String>, String> {
    let prop = |name: &'static str| {
        dev.text(&Cmd::new("getprop").lit(name))
            .map(|t| t.trim().to_owned())
            .unwrap_or_default()
    };
    let sdk = prop("ro.build.version.sdk").parse::<u32>().ok();
    // (no targetSdkVersion: Android takes minSdkVersion - review 0.2.2
    // confirmation, L-a; neither read: not judged here, Android says)
    let target = new.target_sdk.or(new.min_sdk);
    let mut sums = Vec::new();
    for f in &l.files {
        // (read as it is hashed and verified: never whole in memory, however
        // large - review 0.2.2 final, N-8)
        sums.push(hex(&buddy_fastboot::zip::sha256_file(
            f,
            &AtomicBool::new(false),
        )
        .map_err(|e| format!("{}: {e}", f.display()))?));
        let file = std::fs::File::open(f).map_err(|e| format!("{}: {e}", f.display()))?;
        match buddy_cert::apk::verify_file(std::io::BufReader::new(file)) {
            Ok(_) => {}
            // no v2/v3 signature: a v1 one, or none at all - what Android
            // refuses only once the old app is gone (review 0.2.2
            // release, M-1)
            // (a signing block without a v2/v3 signer - padding, a source
            // stamp, a v3.1 one only - is the same: L-b)
            Err(e)
                if e.contains("no APK Signing Block")
                    || e.contains("no v2 or v3 signature in the signing block") =>
            {
                let v1 = crate::apkinfo::inspect_local(f).is_ok_and(|m| m.v1);
                if !v1 {
                    return Err(
                        "the new APK is not signed - Android refuses an unsigned APK (INSTALL_PARSE_FAILED_NO_CERTIFICATES)"
                            .into(),
                    );
                }
                if let (Some(t), Some(s)) = (target, sdk)
                    && t >= 30
                    && s >= 30
                {
                    return Err(format!(
                        "the new APK has only a v1 (JAR) signature and targets API level {t} - Android 11 and newer refuse that (a v2 signature is needed)"
                    ));
                }
            }
            Err(e) if unverifiable(&e) => {}
            Err(e) => {
                return Err(format!(
                    "the new APK's signature does not check out ({e}) - Android would refuse it"
                ));
            }
        }
    }
    let mut sorted = sums.clone();
    sorted.sort();
    if !asked.sha256.is_empty() && sorted != asked.sha256 {
        return Err("the APK changed since the question".into());
    }
    if new.test_only {
        return Err(
            "the new APK is a test build (android:testOnly) - Android installs it only when asked with -t (INSTALL_FAILED_TEST_ONLY); install it with adb install -t"
                .into(),
        );
    }
    if let (Some(t), Some(s)) = (target, sdk)
        && t < 23
        && s >= 34
    {
        return Err(format!(
            "the new APK targets API level {t} - Android 14 and newer refuse an app that targets below 23 (INSTALL_FAILED_DEPRECATED_SDK_VERSION)"
        ));
    }
    if let (Some(need), Some(has)) = (new.min_sdk, sdk)
        && need > has
    {
        return Err(format!(
            "the new APK needs Android API level {need}, the phone has {has} - it could not install"
        ));
    }
    if !new.abis.is_empty() {
        let mut list = prop("ro.product.cpu.abilist");
        if list.is_empty() {
            list = prop("ro.product.cpu.abi");
        }
        let phone: Vec<&str> = list
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .collect();
        if !phone.is_empty() && !new.abis.iter().any(|a| phone.contains(&a.as_str())) {
            return Err(format!(
                "the new APK has native code for {} only, the phone runs {} - it could not install",
                new.abis.join(", "),
                phone.join(", ")
            ));
        }
    }
    Ok(sums)
}

/// The answer to a held install, carried out: the phone's identity
/// checked (by the caller), the installed app and the APK read again -
/// they must be what the question showed, and the choice still one
/// [`decide`] offers. For an uninstall then: the new APK checked and sent
/// to the phone (an install session), the backup (asked) made and
/// checked, the uninstall for that user, the session committed. Its
/// words; or why it stopped, and what was done before.
// gui-worker: the answer's job
pub fn carry_out(
    dev: &Device,
    held: &Held,
    choice: Choice,
    backup: Option<&Path>,
    again: &mut crate::ops::Check,
) -> Result<String, AdbError> {
    let cancel = Cancel::new();
    let pkg = held.package();
    let Some(_running) = Running::take(&dev.t.serial, pkg) else {
        return Err(AdbError::Refused(format!(
            "another answer for {pkg} is still being carried out: nothing was done"
        )));
    };
    let changed = |what: &str| {
        AdbError::Refused(format!(
            "{what} changed since the question: nothing was done - install again to be asked anew"
        ))
    };
    let Some(now) = read_installed(dev, pkg, &cancel)? else {
        return Err(changed("the installed app (it is gone)"));
    };
    // (its APKs' paths too: a new install is a new folder - the same
    // version rebuilt shows there even where no digest could be had)
    if now.version_code != held.old.version_code
        || now.sha256 != held.old.sha256
        || now.paths != held.old.paths
        || now.user != held.old.user
    {
        return Err(changed("the installed app"));
    }
    let new = match read_new(dev, &held.src, &cancel) {
        Ok(n) => n,
        // (an APK that did not read when asked: compared by nothing - its
        // check before an uninstall still runs)
        Err(_) if held.new.sha256.is_empty() => held.new.clone(),
        Err(e) => {
            return Err(AdbError::Refused(format!(
                "the APK does not read any more ({e}): nothing was done"
            )));
        }
    };
    if new.package != held.new.package
        || (!held.new.sha256.is_empty() && new.sha256 != held.new.sha256)
    {
        return Err(changed("the APK"));
    }
    let flags = Flags::default();
    match decide(&new, Some(&now), flags, held.refused.as_deref()) {
        Verdict::Ask(h) if h.choices.contains(&choice) => {}
        _ => {
            return Err(AdbError::Refused(format!(
                "\"{}\" can't be done any more: nothing was done",
                choice.button()
            )));
        }
    }
    match choice {
        Choice::Reinstall | Choice::InPlace | Choice::AllowOlder => {
            let opts = packages::InstallOptions {
                replace: true,
                downgrade: choice == Choice::AllowOlder,
                grant: false,
            };
            // (a refusal now - a signer that could not be compared, an
            // older version Android does not take - is asked about again:
            // `again` holds it)
            again.reactive = true;
            again.flags = Flags {
                replace: true,
                allow_older: choice == Choice::AllowOlder,
            };
            crate::ops::install_from(dev, &held.src, opts, again)?;
            // (a held one again: the caller says so)
            Ok(match choice {
                Choice::Reinstall => "reinstalled - the app's data was kept".into(),
                _ => format!(
                    "installed over version {} - the app's data was kept",
                    old_version(&held.old)
                ),
            })
        }
        Choice::UninstallFirst => uninstall_first(dev, held, &new, &now, backup, &cancel),
    }
}

/// A replace at work ("Uninstall old, then install"), as the quit
/// question tells it (review 0.2.2 release, R-2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replacing {
    pub package: String,
    /// Its APKs are to be backed up before the uninstall (asked).
    pub backup_wanted: bool,
    /// Where its APKs were backed up (once they are).
    pub backup: Option<PathBuf>,
    /// The uninstall was sent: the app may be gone from the phone.
    pub uninstalled: bool,
}

static REPLACING: Mutex<Vec<(u64, Replacing)>> = Mutex::new(Vec::new());

/// The replaces at work now (the quit question; the lock is held for a
/// copy only - a worker holds it for a field's update only).
pub fn replacing() -> Vec<Replacing> {
    REPLACING
        .lock() // gui-ok: held for a copy; a worker holds it for one field
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, r)| r.clone())
        .collect()
}

impl Replacing {
    /// What quitting now would leave, by the step it is at - never "backed
    /// up" before it is, nor a backup that was not asked for (review 0.2.2
    /// confirmation, L-e).
    pub fn quit_words(&self) -> String {
        let backup = match &self.backup {
            Some(d) => format!(
                " Its APKs are backed up in {} - install them from there to get the old version back.",
                d.display()
            ),
            None if self.uninstalled => " No backup of it was made.".to_owned(),
            None => String::new(),
        };
        if self.uninstalled {
            format!(
                "{} is being replaced: its old version is uninstalled already, and the new one is not installed yet. Quitting now leaves the phone without the app.{backup} Let it finish: it takes a moment.",
                self.package
            )
        } else {
            format!(
                "{} is being replaced: the new APK is being checked and copied to the phone{}. Its old version is still installed - quitting now stops the replace before anything is uninstalled.{backup}",
                self.package,
                if self.backup_wanted && self.backup.is_none() {
                    ", then the old version is backed up"
                } else {
                    ""
                }
            )
        }
    }
}

/// A replace's entry in [`REPLACING`], gone when it ends.
struct ReplaceNote(u64);

impl ReplaceNote {
    // gui-worker: uninstall_first's
    fn new(package: &str, backup_wanted: bool) -> ReplaceNote {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        REPLACING.lock().unwrap_or_else(|e| e.into_inner()).push((
            id,
            Replacing {
                package: package.to_owned(),
                backup_wanted,
                backup: None,
                uninstalled: false,
            },
        ));
        ReplaceNote(id)
    }

    // gui-worker: uninstall_first's
    fn set(&self, f: impl FnOnce(&mut Replacing)) {
        if let Some((_, r)) = REPLACING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter_mut()
            .find(|(i, _)| *i == self.0)
        {
            f(r);
        }
    }
}

impl Drop for ReplaceNote {
    // gui-worker: uninstall_first's
    fn drop(&mut self) {
        REPLACING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(i, _)| *i != self.0);
    }
}

/// The checked APKs (`sums`: each one's SHA-256, as checked) copied to a
/// folder of their own on the phone, under /data/local/tmp, and each
/// copy's SHA-256 there compared with the checked one: the bytes the
/// install takes are the bytes checked (review 0.2.2 release, L-7). The
/// folder, and the copies' paths.
// gui-worker: uninstall_first's
fn push_checked(
    dev: &Device,
    l: &Local,
    sums: &[String],
    cancel: &Cancel,
) -> Result<(Vec<u8>, Vec<Vec<u8>>), String> {
    let dir = files::join(
        packages::STAGE_DIR,
        format!(".buddy-replace-{}", &buddy_adb::shell::marker()[..12]).as_bytes(),
    );
    let r = (|| -> Result<Vec<Vec<u8>>, AdbError> {
        let mut paths = Vec::with_capacity(l.files.len());
        for (i, f) in l.files.iter().enumerate() {
            let sub = files::join(&dir, i.to_string().as_bytes());
            files::mkdir(dev, &sub)?;
            files::push(
                dev,
                f,
                &sub,
                files::Conflict::Overwrite,
                cancel,
                &mut |_| {},
            )?;
            // (the name it got there, as listed)
            let listed = files::list(dev, &sub, &Ctl::timeout(Duration::from_secs(30)))?;
            let [one] = listed.as_slice() else {
                return Err(AdbError::Fail(
                    "the copy on the phone is not one file".into(),
                ));
            };
            paths.push(files::join(&sub, &one.name));
        }
        Ok(paths)
    })();
    let paths = match r {
        Ok(p) => p,
        Err(e) => {
            let _ = files::delete(dev, std::slice::from_ref(&dir), &Cancel::new());
            return Err(format!("the new APK could not be sent to the phone ({e})"));
        }
    };
    let phone = buddy_device::between::sums_on(dev, &paths, cancel);
    let same = phone.as_ref().is_ok_and(|v| {
        v.len() == sums.len()
            && v.iter()
                .zip(sums)
                .all(|(p, want)| p.as_ref().is_some_and(|p| p.eq_ignore_ascii_case(want)))
    });
    if !same {
        let _ = files::delete(dev, std::slice::from_ref(&dir), &Cancel::new());
        return Err(
            "the APK's copy on the phone is not the APK checked (it changed while it was sent)"
                .into(),
        );
    }
    Ok((dir, paths))
}

/// Uninstall, then install - with everything that can fail before the
/// uninstall done first (review M-1, M-2, release M-1): the new APK(s)
/// checked, copied to the phone and checked there, the old ones backed up
/// and checked; then the uninstall, then the install from the copies on
/// the phone - a new install, nothing carried across the uninstall.
// gui-worker: carry_out's
fn uninstall_first(
    dev: &Device,
    held: &Held,
    new: &NewApp,
    now: &OldApp,
    backup: Option<&Path>,
    cancel: &Cancel,
) -> Result<String, AdbError> {
    let pkg = held.package();
    let nothing = |what: String| AdbError::Fail(format!("{what} - nothing was uninstalled"));
    let note = ReplaceNote::new(pkg, backup.is_some());
    // the new APK(s) here, checked
    let l = local(dev, &held.src, cancel)
        .map_err(|e| nothing(format!("the new APK could not be read ({e})")))?;
    let sums = check_new(dev, &l, new, &held.new).map_err(nothing)?;
    // ... on the phone, checked there
    let (dir, copies) = push_checked(dev, &l, &sums, cancel).map_err(nothing)?;
    let gone = || {
        let _ = files::delete(dev, std::slice::from_ref(&dir), &Cancel::new());
    };
    // the backup, checked against the phone's SHA-256
    let saved = match backup {
        Some(into) => match packages::backup(dev, pkg, into, cancel, &mut |_| {}) {
            Ok(d) => {
                note.set(|r| r.backup = Some(d.clone()));
                Some(d)
            }
            Err(e) => {
                gone();
                return Err(nothing(format!(
                    "the backup of the installed APK(s) failed ({e})"
                )));
            }
        },
        None => None,
    };
    let kept = |d: &PathBuf| format!(" Its APKs are backed up in {}.", d.display());
    let user = now.user;
    log::info!(
        "install: uninstalling an installed app for its replacement{}",
        if saved.is_some() {
            " (its APKs backed up first)"
        } else {
            ""
        }
    );
    note.set(|r| r.uninstalled = true);
    if let Err(e) = packages::uninstall(dev, pkg, user) {
        gone();
        // (an answer lost may hide a finished uninstall: not known then -
        // review 0.2.2 release, L-6)
        let state = if e.is_connection() {
            "whether the old version is still installed is not known - look at the app list"
        } else {
            "the old version is still installed"
        };
        return Err(AdbError::Fail(format!(
            "the uninstall failed: {e} - {state}, nothing was installed.{}",
            saved.as_ref().map(kept).unwrap_or_default()
        )));
    }
    log::info!("install: an installed app was uninstalled (asked) for its replacement");
    let opts = packages::InstallOptions {
        replace: true,
        downgrade: false,
        grant: false,
    };
    let r = packages::install_phone(dev, &copies, opts, cancel);
    gone();
    match r {
        Ok(()) => Ok(format!(
            "version {} was uninstalled for user {user}, the new APK installed.{}",
            old_version(&held.old),
            saved.as_ref().map(kept).unwrap_or_default()
        )),
        Err(e) => Err(AdbError::Fail(format!(
            "the old version {} WAS uninstalled for user {user} (its data is gone), but the new APK did not install: {e}. {}",
            old_version(&held.old),
            match &saved {
                Some(d) => format!(
                    "The old version's APKs are backed up in {}: install them from there (Install APK…) to get the app back - without its data.",
                    d.display()
                ),
                None => "No backup of it was made.".into(),
            }
        ))),
    }
}

/// "1.2 (42)", as much of it as is known.
pub fn old_version(o: &OldApp) -> String {
    version_words(Some(o.version_name.as_str()), o.version_code)
}

/// The new APK's version, as much as is known.
pub fn new_version(n: &NewApp) -> String {
    version_words(n.version_name.as_deref(), n.version_code)
}

fn version_words(name: Option<&str>, code: Option<u64>) -> String {
    let name = name
        .map(|n| buddy_adb::text::clean_line(n, 60))
        .filter(|n| !n.is_empty());
    match (name, code) {
        (Some(n), Some(c)) => format!("{n} ({c})"),
        (Some(n), None) => n,
        (None, Some(c)) => format!("({c})"),
        (None, None) => "not known".into(),
    }
}

/// A certificate's SHA-256, its first 8 bytes in hex (as the question
/// shows it).
pub fn short_cert(c: Option<&BlockCerts>) -> String {
    match c.and_then(|c| c.current) {
        Some(d) => format!("{}…", &hex(&d)[..16]),
        None => "not read".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn certs(c: u8) -> Option<BlockCerts> {
        Some(BlockCerts {
            current: Some([c; 32]),
            all: vec![[c; 32]],
        })
    }

    fn new(code: u64, cert: u8, sum: &str) -> NewApp {
        NewApp {
            package: "org.example.notes".into(),
            version_code: Some(code),
            version_name: Some(format!("1.{code}")),
            certs: certs(cert),
            sha256: vec![sum.into()],
            ..Default::default()
        }
    }

    fn old(code: u64, cert: u8, sum: &str) -> OldApp {
        OldApp {
            version_code: Some(code),
            version_name: format!("1.{code}"),
            certs: certs(cert),
            sha256: vec![sum.into()],
            paths: vec![b"/data/app/x/base.apk".to_vec()],
            bytes: 10,
            system: false,
            users: vec![0],
            user: 0,
        }
    }

    fn ask(v: Verdict) -> Held {
        match v {
            Verdict::Ask(h) => *h,
            other => panic!("not asked: {other:?}"),
        }
    }

    const ASK: Flags = Flags {
        replace: false,
        allow_older: false,
    };
    const REPLACE: Flags = Flags {
        replace: true,
        allow_older: false,
    };

    #[test]
    fn not_installed_goes() {
        assert!(matches!(
            decide(&new(2, 1, "a"), None, ASK, None),
            Verdict::Go
        ));
    }

    #[test]
    fn the_same_file_is_said() {
        let h = ask(decide(
            &new(2, 1, "a"),
            Some(&old(2, 1, "a")),
            REPLACE,
            None,
        ));
        assert!(h.same_file);
        assert_eq!(h.choices, vec![Choice::Reinstall]);
    }

    #[test]
    fn newer_same_signer() {
        let h = ask(decide(&new(3, 1, "b"), Some(&old(2, 1, "a")), ASK, None));
        assert_eq!(h.version, Version::Newer);
        assert_eq!(h.signer, Signer::Same);
        assert_eq!(h.choices, vec![Choice::InPlace, Choice::UninstallFirst]);
        // "replace" on: an update in place needs no question
        assert!(matches!(
            decide(&new(3, 1, "b"), Some(&old(2, 1, "a")), REPLACE, None),
            Verdict::Go
        ));
    }

    #[test]
    fn older_offers_the_uninstall_first() {
        let h = ask(decide(
            &new(1, 1, "b"),
            Some(&old(2, 1, "a")),
            REPLACE,
            None,
        ));
        assert_eq!(h.version, Version::Older);
        // (the data kept first - review M-4)
        assert_eq!(h.choices, vec![Choice::AllowOlder, Choice::UninstallFirst]);
        // "allow older version" asked already: it goes
        let f = Flags {
            replace: true,
            allow_older: true,
        };
        assert!(matches!(
            decide(&new(1, 1, "b"), Some(&old(2, 1, "a")), f, None),
            Verdict::Go
        ));
        // ... and refused by Android with -d: only the uninstall is left
        let h = ask(decide(
            &new(1, 1, "b"),
            Some(&old(2, 1, "a")),
            f,
            Some("Failure [INSTALL_FAILED_VERSION_DOWNGRADE: Downgrade detected]"),
        ));
        assert_eq!(h.choices, vec![Choice::UninstallFirst]);
    }

    #[test]
    fn another_signer_only_uninstalls() {
        let h = ask(decide(
            &new(3, 2, "b"),
            Some(&old(2, 1, "a")),
            REPLACE,
            None,
        ));
        assert_eq!(h.signer, Signer::Differs);
        assert_eq!(h.choices, vec![Choice::UninstallFirst]);
        // a rotated key: the lineage names the old one - one signer line
        let mut n = new(3, 2, "b");
        n.certs.as_mut().unwrap().all.push([1; 32]);
        assert!(matches!(
            decide(&n, Some(&old(2, 1, "a")), REPLACE, None),
            Verdict::Go
        ));
        let h = ask(decide(&n, Some(&old(2, 1, "a")), ASK, None));
        assert_eq!(h.signer, Signer::Same);
        assert!(h.rotated, "a lineage match is said as one");
    }

    /// Review L-6: one answer at a time for an app on a phone.
    #[test]
    fn one_answer_at_a_time() {
        let first = Running::take("SER", "org.x.y").unwrap();
        assert!(Running::take("SER", "org.x.y").is_none());
        assert!(Running::take("SER2", "org.x.y").is_some());
        drop(first);
        assert!(Running::take("SER", "org.x.y").is_some());
    }

    /// Review L-2: users that do not read never let an uninstall through.
    #[test]
    fn users_not_read_fail_closed() {
        let mut o = old(2, 1, "a");
        o.users = Vec::new();
        let Verdict::Refuse(why) = decide(&new(3, 2, "b"), Some(&o), ASK, None) else {
            panic!("an uninstall offered with the users not read");
        };
        assert!(why.contains("could not be read"), "{why}");
        // in place still is, where it works
        let h = ask(decide(&new(3, 1, "b"), Some(&o), ASK, None));
        assert_eq!(h.choices, vec![Choice::InPlace]);
    }

    /// Review M-4: a choice that deletes data is the default only where it
    /// is the only one.
    #[test]
    fn the_default_keeps_the_data() {
        for (n, o) in [
            (new(3, 1, "b"), old(2, 1, "a")),
            (new(1, 1, "b"), old(2, 1, "a")),
            (new(2, 1, "b"), old(2, 1, "a")),
        ] {
            let h = ask(decide(&n, Some(&o), ASK, None));
            if h.choices.len() > 1 {
                assert_ne!(h.choices[0], Choice::UninstallFirst, "{:?}", h.choices);
            }
        }
        assert!(Choice::UninstallFirst.destructive() && Choice::AllowOlder.destructive());
        assert!(!Choice::InPlace.destructive() && !Choice::Reinstall.destructive());
    }

    #[test]
    fn a_refusal_is_asked_about() {
        // nothing read of the APK's signer: Android's word decides
        let mut n = new(3, 0, "b");
        n.certs = None;
        assert!(matches!(
            decide(&n, Some(&old(2, 1, "a")), REPLACE, None),
            Verdict::Go
        ));
        let h = ask(decide(
            &n,
            Some(&old(2, 1, "a")),
            REPLACE,
            Some(
                "Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: Existing package org.example.notes signatures do not match newer version; ignoring!]",
            ),
        ));
        // (not read: not called DIFFERENT - Android's word is shown - L-5)
        assert_eq!(h.signer, Signer::Unknown);
        assert!(h.incompatible);
        assert_eq!(h.choices, vec![Choice::UninstallFirst]);
        assert!(h.refused.as_ref().unwrap().contains("UPDATE_INCOMPATIBLE"));
        // the same certificates, incompatible for another reason: not
        // DIFFERENT, no update in place either
        let h = ask(decide(
            &new(3, 1, "b"),
            Some(&old(2, 1, "a")),
            REPLACE,
            Some(
                "Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: new target SDK 22 doesn't support runtime permissions but the old target SDK 23 does.]",
            ),
        ));
        assert_eq!(h.signer, Signer::Same);
        assert!(h.incompatible);
        assert_eq!(h.choices, vec![Choice::UninstallFirst]);
        // ALREADY_EXISTS names the package after "re-install" (L-4)
        assert_eq!(
            package_in("Failure [INSTALL_FAILED_ALREADY_EXISTS: Attempt to re-install org.example.notes without first uninstalling.]").as_deref(),
            Some("org.example.notes")
        );
        assert_eq!(
            package_in("Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: Existing package org.example.notes signatures do not match newer version; ignoring!]").as_deref(),
            Some("org.example.notes")
        );
        assert_eq!(
            package_in("Failure [INSTALL_FAILED_VERSION_DOWNGRADE]"),
            None
        );
    }

    #[test]
    fn a_system_app_is_never_uninstalled() {
        let mut o = old(2, 1, "a");
        o.system = true;
        let h = ask(decide(&new(3, 1, "b"), Some(&o), ASK, None));
        assert_eq!(h.choices, vec![Choice::InPlace]);
        let Verdict::Refuse(why) = decide(&new(3, 2, "b"), Some(&o), ASK, None) else {
            panic!("a system app of another signer: offered");
        };
        assert!(why.contains("system"), "{why}");
    }

    #[test]
    fn another_user_keeps_it() {
        let mut o = old(2, 1, "a");
        o.users = vec![0, 10];
        let h = ask(decide(&new(3, 1, "b"), Some(&o), ASK, None));
        assert_eq!(h.choices, vec![Choice::InPlace]);
        let Verdict::Refuse(why) = decide(&new(3, 2, "b"), Some(&o), ASK, None) else {
            panic!("another user's copy: an uninstall offered");
        };
        assert!(why.contains("user 10"), "{why}");
    }

    /// Review 0.2.2 confirmation, L-e: the quit question says "backed up"
    /// only once the backup is made, and a backup only where one was asked.
    #[test]
    fn the_quit_words_follow_the_replaces_step() {
        let mut r = Replacing {
            package: "org.example.notes".into(),
            backup_wanted: true,
            backup: None,
            uninstalled: false,
        };
        let w = r.quit_words();
        assert!(w.contains("then the old version is backed up"), "{w}");
        assert!(!w.contains("backed up in"), "{w}");
        assert!(w.contains("still installed"), "{w}");
        r.backup_wanted = false;
        assert!(!r.quit_words().contains("backed up"), "{}", r.quit_words());
        r.backup_wanted = true;
        r.backup = Some(PathBuf::from("/backups/org.example.notes-5"));
        let w = r.quit_words();
        assert!(
            w.contains("backed up in /backups/org.example.notes-5"),
            "{w}"
        );
        assert!(!w.contains("then the old version"), "{w}");
        r.uninstalled = true;
        let w = r.quit_words();
        assert!(
            w.contains("uninstalled already") && w.contains("backed up in"),
            "{w}"
        );
        r.backup = None;
        assert!(r.quit_words().contains("No backup of it was made"));
    }
}
