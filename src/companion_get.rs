//! The companion app for a phone that does not have it (or an older one):
//! the APK the release archive carries beside the program, or - on an
//! explicit click, never on its own - downloaded from the companion's
//! GitHub release at its tag (never "latest"). Either way its SHA-256 must
//! be the one pinned for that release (`buddy_companion::setup::PINNED`)
//! before anything touches the phone: an APK that is not is never
//! installed, and there is no "install anyway".
//!
//! The downloads are the program's only network access, each on an
//! explicit click: https to github.com and GitHub's download hosts (the
//! companion, the fast mode's helper) and to ciscobinary.openh264.org
//! (Cisco's OpenH264, crate::openh264_get) - each download to its own
//! hosts only (redirects are followed here, one by one, to those hosts
//! only), a size cap and time-outs, nothing sent but the request. Without
//! the default feature `net` the program has no network code at all; the
//! bundled APK and helper cover offline use (H.264 then needs none).

use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(feature = "net")]
use std::time::Duration;

use buddy_companion::setup::{NEEDED_RELEASE, PINNED};

pub const REPOSITORY: &str = "c0decave/axross-android-companion";
/// An APK larger than this is not the companion.
pub const MAX_APK_BYTES: u64 = 64 << 20;
pub const MAX_REDIRECTS: usize = 5;
/// The hosts a request or a redirect may reach (https only).
pub const ALLOWED_HOSTS: [&str; 3] = [
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];

/// The APK's file name for a release ("axross-android-companion-0.2.0.apk").
pub fn apk_name(version: &str) -> String {
    format!("axross-android-companion-{version}.apk")
}

/// The release's download address, by its tag.
pub fn download_url(version: &str) -> String {
    format!(
        "https://github.com/{REPOSITORY}/releases/download/v{version}/{}",
        apk_name(version)
    )
}

/// Requests made by [`Web`] in this process (the tests: none without the
/// click).
pub static REQUESTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The host Cisco's OpenH264 binaries come from (https; that download's
/// only host).
pub const CISCO_HOSTS: [&str; 1] = [buddy_media::openh264::HOST];

/// The tests' stand-in APK: `BUDDY_COMPANION_TEST_PIN` (a SHA-256 in hex)
/// replaces the pin - in a debug build only; a release build ignores it
/// (as `setup::test_unpinned`).
fn test_pin() -> Option<[u8; 32]> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("BUDDY_COMPANION_TEST_PIN")
        .ok()
        .and_then(|h| buddy_companion::setup::digest_bytes(&h))
}

/// The SHA-256 pinned for a release.
pub fn pinned(version: &str) -> Option<[u8; 32]> {
    if let Some(p) = test_pin() {
        return Some(p);
    }
    PINNED
        .iter()
        .find(|(v, _)| *v == version)
        .and_then(|(_, h)| buddy_companion::setup::digest_bytes(h))
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let d = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// The bytes are the pinned release `version`, or why not.
pub fn verify(bytes: &[u8], version: &str) -> Result<(), String> {
    let want = pinned(version).ok_or_else(|| format!("no SHA-256 pinned for {version}"))?;
    let have = sha256(bytes);
    if have == want {
        Ok(())
    } else {
        let hex: String = have.iter().map(|b| format!("{b:02x}")).collect();
        Err(format!(
            "this APK is not the companion {version} release (its SHA-256 is {hex}): it is not installed"
        ))
    }
}

/// Where a bundled APK may be: `BUDDY_COMPANION_APK_DIR`; beside the
/// program; Linux also `../share/axross-android-buddy/` (a package's
/// layout); macOS `../Resources/` (inside the .app).
pub fn bundle_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = std::env::var_os("BUDDY_COMPANION_APK_DIR") {
        out.push(PathBuf::from(d));
        return out;
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        out.push(dir.clone());
        if cfg!(target_os = "macos") {
            out.push(dir.join("..").join("Resources"));
        } else if cfg!(unix) {
            out.push(dir.join("..").join("share").join("axross-android-buddy"));
        }
    }
    out
}

/// The bundled APK of the needed release, checked against its pin (None:
/// none there, or one that is not that release).
// gui-worker: read on a worker (ops::companion_bundle)
pub fn bundled() -> Option<PathBuf> {
    for d in bundle_dirs() {
        let p = d.join(apk_name(NEEDED_RELEASE));
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        if meta.len() > MAX_APK_BYTES {
            log::warn!("companion: the bundled APK is too large to be the release");
            continue;
        }
        match std::fs::read(&p) {
            Ok(b) if verify(&b, NEEDED_RELEASE).is_ok() => return Some(p),
            Ok(_) => {
                log::warn!("companion: a bundled APK that is not the pinned release, left alone")
            }
            Err(e) => log::warn!("companion: the bundled APK could not be read: {e}"),
        }
    }
    None
}

/// Where downloads are kept.
pub fn cache_dir() -> PathBuf {
    std::env::var_os("BUDDY_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("axross-android-buddy")
        .join("companion")
}

/// One answer of a server.
pub struct Reply {
    pub status: u16,
    pub location: Option<String>,
    pub length: Option<u64>,
    pub body: Box<dyn Read + Send>,
}

/// What makes one request (the real one: [`Web`]; tests a local server).
pub trait Fetch {
    fn get(&self, url: &str) -> Result<Reply, String>;
}

/// The addresses a fetch may reach.
#[derive(Clone, Debug)]
pub struct Allowed {
    /// "https" (the program); a test's local server: "http".
    pub scheme: &'static str,
    /// host or host:port
    pub hosts: Vec<String>,
}

impl Allowed {
    pub fn github() -> Allowed {
        Allowed {
            scheme: "https",
            hosts: ALLOWED_HOSTS.iter().map(|h| (*h).to_owned()).collect(),
        }
    }

    /// The host of `url` when it may be asked.
    pub fn check<'a>(&self, url: &'a str) -> Result<&'a str, String> {
        let rest = url
            .strip_prefix(self.scheme)
            .and_then(|r| r.strip_prefix("://"))
            .ok_or_else(|| format!("not an {} address", self.scheme))?;
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.contains('@') {
            return Err("an address with a user name".into());
        }
        let host = if self.scheme == "https" {
            match authority.rsplit_once(':') {
                Some((h, "443")) => h,
                Some(_) => return Err("an address with a port".into()),
                None => authority,
            }
        } else {
            authority
        };
        if self.hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
            Ok(host)
        } else {
            Err(format!(
                "{} is not an allowed host for this download: not followed",
                host.chars().take(80).collect::<String>()
            ))
        }
    }
}

/// `url`'s body: at most `max` bytes; redirects followed here, to allowed
/// addresses only.
// gui-worker: on a worker only (download, through ops::companion_install)
pub fn fetch(fetch: &dyn Fetch, url: &str, max: u64, allowed: &Allowed) -> Result<Vec<u8>, String> {
    let mut url = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let host = allowed.check(&url)?.to_owned();
        let reply = fetch.get(&url)?;
        if matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
            url = reply
                .location
                .ok_or_else(|| format!("{host} redirected without an address"))?;
            continue;
        }
        match reply.status {
            200 => {}
            404 => return Err(format!("{host}: not found (404)")),
            s => return Err(format!("{host} answered {s}")),
        }
        if reply.length.is_some_and(|n| n > max) {
            return Err(format!("{host}: the file is larger than {max} bytes"));
        }
        let mut out = Vec::new();
        let mut body = reply.body.take(max + 1);
        body.read_to_end(&mut out)
            .map_err(|e| format!("{host}: {e}"))?;
        if out.len() as u64 > max {
            return Err(format!("{host}: the file is larger than {max} bytes"));
        }
        return Ok(out);
    }
    Err(format!("more than {MAX_REDIRECTS} redirects"))
}

/// Downloads the needed release, checks it against its pin and keeps it in
/// the cache folder. Nothing is kept when the check fails.
// gui-worker: on a worker only (ops::companion_download)
pub fn download(
    f: &dyn Fetch,
    allowed: &Allowed,
    url: &str,
    version: &str,
) -> Result<PathBuf, String> {
    log::info!("companion: downloading release {version} from its GitHub release (by its tag)");
    let bytes = fetch(f, url, MAX_APK_BYTES, allowed)?;
    verify(&bytes, version)?;
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("the cache folder: {e}"))?;
    let path = dir.join(apk_name(version));
    let tmp = dir.join(format!("{}.part", apk_name(version)));
    std::fs::write(&tmp, &bytes).map_err(|e| format!("the cache folder: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("the cache folder: {e}"))?;
    log::info!("companion: downloaded and checked against its pinned SHA-256");
    Ok(path)
}

/// The network through ureq: https only (a test's local server: http), no
/// redirect followed by it (they are, here, to allowed hosts), time-outs on
/// connect, the answer and every read, and on the whole.
#[cfg(feature = "net")]
pub struct Web {
    agent: ureq::Agent,
}

#[cfg(feature = "net")]
impl Web {
    pub fn new(https_only: bool, timeout: Duration) -> Web {
        let config = ureq::Agent::config_builder()
            .https_only(https_only)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(timeout.min(Duration::from_secs(15))))
            .timeout_recv_response(Some(timeout))
            .timeout_per_read(Some(timeout))
            .timeout_global(Some(timeout * 4))
            .user_agent(concat!("axross-android-buddy/", env!("CARGO_PKG_VERSION")))
            .build();
        Web {
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

#[cfg(feature = "net")]
impl Fetch for Web {
    fn get(&self, url: &str) -> Result<Reply, String> {
        REQUESTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let response = self.agent.get(url).call().map_err(|e| e.to_string())?;
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let location = header("location");
        let length = header("content-length").and_then(|v| v.trim().parse().ok());
        Ok(Reply {
            status: response.status().as_u16(),
            location,
            length,
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

/// The real download (an explicit click): the needed release from GitHub.
#[cfg(feature = "net")]
pub fn download_release() -> Result<PathBuf, String> {
    download(
        &Web::new(true, Duration::from_secs(30)),
        &Allowed::github(),
        &download_url(NEEDED_RELEASE),
        NEEDED_RELEASE,
    )
}

#[cfg(not(feature = "net"))]
pub fn download_release() -> Result<PathBuf, String> {
    Err("this build has no network access: use the APK beside the program".into())
}

/// Whether this build can download.
pub const CAN_DOWNLOAD: bool = cfg!(feature = "net");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_the_release_tag_never_latest() {
        let u = download_url("0.2.0");
        assert_eq!(
            u,
            "https://github.com/c0decave/axross-android-companion/releases/download/v0.2.0/axross-android-companion-0.2.0.apk"
        );
        assert!(!u.contains("latest"));
        assert!(pinned(NEEDED_RELEASE).is_some());
    }

    #[test]
    fn only_github_over_https() {
        let a = Allowed::github();
        assert!(a.check("https://github.com/x").is_ok());
        assert!(a.check("https://objects.githubusercontent.com/x").is_ok());
        assert!(
            a.check("https://release-assets.githubusercontent.com:443/x")
                .is_ok()
        );
        for bad in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://evil.example/github.com",
            "https://user@github.com/x",
            "https://github.com:8443/x",
            "ftp://github.com/x",
        ] {
            assert!(a.check(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_wrong_apk_is_refused() {
        let e = verify(b"not the companion", NEEDED_RELEASE).unwrap_err();
        assert!(
            e.contains("not the companion") && e.contains("not installed"),
            "{e}"
        );
    }
}
