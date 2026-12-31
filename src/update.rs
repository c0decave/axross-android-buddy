//! Updates from axross-android-buddy's own GitHub releases (after
//! axross-files-matrix's and axross-amp's updaters).
//!
//! Nothing happens without consent: **the app menu → Check for updates…** asks once
//! by hand; the check once a day at the start is off until the user says
//! yes to the question at the first start (the setting is kept,
//! `Settings::update_check`). A check is one request to
//! `api.github.com/repos/c0decave/axross-android-buddy/releases/latest`,
//! then the release's `SHA256SUMS.sig` and `SHA256SUMS`: nothing is sent but
//! the requests themselves (no identifier; the proxy from the environment
//! as for the companion's download, src/companion_get.rs).
//!
//! Before a release is offered, and again before a byte of it is put in
//! place:
//!
//! * every request and every redirect goes over https to
//!   `api.github.com` or one of the companion download's hosts
//!   ([`crate::companion_get::ALLOWED_HOSTS`]), followed here one by one
//!   (at most five), every answer bounded;
//! * the release is no draft and - unless the user turned on "Also offer
//!   pre-releases" (`Settings::update_prereleases`: then the list of
//!   releases is read, `releases?per_page=30`, and its highest version
//!   taken) - no pre-release; its tag `vX.Y.Z` (or `vX.Y.Z-<pre>`), its
//!   version strictly newer than this program's by semver's order (a
//!   pre-release just below its release; never a downgrade);
//! * `SHA256SUMS.sig` is the raw Ed25519 signature of the exact bytes of
//!   `SHA256SUMS` by a key pinned in security/release-keys.txt (compiled
//!   in): no signature, or a wrong one - the release is never offered;
//! * the archive for this system has an entry in the signed sums, and its
//!   SHA-256 is that entry's (and GitHub's digest, where the API gives one).
//!
//! Putting it in place ([`install`]): the archive is fetched beside the
//! program (the same file system), checked, unpacked (the program and the
//! companion APK of the archive), the new program run once (`--version`
//! must name the new version), written beside the old one and synced, then
//! one rename replaces it - Windows, which does not let a running program be
//! overwritten, renames the old one to `<name>.old` first (removed at the
//! next start, [`cleanup`]; on other systems a `.old` is the user's and
//! stays). The companion APK this program's release put beside it
//! ([`shipped_apk`]) is replaced by the archive's; no other APK there is
//! touched. The archive's download ends when no data came for [`STALL`],
//! or after [`archive_time_limit`], which grows with its size so a slow
//! link can update. A folder that cannot be written (`/usr/bin`, a
//! read-only or quarantined macOS app) is not touched: the window says to
//! update with the package manager, or links the release. A failure or a
//! cancel at any step before the rename leaves the program as it was.
//!
//! Packaged builds never update themselves: a distribution's package
//! installs `/etc/axross-android-buddy/no-update-check` ([`DISTRO_MARKER`]),
//! or builds without the default feature `updater`. Nor does a `cargo
//! install` ([`Kind::Cargo`]): it is updated with cargo (docs/RELEASING.md,
//! "Updates of a cargo install").

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::companion_get::{Allowed, Fetch};

pub const REPOSITORY: &str = "c0decave/axross-android-buddy";
pub const LATEST_URL: &str =
    "https://api.github.com/repos/c0decave/axross-android-buddy/releases/latest";
pub const RELEASES_URL: &str =
    "https://api.github.com/repos/c0decave/axross-android-buddy/releases?per_page=30";
pub const RELEASES_PAGE: &str = "https://github.com/c0decave/axross-android-buddy/releases";
pub const DOWNLOAD_PREFIX: &str =
    "https://github.com/c0decave/axross-android-buddy/releases/download/";
/// GitHub's API: the one host besides the download's.
pub const API_HOST: &str = "api.github.com";
pub const SUMS_NAME: &str = "SHA256SUMS";
pub const SIG_NAME: &str = "SHA256SUMS.sig";
/// An Ed25519 signature is exactly this long; it is also its size bound.
pub const SIG_BYTES: u64 = 64;
pub const MAX_API_BYTES: u64 = 1 << 20;
/// The list of releases (pre-releases on): a page of at most 30.
pub const MAX_LIST_BYTES: u64 = 8 << 20;
pub const MAX_LISTED: usize = 30;
pub const MAX_SUMS_BYTES: u64 = 64 << 10;
/// The largest archive fetched.
pub const MAX_ARCHIVE_BYTES: u64 = 256 << 20;
/// The largest program unpacked.
pub const MAX_PROGRAM_BYTES: usize = 256 << 20;
/// The most an archive unpacks to.
pub const MAX_UNPACKED: usize = 512 << 20;
pub const MAX_REDIRECTS: usize = 5;
const MAX_ASSETS: usize = 200;
const MAX_SUMS_LINES: usize = 500;
const MAX_NOTES: usize = 20_000;
const CHUNK: usize = 64 * 1024;
/// A distribution's package installs this (empty) file: the package
/// manager updates the program, which never updates itself.
pub const DISTRO_MARKER: &str = "/etc/axross-android-buddy/no-update-check";
/// The automatic check: at most this often (at the start).
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);
/// Whether this build has the updater (the default feature `updater`).
pub const BUILT_IN: bool = cfg!(feature = "updater");
/// The name temporary files beside the program start with.
const TEMP_PREFIX: &str = ".axross-android-buddy-update-";
/// The longest the new program's `--version` may take.
const VERSION_TEST: Duration = Duration::from_secs(15);

/// The release keys' public halves, as security/release-keys.txt lists
/// them (compiled in).
const KEYS_FILE: &str = include_str!("../security/release-keys.txt");

/// Checks started in this process (the tests: none without consent).
pub static CHECKS: AtomicU64 = AtomicU64::new(0);

// --------------------------------------------------------------------------
// Keys
// --------------------------------------------------------------------------

fn base64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Standard base64 (with its padding).
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let b = text.trim().as_bytes();
    if b.is_empty() || !b.len().is_multiple_of(4) {
        return None;
    }
    let pad = b.iter().rev().take_while(|&&c| c == b'=').count();
    if pad > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    let body = &b[..b.len() - pad];
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in body {
        acc = (acc << 6) | u32::from(base64_value(c)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // (the padding's bits are zero)
    (acc == 0).then_some(out)
}

/// The keys of a release-keys.txt: one base64 Ed25519 public key a line,
/// a comment after it; `#` lines and blank ones left out.
pub fn parse_keys(text: &str) -> Vec<[u8; 32]> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_whitespace().next())
        .filter_map(base64_decode)
        .filter_map(|k| <[u8; 32]>::try_from(k.as_slice()).ok())
        .filter(|k| !weak_key(k))
        .collect()
}

/// The small-order points of Ed25519 (orders 1, 2, 4 and 8), encoded with
/// the sign bit cleared (the libsodium list; axross-shared release-spec,
/// SPEC.md R6). A key whose encoding, sign bit masked, is one of these
/// lets anyone forge a signature without a private key (`R` a small-order
/// point, `S` = 0) - and ring accepts such a forgery.
const SMALL_ORDER: [[u8; 32]; 5] = [
    // order 4: y = 0
    [0; 32],
    // the identity, y = 1
    [
        0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0,
    ],
    // order 8
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ],
    // order 8
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ],
    // order 2: y = p - 1
    [
        0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x7f,
    ],
];

/// Whether an Ed25519 public key must never be used to verify (SPEC.md
/// R6): a point of small order whatever its sign bit (the all-zero
/// placeholder among them), or a non-canonical encoding (y, the low 255
/// bits, at least p = 2^255 - 19). That is all 14 weak keys of the
/// reviewed list - the 8 small-order points and the 6 non-canonical
/// encodings of small-order points - and every other non-canonical one.
pub fn weak_key(key: &[u8; 32]) -> bool {
    let mut masked = *key;
    masked[31] &= 0x7f;
    if SMALL_ORDER.contains(&masked) {
        return true;
    }
    // y >= p: p is 0x7fff...ffed little-endian, so y >= p exactly when
    // bytes 1..31 are all 0xff, byte 31 (masked) is 0x7f and byte 0 is
    // at least 0xed
    masked[31] == 0x7f && masked[1..31].iter().all(|&b| b == 0xff) && masked[0] >= 0xed
}

/// The keys a release's `SHA256SUMS` may be signed with.
pub fn trusted_keys() -> Vec<[u8; 32]> {
    parse_keys(KEYS_FILE)
}

// --------------------------------------------------------------------------
// Versions
// --------------------------------------------------------------------------

/// X.Y.Z, each at most six digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// `X.Y.Z` or `vX.Y.Z`, nothing else (no pre-release, no build part).
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.');
        let mut next = || -> Option<u32> {
            let p = parts.next()?;
            (!p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit()))
                .then(|| p.parse().ok())
                .flatten()
        };
        let v = Version(next()?, next()?, next()?);
        parts.next().is_none().then_some(v)
    }

    /// This program's version.
    pub fn current() -> Version {
        Version::of_build(env!("CARGO_PKG_VERSION"))
    }

    /// A build's version (`CARGO_PKG_VERSION`). A pre-release `X.Y.Z-<pre>`
    /// (0.2.0-preview.1) counts as just below `X.Y.Z` - the newest version
    /// under it -, so the full release X.Y.Z is offered to it and the full
    /// release before (0.1.2) never is (no downgrade). Releases themselves
    /// stay strict ([`Version::parse`]: a pre-release is never offered).
    pub fn of_build(text: &str) -> Version {
        if let Some(v) = Version::parse(text) {
            return v;
        }
        text.split_once('-')
            .filter(|(_, pre)| {
                !pre.is_empty()
                    && pre
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            })
            .and_then(|(core, _)| Version::parse(core))
            .map(Version::just_below)
            .unwrap_or(Version(0, 0, 0))
    }

    /// The newest version below this one (each part at most six digits).
    fn just_below(self) -> Version {
        const MAX: u32 = 999_999;
        match self {
            Version(x, y, z) if z > 0 => Version(x, y, z - 1),
            Version(x, y, 0) if y > 0 => Version(x, y - 1, MAX),
            Version(x, 0, 0) if x > 0 => Version(x - 1, MAX, MAX),
            _ => Version(0, 0, 0),
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A release's full version: `X.Y.Z` or `X.Y.Z-<pre>` (`0.2.0-preview.2`,
/// `0.3.0-rc.1`), ordered as semver orders them: a pre-release sorts just
/// below its release, and pre-releases of one version by their parts
/// (numbers as numbers, words by ASCII: `preview` < `rc`, `preview.2` <
/// `preview.10`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SemVer {
    pub core: Version,
    /// The pre-release part, None for a release.
    pub pre: Option<String>,
}

/// One part of a pre-release.
fn pre_part_ok(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 20
        && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !(p.len() > 1 && p.starts_with('0') && p.bytes().all(|b| b.is_ascii_digit()))
}

impl SemVer {
    /// `X.Y.Z`, `vX.Y.Z`, `X.Y.Z-<pre>` or `vX.Y.Z-<pre>` (the pre-release
    /// part dot-separated parts of letters, digits and `-`, at most 40
    /// bytes); no build part.
    pub fn parse(text: &str) -> Option<SemVer> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let (core, pre) = match text.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (text, None),
        };
        let core = Version::parse(core)?;
        if let Some(p) = pre
            && (p.len() > 40 || !p.split('.').all(pre_part_ok))
        {
            return None;
        }
        Some(SemVer {
            core,
            pre: pre.map(str::to_owned),
        })
    }

    /// This program's version.
    pub fn current() -> SemVer {
        SemVer::parse(env!("CARGO_PKG_VERSION")).unwrap_or(SemVer {
            core: Version::current(),
            pre: None,
        })
    }

    pub fn is_pre(&self) -> bool {
        self.pre.is_some()
    }
}

impl From<Version> for SemVer {
    fn from(core: Version) -> SemVer {
        SemVer { core, pre: None }
    }
}

impl PartialEq<Version> for SemVer {
    fn eq(&self, other: &Version) -> bool {
        self.pre.is_none() && self.core == *other
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &SemVer) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        self.core
            .cmp(&other.core)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Equal,
                (None, Some(_)) => Greater,
                (Some(_), None) => Less,
                (Some(a), Some(b)) => {
                    let mut x = a.split('.');
                    let mut y = b.split('.');
                    loop {
                        match (x.next(), y.next()) {
                            (None, None) => return Equal,
                            (None, Some(_)) => return Less,
                            (Some(_), None) => return Greater,
                            (Some(p), Some(q)) => {
                                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                                    (Ok(m), Ok(n)) => m.cmp(&n),
                                    (Ok(_), Err(_)) => Less,
                                    (Err(_), Ok(_)) => Greater,
                                    (Err(_), Err(_)) => p.cmp(q),
                                };
                                if o != Equal {
                                    return o;
                                }
                            }
                        }
                    }
                }
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &SemVer) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.pre {
            Some(p) => write!(f, "{}-{p}", self.core),
            None => write!(f, "{}", self.core),
        }
    }
}

// --------------------------------------------------------------------------
// The release
// --------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// GitHub's `digest` (`sha256:<hex>`), where the API gives one.
    pub digest: Option<[u8; 32]>,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub version: SemVer,
    /// GitHub marks it a pre-release, or its version has a pre-release
    /// part: offered only with "Also offer pre-releases".
    pub prerelease: bool,
    pub assets: Vec<Asset>,
    /// The release notes (plain text, bounded).
    pub notes: String,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// The release's page on GitHub.
    pub fn page(&self) -> String {
        format!("{RELEASES_PAGE}/tag/{}", self.tag)
    }

    /// Its version, with the channel it is on: "0.2.0-preview.2
    /// (pre-release)".
    pub fn label(&self) -> String {
        if self.prerelease {
            format!("{} (pre-release)", self.version)
        } else {
            self.version.to_string()
        }
    }
}

/// A plain file name: letters, digits, `. _ -`, not starting with a dot.
pub fn plain_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 200
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The release from the API's answer (`releases/latest`). A file whose name
/// is not plain or whose URL is not the release's own download URL (under
/// `download_prefix`) is left out; a draft, a pre-release or a tag that is
/// no `vX.Y.Z` is refused.
pub fn parse_release(body: &[u8], download_prefix: &str) -> Result<Release, String> {
    let data: Value =
        serde_json::from_slice(body).map_err(|_| "GitHub's answer is not JSON".to_string())?;
    let r = release_of(&data, download_prefix)?;
    if r.prerelease {
        return Err("the latest release is a pre-release: not offered".into());
    }
    Ok(r)
}

/// The releases of the API's list (`releases`): drafts and entries that
/// are no release of this program (a tag that is no version) left out;
/// pre-releases kept, marked.
pub fn parse_releases(body: &[u8], download_prefix: &str) -> Result<Vec<Release>, String> {
    let data: Value =
        serde_json::from_slice(body).map_err(|_| "GitHub's answer is not JSON".to_string())?;
    let list = data
        .as_array()
        .ok_or("GitHub's list of releases is not a list")?;
    Ok(list
        .iter()
        .take(MAX_LISTED)
        .filter_map(|r| release_of(r, download_prefix).ok())
        .collect())
}

/// One release of the API (a draft refused; its tag `vX.Y.Z` or
/// `vX.Y.Z-<pre>`).
fn release_of(data: &Value, download_prefix: &str) -> Result<Release, String> {
    let tag = data
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or("the release has no tag")?;
    let version = SemVer::parse(tag)
        .filter(|v| tag == format!("v{v}"))
        .ok_or_else(|| {
            format!(
                "the release's tag {:?} is no version",
                buddy_adb::text::clean_line(tag, 40)
            )
        })?;
    if data.get("draft").and_then(Value::as_bool) == Some(true) {
        return Err("the release is a draft: not offered".into());
    }
    let prerelease =
        data.get("prerelease").and_then(Value::as_bool) == Some(true) || version.is_pre();
    let mut assets = Vec::new();
    for raw in data
        .get("assets")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .take(MAX_ASSETS)
    {
        let (Some(name), Some(url), Some(size)) = (
            raw.get("name").and_then(Value::as_str),
            raw.get("browser_download_url").and_then(Value::as_str),
            raw.get("size").and_then(Value::as_u64),
        ) else {
            continue;
        };
        if !plain_name(name) || url != format!("{download_prefix}{tag}/{name}") {
            continue;
        }
        let digest = raw
            .get("digest")
            .and_then(Value::as_str)
            .and_then(|d| d.strip_prefix("sha256:"))
            .and_then(hex32);
        assets.push(Asset {
            name: name.into(),
            url: url.into(),
            size,
            digest,
        });
    }
    let notes = buddy_adb::text::clean_text(
        data.get("body").and_then(Value::as_str).unwrap_or(""),
        MAX_NOTES,
    );
    Ok(Release {
        tag: tag.into(),
        version,
        prerelease,
        assets,
        notes,
    })
}

// --------------------------------------------------------------------------
// How this program runs
// --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The program of a release archive, in its folder (Linux, macOS,
    /// Windows).
    Folder,
    /// The program inside `axross-android-buddy.app`.
    MacApp,
    /// Installed by a distribution's package ([`DISTRO_MARKER`]).
    Packaged,
    /// Built from source (a cargo build folder).
    Source,
    /// Installed with `cargo install`: built from crates.io or a git
    /// source ([`from_cargo_source`]), or in cargo's `bin` folder.
    Cargo,
    /// No release for this system.
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub kind: Kind,
    /// The program, as it was found at the start.
    pub exe: PathBuf,
    pub os: &'static str,
    pub arch: &'static str,
}

/// Whether *exe* lies in a cargo build folder (target/debug,
/// target/release, target/<triple>/..., the tests' deps, or any folder
/// with cargo's `.cargo-lock`).
fn built_by_cargo(exe: &Path) -> bool {
    let parts: Vec<String> = exe
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let n = parts.len();
    let in_tree = (0..n.saturating_sub(1)).any(|i| {
        parts[i] == "target"
            && parts[i + 1..n - 1]
                .iter()
                .take(2)
                .any(|p| p == "debug" || p == "release")
    });
    let profile = |dir: &Path| dir.join(".cargo-lock").is_file();
    in_tree
        || exe.parent().is_some_and(profile)
        || exe.ancestors().skip(1).take(5).any(|dir| {
            dir.file_name().is_some_and(|n| n == "deps" || n == "build")
                && dir.parent().is_some_and(profile)
        })
}

/// Whether a crate whose folder was *manifest_dir* when it was compiled
/// came from cargo's registry (crates.io) or a git source - what `cargo
/// install NAME` and `cargo install --git` build from; a release build, a
/// checkout and a distribution's build never do.
pub fn from_cargo_source(manifest_dir: &str) -> bool {
    [
        "/registry/src/",
        "\\registry\\src\\",
        "/git/checkouts/",
        "\\git\\checkouts\\",
    ]
    .iter()
    .any(|p| manifest_dir.contains(p))
}

/// Whether *exe* lies in cargo's `bin` folder: `<…>/.cargo/bin`, or one of
/// *bins* (`$CARGO_HOME/bin`, `$CARGO_INSTALL_ROOT/bin`) - `cargo install
/// --path` from a checkout.
fn in_cargo_bin(exe: &Path, bins: &[PathBuf]) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    dir.ends_with(Path::new(".cargo").join("bin")) || bins.iter().any(|b| dir == b)
}

impl Install {
    // gui-worker: main() before the window
    /// This program.
    pub fn current() -> Install {
        let exe = std::env::current_exe().unwrap_or_default();
        let exe = fs::canonicalize(&exe).unwrap_or(exe);
        let packaged = cfg!(unix) && Path::new(DISTRO_MARKER).exists();
        let bins: Vec<PathBuf> = ["CARGO_HOME", "CARGO_INSTALL_ROOT"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|d| {
                let b = PathBuf::from(d).join("bin");
                fs::canonicalize(&b).unwrap_or(b)
            })
            .collect();
        let cargo = from_cargo_source(env!("CARGO_MANIFEST_DIR")) || in_cargo_bin(&exe, &bins);
        let os = std::env::consts::OS;
        Install::detect_as(os, std::env::consts::ARCH, &exe, packaged, cargo)
    }

    // gui-worker: main() before the window (current), and the tests
    /// How the program at *exe* runs (*packaged*: the distribution's
    /// marker is there).
    pub fn detect(os: &'static str, arch: &'static str, exe: &Path, packaged: bool) -> Install {
        let cargo = in_cargo_bin(exe, &[]);
        Install::detect_as(os, arch, exe, packaged, cargo)
    }

    /// [`Install::detect`], *cargo*: installed with `cargo install`.
    pub fn detect_as(
        os: &'static str,
        arch: &'static str,
        exe: &Path,
        packaged: bool,
        cargo: bool,
    ) -> Install {
        let kind = if packaged {
            Kind::Packaged
        } else if built_by_cargo(exe) {
            Kind::Source
        } else if cargo {
            Kind::Cargo
        } else if !matches!(
            (os, arch),
            ("linux", "x86_64") | ("macos", _) | ("windows", "x86_64")
        ) {
            Kind::Unsupported
        } else if os == "macos" && mac_app(exe).is_some() {
            Kind::MacApp
        } else {
            Kind::Folder
        };
        Install {
            kind,
            exe: exe.to_path_buf(),
            os,
            arch,
        }
    }

    /// Whether this program may check at all (not a packaged one, the
    /// updater built in).
    pub fn may_check(&self) -> bool {
        BUILT_IN && self.kind != Kind::Packaged
    }

    /// The program's file name in an archive.
    pub fn program_name(&self) -> &'static str {
        if self.os == "windows" {
            "axross-android-buddy.exe"
        } else {
            "axross-android-buddy"
        }
    }

    /// The release's archive for this system at *version*.
    pub fn asset_name(&self, version: impl std::fmt::Display) -> Option<String> {
        match (self.os, self.arch) {
            ("linux", "x86_64") => Some(format!(
                "axross-android-buddy-{version}-linux-x86_64.tar.gz"
            )),
            ("macos", _) => Some(format!(
                "axross-android-buddy-{version}-macos-universal.tar.gz"
            )),
            ("windows", "x86_64") => {
                Some(format!("axross-android-buddy-{version}-windows-x64.zip"))
            }
            _ => None,
        }
    }

    /// Where the companion APK lies beside the program: the .app's
    /// Resources, else the program's folder.
    pub fn apk_dir(&self) -> Option<PathBuf> {
        match self.kind {
            Kind::MacApp => mac_app(&self.exe).map(|app| app.join("Contents").join("Resources")),
            _ => self.exe.parent().map(Path::to_path_buf),
        }
    }

    /// Why this program is not replaced by itself (None: it may be,
    /// [`Install::unwritable`] aside). No I/O.
    pub fn why_not(&self) -> Option<String> {
        match self.kind {
            Kind::Packaged => {
                Some("installed by a package: update it with your package manager".into())
            }
            Kind::Source => {
                Some("a build from source: update the checkout and build it again".into())
            }
            Kind::Cargo => Some(
                "installed with cargo: update with \"cargo install --locked axross-android-buddy\""
                    .into(),
            ),
            Kind::Unsupported => Some(format!(
                "the releases have no program for {} on {}",
                self.os, self.arch
            )),
            Kind::Folder | Kind::MacApp => None,
        }
    }

    // gui-worker: the update's worker only
    /// Why the program's folder cannot take a new program (None: it can):
    /// a file made and removed again; macOS: a quarantined app.
    pub fn unwritable(&self) -> Option<String> {
        let folder = self.exe.parent()?;
        if self.kind == Kind::MacApp
            && let Some(app) = mac_app(&self.exe)
            && quarantined(&app)
        {
            return Some(
                "the app is quarantined by macOS: download the new release and replace the app"
                    .into(),
            );
        }
        let probe = folder.join(format!("{TEMP_PREFIX}{}", unique()));
        match create_new(&probe) {
            Ok(_) => {
                let _ = fs::remove_file(&probe);
                None
            }
            Err(e) => Some(format!(
                "{} cannot be written ({e}): update with your package manager, or download the new release",
                folder.display()
            )),
        }
    }
}

/// The .app holding *exe* (`X.app/Contents/MacOS/<exe>`).
fn mac_app(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app")
        .then(|| app.to_path_buf())
}

// gui-worker: the update's worker only
/// Whether macOS quarantines the .app (`com.apple.quarantine`).
#[cfg(target_os = "macos")]
fn quarantined(app: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(app.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: two NUL-terminated strings; no buffer (size 0): the call
    // only says whether the attribute is there
    unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            0,
        ) >= 0
    }
}

#[cfg(not(target_os = "macos"))]
fn quarantined(_app: &Path) -> bool {
    false
}

// --------------------------------------------------------------------------
// The network: https to GitHub only, redirects one by one
// --------------------------------------------------------------------------

/// Where releases come from: GitHub, or a test's local server.
#[derive(Clone, Debug)]
pub struct Source {
    pub latest_url: String,
    /// The list of releases (pre-releases on).
    pub releases_url: String,
    pub download_prefix: String,
    pub allowed: Allowed,
    pub keys: Vec<[u8; 32]>,
}

impl Source {
    /// axross-android-buddy's GitHub releases, the pinned keys.
    pub fn github() -> Source {
        let mut allowed = Allowed::github();
        allowed.hosts.push(API_HOST.into());
        Source {
            latest_url: LATEST_URL.into(),
            releases_url: RELEASES_URL.into(),
            download_prefix: DOWNLOAD_PREFIX.into(),
            allowed,
            keys: trusted_keys(),
        }
    }
}

// gui-worker: the update's worker only
/// *url* into *sink*: at most *max* bytes, redirects followed here to
/// allowed addresses only, *cancel* checked between reads. The bytes read.
pub fn fetch_into(
    fetch: &dyn Fetch,
    allowed: &Allowed,
    url: &str,
    max: u64,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let host = allowed.check(&url)?.to_string();
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let reply = fetch.get(&url)?;
        if matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
            url = reply
                .location
                .ok_or_else(|| format!("{host} redirected without an address"))?;
            continue;
        }
        match reply.status {
            200 => {}
            403 | 429 => {
                return Err(format!(
                    "{host} refused ({}): perhaps too many checks; try again in an hour",
                    reply.status
                ));
            }
            404 => return Err(format!("{host}: not found (404)")),
            status => return Err(format!("{host} answered {status}")),
        }
        if reply.length.is_some_and(|n| n > max) {
            return Err(format!("{host}: the file is larger than {max} bytes"));
        }
        let mut body = reply.body;
        let mut buf = vec![0u8; CHUNK];
        let mut total = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            let n = body.read(&mut buf).map_err(|e| format!("{host}: {e}"))?;
            if n == 0 {
                return Ok(total);
            }
            total += n as u64;
            if total > max {
                return Err(format!("{host}: the file is larger than {max} bytes"));
            }
            sink(&buf[..n])?;
        }
    }
    Err(format!("more than {MAX_REDIRECTS} redirects"))
}

// gui-worker: the update's worker only
pub fn fetch_bytes(
    fetch: &dyn Fetch,
    allowed: &Allowed,
    url: &str,
    max: u64,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    fetch_into(
        fetch,
        allowed,
        url,
        max,
        &mut |chunk| {
            out.extend_from_slice(chunk);
            Ok(())
        },
        &AtomicBool::new(false),
    )?;
    Ok(out)
}

// --------------------------------------------------------------------------
// The signature and the sums
// --------------------------------------------------------------------------

/// *signature* is a valid Ed25519 signature of *data* by one of *keys*.
pub fn verify_signature(data: &[u8], signature: &[u8], keys: &[[u8; 32]]) -> Result<(), String> {
    if signature.len() as u64 != SIG_BYTES {
        return Err(format!(
            "{SIG_NAME} is {} bytes, not an Ed25519 signature",
            signature.len()
        ));
    }
    // (a weak key is skipped, never used: with one, anyone can forge a
    // signature that ring accepts - SPEC.md R6; none left: refused)
    let usable: Vec<&[u8; 32]> = keys.iter().filter(|k| !weak_key(k)).collect();
    if usable.is_empty() {
        return Err(format!(
            "no usable release key is pinned (an all-zero, small-order or non-canonical key is none): {SUMS_NAME} not trusted"
        ));
    }
    let ok = usable.iter().any(|key| {
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key[..])
            .verify(data, signature)
            .is_ok()
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{SUMS_NAME} is not signed with axross-android-buddy's release key: not offered"
        ))
    }
}

/// `SHA256SUMS` (`<hex>  <name>` or `<hex> *<name>` lines).
pub fn parse_sums(text: &str) -> Result<Vec<(String, [u8; 32])>, String> {
    let mut sums: Vec<(String, [u8; 32])> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if sums.len() >= MAX_SUMS_LINES {
            return Err(format!("{SUMS_NAME} has too many lines"));
        }
        let (digest, name) = line
            .split_once(' ')
            .ok_or_else(|| format!("{SUMS_NAME}: a line without a name"))?;
        let name = name
            .strip_prefix(' ')
            .or_else(|| name.strip_prefix('*'))
            .unwrap_or(name);
        let digest =
            hex32(digest).ok_or_else(|| format!("{SUMS_NAME}: a line without a SHA-256"))?;
        if !plain_name(name) {
            return Err(format!("{SUMS_NAME}: a file name that is not plain"));
        }
        if sums.iter().any(|(n, _)| n == name) {
            return Err(format!("{SUMS_NAME} names a file twice"));
        }
        sums.push((name.to_string(), digest));
    }
    Ok(sums)
}

// --------------------------------------------------------------------------
// The check
// --------------------------------------------------------------------------

/// A newer release, signed, with an archive for this system.
#[derive(Clone, Debug)]
pub struct Offer {
    pub release: Release,
    pub asset: Asset,
    /// The archive's SHA-256 from the signed sums.
    pub sha256: [u8; 32],
}

// gui-worker: the update's worker only
/// The latest release when it is newer than *current* and signed (None:
/// this program is the newest). Its archive for *install* must be in the
/// signed sums.
pub fn check(
    fetch: &dyn Fetch,
    source: &Source,
    current: impl Into<SemVer>,
    install: &Install,
) -> Result<Option<Offer>, String> {
    check_channel(fetch, source, &current.into(), install, false)
}

// gui-worker: the update's worker only
/// As [`check`]; with *prereleases* the list of releases is read instead
/// of the latest one, and the highest version of it - a pre-release
/// (`-preview.N`, `-rc.N`) or a release - is the candidate (drafts never).
/// It is checked exactly as a release is: newer than this program (never
/// a downgrade), signed sums by the pinned key, its archive's SHA-256.
pub fn check_channel(
    fetch: &dyn Fetch,
    source: &Source,
    current: &SemVer,
    install: &Install,
    prereleases: bool,
) -> Result<Option<Offer>, String> {
    CHECKS.fetch_add(1, Ordering::SeqCst);
    let release = if prereleases {
        let body = fetch_bytes(fetch, &source.allowed, &source.releases_url, MAX_LIST_BYTES)?;
        let Some(r) = parse_releases(&body, &source.download_prefix)?
            .into_iter()
            .max_by(|a, b| a.version.cmp(&b.version))
        else {
            return Ok(None);
        };
        r
    } else {
        let body = fetch_bytes(fetch, &source.allowed, &source.latest_url, MAX_API_BYTES)?;
        parse_release(&body, &source.download_prefix)?
    };
    if release.version <= *current {
        return Ok(None);
    }
    let name = install
        .asset_name(&release.version)
        .ok_or_else(|| format!("the releases have no program for {}", install.os))?;
    let asset = release
        .asset(&name)
        .ok_or_else(|| format!("release {} has no {name}", release.version))?
        .clone();
    let (Some(sums_asset), Some(sig_asset)) = (release.asset(SUMS_NAME), release.asset(SIG_NAME))
    else {
        return Err(format!(
            "release {} is not signed (no {SIG_NAME}): not offered",
            release.version
        ));
    };
    let signature = fetch_bytes(fetch, &source.allowed, &sig_asset.url, SIG_BYTES)?;
    let sums = fetch_bytes(fetch, &source.allowed, &sums_asset.url, MAX_SUMS_BYTES)?;
    verify_signature(&sums, &signature, &source.keys)?;
    let sums =
        parse_sums(std::str::from_utf8(&sums).map_err(|_| format!("{SUMS_NAME} is not text"))?)?;
    let sha256 = sums
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, d)| *d)
        .ok_or_else(|| format!("{SUMS_NAME} has no entry for {name}"))?;
    if asset.digest.is_some_and(|d| d != sha256) {
        return Err(format!("GitHub's digest of {name} is not the signed one"));
    }
    if asset.size == 0 || asset.size > MAX_ARCHIVE_BYTES {
        return Err(format!(
            "{name} is {} bytes; at most {MAX_ARCHIVE_BYTES} are fetched",
            asset.size
        ));
    }
    Ok(Some(Offer {
        release,
        asset,
        sha256,
    }))
}

/// The real check, against GitHub (the environment's proxy, as the
/// companion's download).
#[cfg(feature = "updater")]
// gui-worker: the update's worker only
pub fn check_github(install: &Install, prereleases: bool) -> Result<Option<Offer>, String> {
    check_channel(
        &crate::companion_get::Web::new(true, Duration::from_secs(30)),
        &Source::github(),
        &SemVer::current(),
        install,
        prereleases,
    )
}

#[cfg(not(feature = "updater"))]
pub fn check_github(_install: &Install, _prereleases: bool) -> Result<Option<Offer>, String> {
    Err("this build has no updater".into())
}

/// Whether the automatic check is due (*last*: the last one's start, in
/// seconds since 1970; *now* likewise).
pub fn check_due(last: Option<u64>, now: u64) -> bool {
    match last {
        None => true,
        // (a clock set back: due)
        Some(t) => t > now || now - t >= CHECK_EVERY.as_secs(),
    }
}

// --------------------------------------------------------------------------
// The archives
// --------------------------------------------------------------------------

/// The parts of a release archive the update needs.
#[derive(Debug)]
pub struct Unpacked {
    pub program: Vec<u8>,
    /// The companion APK (its name, its bytes).
    pub apk: Option<(String, Vec<u8>)>,
}

/// A gzip file's content (one member), at most *limit* bytes.
pub fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let bad = || "not a gzip file".to_string();
    if data.len() < 18 || data[..3] != [0x1f, 0x8b, 8] {
        return Err(bad());
    }
    let flags = data[3];
    let mut p = 10usize;
    if flags & 4 != 0 {
        let x = usize::from(u16::from_le_bytes([
            *data.get(p).ok_or_else(bad)?,
            *data.get(p + 1).ok_or_else(bad)?,
        ]));
        p += 2 + x;
    }
    for flag in [8u8, 16] {
        if flags & flag != 0 {
            let end = data
                .get(p..)
                .ok_or_else(bad)?
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(bad)?;
            p += end + 1;
        }
    }
    if flags & 2 != 0 {
        p += 2;
    }
    let body = data.get(p..).ok_or_else(bad)?;
    let out = miniz_oxide::inflate::decompress_to_vec_with_limit(body, limit)
        .map_err(|e| format!("the archive does not unpack ({:?})", e.status))?;
    let size = u32::from_le_bytes(data[data.len() - 4..].try_into().map_err(|_| bad())?);
    if size != out.len() as u32 {
        return Err("the archive's size is not its content's".into());
    }
    Ok(out)
}

fn nul_string(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn octal(b: &[u8]) -> Option<usize> {
    let s = nul_string(b);
    let s = s.trim();
    if s.is_empty() {
        return Some(0);
    }
    usize::from_str_radix(s, 8).ok()
}

/// The regular files of a tar (ustar, GNU long names, pax paths): name and
/// content.
pub fn tar_files(tar: &[u8]) -> Result<Vec<(String, &[u8])>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut next_name: Option<String> = None;
    while pos + 512 <= tar.len() {
        let h = &tar[pos..pos + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let sum: u32 = h
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u32::from(b)
                }
            })
            .sum();
        if octal(&h[148..156]) != Some(sum as usize) {
            return Err("the archive's tar header is damaged".into());
        }
        let size = octal(&h[124..136]).ok_or("the archive's tar header is damaged")?;
        let start = pos + 512;
        let end = start
            .checked_add(size)
            .filter(|&e| e <= tar.len())
            .ok_or("the archive is cut short")?;
        let data = &tar[start..end];
        let name = nul_string(&h[0..100]);
        let prefix = if &h[257..262] == b"ustar" {
            nul_string(&h[345..500])
        } else {
            String::new()
        };
        let full = next_name.take().unwrap_or(if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        });
        match h[156] {
            b'0' | 0 | b'7' => out.push((full, data)),
            b'L' => next_name = Some(nul_string(data)),
            b'x' => {
                // pax records: "<len> path=<name>\n"
                next_name = String::from_utf8_lossy(data)
                    .lines()
                    .filter_map(|l| l.split_once(' ').map(|(_, r)| r))
                    .find_map(|r| r.strip_prefix("path="))
                    .map(str::to_owned);
            }
            _ => {}
        }
        pos = start + size.div_ceil(512) * 512;
    }
    Ok(out)
}

fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        b.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn le32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// The files of a zip that *want* names (with their size cap): stored or
/// deflated, not encrypted; `\` in names read as `/`.
pub fn zip_files(
    zip: &[u8],
    want: &dyn Fn(&str) -> Option<usize>,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let bad = || "the zip archive is damaged".to_string();
    if zip.len() < 22 {
        return Err(bad());
    }
    let lowest = zip.len().saturating_sub(22 + 65535);
    let eocd = (lowest..=zip.len() - 22)
        .rev()
        .find(|&i| zip[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or_else(bad)?;
    let count = le16(zip, eocd + 10).ok_or_else(bad)?;
    let mut p = le32(zip, eocd + 16).ok_or_else(bad)?;
    let mut out = Vec::new();
    for _ in 0..count {
        if zip.get(p..p + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            return Err(bad());
        }
        let flags = le16(zip, p + 8).ok_or_else(bad)?;
        let method = le16(zip, p + 10).ok_or_else(bad)?;
        let csize = le32(zip, p + 20).ok_or_else(bad)?;
        let usize_ = le32(zip, p + 24).ok_or_else(bad)?;
        let (nlen, elen, clen) = (
            le16(zip, p + 28).ok_or_else(bad)?,
            le16(zip, p + 30).ok_or_else(bad)?,
            le16(zip, p + 32).ok_or_else(bad)?,
        );
        let local = le32(zip, p + 42).ok_or_else(bad)?;
        let name = String::from_utf8_lossy(zip.get(p + 46..p + 46 + nlen).ok_or_else(bad)?)
            .replace('\\', "/");
        p += 46 + nlen + elen + clen;
        let Some(cap) = want(&name) else { continue };
        if flags & 1 != 0 {
            return Err(format!("{name}: encrypted in the zip"));
        }
        if usize_ > cap {
            return Err(format!("{name}: larger than {cap} bytes"));
        }
        if zip.get(local..local + 4) != Some(&[0x50, 0x4b, 0x03, 0x04]) {
            return Err(bad());
        }
        let start = local
            + 30
            + le16(zip, local + 26).ok_or_else(bad)?
            + le16(zip, local + 28).ok_or_else(bad)?;
        let data = zip.get(start..start + csize).ok_or_else(bad)?;
        let bytes = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, cap)
                .map_err(|e| format!("{name} does not unpack ({:?})", e.status))?,
            m => return Err(format!("{name}: zip method {m} is not read")),
        };
        if bytes.len() != usize_ {
            return Err(format!("{name}: its size is not the zip's"));
        }
        out.push((name, bytes));
    }
    Ok(out)
}

/// A companion APK's name: `axross-android-companion-<...>.apk`, plain.
pub fn companion_apk_name(name: &str) -> bool {
    plain_name(name) && name.starts_with("axross-android-companion-") && name.ends_with(".apk")
}

/// The program and the companion APK of the archive *name* (its folder is
/// the name without `.tar.gz` / `.zip`).
pub fn unpack(name: &str, bytes: &[u8], program: &str) -> Result<Unpacked, String> {
    let (folder, zip) = if let Some(f) = name.strip_suffix(".tar.gz") {
        (f, false)
    } else if let Some(f) = name.strip_suffix(".zip") {
        (f, true)
    } else {
        return Err(format!("{name}: not an archive the update reads"));
    };
    // the archive's part a file is: the program, the APK, or none
    let part = |path: &str| -> Option<bool> {
        let path = path.strip_prefix("./").unwrap_or(path);
        let rest = path.strip_prefix(folder)?.strip_prefix('/')?;
        if rest == program {
            Some(true)
        } else if companion_apk_name(rest) {
            Some(false)
        } else {
            None
        }
    };
    let files: Vec<(String, Vec<u8>)> = if zip {
        let cap = |n: &str| {
            part(n).map(|p| {
                if p {
                    MAX_PROGRAM_BYTES
                } else {
                    crate::companion_get::MAX_APK_BYTES as usize
                }
            })
        };
        zip_files(bytes, &cap)?
    } else {
        let tar = gunzip(bytes, MAX_UNPACKED)?;
        tar_files(&tar)?
            .into_iter()
            .filter(|(n, _)| part(n).is_some())
            .map(|(n, d)| (n, d.to_vec()))
            .collect()
    };
    let mut out = Unpacked {
        program: Vec::new(),
        apk: None,
    };
    for (n, data) in files {
        match part(&n) {
            Some(true) => out.program = data,
            Some(false) => {
                let base = n.rsplit('/').next().unwrap_or(&n).to_string();
                out.apk = Some((base, data));
            }
            None => {}
        }
    }
    if out.program.is_empty() || out.program.len() > MAX_PROGRAM_BYTES {
        return Err(format!("{name} holds no {program}"));
    }
    Ok(out)
}

// --------------------------------------------------------------------------
// Putting it in place
// --------------------------------------------------------------------------

/// The new program in place.
#[derive(Clone, Debug)]
pub struct Installed {
    pub version: SemVer,
    pub exe: PathBuf,
    /// What did not go as it should beside the program (the APK).
    pub note: Option<String>,
}

fn unique() -> String {
    let mut bytes = [0u8; 6];
    if ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes.copy_from_slice(&nanos.to_le_bytes()[..6]);
    }
    format!("{}-{}", std::process::id(), hex(&bytes))
}

// gui-worker: the update's worker only
fn create_new(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

// gui-worker: the update's worker only
/// *bytes* into a new temporary file in *folder*, synced (mode: *like*'s
/// read and run bits, the owner's always; None: 0644), its name ending in
/// *suffix* (".exe": Windows runs a program by that name only).
fn write_temp(
    folder: &Path,
    bytes: &[u8],
    like: Option<&Path>,
    suffix: &str,
) -> Result<PathBuf, String> {
    let path = folder.join(format!("{TEMP_PREFIX}{}{suffix}", unique()));
    let written = create_new(&path).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = fs::remove_file(&path);
        return Err(format!("{}: {e}", folder.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = match like {
            Some(l) => {
                fs::metadata(l)
                    .map(|m| m.permissions().mode() & 0o755)
                    .unwrap_or(0o755)
                    | 0o700
            }
            None => 0o644,
        };
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = like;
    Ok(path)
}

/// The old program's name on Windows while the new one runs.
pub fn old_of(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    target.with_file_name(name)
}

// gui-worker: the update's worker only (and the tests, on any system)
/// Windows' replace: a running program may be renamed, not overwritten -
/// the old one to `<name>.old` (one there before removed), the new one into
/// its place; that failing, the old one back.
pub fn replace_by_renaming(new: &Path, target: &Path) -> std::io::Result<()> {
    let old = old_of(target);
    if fs::symlink_metadata(&old).is_ok_and(|m| m.is_file()) {
        fs::remove_file(&old)?;
    }
    fs::rename(target, &old)?;
    if let Err(e) = fs::rename(new, target) {
        let _ = fs::rename(&old, target);
        return Err(e);
    }
    Ok(())
}

// gui-worker: the update's worker only
/// The new program in place of *target*: one rename (Windows:
/// [`replace_by_renaming`]); the folder synced.
fn replace(new: &Path, target: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        replace_by_renaming(new, target)?;
    } else {
        fs::rename(new, target)?;
    }
    if let Some(folder) = target.parent()
        && let Ok(dir) = File::open(folder)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

// gui-worker: main() before the window
/// At the start: the old program Windows' update left (`<name>.old`), and
/// an update's temporary files an hour old (a crash, a closed window).
/// Only Windows' update makes a `.old`: on other systems one is the user's
/// (a backup copy) and stays (review 9, L3).
pub fn cleanup(exe: &Path) {
    let old = old_of(exe);
    if cfg!(windows) && fs::symlink_metadata(&old).is_ok_and(|m| m.is_file()) {
        let _ = fs::remove_file(&old);
    }
    let Some(folder) = exe.parent() else { return };
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX) {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(3600));
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

// gui-worker: the update's worker only
/// The new program run once: `--version` must name *version* (a release
/// that cannot start here - a raised glibc floor - is never put in place).
pub fn version_test(path: &Path, version: &SemVer) -> Result<(), String> {
    let spawn = || {
        crate::detach::no_window(&mut std::process::Command::new(path))
            .arg("--version")
            .env_remove(crate::detach::MARKER)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
    };
    // (a file just written may be "busy" for a moment: another thread's
    // spawn holds its handle between its fork and exec)
    let mut tries = 0;
    let mut child = loop {
        match spawn() {
            Err(e) if busy(&e) && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            r => break r.map_err(|e| format!("the new program does not run here ({e})"))?,
        }
    };
    let end = std::time::Instant::now() + VERSION_TEST;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the new program did not answer --version".into());
            }
        }
    };
    let mut said = String::new();
    if let Some(out) = child.stdout.take() {
        let _ = out.take(4096).read_to_string(&mut said);
    }
    let want = format!("axross-android-buddy {version}");
    if status.success() && said.trim() == want {
        Ok(())
    } else {
        Err(format!(
            "the new program does not start here ({status}: {:?})",
            buddy_adb::text::clean_line(said.trim(), 80)
        ))
    }
}

/// A program file held for a moment: another thread's spawn between its
/// fork and exec (ETXTBSY); on Windows a virus scanner reading the new
/// file (ERROR_SHARING_VIOLATION).
pub(crate) fn busy(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(libc::ETXTBSY)
    }
    #[cfg(windows)]
    {
        // (ERROR_SHARING_VIOLATION)
        e.raw_os_error() == Some(32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = e;
        false
    }
}

/// The archive's download: no data for this long ends it (and the
/// connection and the answer wait as long at most).
pub const STALL: Duration = Duration::from_secs(30);
/// The slowest rate the archive's overall limit allows for: 32 KiB/s,
/// about 256 kbit/s - a quarter of a 1 Mbit/s link.
pub const SLOWEST_RATE: u64 = 32 << 10;

/// The archive's overall time limit (review 9, L4): the four *stall*s
/// every other request gets, plus its *size* at [`SLOWEST_RATE`] - a 15 MB
/// archive about 10 minutes, the largest allowed ([`MAX_ARCHIVE_BYTES`])
/// a little over 2 hours. A link that stops ends it after one *stall*;
/// Cancel ends it at any time.
pub fn archive_time_limit(stall: Duration, size: u64) -> Duration {
    stall * 4 + Duration::from_secs(size.min(MAX_ARCHIVE_BYTES) / SLOWEST_RATE)
}

/// The progress of a download: bytes done and the total.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
}

// gui-worker: the update's worker only
/// Fetch *offer*'s archive beside the program, check it against the
/// signed SHA-256, unpack it, run the new program once, and put it in place
/// with its companion APK. Before the rename nothing of the program is
/// changed: a failure or *cancel* leaves it as it was (and no temporary
/// file behind).
pub fn install(
    offer: &Offer,
    install: &Install,
    fetch: &dyn Fetch,
    source: &Source,
    progress: &Progress,
    cancel: &AtomicBool,
    test: &dyn Fn(&Path, &SemVer) -> Result<(), String>,
) -> Result<Installed, String> {
    if offer.release.version <= SemVer::current() {
        return Err("not newer than this program".into());
    }
    if let Some(why) = install.why_not().or_else(|| install.unwritable()) {
        return Err(why);
    }
    let folder = install
        .exe
        .parent()
        .ok_or("the program has no folder")?
        .to_path_buf();
    let name = &offer.asset.name;
    // the archive, beside the program; checked as it comes
    progress.total.store(offer.asset.size, Ordering::Relaxed);
    let archive_path = folder.join(format!("{TEMP_PREFIX}{}", unique()));
    let mut temps = Temps(vec![archive_path.clone()]);
    let mut file = create_new(&archive_path).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let got = fetch_into(
        fetch,
        &source.allowed,
        &offer.asset.url,
        offer.asset.size,
        &mut |chunk| {
            context.update(chunk);
            file.write_all(chunk).map_err(|e| e.to_string())?;
            progress
                .done
                .fetch_add(chunk.len() as u64, Ordering::Relaxed);
            Ok(())
        },
        cancel,
    )?;
    drop(file);
    if got != offer.asset.size {
        return Err(format!("{name}: {got} of {} bytes came", offer.asset.size));
    }
    if context.finish().as_ref() != offer.sha256 {
        return Err(format!(
            "{name}: its SHA-256 is not the signed one: nothing was changed"
        ));
    }
    let bytes = fs::read(&archive_path).map_err(|e| e.to_string())?;
    // (the archive itself goes with the other temporary files, at the end)
    // (read back: the file checked is the file unpacked)
    if ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref() != offer.sha256 {
        return Err(format!("{name} changed after it was checked"));
    }
    let unpacked = unpack(name, &bytes, install.program_name())?;
    drop(bytes);
    // (Windows: an .exe, the name it runs - review 9, L5)
    let suffix = if install.os == "windows" { ".exe" } else { "" };
    let program = write_temp(&folder, &unpacked.program, Some(&install.exe), suffix)?;
    temps.0.push(program.clone());
    drop(unpacked.program);
    test(&program, &offer.release.version)?;
    // the companion APK of the archive, in place of the one this
    // program's release put beside it - no other: an APK of another name
    // there is the user's (review 9, L3)
    let mut apk_plan = None;
    if let (Some((apk_name, apk)), Some(dir)) = (&unpacked.apk, install.apk_dir()) {
        let shipped = dir.join(shipped_apk());
        if fs::symlink_metadata(&shipped).is_ok_and(|m| m.is_file()) {
            match write_temp(&dir, apk, None, "") {
                Ok(t) => {
                    temps.0.push(t.clone());
                    apk_plan = Some((t, dir.join(apk_name), shipped));
                }
                Err(e) => log::warn!("update: the companion APK is not replaced: {e}"),
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled: nothing was changed".into());
    }
    // the one step that changes the program
    replace(&program, &install.exe).map_err(|e| {
        format!(
            "{}: {e}: the program was not changed",
            install.exe.display()
        )
    })?;
    temps.remove(&program);
    let mut note = None;
    if let Some((temp, target, shipped)) = apk_plan {
        match fs::rename(&temp, &target) {
            Ok(()) => {
                temps.remove(&temp);
                if shipped != target {
                    let _ = fs::remove_file(&shipped);
                }
            }
            Err(e) => {
                note = Some(format!(
                    "the companion APK beside it was not replaced ({e})"
                ))
            }
        }
    }
    log::info!(
        "update: axross-android-buddy {} put in place",
        offer.release.version
    );
    Ok(Installed {
        version: offer.release.version.clone(),
        exe: install.exe.clone(),
        note,
    })
}

/// The companion APK this program's release put beside it (the one it
/// needs): the one an update replaces.
pub fn shipped_apk() -> String {
    crate::companion_get::apk_name(buddy_companion::setup::NEEDED_RELEASE)
}

/// Temporary files removed when dropped (a failure on the way).
struct Temps(Vec<PathBuf>);

impl Temps {
    fn remove(&mut self, p: &Path) {
        self.0.retain(|t| t != p);
    }
}

impl Drop for Temps {
    // gui-worker: the update's worker only
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

// --------------------------------------------------------------------------
// The restart
// --------------------------------------------------------------------------

static RESTART: OnceLock<PathBuf> = OnceLock::new();

/// "Restart now": the program at *exe* is started once this one's window
/// has closed (main). Called as the window closes (`Window::on_exit`),
/// never before: a close that is taken back arms nothing.
pub fn request_restart(exe: PathBuf) {
    let _ = RESTART.set(exe);
}

pub fn restart_requested() -> Option<&'static PathBuf> {
    RESTART.get()
}

// gui-worker: main() after the window closed
/// The new program with this one's arguments, its standard input, output
/// and error this one's: started from a terminal, it leaves it (or stays
/// with `--foreground`), as any start does (src/detach.rs).
pub fn restart(exe: &Path, args: &[String]) -> std::io::Result<()> {
    // (a window program: Windows opens no console for it either way)
    crate::detach::no_window(&mut std::process::Command::new(exe))
        .args(args)
        .env_remove(crate::detach::MARKER)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_key_is_read() {
        let keys = trusted_keys();
        assert_eq!(keys.len(), 1);
        assert_eq!(
            base64_decode("gOIA5dGJb/Gl/LVXfm3nrIWeMcaLADkBIAe/S9VJMCs=").unwrap(),
            keys[0].to_vec()
        );
        assert_eq!(base64_decode("TWFu").unwrap(), b"Man");
        assert_eq!(base64_decode("TWE=").unwrap(), b"Ma");
        assert_eq!(base64_decode("TQ==").unwrap(), b"M");
        assert!(base64_decode("TQ=").is_none());
        assert!(base64_decode("T!==").is_none());
        assert!(parse_keys("# none\n\nAAAA  short\n").is_empty());
    }

    #[test]
    fn versions_are_strict() {
        assert_eq!(Version::parse("v0.1.2"), Some(Version(0, 1, 2)));
        assert!(Version::parse("0.1.2-rc1").is_none());
        assert!(Version::parse("0.1").is_none());
        assert!(Version::parse("0.1.2.3").is_none());
        assert!(Version(0, 2, 0) > Version(0, 1, 9));
        assert!(Version(1, 0, 0) > Version(0, 99, 99));
        assert!(Version::current() >= Version(0, 1, 1));
    }

    #[test]
    fn a_preview_is_just_below_its_release() {
        let p = Version::of_build("0.2.0-preview.1");
        assert!(p > Version(0, 1, 2), "0.1.2 would be offered: a downgrade");
        assert!(p > Version(0, 1, 999));
        assert!(p < Version(0, 2, 0), "0.2.0 must be offered to its preview");
        assert_eq!(Version::of_build("1.2.3-rc.1"), Version(1, 2, 2));
        assert_eq!(Version::of_build("1.0.0-rc1"), Version(0, 999_999, 999_999));
        assert_eq!(Version::of_build("0.1.2"), Version(0, 1, 2));
        assert_eq!(Version::of_build("0.1.2-"), Version(0, 0, 0));
        assert_eq!(Version::of_build("0.1.2-a b"), Version(0, 0, 0));
        assert_eq!(Version::of_build("nonsense"), Version(0, 0, 0));
        // (releases stay strict: a pre-release tag is never offered)
        assert!(Version::parse("v0.2.0-preview.1").is_none());
    }

    #[test]
    fn the_install_is_told_apart() {
        let d = |os, arch, p: &str| Install::detect(os, arch, Path::new(p), false);
        assert_eq!(
            d("linux", "x86_64", "/opt/buddy/axross-android-buddy").kind,
            Kind::Folder
        );
        assert_eq!(
            d(
                "linux",
                "x86_64",
                "/src/buddy/target/release/axross-android-buddy"
            )
            .kind,
            Kind::Source
        );
        assert_eq!(
            d("linux", "aarch64", "/opt/buddy/axross-android-buddy").kind,
            Kind::Unsupported
        );
        let mac = d(
            "macos",
            "aarch64",
            "/Applications/axross-android-buddy.app/Contents/MacOS/axross-android-buddy",
        );
        assert_eq!(mac.kind, Kind::MacApp);
        assert_eq!(
            mac.apk_dir().unwrap(),
            Path::new("/Applications/axross-android-buddy.app/Contents/Resources")
        );
        assert_eq!(
            mac.asset_name(Version(0, 2, 0)).unwrap(),
            "axross-android-buddy-0.2.0-macos-universal.tar.gz"
        );
        let win = d("windows", "x86_64", "C:/buddy/axross-android-buddy.exe");
        assert_eq!(win.program_name(), "axross-android-buddy.exe");
        assert_eq!(
            win.asset_name(Version(0, 2, 0)).unwrap(),
            "axross-android-buddy-0.2.0-windows-x64.zip"
        );
        let packaged = Install::detect("linux", "x86_64", Path::new("/usr/bin/x"), true);
        assert_eq!(packaged.kind, Kind::Packaged);
        assert!(!packaged.may_check());
        assert!(packaged.why_not().unwrap().contains("package manager"));
    }

    /// A `cargo install` is updated with cargo, never by itself
    /// (docs/RELEASING.md, "Updates of a cargo install").
    #[test]
    fn a_cargo_install_is_updated_with_cargo() {
        // (cargo's bin folder, on every system)
        for (os, arch, exe) in [
            ("linux", "x86_64", "/home/u/.cargo/bin/axross-android-buddy"),
            (
                "macos",
                "aarch64",
                "/Users/u/.cargo/bin/axross-android-buddy",
            ),
            (
                "linux",
                "aarch64",
                "/home/u/.cargo/bin/axross-android-buddy",
            ),
        ] {
            let i = Install::detect(os, arch, Path::new(exe), false);
            assert_eq!(i.kind, Kind::Cargo, "{exe}");
            assert!(i.may_check(), "it may still say a release is out");
            assert!(i.why_not().unwrap().contains("cargo install"));
        }
        // ($CARGO_INSTALL_ROOT/bin, $CARGO_HOME/bin)
        let bins = [PathBuf::from("/opt/rust/bin")];
        assert!(in_cargo_bin(
            Path::new("/opt/rust/bin/axross-android-buddy"),
            &bins
        ));
        assert!(!in_cargo_bin(
            Path::new("/opt/buddy/axross-android-buddy"),
            &bins
        ));
        assert!(!in_cargo_bin(
            Path::new("/home/u/bin/axross-android-buddy"),
            &[]
        ));
        // (built from crates.io or git: wherever the binary is)
        let built = Install::detect_as(
            "linux",
            "x86_64",
            Path::new("/opt/x/axross-android-buddy"),
            false,
            true,
        );
        assert_eq!(built.kind, Kind::Cargo);
        assert!(from_cargo_source(
            "/home/u/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/axross-android-buddy-0.1.1"
        ));
        assert!(from_cargo_source(
            "C:\\Users\\u\\.cargo\\registry\\src\\index.crates.io-1949cf8c6b5b557f\\axross-android-buddy-0.1.1"
        ));
        assert!(from_cargo_source(
            "/home/u/.cargo/git/checkouts/axross-android-buddy-1a2b/3c4d"
        ));
        assert!(!from_cargo_source("/src/axross-android-buddy"));
        // (this test binary: built in the workspace, not from crates.io)
        assert!(!from_cargo_source(env!("CARGO_MANIFEST_DIR")));
        // (a package's marker and a source build still come first)
        assert_eq!(
            Install::detect_as("linux", "x86_64", Path::new("/usr/bin/x"), true, true).kind,
            Kind::Packaged
        );
        assert_eq!(
            Install::detect_as(
                "linux",
                "x86_64",
                Path::new("/src/buddy/target/release/axross-android-buddy"),
                false,
                true
            )
            .kind,
            Kind::Source
        );
    }

    #[test]
    fn the_check_is_due_once_a_day() {
        let day = CHECK_EVERY.as_secs();
        assert!(check_due(None, 1000));
        assert!(!check_due(Some(1000), 1000 + day - 1));
        assert!(check_due(Some(1000), 1000 + day));
        assert!(check_due(Some(5000), 1000));
    }

    #[test]
    fn windows_renames_the_running_program_away() {
        let dir = buddy_fake::scratch::shared(format!("buddy-update-win-{}", unique()));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("axross-android-buddy.exe");
        let new = dir.join("new");
        fs::write(&target, b"old").unwrap();
        fs::write(&new, b"new").unwrap();
        // (an .old of an earlier update is replaced)
        fs::write(old_of(&target), b"older").unwrap();
        replace_by_renaming(&new, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(fs::read(old_of(&target)).unwrap(), b"old");
        assert!(!new.exists());
        // the next start removes it - on Windows, whose update made it;
        // elsewhere a `.old` is the user's and stays (review 9, L3)
        cleanup(&target);
        assert_eq!(old_of(&target).exists(), !cfg!(windows));
        let _ = fs::remove_file(old_of(&target));
        assert_eq!(fs::read(&target).unwrap(), b"new");
        // a new program that is not there: the old one stays in place
        let e = replace_by_renaming(&dir.join("missing"), &target);
        assert!(e.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(!old_of(&target).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_zip_is_read() {
        // a stored zip, made here: one file in a folder (Windows' "\")
        let name = b"pack\\axross-android-buddy.exe";
        let data = b"MZ the program";
        let mut z = Vec::new();
        z.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&[0; 4]); // crc (not read)
        z.extend_from_slice(&(data.len() as u32).to_le_bytes());
        z.extend_from_slice(&(data.len() as u32).to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        z.extend_from_slice(name);
        z.extend_from_slice(data);
        let cd = z.len();
        z.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&[0; 4]);
        z.extend_from_slice(&(data.len() as u32).to_le_bytes());
        z.extend_from_slice(&(data.len() as u32).to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&[0; 12]);
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(name);
        let cd_size = z.len() - cd;
        z.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0, 1, 0, 1, 0]);
        z.extend_from_slice(&(cd_size as u32).to_le_bytes());
        z.extend_from_slice(&(cd as u32).to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        let u = unpack("pack.zip", &z, "axross-android-buddy.exe").unwrap();
        assert_eq!(u.program, data);
        assert!(u.apk.is_none());
        assert!(unpack("pack.zip", &z[..z.len() - 30], "axross-android-buddy.exe").is_err());
        assert!(unpack("other.zip", &z, "axross-android-buddy.exe").is_err());
    }

    #[test]
    fn sums_and_names() {
        let h = "ab".repeat(32);
        let s = parse_sums(&format!("{h}  a.tar.gz\n{h} *b.zip\n")).unwrap();
        assert_eq!(s.len(), 2);
        assert!(parse_sums(&format!("{h}  ../x\n")).is_err());
        assert!(parse_sums(&format!("{h}  a\n{h}  a\n")).is_err());
        assert!(companion_apk_name("axross-android-companion-0.2.0.apk"));
        assert!(!companion_apk_name("evil.apk"));
    }
}
