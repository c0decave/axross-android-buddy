//! Where an ADB helper runs from - axross-adb-audio, axross-adb-mirror,
//! axross-adb-display (axross-android-companion's docs/HELPERS-IN-APK.md):
//!
//! * **from the installed companion's APK**: the companion 0.4.0 and newer
//!   carries the helpers' classes in its dex, and the helper runs as
//!   `CLASSPATH=<its base.apk> app_process / <Main>` - nothing is pushed;
//! * **pushed**, as before: the helper's pinned jar to
//!   /data/local/tmp/axross-adb-<kind>-<16 hex>.jar, checked there with
//!   `sha256sum`, deleted by the helper at its start and again at the end.
//!
//! The APK is used only when **all** of these hold ([`from_companion`]):
//!
//! * `pm path` names exactly one `base.apk` of the release package (never
//!   the `.debug` one), at a path of PackageManager's shape ([`plain_path`]);
//! * its SHA-256, taken on the phone (`sha256sum`, else toybox's), is a
//!   known companion release - pinned (`setup::PINNED`) or listed in a
//!   release's `SHA256SUMS` signed with the companion release key
//!   (`setup::release_of`); that release, not the phone's `versionName`,
//!   is the version;
//! * the version is [`APK_HELPERS_SINCE`] or newer - and not older than
//!   the helper's jar this build pins ([`min_version`]: the rule of
//!   `companion_update::min_helper` for signed releases' jars, review
//!   020-security L4 - a helper whose pin moved on for a fix is never run
//!   from an older companion);
//! * the APK's v2/v3 signing certificate is the pinned one
//!   (`setup::CERT_SHA256`; `buddy_cert::apk::verify`, the signature
//!   checked): the APK is read back once per digest and run, and the bytes
//!   read must have the digest the phone gave.
//!
//! **Between the check and the start** the APK could change (an update
//! installs to a new path; on Android 8-10 an old path can come back): the
//! start command checks the digest again in the same shell, right before
//! `exec app_process` ([`Placed::command`]), and prints [`APK_CHANGED`]
//! instead of starting anything when it differs - the caller then pushes
//! the jar ([`push_instead`]), never a second try from the APK. A helper
//! started from the APK that refuses its arguments or speaks another
//! protocol (a newer companion's) gets the jar as well ([`incompatible`]).
//!
//! Anything else - no companion, an older or unknown one, another
//! certificate, a phone without a hash tool - and the jar is pushed, while
//! [`JAR_FALLBACK`] holds. The window says which way each helper took
//! ([`HelperWay::label`]).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Ctl};
use buddy_companion::setup;
use buddy_device::{Cmd, Device, SHORT};

use crate::update::Version;

/// The first companion release whose APK carries the helpers' code.
pub const APK_HELPERS_SINCE: &str = "0.4.0";

/// Whether a helper's jar is pushed when the companion's APK cannot be
/// used. `false` drops the jars: a phone without a checked companion
/// [`APK_HELPERS_SINCE`]+ is then told so, and nothing is pushed (the
/// jars' pins, downloads and bundling can go after that).
pub const JAR_FALLBACK: bool = true;

/// What the start command prints instead of starting the helper when the
/// APK's digest is no longer the one checked.
pub const APK_CHANGED: &str = "ERROR companion-apk";

/// Companion APKs (SHA-256, lowercase hex) whose helpers are never run
/// from them, though their release is pinned or signed: a release found
/// bad is revoked here without raising every helper's minimum version
/// (review: the trust anchors' rollback control). The jar is pushed.
pub const DENIED_APKS: &[&str] = &[];

/// Whether *sha256* (hex) is in *list* (DENIED_APKS).
fn denied_in(list: &[&str], sha256: &str) -> bool {
    list.iter().any(|d| d.eq_ignore_ascii_case(sha256))
}

/// Whether *sha256* (hex) is denied: [`DENIED_APKS`], and in a debug
/// build's tests also `BUDDY_HELPER_APK_TEST_DENY` (digests, `,` between).
pub fn denied(sha256: &str) -> bool {
    if denied_in(DENIED_APKS, sha256) {
        return true;
    }
    cfg!(debug_assertions)
        && std::env::var("BUDDY_HELPER_APK_TEST_DENY")
            .is_ok_and(|v| denied_in(&v.split(',').map(str::trim).collect::<Vec<_>>(), sha256))
}

/// The most APK digests whose certificate is remembered as checked.
const MAX_CHECKED: usize = 16;

/// How a helper got onto the phone (the window says it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperWay {
    /// From the installed companion's APK, of this release.
    Companion(String),
    /// Its jar pushed.
    Pushed,
}

impl HelperWay {
    pub fn label(&self) -> String {
        match self {
            HelperWay::Companion(v) => format!("helper: from companion {v}"),
            HelperWay::Pushed => "helper: pushed".into(),
        }
    }
}

/// A helper: its kind (`audio`, `mirror`, `display`: its jar's
/// `axross-adb-<kind>-<version>.jar`), the release whose jar this build
/// pins, and that pin's check.
pub struct Helper {
    pub kind: &'static str,
    pub release: &'static str,
    pub verify: fn(&[u8]) -> Result<(), String>,
}

/// Where a helper runs from, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    pub way: HelperWay,
    /// Its CLASSPATH: the companion's APK or the pushed jar.
    pub classpath: String,
    /// What `version=` says: the APK's release, or the jar's.
    pub version: String,
    /// The APK's SHA-256 (hex), checked again by the start command.
    apk_sha256: Option<String>,
}

/// A helper started from the APK answered in a way this build does not
/// understand - it refused the arguments (`ERROR version`, `ERROR args`):
/// a newer companion's helper. The jar is pushed instead (review L4; a
/// protocol it does not speak is the callers' own check).
pub fn incompatible(line: &str) -> bool {
    line.starts_with("ERROR version") || line.starts_with("ERROR args")
}

impl Placed {
    pub fn from_apk(&self) -> bool {
        self.apk_sha256.is_some()
    }

    /// The APK's SHA-256 (hex), when it runs from the APK.
    pub fn apk_sha256(&self) -> Option<&str> {
        self.apk_sha256.as_deref()
    }

    /// The `exec:` command that starts *main* with `version=` and *args*
    /// (`k=v` words): a pushed jar is told to delete itself (`cleanup=`);
    /// the APK's digest is checked again in the same shell, right before
    /// `exec`, and [`APK_CHANGED`] is printed instead when it differs.
    pub fn command(&self, main: &str, args: &str) -> String {
        let (cp, v) = (&self.classpath, &self.version);
        let args = args.split_whitespace().collect::<Vec<_>>().join(" ");
        let args = if args.is_empty() {
            String::new()
        } else {
            format!(" {args}")
        };
        match &self.apk_sha256 {
            None => {
                format!("exec:CLASSPATH={cp} app_process / {main} version={v}{args} cleanup={cp}")
            }
            Some(h) => format!(
                "exec:[ \"$(sha256sum -- '{cp}' 2>/dev/null || toybox sha256sum -- '{cp}' 2>/dev/null)\" = '{h}  {cp}' ] && CLASSPATH='{cp}' exec app_process / {main} version={v}{args} || echo {APK_CHANGED}"
            ),
        }
    }

    /// The pushed jar deleted (once more: the helper deleted it at its
    /// start); nothing for the APK.
    // gui-worker: the helpers' workers (and their sessions' drops)
    pub fn remove(&self, dev: &Device, wait: Duration) {
        if self.from_apk() {
            return;
        }
        if let Ok(c) = Cmd::new("rm").lit("-f").path(self.classpath.as_bytes()) {
            let _ = dev.run(&c, &Ctl::timeout(wait));
        }
    }
}

/// Why a helper could not be placed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceError {
    /// No jar on this computer (the caller says where one comes from).
    NoJar,
    /// A try later may work (the push failed).
    Again(String),
    /// Another try fails the same way.
    Fatal(String),
}

/// A path of PackageManager's shape, taken into the start command:
/// absolute, each directory letters, digits and `._+-`, `~` only as its
/// leading `~~`, `=` only as its trailing base64 padding (at most two) -
/// `/data/app/~~<base64>==/<package>-<base64>==/base.apk`, or
/// `/data/app/<package>-1/base.apk` before Android 11 - and never `.` or
/// `..`, a quote, a space or anything a shell expands.
pub fn plain_path(p: &str) -> bool {
    let Some(dirs) = p.strip_suffix("/base.apk") else {
        return false;
    };
    let Some(dirs) = dirs.strip_prefix('/') else {
        return false;
    };
    p.len() < 512
        && dirs.split('/').all(|d| {
            let d = d.strip_prefix("~~").unwrap_or(d);
            let body = d.trim_end_matches('=');
            d.len() - body.len() <= 2
                && !body.is_empty()
                && body != "."
                && body != ".."
                && body
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'+' | b'-'))
        })
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// The tests' stand-in releases: `BUDDY_HELPER_APK_TEST_PIN`
/// (`<version>:<sha256>` pairs, `,` between) - in a debug build only,
/// beside the real ones.
fn test_release_of(sha256: &str) -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let pins = std::env::var("BUDDY_HELPER_APK_TEST_PIN").ok()?;
    pins.split(',').find_map(|pair| {
        let (v, h) = pair.trim().split_once(':')?;
        (h.eq_ignore_ascii_case(sha256) && Version::parse(v).is_some()).then(|| v.to_owned())
    })
}

/// The companion release an APK digest (hex) is: pinned, or verified by
/// its signed `SHA256SUMS`.
pub fn release_of(sha256: &str) -> Option<String> {
    // (a release known by its signed sums only too: the APK's certificate
    // is checked before its helper runs - check_apk_cert)
    test_release_of(sha256).or_else(|| {
        setup::release_of(sha256)
            .or_else(|| setup::release_by_sums(sha256))
            .map(str::to_owned)
    })
}

/// The certificate the companion's APK must be signed with
/// (`setup::CERT_SHA256`; a debug build's tests: `BUDDY_COMPANION_CERT_TEST_PIN`
/// instead).
pub fn cert_pin() -> [u8; 32] {
    if cfg!(debug_assertions)
        && let Some(d) = std::env::var("BUDDY_COMPANION_CERT_TEST_PIN")
            .ok()
            .and_then(|h| setup::digest_bytes(&h))
    {
        return d;
    }
    crate::companion_update::pinned_cert()
}

/// The APK digests whose signing certificate was checked in this run (the
/// bytes of a digest are the same bytes: checked once).
static CERT_CHECKED: Mutex<Vec<[u8; 32]>> = Mutex::new(Vec::new());

// gui-worker: from_companion's
fn cert_checked(d: &[u8; 32]) -> bool {
    CERT_CHECKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(d)
}

// gui-worker: from_companion's
fn remember_cert(d: [u8; 32]) {
    let mut l = CERT_CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    if !l.contains(&d) {
        if l.len() >= MAX_CHECKED {
            l.remove(0);
        }
        l.push(d);
    }
}

/// The installed companion's APK (at *path* on the phone, digest
/// *digest*) read back and its signature verified: signed with the pinned
/// certificate, or why not. Once per digest in a run (its bytes are the
/// same bytes).
// gui-worker: from_companion's, setup::find's (set_cert_check)
pub fn check_apk_cert(
    dev: &Device,
    path: &[u8],
    digest: &[u8; 32],
    cancel: &Cancel,
) -> Result<(), String> {
    check_apk_cert_within(dev, path, digest, cancel, CERT_READ_WITHIN)
}

/// How long one check of an APK's certificate may take in all (its
/// read-back included, a waiting for another's read of the same digest).
pub const CERT_READ_WITHIN: Duration = Duration::from_secs(60);

/// The digests whose APK is being read back now: one read per digest at a
/// time, whoever asks (review 0.2.2 confirmation 2, C2-4).
static READING: (Mutex<Vec<[u8; 32]>>, std::sync::Condvar) =
    (Mutex::new(Vec::new()), std::sync::Condvar::new());

/// A digest's read in [`READING`], gone (and said) when it ends.
struct Reading([u8; 32]);

impl Drop for Reading {
    // gui-worker: check_apk_cert_within's
    fn drop(&mut self) {
        let mut g = READING.0.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|d| *d != self.0);
        READING.1.notify_all();
    }
}

// gui-worker: from_companion's, setup::find's (set_cert_check)
/// [`check_apk_cert`] done within *within* in all; stopped by *cancel*. A
/// read of the same digest already under way (another worker's) is waited
/// for, not made again.
pub fn check_apk_cert_within(
    dev: &Device,
    path: &[u8],
    digest: &[u8; 32],
    cancel: &Cancel,
    within: Duration,
) -> Result<(), String> {
    let start = Instant::now();
    let _reading = {
        let mut g = READING.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if cert_checked(digest) {
                return Ok(());
            }
            if !g.contains(digest) {
                break;
            }
            if cancel.is_cancelled() {
                return Err("the check of the companion's APK was stopped".into());
            }
            let Some(left) = within.checked_sub(start.elapsed()) else {
                return Err("the companion's APK could not be read in time".into());
            };
            g = READING
                .1
                .wait_timeout(g, left.min(Duration::from_millis(100)))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        g.push(*digest);
        Reading(*digest)
    };
    let left = within.saturating_sub(start.elapsed());
    let bytes = crate::companion_update::pull_within(
        dev,
        path,
        crate::companion_get::MAX_APK_BYTES as usize,
        cancel,
        Some(left),
    )
    .map_err(|e| format!("the companion's APK could not be read: {e}"))?;
    if crate::companion_get::sha256(&bytes) != *digest {
        return Err("the companion's APK changed while it was read".into());
    }
    let signer = buddy_cert::apk::verify(&bytes)
        .map_err(|e| format!("the companion's APK signature does not verify: {e}"))?;
    if signer.cert_sha256 != cert_pin() {
        return Err(format!(
            "the companion on the phone is signed with another certificate (SHA-256 {})",
            hex(&signer.cert_sha256)
        ));
    }
    remember_cert(*digest);
    Ok(())
}

/// [`check_apk_cert`] as `setup::find`'s check of a release known by its
/// signed sums only, and [`denied`] as its deny-list (set once at the
/// start - and by the tests).
pub fn install_cert_check() {
    // gui-worker: setup::find's
    fn check(dev: &Device, path: &[u8], digest: &[u8; 32], cancel: &Cancel) -> bool {
        match check_apk_cert(dev, path, digest, cancel) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("companion: a release known by its signed sums only: {e}");
                false
            }
        }
    }
    setup::set_cert_check(check);
    setup::set_denied(denied);
}

/// The oldest companion release whose helper *h* is run from its APK: the
/// first with the helpers inside, and not older than the helper's jar this
/// build pins (*h*'s release, `companion_update::min_helper`).
pub fn min_version(h: &Helper) -> Option<Version> {
    let mut min = Version::parse(APK_HELPERS_SINCE)?.max(Version::parse(h.release)?);
    if let Some(m) = crate::companion_update::min_helper(h.kind) {
        min = min.max(m);
    }
    Some(min)
}

// gui-worker: the helpers' workers only
/// The installed companion's APK, checked as the module says, for helper
/// *h* - or why it is not used.
pub fn from_companion(dev: &Device, h: &Helper, cancel: &Cancel) -> Result<Placed, String> {
    let out = dev
        .run(
            &Cmd::new("pm")
                .lit("path")
                .arg(setup::PACKAGE)
                .map_err(|e| e.to_string())?,
            &Ctl::timeout(SHORT).with_cancel(cancel),
        )
        .map_err(|e| format!("pm path: {e}"))?;
    let mut bases: Vec<&[u8]> = out
        .stdout
        .split(|&c| c == b'\n')
        .filter_map(|l| l.strip_prefix(b"package:"))
        .map(|p| p.strip_suffix(b"\r").unwrap_or(p))
        .filter(|p| p.ends_with(b"/base.apk"))
        .collect();
    bases.dedup();
    let path = match bases.as_slice() {
        [] => return Err("the companion is not installed".into()),
        [one] => *one,
        _ => return Err("the phone names more than one companion APK".into()),
    };
    let path = std::str::from_utf8(path)
        .ok()
        .filter(|p| plain_path(p))
        .ok_or("the companion's APK path is not a plain one")?
        .to_owned();
    // its digest, on the phone (the start command checks it the same way)
    let sums = buddy_device::fileops::sha256_many(dev, &[path.as_bytes().to_vec()], cancel)
        .map_err(|e| format!("the companion's APK digest: {e}"))?;
    let have = sums.into_iter().next().flatten().ok_or(
        "the phone has no sha256sum to check the companion's APK with right before the start",
    )?;
    let digest = setup::digest_bytes(&have).ok_or("sha256sum gave no digest")?;
    if denied(&have) {
        return Err(format!(
            "the companion on the phone is a release whose helpers are not run (SHA-256 {have})"
        ));
    }
    let version = release_of(&have).ok_or_else(|| {
        format!("the companion on the phone is not a known release (SHA-256 {have})")
    })?;
    let (Some(v), Some(since), Some(min)) = (
        Version::parse(&version),
        Version::parse(APK_HELPERS_SINCE),
        min_version(h),
    ) else {
        return Err(format!(
            "the companion's release {version} is not understood"
        ));
    };
    if v < since {
        return Err(format!(
            "the companion {version} on the phone has no helpers inside (they come with {APK_HELPERS_SINCE})"
        ));
    }
    if v < min {
        return Err(format!(
            "the companion {version} on the phone has an older {} helper than this program pins ({min})",
            h.kind
        ));
    }
    check_apk_cert(dev, path.as_bytes(), &digest, cancel)?;
    Ok(Placed {
        way: HelperWay::Companion(version.clone()),
        classpath: path,
        version,
        apk_sha256: Some(have),
    })
}

// gui-worker: the helpers' workers only
/// The helper from the companion's APK when it checks out, else its jar
/// pushed ([`push_instead`]).
pub fn place(
    dev: &Device,
    h: &Helper,
    jar: &dyn Fn() -> Option<Vec<u8>>,
    cancel: &Cancel,
) -> Result<Placed, PlaceError> {
    match from_companion(dev, h, cancel) {
        Ok(p) => {
            log::info!(
                "{} helper: from the companion {} on the phone",
                h.kind,
                p.version
            );
            Ok(p)
        }
        Err(why) => {
            log::info!("{} helper: not from the companion's APK ({why})", h.kind);
            push_instead(dev, h, jar, &why, cancel)
        }
    }
}

// gui-worker: the helpers' workers only
/// The helper's jar pushed (while [`JAR_FALLBACK`] holds; *why*: why the
/// companion's APK is not used, said when nothing may be pushed).
pub fn push_instead(
    dev: &Device,
    h: &Helper,
    jar: &dyn Fn() -> Option<Vec<u8>>,
    why: &str,
    cancel: &Cancel,
) -> Result<Placed, PlaceError> {
    if !JAR_FALLBACK {
        return Err(PlaceError::Fatal(format!(
            "the helper runs only from the companion {APK_HELPERS_SINCE} or newer, installed on the phone ({why})"
        )));
    }
    let jar = jar().ok_or(PlaceError::NoJar)?;
    push(dev, h, &jar, cancel)
}

fn random_hex16() -> String {
    buddy_companion::auth::nonce()[..16].to_owned()
}

// gui-worker: the helpers' workers only
/// The helper's pinned jar pushed to /data/local/tmp and checked there
/// (`sha256sum`) before it runs.
pub fn push(dev: &Device, h: &Helper, jar: &[u8], cancel: &Cancel) -> Result<Placed, PlaceError> {
    // the pin, before anything touches the phone
    (h.verify)(jar).map_err(PlaceError::Fatal)?;
    let path = format!(
        "/data/local/tmp/axross-adb-{}-{}.jar",
        h.kind,
        random_hex16()
    );
    let ctl = Ctl::timeout(Duration::from_secs(30)).with_cancel(cancel);
    {
        let mut sync = buddy_adb::sync::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)
            .map_err(|e| PlaceError::Again(e.to_string()))?;
        sync.send(
            path.as_bytes(),
            0o644,
            buddy_adb::sync::now_mtime(),
            &mut &jar[..],
            &mut |_| {},
        )
        .map_err(|e| PlaceError::Again(format!("pushing the helper: {e}")))?;
        sync.quit();
    }
    let placed = Placed {
        way: HelperWay::Pushed,
        classpath: path,
        version: h.release.to_owned(),
        apk_sha256: None,
    };
    // and on the phone, before it runs
    let want = hex(&crate::companion_get::sha256(jar));
    let ok = Cmd::new("sha256sum")
        .path(placed.classpath.as_bytes())
        .ok()
        .and_then(|c| {
            dev.run(
                &c,
                &Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel),
            )
            .ok()
        })
        .is_some_and(|o| o.stdout_text().split_whitespace().next() == Some(want.as_str()));
    if !ok {
        placed.remove(dev, Duration::from_secs(3));
        return Err(PlaceError::Fatal(
            "the helper on the phone is not the one pushed: not run".into(),
        ));
    }
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apk(h: &str) -> Placed {
        Placed {
            way: HelperWay::Companion("0.4.0".into()),
            classpath: "/data/app/~~a-b_c==/io.github.c0decave.axross.companion-x==/base.apk"
                .into(),
            version: "0.4.0".into(),
            apk_sha256: Some(h.into()),
        }
    }

    #[test]
    fn the_start_command_checks_the_apk_again() {
        let h = "ab".repeat(32);
        let p = apk(&h);
        let c = p.command("x.Main", "socket=s  keep=1 ");
        let cp = &p.classpath;
        assert_eq!(
            c,
            format!(
                "exec:[ \"$(sha256sum -- '{cp}' 2>/dev/null || toybox sha256sum -- '{cp}' 2>/dev/null)\" = '{h}  {cp}' ] && CLASSPATH='{cp}' exec app_process / x.Main version=0.4.0 socket=s keep=1 || echo ERROR companion-apk"
            )
        );
        assert!(!c.contains("cleanup="));
        assert!(p.from_apk());
        assert_eq!(p.way.label(), "helper: from companion 0.4.0");
    }

    #[test]
    fn a_pushed_jar_deletes_itself() {
        let p = Placed {
            way: HelperWay::Pushed,
            classpath: "/data/local/tmp/axross-adb-display-0123456789abcdef.jar".into(),
            version: "0.3.1".into(),
            apk_sha256: None,
        };
        assert_eq!(
            p.command("d.Main", ""),
            "exec:CLASSPATH=/data/local/tmp/axross-adb-display-0123456789abcdef.jar app_process / d.Main version=0.3.1 cleanup=/data/local/tmp/axross-adb-display-0123456789abcdef.jar"
        );
        assert_eq!(p.way.label(), "helper: pushed");
    }

    #[test]
    fn only_plain_apk_paths() {
        assert!(plain_path(
            "/data/app/~~QmFzZTY0-_==/io.github.c0decave.axross.companion-Zm9v+==/base.apk"
        ));
        assert!(plain_path(
            "/data/app/io.github.c0decave.axross.companion-1/base.apk"
        ));
        for bad in [
            "data/app/x/base.apk",
            "/data/app/x/base.apk;reboot",
            "/data/app/x y/base.apk",
            "/data/app/$(id)/base.apk",
            "/data/app/x/../y/base.apk",
            "/data/app/x/split_a.apk",
            "/data/app/`x`/base.apk",
            "/data/app/x\"/base.apk",
            "/data/app/x'/base.apk",
            // (review L5: `~` and `=` only where PackageManager puts them)
            "/data/app/x=~/base.apk",
            "/data/app/~/base.apk",
            "/data/app/a~b/base.apk",
            "/data/app/~~~x/base.apk",
            "/data/app/x===/base.apk",
            "/data/app/=x/base.apk",
            "/data/app/./base.apk",
            "/data/app//base.apk",
            "/base.apk",
            "/data/app/x:y/base.apk",
        ] {
            assert!(!plain_path(bad), "{bad}");
        }
    }

    #[test]
    fn a_denied_apk_is_refused() {
        let h = "ab".repeat(32);
        assert!(denied_in(&[h.as_str()], &h));
        assert!(denied_in(&[h.to_uppercase().as_str()], &h));
        assert!(!denied_in(&[], &h));
        for d in DENIED_APKS {
            assert!(
                setup::digest_bytes(&d.to_ascii_lowercase()).is_some(),
                "{d}"
            );
        }
    }

    #[test]
    fn the_first_release_with_helpers_is_a_version() {
        assert!(Version::parse(APK_HELPERS_SINCE).is_some());
    }
}
