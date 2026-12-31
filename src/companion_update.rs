//! Companion updates delivered from this computer: the companion app has
//! no internet permission and never updates itself; this program fetches
//! a newer release from the companion's GitHub releases and installs it
//! over ADB.
//!
//! Before, only the APKs whose SHA-256 this program pins were trusted
//! (`buddy_companion::setup::PINNED`): a newer companion could not be
//! installed until a new buddy shipped. Now a companion release publishes
//! `SHA256SUMS` and `SHA256SUMS.sig` - the raw Ed25519 signature of its
//! exact bytes by the companion release key (the companion repository's
//! scripts/sign_release.py, the same scheme as this program's own updater,
//! src/update.rs). This program pins:
//!
//! * the companion release key's public half: security/companion-keys.txt
//!   (compiled in; a release build does not compile while it is empty -
//!   src/lib.rs);
//! * the APK signing certificate's SHA-256 (`setup::CERT_SHA256`).
//!
//! A newer release is taken only when **all** of these hold:
//!
//! * `SHA256SUMS.sig` verifies over `SHA256SUMS` with a pinned key;
//! * `SHA256SUMS`' version line (`# axross-android-companion X.Y.Z`, exactly
//!   one) names the release (its tag `vX.Y.Z`, no pre-release suffix);
//! * the APK (`axross-android-companion-X.Y.Z.apk`) has an entry there and
//!   its SHA-256 is that entry's (and GitHub's digest, where the API gives
//!   one);
//! * the APK's v2/v3 signing certificate is the pinned one
//!   (`buddy_cert::apk::verify`: the signature and the content digests
//!   checked too);
//! * its version is newer than the installed companion's (never a
//!   downgrade; `pm install -r` without `-d`, and an installed version that
//!   cannot be told is no update);
//! * the installed companion is signed with the pinned certificate too
//!   (otherwise Android refuses the update: it must be uninstalled first -
//!   said, never done here).
//!
//! The hash pins stay a trusted set of their own. A verified release is kept
//! in the cache folder (`<cache>/companion/releases/X.Y.Z/`: the APK, the
//! helpers' jars, `SHA256SUMS`, `SHA256SUMS.sig`) and registered with
//! `setup` ([`setup::add_verified`]): a phone with that APK is then a known
//! release, and the helpers' jars it lists are trusted for a phone with that
//! companion ([`jar_listed`]). The cache is never believed as it is: at the
//! start ([`load_cache`], on the first lookup, a worker's) each release's
//! signature is checked again, and the APK's SHA-256 and certificate before
//! it is installed.
//!
//! The network: one unauthenticated request to
//! `api.github.com/repos/c0decave/axross-android-companion/releases`, then
//! the newest release's `SHA256SUMS.sig` and `SHA256SUMS` - and, for an
//! update, its APK and jars - over https to GitHub's hosts only, redirects
//! followed here one by one (src/update.rs's [`update::fetch_into`]), every
//! answer bounded, the environment's proxy as for the companion's download.
//! The automatic check runs at most once a day and only with the user's yes
//! to update checks (`Settings::update_check`); "Check now" asks by hand.
//! The window's side: src/ui/companion_update.rs.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use buddy_adb::{Cancel, Ctl};
use buddy_companion::setup;
use buddy_device::{Cmd, Device, SHORT, packages};
use serde_json::Value;

use crate::companion_get::{self as get, Allowed, Fetch};
use crate::update::{self, Asset, Version};

pub const RELEASES_URL: &str =
    "https://api.github.com/repos/c0decave/axross-android-companion/releases?per_page=20";
pub const DOWNLOAD_PREFIX: &str =
    "https://github.com/c0decave/axross-android-companion/releases/download/";
/// `SHA256SUMS`' version line: this, then `X.Y.Z`.
pub const VERSION_LINE: &str = "# axross-android-companion ";
/// The helpers' jars (`axross-adb-<kind>-X.Y.Z.jar`) a release may carry.
pub const JAR_KINDS: [&str; 4] = ["audio", "mirror", "display", "clipboard"];
/// The largest helper jar taken.
pub const MAX_JAR_BYTES: u64 = 4 << 20;
/// The releases one answer of the API is read for.
const MAX_RELEASES: usize = 30;
const MAX_ASSETS: usize = 100;
/// The releases kept in the cache folder that are read.
const MAX_CACHED: usize = 16;

/// The companion release keys' public halves (compiled in).
const KEYS_FILE: &str = include_str!("../security/companion-keys.txt");

/// The keys a companion release's `SHA256SUMS` may be signed with.
pub fn trusted_keys() -> Vec<[u8; 32]> {
    update::parse_keys(KEYS_FILE)
}

const fn base64_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'+' || c == b'/'
}

/// Whether security/companion-keys.txt holds a key line (43 base64
/// characters and `=` at the start of a line): the release gate, at
/// compile time (src/lib.rs).
pub const fn key_pinned() -> bool {
    has_key_line(KEYS_FILE)
}

/// Whether *text* (a keys file) has a key line: [`key_pinned`]'s test.
pub const fn has_key_line(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    let mut start = true;
    while i < b.len() {
        if start && base64_char(b[i]) {
            let mut n = 0;
            while i + n < b.len() && base64_char(b[i + n]) {
                n += 1;
            }
            let end = i + n;
            if n == 43
                && end < b.len()
                && b[end] == b'='
                && (end + 1 == b.len() || matches!(b[end + 1], b' ' | b'\t' | b'\n' | b'\r'))
            {
                return true;
            }
        }
        start = b[i] == b'\n';
        i += 1;
    }
    false
}

/// The pinned APK signing certificate (`setup::CERT_SHA256`).
pub fn pinned_cert() -> [u8; 32] {
    setup::digest_bytes(setup::CERT_SHA256).unwrap_or([0u8; 32])
}

// --------------------------------------------------------------------------
// Where releases come from
// --------------------------------------------------------------------------

/// GitHub, or a test's local server; the keys and certificate trusted.
#[derive(Clone, Debug)]
pub struct Source {
    pub releases_url: String,
    pub download_prefix: String,
    pub allowed: Allowed,
    pub keys: Vec<[u8; 32]>,
    pub cert: [u8; 32],
}

impl Source {
    /// The companion's GitHub releases, the pinned key and certificate.
    pub fn github() -> Source {
        let mut allowed = Allowed::github();
        allowed.hosts.push(update::API_HOST.into());
        Source {
            releases_url: RELEASES_URL.into(),
            download_prefix: DOWNLOAD_PREFIX.into(),
            allowed,
            keys: trusted_keys(),
            cert: pinned_cert(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

/// The newest release of the API's list (`/releases`): drafts and tags
/// that are no plain `vX.Y.Z` left out (a `-rc` tag is a pre-release; the
/// `prerelease` flag alone is not - early companion releases carry it, and
/// the signature is what is trusted). An asset whose name is not plain or
/// whose address is not the release's own download address is left out.
pub fn parse_releases(body: &[u8], download_prefix: &str) -> Result<Option<Release>, String> {
    let data: Value =
        serde_json::from_slice(body).map_err(|_| "GitHub's answer is not JSON".to_string())?;
    let list = data
        .as_array()
        .ok_or("GitHub's answer is not a list of releases")?;
    let mut best: Option<Release> = None;
    for raw in list.iter().take(MAX_RELEASES) {
        if raw.get("draft").and_then(Value::as_bool) != Some(false) {
            continue;
        }
        let Some(tag) = raw.get("tag_name").and_then(Value::as_str) else {
            continue;
        };
        let Some(version) = Version::parse(tag).filter(|v| tag == format!("v{v}")) else {
            continue;
        };
        if best.as_ref().is_some_and(|b| b.version >= version) {
            continue;
        }
        let mut assets = Vec::new();
        for a in raw
            .get("assets")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .take(MAX_ASSETS)
        {
            let (Some(name), Some(url), Some(size)) = (
                a.get("name").and_then(Value::as_str),
                a.get("browser_download_url").and_then(Value::as_str),
                a.get("size").and_then(Value::as_u64),
            ) else {
                continue;
            };
            if !update::plain_name(name) || url != format!("{download_prefix}{tag}/{name}") {
                continue;
            }
            let digest = a
                .get("digest")
                .and_then(Value::as_str)
                .and_then(|d| d.strip_prefix("sha256:"))
                .map(str::to_ascii_lowercase)
                .and_then(|d| setup::digest_bytes(&d));
            assets.push(Asset {
                name: name.into(),
                url: url.into(),
                size,
                digest,
            });
        }
        best = Some(Release {
            tag: tag.into(),
            version,
            assets,
        });
    }
    Ok(best)
}

// --------------------------------------------------------------------------
// SHA256SUMS
// --------------------------------------------------------------------------

/// A companion release's `SHA256SUMS`: its version line and its files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sums {
    pub version: Version,
    pub files: Vec<(String, [u8; 32])>,
}

impl Sums {
    pub fn digest(&self, name: &str) -> Option<[u8; 32]> {
        self.files.iter().find(|(n, _)| n == name).map(|(_, d)| *d)
    }

    /// The APK's entry.
    pub fn apk(&self) -> Option<[u8; 32]> {
        self.digest(&get::apk_name(&self.version.to_string()))
    }
}

/// `SHA256SUMS`: exactly one version line ([`VERSION_LINE`] `X.Y.Z`), other
/// `#` lines ignored, every other line `<sha256>  <name>` (src/update.rs's
/// rules: plain names, none twice).
pub fn parse_sums(bytes: &[u8]) -> Result<Sums, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "SHA256SUMS is not text".to_string())?;
    let mut version = None;
    let mut body = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix(VERSION_LINE) {
            if version.is_some() {
                return Err("SHA256SUMS has two version lines".into());
            }
            let v = v.trim_end();
            version = Some(
                Version::parse(v)
                    .filter(|p| p.to_string() == v)
                    .ok_or("SHA256SUMS' version line names no version")?,
            );
        } else if !line.starts_with('#') {
            body.push_str(line);
            body.push('\n');
        }
    }
    let files = update::parse_sums(&body)?;
    if files.is_empty() {
        return Err("SHA256SUMS lists no file".into());
    }
    let version = version.ok_or_else(|| {
        format!("SHA256SUMS has no version line (\"{VERSION_LINE}X.Y.Z\"): not trusted")
    })?;
    Ok(Sums { version, files })
}

/// *sums* signed with one of *keys*, its version line *version*: its
/// entries (or why not).
pub fn verify_sums(
    sums: &[u8],
    signature: &[u8],
    keys: &[[u8; 32]],
    version: Version,
) -> Result<Sums, String> {
    if keys.is_empty() {
        return Err(
            "no companion release key is pinned in this build: a newer companion is not trusted"
                .into(),
        );
    }
    update::verify_signature(sums, signature, keys).map_err(|_| {
        format!(
            "the companion {version}'s SHA256SUMS is not signed with the companion release key: not trusted"
        )
    })?;
    let parsed = parse_sums(sums)?;
    if parsed.version != version {
        return Err(format!(
            "the signed SHA256SUMS is the companion {}'s, not {version}'s: not trusted",
            parsed.version
        ));
    }
    Ok(parsed)
}

/// A helper jar's name (`axross-adb-<kind>-X.Y.Z.jar`).
pub fn jar_name(kind: &str, version: &str) -> String {
    format!("axross-adb-{kind}-{version}.jar")
}

// --------------------------------------------------------------------------
// The check and the download
// --------------------------------------------------------------------------

/// The newest companion release, its `SHA256SUMS` signed and naming it.
#[derive(Clone, Debug)]
pub struct Offer {
    pub version: Version,
    pub tag: String,
    pub apk: Asset,
    pub apk_sha256: [u8; 32],
    /// The helpers' jars the release has, with their signed SHA-256.
    pub jars: Vec<(Asset, [u8; 32])>,
    /// `SHA256SUMS` and its signature, as fetched (kept with the release).
    pub sums: Vec<u8>,
    pub sig: Vec<u8>,
    pub parsed: Sums,
}

// gui-worker: the companion update's worker only
/// The newest companion release when it is signed (None: there is none).
/// Whether it is newer than a phone's is the phone's question ([`decide`]).
pub fn check(fetch: &dyn Fetch, source: &Source) -> Result<Option<Offer>, String> {
    if source.keys.is_empty() {
        return Err(
            "no companion release key is pinned in this build: newer companions are not taken from GitHub"
                .into(),
        );
    }
    let body = update::fetch_bytes(
        fetch,
        &source.allowed,
        &source.releases_url,
        update::MAX_API_BYTES,
    )?;
    let Some(release) = parse_releases(&body, &source.download_prefix)? else {
        return Ok(None);
    };
    let v = release.version;
    let (Some(sums_asset), Some(sig_asset)) = (
        release.asset(update::SUMS_NAME),
        release.asset(update::SIG_NAME),
    ) else {
        return Err(format!(
            "the companion {v} is not signed (no {}): not offered",
            update::SIG_NAME
        ));
    };
    let sig = update::fetch_bytes(fetch, &source.allowed, &sig_asset.url, update::SIG_BYTES)?;
    let sums = update::fetch_bytes(
        fetch,
        &source.allowed,
        &sums_asset.url,
        update::MAX_SUMS_BYTES,
    )?;
    let parsed = verify_sums(&sums, &sig, &source.keys, v)?;
    // (its signed sums verified: the release is known from now on, before
    // anything of it is downloaded - a companion installed another way, an
    // APK fetched from GitHub by hand, is then a released build too, once
    // its certificate checks out on the phone: both keys - C-3)
    register_sums(&parsed);
    let name = get::apk_name(&v.to_string());
    let apk_sha256 = parsed
        .digest(&name)
        .ok_or_else(|| format!("the signed SHA256SUMS has no entry for {name}"))?;
    let apk = release
        .asset(&name)
        .ok_or_else(|| format!("the companion {v} has no {name}"))?
        .clone();
    if apk.digest.is_some_and(|d| d != apk_sha256) {
        return Err(format!("GitHub's digest of {name} is not the signed one"));
    }
    // (a withdrawn release - the deny-list - is never offered: L-f)
    let hex: String = apk_sha256.iter().map(|b| format!("{b:02x}")).collect();
    if crate::helper_source::denied(&hex) {
        return Err(format!(
            "the companion {v} is withdrawn (on this program's deny-list): not offered"
        ));
    }
    if apk.size == 0 || apk.size > get::MAX_APK_BYTES {
        return Err(format!("{name} is {} bytes: not taken", apk.size));
    }
    let mut jars = Vec::new();
    for kind in JAR_KINDS {
        let jar = jar_name(kind, &v.to_string());
        if let (Some(d), Some(a)) = (parsed.digest(&jar), release.asset(&jar))
            && a.digest.is_none_or(|g| g == d)
            && a.size > 0
            && a.size <= MAX_JAR_BYTES
        {
            jars.push((a.clone(), d));
        }
    }
    Ok(Some(Offer {
        version: v,
        tag: release.tag,
        apk,
        apk_sha256,
        jars,
        sums,
        sig,
        parsed,
    }))
}

/// The real check, against GitHub.
#[cfg(feature = "net")]
// gui-worker: the companion update's worker only
pub fn check_github() -> Result<Option<Offer>, String> {
    check(
        &get::Web::new(true, std::time::Duration::from_secs(30)),
        &Source::github(),
    )
}

#[cfg(not(feature = "net"))]
pub fn check_github() -> Result<Option<Offer>, String> {
    Err("this build has no network access".into())
}

/// A companion release whose files were checked: the APK's SHA-256 against
/// the signed sums and its certificate against the pin, the jars' SHA-256.
#[derive(Clone, Debug)]
pub struct Verified {
    pub version: Version,
    pub apk: Vec<u8>,
    pub apk_sha256: [u8; 32],
    pub jars: Vec<(String, Vec<u8>)>,
}

/// The APK is the one the signed sums list (*sha256*) and signed with the
/// pinned certificate (*cert*), or why not.
pub fn verify_apk(apk: &[u8], sha256: &[u8; 32], cert: &[u8; 32]) -> Result<(), String> {
    if get::sha256(apk) != *sha256 {
        return Err(
            "the APK's SHA-256 is not the one in the signed SHA256SUMS: not installed".into(),
        );
    }
    let signer = buddy_cert::apk::verify(apk)
        .map_err(|e| format!("the APK's signature: {e}: not installed"))?;
    if signer.cert_sha256 != *cert {
        return Err(format!(
            "the APK is signed with another certificate (SHA-256 {}), not the companion's: not installed",
            update::hex(&signer.cert_sha256)
        ));
    }
    Ok(())
}

// gui-worker: the companion update's worker only
/// The offer's APK and jars fetched and checked; kept in the cache folder
/// (`root`, when given) and registered as a verified release.
pub fn download(
    fetch: &dyn Fetch,
    source: &Source,
    offer: &Offer,
    root: Option<&Path>,
    cancel: &AtomicBool,
) -> Result<Verified, String> {
    let get_all = |a: &Asset, max: u64| -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        update::fetch_into(
            fetch,
            &source.allowed,
            &a.url,
            max,
            &mut |c| {
                out.extend_from_slice(c);
                Ok(())
            },
            cancel,
        )?;
        Ok(out)
    };
    log::info!(
        "companion update: downloading the companion {} from its GitHub release",
        offer.version
    );
    let apk = get_all(&offer.apk, get::MAX_APK_BYTES)?;
    verify_apk(&apk, &offer.apk_sha256, &source.cert)?;
    let mut jars = Vec::new();
    for (a, d) in &offer.jars {
        let jar = get_all(a, MAX_JAR_BYTES)?;
        if get::sha256(&jar) != *d {
            return Err(format!(
                "{}: its SHA-256 is not the one in the signed SHA256SUMS",
                a.name
            ));
        }
        jars.push((a.name.clone(), jar));
    }
    let v = Verified {
        version: offer.version,
        apk_sha256: offer.apk_sha256,
        apk,
        jars,
    };
    if let Some(root) = root
        && let Err(e) = store(root, offer, &v)
    {
        log::warn!("companion update: the release is not kept in the cache folder: {e}");
    }
    register(&offer.parsed);
    log::info!(
        "companion update: the companion {} is verified (signed SHA256SUMS, SHA-256, certificate)",
        offer.version
    );
    Ok(v)
}

/// The verified release made known to `setup` (its APK a known release,
/// its jars trusted for a phone with it).
pub fn register(sums: &Sums) {
    if let Some(apk) = sums.apk() {
        setup::add_verified(&sums.version.to_string(), apk, sums.files.clone());
    }
}

/// A release whose signed sums alone were verified, made known to `setup`:
/// its APK trusted on a phone only once its certificate is checked there
/// (setup::find), its jars by the sums.
pub fn register_sums(sums: &Sums) {
    if let Some(apk) = sums.apk() {
        setup::add_verified_sums(&sums.version.to_string(), apk, sums.files.clone());
    }
}

// --------------------------------------------------------------------------
// The cache folder
// --------------------------------------------------------------------------

/// Where verified releases are kept: `<cache>/companion/releases`.
pub fn releases_dir() -> Option<PathBuf> {
    get::cache_dir().map(|d| d.join("releases"))
}

// gui-worker: the companion update's worker only (store)
fn private_dir(dir: &Path) -> Result<(), String> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir).map_err(|e| format!("the cache folder: {e}"))
}

// gui-worker: the companion update's workers only
/// Part files of [`write_new`] (`.<name>.part-<pid>-<n>`) older than `age`
/// in `dir`, removed: what a quit or a crash left (review 020-robustness
/// I3). Only regular files of that form; how many went.
pub fn sweep_parts(dir: &Path, age: std::time::Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let ours = |n: &str| {
        n.starts_with('.')
            && n.rsplit_once(".part-").is_some_and(|(_, tail)| {
                tail.split_once('-').is_some_and(|(pid, k)| {
                    !pid.is_empty()
                        && !k.is_empty()
                        && pid.bytes().all(|b| b.is_ascii_digit())
                        && k.bytes().all(|b| b.is_ascii_digit())
                })
            })
    };
    let mut gone = 0;
    for e in entries.flatten().take(10_000) {
        let name = e.file_name();
        if !name.to_str().is_some_and(ours) {
            continue;
        }
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        let old = m
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a >= age);
        if m.file_type().is_file() && old && std::fs::remove_file(e.path()).is_ok() {
            gone += 1;
        }
    }
    gone
}

// gui-worker: the companion update's worker only (store)
/// `bytes` to `dir/name`: a part file of its own (`O_EXCL`, 0600), synced,
/// then renamed (the helpers' downloads too: review 020-security I4).
pub(crate) fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let part = dir.join(format!(
        ".{name}.part-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let r = o
        .open(&part)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&part, dir.join(name)));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(format!("{name}: {e}"));
    }
    Ok(())
}

// gui-worker: the companion update's worker only
/// A verified release into `root/X.Y.Z/`: the files first, `SHA256SUMS.sig`
/// and `SHA256SUMS` last (a folder without them is never read).
pub fn store(root: &Path, offer: &Offer, v: &Verified) -> Result<PathBuf, String> {
    let dir = root.join(v.version.to_string());
    private_dir(&dir)?;
    // (an earlier copy's sums out first: never sums beside other files)
    let _ = std::fs::remove_file(dir.join(update::SUMS_NAME));
    write_new(&dir, &offer.apk.name, &v.apk)?;
    for (name, jar) in &v.jars {
        write_new(&dir, name, jar)?;
    }
    write_new(&dir, update::SIG_NAME, &offer.sig)?;
    write_new(&dir, update::SUMS_NAME, &offer.sums)?;
    Ok(dir)
}

/// A release in the cache folder whose signature was checked again.
#[derive(Clone, Debug)]
pub struct Cached {
    pub dir: PathBuf,
    pub sums: Sums,
}

// gui-worker: the companion update's workers only (load_cache, the checks)
/// The releases in *root* whose `SHA256SUMS` is signed with one of *keys*
/// and names the folder's version, newest first. Anything else is left
/// out (and logged).
pub fn read_cache(root: &Path, keys: &[[u8; 32]]) -> Vec<Cached> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten().take(MAX_CACHED * 4) {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(version) = Version::parse(&name).filter(|v| v.to_string() == name) else {
            continue;
        };
        let dir = root.join(&name);
        sweep_parts(&dir, std::time::Duration::from_secs(3600));
        let read = |n: &str, max: usize| {
            crate::settings::read_regular(&dir.join(n), max)
                .ok()
                .flatten()
        };
        let (Some(sums), Some(sig)) = (
            read(update::SUMS_NAME, update::MAX_SUMS_BYTES as usize),
            read(update::SIG_NAME, update::SIG_BYTES as usize),
        ) else {
            continue;
        };
        match verify_sums(&sums, &sig, keys, version) {
            Ok(sums) => out.push(Cached { dir, sums }),
            Err(e) => log::warn!("companion update: a kept release is left out: {e}"),
        }
        if out.len() >= MAX_CACHED {
            break;
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.sums.version));
    out
}

// gui-worker: on setup's first lookup, a worker's (setup::set_loader)
/// The kept releases, checked again, registered with `setup`: by their
/// signed sums (their APKs are not read here - the certificate is checked
/// where one is installed: both keys, C-3).
pub fn load_cache() {
    let keys = trusted_keys();
    if keys.is_empty() {
        return;
    }
    if let Some(root) = releases_dir() {
        for c in read_cache(&root, &keys) {
            register_sums(&c.sums);
        }
    }
}

// gui-worker: the companion update's workers only
/// A kept release's files read and checked again: the APK against the
/// signed sums and the pinned certificate, the jars against the sums (a jar
/// that is missing or wrong is left out).
pub fn load_verified(c: &Cached, cert: &[u8; 32]) -> Result<Verified, String> {
    let v = c.sums.version;
    let name = get::apk_name(&v.to_string());
    let want = c
        .sums
        .digest(&name)
        .ok_or_else(|| format!("the signed SHA256SUMS has no entry for {name}"))?;
    let apk = get::read_apk(&c.dir.join(&name), get::READ_TIMEOUT)?
        .ok_or_else(|| format!("{name} is not kept"))?;
    verify_apk(&apk, &want, cert)?;
    let mut jars = Vec::new();
    for kind in JAR_KINDS {
        let jar = jar_name(kind, &v.to_string());
        if let Some(d) = c.sums.digest(&jar)
            && let Ok(Some(bytes)) = get::read_apk(&c.dir.join(&jar), get::READ_TIMEOUT)
            && get::sha256(&bytes) == d
        {
            jars.push((jar, bytes));
        }
    }
    Ok(Verified {
        version: v,
        apk_sha256: want,
        apk,
        jars,
    })
}

// gui-worker: the companion update's workers only
/// The newest kept release whose files check out (registered with setup).
pub fn newest_cached(root: &Path, keys: &[[u8; 32]], cert: &[u8; 32]) -> Option<Verified> {
    for c in read_cache(root, keys) {
        match load_verified(&c, cert) {
            Ok(v) => {
                register(&c.sums);
                return Some(v);
            }
            Err(e) => log::warn!("companion update: a kept release is not used: {e}"),
        }
    }
    None
}

// --------------------------------------------------------------------------
// The helpers' jars
// --------------------------------------------------------------------------

/// Whether *jar* is the helper *name* that the signed `SHA256SUMS` of the
/// verified companion release *version* - the companion installed on the
/// phone - lists. Beside the helpers' own hash pins: a jar of a companion
/// release newer than this program is taken this way.
pub fn jar_listed(version: &str, name: &str, jar: &[u8]) -> bool {
    setup::verified_file(version, name).is_some_and(|d| d == get::sha256(jar))
}

/// The oldest helper of *kind* taken from a signed companion release: the
/// version this build pins (an older release's jar - say one with a since
/// fixed bug - is never taken beside the pin: review 020-security L4).
pub fn min_helper(kind: &str) -> Option<Version> {
    Version::parse(match kind {
        "audio" => crate::audio::helper::AUDIO_RELEASE,
        "mirror" => crate::fastmode::MIRROR_RELEASE,
        "display" => crate::display::DISPLAY_RELEASE,
        "clipboard" => crate::clipboard::helper::CLIPBOARD_RELEASE,
        _ => return None,
    })
}

/// Whether *jar* is a helper of *kind* (`axross-adb-<kind>-X.Y.Z.jar`)
/// that the signed `SHA256SUMS` of a verified companion release lists as
/// its own (the jar's version is the release's), of a version not older
/// than the helper this build pins ([`min_helper`]): trusted beside the
/// helper's own hash pin (audio::helper, fastmode, display `verify`).
pub fn jar_trusted(kind: &str, jar: &[u8]) -> bool {
    let Some(min) = min_helper(kind) else {
        return false;
    };
    let d = get::sha256(jar);
    let prefix = format!("axross-adb-{kind}-");
    setup::verified().iter().any(|r| {
        !release_denied(r.version)
            && r.files.iter().any(|(n, h)| {
                *h == d
                    && n.strip_prefix(&prefix)
                        .and_then(|v| v.strip_suffix(".jar"))
                        .is_some_and(|v| {
                            v == r.version && Version::parse(v).is_some_and(|v| v >= min)
                        })
            })
    })
}

/// A companion release whose APK is denied (helper_source::DENIED_APKS):
/// its helpers are run neither from the APK nor as its jar (review 0.2.2
/// release, L-1).
pub fn release_denied(version: &str) -> bool {
    use crate::helper_source::denied;
    let hex = |d: &[u8; 32]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
    setup::PINNED
        .iter()
        .any(|(v, d)| *v == version && denied(d))
        || setup::verified()
            .iter()
            .any(|r| r.version == version && denied(&hex(&r.apk)))
}

// gui-worker: the helpers' workers only
/// The helper of *kind* for this phone: the jar of the verified companion
/// release installed on it, from the cache folder, checked against that
/// release's signed `SHA256SUMS` (None: the phone's companion is no
/// verified release, or its jar is not kept - the helper's own pinned jar
/// is then looked for).
pub fn phone_jar(dev: &Device, kind: &str, cancel: &Cancel) -> Option<Vec<u8>> {
    let p = read_phone(dev, false, cancel).ok()??;
    let digest: String = p.sha256.iter().map(|b| format!("{b:02x}")).collect();
    let v = p.version.filter(|_| p.known)?.to_string();
    let jar = jar_for(&digest, || cached_jar(&v, kind).map(|(_, b)| b));
    if jar.is_some() {
        log::info!("{kind} helper: the one of the companion {v} on the phone (signed SHA256SUMS)");
    }
    jar
}

/// The helper jar for a phone whose companion APK has digest *digest*
/// (hex): never for a denied APK (review 0.2.2 release, L-1), else what
/// *kept* gives (its release's kept jar).
pub fn jar_for(digest: &str, kept: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    if crate::helper_source::denied(digest) {
        return None;
    }
    kept()
}

// gui-worker: the helpers' workers only
/// The helper of *kind* (`audio`, `mirror`, `display`) of the verified
/// companion release *version*, from the cache folder, checked against its
/// signed `SHA256SUMS` (None: not kept, or not it).
pub fn cached_jar(version: &str, kind: &str) -> Option<(String, Vec<u8>)> {
    if release_denied(version) {
        return None;
    }
    let name = jar_name(kind, version);
    let path = releases_dir()?.join(version).join(&name);
    let bytes = get::read_apk(&path, get::READ_TIMEOUT).ok()??;
    (bytes.len() as u64 <= MAX_JAR_BYTES && jar_listed(version, &name, &bytes))
        .then_some((name, bytes))
}

// --------------------------------------------------------------------------
// The phone
// --------------------------------------------------------------------------

/// The companion (release package) on a phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnPhone {
    pub sha256: [u8; 32],
    /// Its version: by its digest (a pinned or verified release), else as
    /// the phone says (`versionName`); None when neither tells.
    pub version: Option<Version>,
    /// The version is a known release's (by the digest).
    pub known: bool,
    /// Its signing certificate's SHA-256, when the APK was read (or why it
    /// could not be).
    pub cert: Option<Result<[u8; 32], String>>,
}

/// What a phone's companion and a newer release make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Update {
        from: Version,
        to: Version,
    },
    /// The phone has this release or a newer one.
    UpToDate(Version),
    NotInstalled,
    /// No update: why (the version not known, the certificate not read).
    Refused(String),
    /// Signed with another certificate: only a reinstall (uninstall, then
    /// install) gets the release on - never done here.
    Reinstall(String),
}

impl Decision {
    /// The window's words.
    pub fn text(&self) -> String {
        match self {
            Decision::Update { from, to } => format!("Update available: {from} → {to}"),
            Decision::UpToDate(v) => format!("up to date ({v})"),
            Decision::NotInstalled => "the companion is not installed".into(),
            Decision::Refused(why) | Decision::Reinstall(why) => why.clone(),
        }
    }
}

/// The phone's companion against release *to* (*cert*: the pinned
/// certificate). Never a downgrade, never over another certificate.
pub fn decide(phone: Option<&OnPhone>, to: Version, cert: &[u8; 32]) -> Decision {
    let Some(p) = phone else {
        return Decision::NotInstalled;
    };
    let Some(from) = p.version else {
        return Decision::Refused(
            "the installed companion's version is not known: no update (install it again from the Companion pane)".into(),
        );
    };
    if from >= to {
        return Decision::UpToDate(from);
    }
    match &p.cert {
        Some(Ok(c)) if c != cert => Decision::Reinstall(format!(
            "the companion on the phone is signed with another certificate (SHA-256 {}): Android takes no update over it. Uninstall it on the phone, then install the companion {to}",
            update::hex(c)
        )),
        Some(Err(e)) => Decision::Refused(format!(
            "the installed companion's certificate could not be read ({e}): no update"
        )),
        _ => Decision::Update { from, to },
    }
}

/// A writer that refuses more than `max` bytes.
struct Capped {
    buf: Vec<u8>,
    max: usize,
}

impl std::io::Write for Capped {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if self.buf.len() + b.len() > self.max {
            return Err(std::io::Error::other("the APK is larger than allowed"));
        }
        self.buf.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// gui-worker: the companion update's workers only
/// A phone file's bytes (sync), at most `max`.
pub(crate) fn pull(
    dev: &Device,
    path: &[u8],
    max: usize,
    cancel: &Cancel,
) -> Result<Vec<u8>, String> {
    pull_within(dev, path, max, cancel, None)
}

// gui-worker: the companion update's workers, the certificate check's
/// [`pull`], done within *within* at most (None: no deadline - only the
/// stall limit).
pub(crate) fn pull_within(
    dev: &Device,
    path: &[u8],
    max: usize,
    cancel: &Cancel,
    within: Option<std::time::Duration>,
) -> Result<Vec<u8>, String> {
    let mut ctl = Ctl::stall(buddy_device::files::STALL).with_cancel(cancel);
    if let Some(w) = within {
        let d = std::time::Instant::now() + w;
        ctl.deadline = Some(ctl.deadline.map_or(d, |e| e.min(d)));
    }
    let mut s = buddy_adb::sync::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)
        .map_err(|e| e.to_string())?;
    let mut out = Capped {
        buf: Vec::new(),
        max,
    };
    let r = s.recv(path, &mut out, &mut |_| {});
    s.quit();
    r.map_err(|e| e.to_string())?;
    Ok(out.buf)
}

// gui-worker: the companion update's workers only
/// The release package's companion on the phone (None: not installed); its
/// APK read and its certificate checked when *with_cert*.
pub fn read_phone(
    dev: &Device,
    with_cert: bool,
    cancel: &Cancel,
) -> Result<Option<OnPhone>, String> {
    // (`pm path` of a package that is not there: status 1, no line - as
    // setup::find reads it)
    let out = dev
        .run(
            &Cmd::new("pm")
                .lit("path")
                .arg(setup::PACKAGE)
                .map_err(|e| e.to_string())?,
            &Ctl::timeout(SHORT).with_cancel(cancel),
        )
        .map_err(|e| e.to_string())?;
    let Some(base) = out
        .stdout
        .split(|&c| c == b'\n')
        .filter_map(|l| l.strip_prefix(b"package:"))
        .map(|p| p.strip_suffix(b"\r").unwrap_or(p))
        .find(|p| p.starts_with(b"/") && p.ends_with(b"/base.apk"))
        .map(<[u8]>::to_vec)
    else {
        return Ok(None);
    };
    let base = &base;
    let (sha256, cert) = if with_cert {
        let bytes = pull(dev, base, get::MAX_APK_BYTES as usize, cancel)?;
        let cert = buddy_cert::apk::verify(&bytes).map(|s| s.cert_sha256);
        (get::sha256(&bytes), Some(cert))
    } else {
        let out = dev
            .run_ok(
                &Cmd::new("sha256sum")
                    .lit("--")
                    .path(base)
                    .map_err(|e| e.to_string())?,
                &Ctl::timeout(std::time::Duration::from_secs(30)).with_cancel(cancel),
            )
            .map_err(|e| e.to_string())?;
        let text = out.stdout_text();
        let hex = text
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        (
            setup::digest_bytes(&hex).ok_or("sha256sum gave no digest")?,
            None,
        )
    };
    let hex = update::hex(&sha256);
    let (version, known) = match setup::release_of(&hex) {
        Some(v) => (Version::parse(v), true),
        None => {
            let d = packages::details(dev, setup::PACKAGE).map_err(|e| e.to_string())?;
            (Version::parse(d.version_name.trim()), false)
        }
    };
    Ok(Some(OnPhone {
        sha256,
        version,
        known,
        cert,
    }))
}

/// Said where the companion would be removed over its own encrypted
/// connection.
pub const UNINSTALL_OVER_RELAY: &str = "The encrypted connection runs through the companion itself: it cannot be removed over it. Next: use a cable, or remove it on the phone (Settings, Apps).";

/// How long an install waits for the encrypted connection to come back.
const BACK_AGAIN: std::time::Duration = std::time::Duration::from_secs(90);

/// Whether `dev` is the encrypted connection, which the companion carries:
/// replacing the companion cuts it.
pub fn over_own_relay(dev: &Device) -> bool {
    buddy_adb::gate::relay(&dev.t.serial).is_some_and(|r| r != buddy_adb::gate::Relay::Carrier)
}

// gui-worker: the companion's install workers only
/// After an install over the companion's own encrypted connection: Android
/// stops the app it replaces, and the answer is usually lost with it. Waits
/// for the connection to come back and returns it, once the phone's
/// companion is the APK that was sent.
pub fn back_again(dev: &Device, want: &[u8; 32], cancel: &Cancel) -> Result<Device, String> {
    let until = std::time::Instant::now() + BACK_AGAIN;
    let mut seen = None;
    while std::time::Instant::now() < until && !cancel.is_cancelled() {
        std::thread::sleep(std::time::Duration::from_millis(500)); // gui-ok: an install's worker
        if buddy_adb::gate::relay(&dev.t.serial) != Some(buddy_adb::gate::Relay::Sealed) {
            continue;
        }
        let ctl = Ctl::timeout(SHORT).with_cancel(cancel);
        let Some(e) = dev.adb.devices(&ctl).ok().and_then(|l| {
            l.into_iter()
                .find(|e| e.serial == dev.t.serial && e.state.usable())
        }) else {
            continue;
        };
        let t = buddy_adb::Transport {
            serial: e.serial,
            transport_id: e.transport_id,
        };
        let Ok(again) = Device::open(&dev.adb, &t, &ctl) else {
            continue;
        };
        match read_phone(&again, false, cancel) {
            Ok(Some(p)) if p.sha256 == *want => return Ok(again),
            Ok(p) => seen = Some(p.and_then(|p| p.version)),
            Err(e) => log::debug!("companion: not read yet: {e}"),
        }
    }
    Err(match seen {
        Some(v) => format!(
            "the install over the encrypted connection did not take: the companion is still {}. Next: try it again, or use a cable",
            v.map(|v| v.to_string()).unwrap_or_else(|| "the build it was".into())
        ),
        None => "the install restarts the companion and with it the encrypted connection, which did not come back: what is installed is not confirmed. Next: once it is up again press Check now, or look on the phone".into(),
    })
}

/// The install's bytes sent; over the companion's own connection the answer
/// is the phone's state once that connection is back. The device to read it
/// from.
pub fn send_apk(
    dev: &Device,
    apk: &[u8],
    opts: packages::InstallOptions,
    cancel: &Cancel,
) -> Result<Device, String> {
    let relayed = over_own_relay(dev);
    let sent = packages::install_bytes(dev, apk, opts, cancel, &mut |_, _| {});
    if !relayed {
        return sent.map(|()| dev.clone()).map_err(|e| e.to_string());
    }
    // (a refusal by the package manager comes back as usual)
    if let Err(e @ buddy_adb::AdbError::Fail(_)) = &sent
        && e.to_string().contains("Failure")
    {
        return Err(e.to_string());
    }
    back_again(dev, &get::sha256(apk), cancel)
}

// gui-worker: the companion update's workers only
/// Installs verified release *v* over the phone's companion: the phone read
/// again (its version, its APK's certificate), [`decide`] - only an update
/// goes on - the APK checked once more, then `pm install -r` (never `-d`)
/// of those very bytes.
pub fn install(
    dev: &Device,
    v: &Verified,
    cert: &[u8; 32],
    cancel: &Cancel,
) -> Result<String, String> {
    let phone = read_phone(dev, true, cancel)?;
    let (from, to) = match decide(phone.as_ref(), v.version, cert) {
        Decision::Update { from, to } => (from, to),
        other => return Err(other.text()),
    };
    verify_apk(&v.apk, &v.apk_sha256, cert)?;
    let opts = packages::InstallOptions {
        replace: true,
        downgrade: false,
        grant: false,
    };
    let dev = &send_apk(dev, &v.apk, opts, cancel)?;
    // (what the phone has now, read back: "Success" alone is not taken as
    // the update - the words name the version that is installed)
    match read_phone(dev, false, cancel)? {
        Some(p) if p.sha256 == v.apk_sha256 => {
            verify_installed(dev, &v.apk_sha256, cert, cancel)?;
            log::info!("companion update: {from} → {to} installed");
            Ok(format!("the companion is updated from {from} to {to}"))
        }
        Some(p) => Err(format!(
            "the phone answered the install, but its companion is still {}, not {to}",
            p.version
                .map(|v| v.to_string())
                .unwrap_or_else(|| "a build that is not known".into())
        )),
        None => Err(format!(
            "the phone answered the install, but no companion is installed now ({to} was installed)"
        )),
    }
}

/// After an install: the companion now on the phone is signed with the
/// pinned certificate `cert` and is the APK that was sent (`want`), or why
/// not (review net-9 R9-3, R9-4). The words name the next step: a companion
/// signed by anyone else is not used - it is removed on the phone and put
/// there again from a source that can be trusted. (Checked on the phone's
/// own APK, read back; over a link that is not encrypted the answer itself
/// could be forged, which is why such an install asks first -
/// [`crate::linkgate::INSTALL_REFUSED`].)
pub fn verify_installed(
    dev: &Device,
    want: &[u8; 32],
    cert: &[u8; 32],
    cancel: &Cancel,
) -> Result<(), String> {
    let next = "Next: uninstall the companion on the phone (Settings, Apps), then install it again by cable or from F-Droid or the GitHub release, and pair it here";
    let Some(p) = read_phone(dev, true, cancel)? else {
        // (a stand-in release of a debug build's test is no package a phone
        // lists: only there is "nothing to read back" let go)
        if get::test_pin_active() {
            return Ok(());
        }
        return Err(format!(
            "the phone answered the install, but no companion is installed now. {next}"
        ));
    };
    if p.sha256 != *want {
        return Err(format!(
            "the phone answered the install, but the companion on it is not the APK that was sent (SHA-256 {}). {next}",
            update::hex(&p.sha256)
        ));
    }
    match p.cert {
        Some(Ok(c)) if c == *cert => Ok(()),
        Some(Ok(c)) => Err(format!(
            "the companion on the phone is signed with another certificate (SHA-256 {}), not the companion's pinned one: it is not used. {next}",
            update::hex(&c)
        )),
        // (a stand-in release of a debug build's test: not an APK at all)
        Some(Err(_)) if get::test_pin_active() => Ok(()),
        Some(Err(e)) => Err(format!(
            "the companion's signing certificate could not be read on the phone ({e}): it is not used. {next}"
        )),
        None => Err(format!("the certificate was not read. {next}")),
    }
}

/// Whether the release this program carries (`carried`: the bundled APK,
/// or the one downloaded by its pin) may go over the phone's companion: never
/// over a newer one - a verified release from the companion's GitHub
/// releases ([`install`]) or any other - since that is a downgrade (Android
/// refuses it without `-d`, and an older companion is never put back here).
/// None: it may; else the words.
pub fn carried_refused(phone: Option<&OnPhone>, carried: Version) -> Option<String> {
    let v = phone?.version.filter(|v| *v > carried)?;
    Some(format!(
        "the companion {v} on the phone is newer than the {carried} this program carries: it is kept (updates come from \"Companion updates\")"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (review 020-security L4) a helper jar from a signed companion
    /// release is taken only as that release's own jar, and only when it is
    /// not older than the helper this build pins.
    #[test]
    fn only_a_current_releases_own_jar_is_trusted() {
        let (old, new, relisted) = (
            b"PK old helper".as_slice(),
            b"PK new helper".as_slice(),
            b"PK an older jar listed again".as_slice(),
        );
        setup::add_verified(
            "0.2.97",
            [7; 32],
            vec![("axross-adb-audio-0.2.97.jar".into(), get::sha256(old))],
        );
        setup::add_verified(
            "0.5.97",
            [8; 32],
            vec![
                ("axross-adb-audio-0.5.97.jar".into(), get::sha256(new)),
                ("axross-adb-audio-0.2.96.jar".into(), get::sha256(relisted)),
            ],
        );
        assert!(!jar_trusted("audio", old), "older than the pinned helper");
        assert!(jar_trusted("audio", new));
        assert!(!jar_trusted("mirror", new), "another helper's name");
        assert!(
            !jar_trusted("audio", relisted),
            "not the release's own version"
        );
        assert!(!jar_trusted("nothing", new));
    }

    /// Review 0.2.2 release, L-1: a release whose APK is denied has its
    /// jars refused too - the helper code of a denied release is never
    /// run, from the APK or as its jar.
    #[test]
    fn a_denied_releases_jar_is_not_trusted() {
        let jar = b"PK\x03\x04 the helper of a release whose APK is denied";
        let apk = [0x5d_u8; 32];
        setup::add_verified(
            "0.5.96",
            apk,
            vec![
                ("axross-android-companion-0.5.96.apk".into(), apk),
                ("axross-adb-audio-0.5.96.jar".into(), get::sha256(jar)),
            ],
        );
        assert!(jar_trusted("audio", jar), "the release's own jar");
        assert!(!release_denied("0.5.96"));
        let hex: String = apk.iter().map(|b| format!("{b:02x}")).collect();
        let _deny = DENY_ENV.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: this digest is this test's alone (no other reads it)
        unsafe { std::env::set_var("BUDDY_HELPER_APK_TEST_DENY", &hex) };
        assert!(release_denied("0.5.96"));
        assert!(!jar_trusted("audio", jar), "a denied release's jar");
        assert!(cached_jar("0.5.96", "audio").is_none());
        unsafe { std::env::remove_var("BUDDY_HELPER_APK_TEST_DENY") };
    }

    /// One test at a time sets `BUDDY_HELPER_APK_TEST_DENY`.
    static DENY_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// (review 0.2.2 confirmation, M10) the phone's own APK digest is
    /// checked against the deny-list before any kept jar is taken for it.
    #[test]
    fn a_denied_phone_apk_gets_no_jar() {
        let jar = || Some(b"PK\x03\x04 kept".to_vec());
        let hex: String = [0x6e_u8; 32].iter().map(|b| format!("{b:02x}")).collect();
        let _deny = DENY_ENV.lock().unwrap_or_else(|e| e.into_inner());
        assert!(jar_for(&hex, jar).is_some(), "not denied: the kept jar");
        // SAFETY: this digest is this test's alone (no other reads it)
        unsafe { std::env::set_var("BUDDY_HELPER_APK_TEST_DENY", &hex) };
        let got = jar_for(&hex, jar);
        unsafe { std::env::remove_var("BUDDY_HELPER_APK_TEST_DENY") };
        assert!(got.is_none(), "a denied APK's phone gets no jar");
    }

    /// (review 020-robustness I3) a quit mid-write leaves a part file: the
    /// next read of the cache removes it when old, and nothing else.
    #[test]
    fn old_part_files_are_swept() {
        let d = buddy_fake::scratch::shared(format!("buddy-cuparts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for n in [
            ".app.apk.part-123-0",
            ".SHA256SUMS.part-9-17",
            ".x.part-abc-1",
            "app.apk",
        ] {
            std::fs::write(d.join(n), b"x").unwrap();
        }
        assert_eq!(sweep_parts(&d, std::time::Duration::from_secs(3600)), 0);
        assert_eq!(sweep_parts(&d, std::time::Duration::ZERO), 2);
        assert!(d.join(".x.part-abc-1").exists() && d.join("app.apk").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_keys_file_is_the_placeholder_or_a_key() {
        // (the release gate reads the same file: a key, or none at all)
        assert_eq!(key_pinned(), !trusted_keys().is_empty());
        assert_eq!(
            pinned_cert(),
            setup::digest_bytes(setup::CERT_SHA256).unwrap()
        );
        assert_ne!(pinned_cert(), [0u8; 32]);
    }

    #[test]
    fn the_gate_finds_a_key_line_only() {
        let key = "gOIA5dGJb/Gl/LVXfm3nrIWeMcaLADkBIAe/S9VJMCs=";
        assert!(has_key_line(&format!(
            "# c\n{key}  companion-release-signing\n"
        )));
        assert!(has_key_line(key));
        assert_eq!(update::parse_keys(key).len(), 1);
        for no in [
            "",
            "# only comments\n#\n",
            &format!("# {key}\n"),
            &format!(" x{key}\n"),
            "AAAA  short\n",
            &format!("{key}x\n"),
        ] {
            assert!(!has_key_line(no), "{no:?}");
        }
    }

    #[test]
    fn sums_need_one_version_line() {
        let entry = format!("{}  axross-android-companion-0.3.1.apk\n", "a".repeat(64));
        let ok = parse_sums(format!("{VERSION_LINE}0.3.1\n{entry}").as_bytes()).unwrap();
        assert_eq!(ok.version, Version(0, 3, 1));
        assert!(ok.apk().is_some());
        // another comment is ignored; the line may come anywhere
        assert!(
            parse_sums(format!("# made by CI\n{entry}{VERSION_LINE}0.3.1\n").as_bytes()).is_ok()
        );
        for bad in [
            entry.clone(),
            format!("{VERSION_LINE}0.3.1\n{VERSION_LINE}0.3.1\n{entry}"),
            format!("{VERSION_LINE}v0.3.1\n{entry}"),
            format!("{VERSION_LINE}0.3\n{entry}"),
            format!("{VERSION_LINE}0.3.1-rc1\n{entry}"),
            format!("{VERSION_LINE}0.3.1\n"),
            format!("{VERSION_LINE}0.3.1\nnot a line\n"),
        ] {
            assert!(parse_sums(bad.as_bytes()).is_err(), "{bad:?}");
        }
    }

    fn phone(version: Option<Version>, cert: Option<Result<[u8; 32], String>>) -> OnPhone {
        OnPhone {
            sha256: [1; 32],
            version,
            known: true,
            cert,
        }
    }

    #[test]
    fn decide_never_downgrades_and_never_over_another_certificate() {
        let pin = [7u8; 32];
        let to = Version(0, 3, 1);
        assert_eq!(decide(None, to, &pin), Decision::NotInstalled);
        assert_eq!(
            decide(Some(&phone(Some(Version(0, 2, 1)), None)), to, &pin),
            Decision::Update {
                from: Version(0, 2, 1),
                to
            }
        );
        assert_eq!(
            decide(
                Some(&phone(Some(Version(0, 2, 1)), Some(Ok(pin)))),
                to,
                &pin
            ),
            Decision::Update {
                from: Version(0, 2, 1),
                to
            }
        );
        for same_or_newer in [Version(0, 3, 1), Version(0, 4, 0)] {
            assert_eq!(
                decide(Some(&phone(Some(same_or_newer), Some(Ok(pin)))), to, &pin),
                Decision::UpToDate(same_or_newer)
            );
        }
        assert!(matches!(
            decide(Some(&phone(None, Some(Ok(pin)))), to, &pin),
            Decision::Refused(_)
        ));
        let other = decide(
            Some(&phone(Some(Version(0, 2, 1)), Some(Ok([9; 32])))),
            to,
            &pin,
        );
        assert!(
            matches!(&other, Decision::Reinstall(t) if t.contains("Uninstall")),
            "{other:?}"
        );
        assert!(matches!(
            decide(
                Some(&phone(Some(Version(0, 2, 1)), Some(Err("x".into())))),
                to,
                &pin
            ),
            Decision::Refused(_)
        ));
    }

    /// The carried release goes over an older or the same companion, or
    /// none - never over a newer one (a verified release an update put on).
    #[test]
    fn the_carried_release_never_goes_over_a_newer_companion() {
        let carried = Version(0, 4, 0);
        assert_eq!(carried_refused(None, carried), None);
        for same_or_older in [Version(0, 4, 0), Version(0, 3, 1)] {
            let p = phone(Some(same_or_older), None);
            assert_eq!(carried_refused(Some(&p), carried), None);
        }
        // a version that can't be told: Android's own check decides
        assert_eq!(carried_refused(Some(&phone(None, None)), carried), None);
        let e = carried_refused(Some(&phone(Some(Version(0, 4, 1)), None)), carried).unwrap();
        assert!(e.contains("0.4.1") && e.contains("is kept"), "{e}");
    }

    #[test]
    fn the_newest_plain_release_is_taken() {
        let p = "https://example.test/d/";
        let rel = |tag: &str, draft: bool, pre: bool| {
            serde_json::json!({
                "tag_name": tag, "draft": draft, "prerelease": pre,
                "assets": [
                    {"name": "SHA256SUMS", "size": 10,
                     "browser_download_url": format!("{p}{tag}/SHA256SUMS")},
                    {"name": "evil", "size": 10,
                     "browser_download_url": "https://elsewhere.test/evil"},
                ]
            })
        };
        let body = serde_json::json!([
            rel("v0.2.1", false, true),
            rel("v0.4.0", true, false),
            rel("v0.3.1", false, false),
            rel("v0.5.0-rc1", false, true),
            rel("0.6.0", false, false),
        ]);
        let r = parse_releases(body.to_string().as_bytes(), p)
            .unwrap()
            .unwrap();
        assert_eq!(r.version, Version(0, 3, 1));
        assert_eq!(r.assets.len(), 1, "an asset elsewhere is left out");
        assert!(
            parse_releases(b"[]", p).unwrap().is_none()
                && parse_releases(b"{}", p).is_err()
                && parse_releases(b"no", p).is_err()
        );
        // the pre-release flag alone does not hide a plain tag
        let only = serde_json::json!([rel("v0.2.1", false, true)]);
        assert_eq!(
            parse_releases(only.to_string().as_bytes(), p)
                .unwrap()
                .unwrap()
                .version,
            Version(0, 2, 1)
        );
    }
}
