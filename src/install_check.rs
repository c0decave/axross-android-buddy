//! An install whose app is on the phone already (0.2.2): before anything
//! is sent, the APK's package, version and signer are read
//! ([`crate::apkinfo`]) and compared with the installed app's - its
//! version (`dumpsys package`), the SHA-256 of its APKs (`sha256sum` on the
//! phone), its signing certificates (its base APK's signing block, read in
//! place). And when Android refuses an install for that reason
//! (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`, `..._VERSION_DOWNGRADE`,
//! `..._ALREADY_EXISTS`), the same is read then.
//!
//! What can't simply go on is held, never done here: the question
//! ([`Held`], asked in the window) says what is installed and what is new,
//! whether the signer differs, and that an uninstall deletes the app's
//! data. Nothing is ever uninstalled without the user's click, only for
//! the phone's current user, never a system app, never while another user
//! (a work profile) has the app; the answer is carried out by [`carry_out`]
//! only once the phone, the installed app and the APK are read again and
//! are still what the question showed.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_cert::apk::BlockCerts;
use buddy_device::cmd::{self, Cmd};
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
}

/// The app on the phone, as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OldApp {
    pub version_code: Option<u64>,
    pub version_name: String,
    pub certs: Option<BlockCerts>,
    /// Its APKs' SHA-256 (hex), sorted.
    pub sha256: Vec<String>,
    pub paths: Vec<Vec<u8>>,
    /// Its APKs' size, all told (the backup).
    pub bytes: u64,
    /// Part of the phone's system (`pm list packages -s`).
    pub system: bool,
    /// The users that have it installed.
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

    /// Whether it deletes data (the red button).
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
    pub version: Version,
    /// Every file the same as installed (SHA-256).
    pub same_file: bool,
    /// Android's refusal, when the install was tried (cleaned, short).
    pub refused: Option<String>,
    /// What can be offered: never empty; the first is the default.
    pub choices: Vec<Choice>,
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
/// match", "Package org.x signatures do not match ...").
pub fn package_in(text: &str) -> Option<String> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || "[]:;,()".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    words
        .windows(2)
        .find(|w| w[0].eq_ignore_ascii_case("package") && cmd::is_package(w[1]))
        .map(|w| w[1].to_owned())
}

fn signer(new: &NewApp, old: &OldApp) -> Signer {
    match (&new.certs, &old.certs) {
        (Some(n), Some(o)) if n.all.iter().any(|c| o.all.contains(c)) => Signer::Same,
        (Some(_), Some(_)) => Signer::Differs,
        _ => Signer::Unknown,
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
    let mut signer = signer(new, old);
    let code = refused.and_then(|r| REFUSALS.into_iter().find(|c| r.contains(c)));
    if code == Some(REFUSALS[0]) {
        // (Android compared them: another signer, whatever was read)
        signer = Signer::Differs;
    }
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
    let in_place_ok = signer != Signer::Differs;
    let others = old.users.iter().any(|u| *u != old.user);
    let uninstall_ok = !old.system && !others;
    let mut choices = Vec::new();
    if same_file && refused.is_none() {
        choices.push(Choice::Reinstall);
    } else {
        // (what Android refused is not offered again)
        let tried_older = code == Some(REFUSALS[1]) && flags.allow_older;
        match version {
            Version::Older if in_place_ok && !tried_older => {
                if uninstall_ok {
                    choices.push(Choice::UninstallFirst);
                }
                choices.push(Choice::AllowOlder);
            }
            Version::Older => {}
            _ if in_place_ok && (refused.is_none() || code == Some(REFUSALS[2])) => {
                choices.push(Choice::InPlace)
            }
            _ => {}
        }
        if uninstall_ok && !choices.contains(&Choice::UninstallFirst) {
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
        version,
        same_file: same_file && refused.is_none(),
        refused: refused.map(|r| buddy_adb::text::clean_line(r, 300)),
        choices,
    }))
}

fn hex(b: &[u8]) -> String {
    buddy_fastboot::zip::hex(b)
}

/// `sha256sum` of files on `dev`: each one's digest, in the paths' order.
// gui-worker: the install's check
fn phone_sums(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<Vec<String>, AdbError> {
    let mut c = Cmd::new("sha256sum").lit("--");
    for p in paths {
        c = c.path(p)?;
    }
    let out = dev.run_ok(
        &c,
        &Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel),
    )?;
    let text = out.stdout_text();
    let sums: Vec<String> = text
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|h| h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .collect();
    if sums.len() != paths.len() {
        return Err(AdbError::Fail(
            "sha256sum gave no digest for every APK".into(),
        ));
    }
    Ok(sums)
}

/// The APK(s) of one app read: the base's manifest and signers, every
/// file's SHA-256. An error where they do not read (then nothing is
/// compared before the install; Android's refusal still is).
// gui-worker: the install's check
pub fn read_new(dev: &Device, src: &ApkSource, cancel: &Cancel) -> Result<NewApp, String> {
    let (metas, mut sums) = match src {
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
            (metas, sums)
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
    sums.sort();
    Ok(NewApp {
        package: base.manifest.package.clone(),
        version_code: base.manifest.version_code,
        version_name: base.manifest.version_name.clone(),
        certs: base.certs.clone(),
        sha256: sums,
    })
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
            &Cmd::new("pm").lit("list").lit("packages").lit("-s"),
            &Ctl::timeout(Duration::from_secs(30)).with_cancel(cancel),
        )?
        .stdout_text()
        .lines()
        .any(|l| l.trim() == format!("package:{package}"));
    let mut sha256 = phone_sums(dev, &paths, cancel)?;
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
        users: d.installed_users,
        user,
    }))
}

/// The answer to a held install, carried out: the phone's identity
/// checked, the installed app and the APK read again - they must be what
/// the question showed, and the choice still one [`decide`] offers - then
/// the backup (asked), the uninstall for that user, the install. Its
/// words; or why it stopped, and what was done before.
// gui-worker: the answer's job
pub fn carry_out(
    dev: &Device,
    held: &Held,
    choice: Choice,
    backup: Option<&std::path::Path>,
    again: &mut crate::ops::Check,
) -> Result<String, AdbError> {
    let cancel = Cancel::new();
    let pkg = held.package();
    let changed = |what: &str| {
        AdbError::Refused(format!(
            "{what} changed since the question: nothing was done - install again to be asked anew"
        ))
    };
    let Some(now) = read_installed(dev, pkg, &cancel)? else {
        return Err(changed("the installed app (it is gone)"));
    };
    if now.version_code != held.old.version_code
        || now.sha256 != held.old.sha256
        || now.user != held.old.user
    {
        return Err(changed("the installed app"));
    }
    let new = match read_new(dev, &held.src, &cancel) {
        Ok(n) => n,
        // (an APK that did not read when asked: compared by nothing)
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
            // (a refusal now - a signer that could not be compared - is
            // asked about again: `again` holds it)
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
        Choice::UninstallFirst => {
            let saved = match backup {
                Some(into) => Some(
                    packages::backup(dev, pkg, into, &cancel, &mut |_| {}).map_err(|e| {
                        AdbError::Fail(format!(
                            "the backup of the installed APK(s) failed: {e} - nothing was uninstalled"
                        ))
                    })?,
                ),
                None => None,
            };
            let user = now.user;
            packages::uninstall(dev, pkg, user).map_err(|e| {
                AdbError::Fail(format!(
                    "the uninstall failed: {e} - the old version is still installed, nothing was installed"
                ))
            })?;
            log::info!("install: an installed app was uninstalled (asked) for its replacement");
            let opts = packages::InstallOptions {
                replace: true,
                downgrade: false,
                grant: false,
            };
            let mut off = crate::ops::Check::default();
            let kept = |d: &PathBuf| format!(" Its APKs are backed up in {}.", d.display());
            match crate::ops::install_from(dev, &held.src, opts, &mut off) {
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
        assert_eq!(h.choices, vec![Choice::UninstallFirst, Choice::AllowOlder]);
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
        assert_eq!(h.signer, Signer::Differs);
        assert_eq!(h.choices, vec![Choice::UninstallFirst]);
        assert!(h.refused.as_ref().unwrap().contains("UPDATE_INCOMPATIBLE"));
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
}
