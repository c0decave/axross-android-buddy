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
//! only), a size cap and time-outs, nothing sent but the request. A proxy
//! from the environment (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`;
//! `NO_PROXY=*` turns it off) is used: it is asked for a `CONNECT` tunnel
//! to the checked host only, and TLS runs end to end through it (review 8,
//! N8-L2; SECURITY.md "Network access"). Without the default feature `net`
//! the program has no network code at all; the bundled APK and helper cover
//! offline use (H.264 then needs none).
//!
//! The APK's bytes are read once, checked and kept in memory: the install
//! streams those very bytes to the phone (review 8, N8-L4), and a file is
//! read only as a regular file, without following a symlink, at most
//! [`MAX_APK_BYTES`] and within [`READ_TIMEOUT`] (N8-L3).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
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

/// Whether a stand-in release is pinned for a test (a debug build only).
pub fn test_pin_active() -> bool {
    test_pin().is_some()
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
    bundled_in(&bundle_dirs())
}

/// [`bundled`] in these folders.
// gui-worker: read on a worker (ops::companion_bundle)
pub fn bundled_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    for d in dirs {
        let p = d.join(apk_name(NEEDED_RELEASE));
        match read_apk(&p, READ_TIMEOUT) {
            Ok(None) => {}
            Ok(Some(b)) if verify(&b, NEEDED_RELEASE).is_ok() => return Some(p),
            Ok(Some(_)) => {
                log::warn!("companion: a bundled APK that is not the pinned release, left alone")
            }
            Err(e) => log::warn!("companion: the bundled APK is not used: {e}"),
        }
    }
    None
}

/// How long reading an APK file may take (a hung network or FUSE file
/// system): the reader is then given up, the lookup or install goes on.
pub const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// An APK file's bytes, read off the caller's thread within `timeout`
/// (review 8, N8-L3): opened once without following a symlink at its
/// last component (`O_NOFOLLOW`; Windows: the reparse point itself) and
/// without waiting (`O_NONBLOCK`: a FIFO does not block the open), taken
/// only when the opened handle is a regular file (no FIFO, device,
/// `/dev/zero`, symlink), at most [`MAX_APK_BYTES`]. Ok(None): no such
/// file. (Its errors name no path: they are logged.)
// gui-worker: the companion's workers only (bundled_in, ops::companion_install)
pub fn read_apk(p: &Path, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
    let p = p.to_path_buf();
    within(timeout, "companion-read", move || read_apk_now(&p))?
}

/// `f` on a thread of its own, its answer awaited at most `timeout` (a
/// reader that hangs is left behind, never waited for).
// gui-worker: the companion's workers only (read_apk)
pub fn within<T: Send + 'static>(
    timeout: Duration,
    name: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name(format!("buddy-{name}"))
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| format!("no thread for reading the APK: {e}"))?;
    rx.recv_timeout(timeout).map_err(|_| {
        format!(
            "reading the APK took longer than {} s: given up",
            timeout.as_secs()
        )
    })
}

// gui-worker: on read_apk's own thread
fn read_apk_now(p: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a symlink is opened as itself
        // (and then refused: not a regular file)
        o.custom_flags(0x0020_0000);
    }
    let f = match o.open(p) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        // (O_NOFOLLOW on a symlink: ELOOP)
        Err(e) => return Err(format!("the APK file: {e}")),
    };
    let meta = f.metadata().map_err(|e| format!("the APK file: {e}"))?;
    if !meta.is_file() {
        return Err("the APK file: not a regular file".into());
    }
    if meta.len() > MAX_APK_BYTES {
        return Err(format!(
            "the APK file: larger than {} MiB",
            MAX_APK_BYTES >> 20
        ));
    }
    let mut b = Vec::new();
    f.take(MAX_APK_BYTES + 1)
        .read_to_end(&mut b)
        .map_err(|e| format!("the APK file: {e}"))?;
    if b.len() as u64 > MAX_APK_BYTES {
        return Err(format!(
            "the APK file: larger than {} MiB",
            MAX_APK_BYTES >> 20
        ));
    }
    Ok(Some(b))
}

/// Where downloads are kept: `BUDDY_CACHE_DIR`, else the user's cache
/// folder. Never a shared temporary folder on Unix (review 8, N8-L4: a
/// `/tmp` another user can prepare): None there without a cache folder.
pub fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("BUDDY_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(dirs::cache_dir)
        // (Windows' temporary folder is the user's own)
        .or_else(|| (!cfg!(unix)).then(std::env::temp_dir))
        .map(|d| d.join("axross-android-buddy").join("companion"))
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

/// A download checked against its pin: its bytes (what is installed) and
/// the copy kept in the cache folder, if one could be written.
#[derive(Debug)]
pub struct Downloaded {
    pub bytes: Vec<u8>,
    pub kept: Option<PathBuf>,
}

/// Downloads the needed release and checks it against its pin; nothing is
/// kept when the check fails. The bytes are returned to be installed from
/// memory; a copy is kept in the cache folder (a part file of its own per
/// download, made new - `O_EXCL`, 0600 - then renamed), and a cache that
/// cannot be written only costs that copy.
// gui-worker: on a worker only (ops::companion_install)
pub fn download(
    f: &dyn Fetch,
    allowed: &Allowed,
    url: &str,
    version: &str,
) -> Result<Downloaded, String> {
    log::info!("companion: downloading release {version} from its GitHub release (by its tag)");
    let bytes = fetch(f, url, MAX_APK_BYTES, allowed)?;
    verify(&bytes, version)?;
    log::info!("companion: downloaded and checked against its pinned SHA-256");
    let kept = match keep(&bytes, version) {
        Ok(p) => Some(p),
        Err(e) => {
            log::warn!("companion: the download is not kept in the cache folder: {e}");
            None
        }
    };
    Ok(Downloaded { bytes, kept })
}

/// The bytes into the cache folder: a new part file of this download's
/// own (never one already there, never through a symlink), then renamed.
// gui-worker: on a worker only (download)
fn keep(bytes: &[u8], version: &str) -> Result<PathBuf, String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = cache_dir().ok_or("there is no cache folder (no home folder)")?;
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(&dir)
        .map_err(|e| format!("the cache folder: {e}"))?;
    let path = dir.join(apk_name(version));
    let part = dir.join(format!(
        "{}.part-{}-{}",
        apk_name(version),
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let mut o = std::fs::OpenOptions::new();
    // (create_new: O_CREAT|O_EXCL - a file or symlink already there is an
    // error, never written through)
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let written = o.open(&part).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    let r = written.and_then(|()| std::fs::rename(&part, &path));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(format!("the cache folder: {e}"));
    }
    Ok(path)
}

/// The network through ureq: https only (a test's local server: http), no
/// redirect followed by it (they are, here, to allowed hosts), time-outs on
/// connect, the answer and every read, and on the whole.
///
/// A proxy from the environment is used (review 8, N8-L2: the choice,
/// documented in SECURITY.md): ureq takes the first of `ALL_PROXY`,
/// `all_proxy`, `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy`
/// that holds a proxy address - for every scheme - and leaves out the
/// hosts `NO_PROXY` / `no_proxy` names (`*`: all). An `http://` or
/// `https://` proxy is asked for a `CONNECT` tunnel to the host [`fetch`]
/// checked (the allow-list holds for the tunnel's target as for a direct
/// connection; the host's name is resolved by the proxy), and TLS to
/// GitHub runs through it end to end, checked against the roots compiled
/// in. A SOCKS proxy is refused here: this build has no SOCKS, and ureq
/// would otherwise go around it, straight to the host.
#[cfg(feature = "net")]
pub struct Web {
    agent: ureq::Agent,
    proxy: Option<ureq::Proxy>,
}

#[cfg(feature = "net")]
impl Web {
    /// Each step at most *timeout*, a whole request at most 4 times that.
    pub fn new(https_only: bool, timeout: Duration) -> Web {
        Web::with_limits(https_only, timeout, timeout * 4)
    }

    /// A large download's limits (the update's archive, review 9, L4):
    /// *stall* - the longest wait for the connection, the answer and each
    /// next piece of the body, so a link that stops ends it; *overall* -
    /// the whole request, its body included (ureq's global time-out),
    /// generous enough for a slow link that keeps coming.
    pub fn with_limits(https_only: bool, stall: Duration, overall: Duration) -> Web {
        let proxy = ureq::Proxy::try_from_env();
        let config = ureq::Agent::config_builder()
            .https_only(https_only)
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(proxy.clone())
            .timeout_connect(Some(stall.min(Duration::from_secs(15))))
            .timeout_recv_response(Some(stall))
            .timeout_per_read(Some(stall))
            .timeout_global(Some(overall))
            .user_agent(concat!("axross-android-buddy/", env!("CARGO_PKG_VERSION")))
            .build();
        Web {
            agent: ureq::Agent::new_with_config(config),
            proxy,
        }
    }

    /// Refused: a SOCKS proxy set for this address (ureq without SOCKS
    /// would connect around it).
    fn socks_refused(&self, url: &str) -> Result<(), String> {
        use ureq::ProxyProtocol as P;
        let Some(p) = &self.proxy else { return Ok(()) };
        let socks = matches!(
            p.protocol(),
            P::Socks4 | P::Socks4A | P::Socks5 | P::Socks5h
        );
        let bypassed = url
            .parse::<ureq::http::Uri>()
            .is_ok_and(|u| p.is_no_proxy(&u));
        if socks && !bypassed {
            return Err("a SOCKS proxy is set (ALL_PROXY, HTTPS_PROXY or HTTP_PROXY) and this program has no SOCKS: nothing was downloaded. Use an http:// proxy, or NO_PROXY=* for none".into());
        }
        Ok(())
    }
}

#[cfg(feature = "net")]
impl Fetch for Web {
    fn get(&self, url: &str) -> Result<Reply, String> {
        self.socks_refused(url)?;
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
pub fn download_release() -> Result<Downloaded, String> {
    download(
        &Web::new(true, Duration::from_secs(30)),
        &Allowed::github(),
        &download_url(NEEDED_RELEASE),
        NEEDED_RELEASE,
    )
}

#[cfg(not(feature = "net"))]
pub fn download_release() -> Result<Downloaded, String> {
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
        // (every pinned release has its digest; the one the live view needs
        // is checked by the release gate - tests/release_gate.rs, src/lib.rs
        // - as it is not pinned before the companion release is out)
        for (v, _) in PINNED {
            assert!(pinned(v).is_some(), "{v}");
        }
        if buddy_companion::setup::pinned(NEEDED_RELEASE) {
            assert!(pinned(NEEDED_RELEASE).is_some());
        }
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
        // (a pinned release: the newest one)
        let e = verify(b"not the companion", PINNED[0].0).unwrap_err();
        assert!(
            e.contains("not the companion") && e.contains("not installed"),
            "{e}"
        );
        // (a release with no pin - the one needed, before it is out - is
        // refused too, whatever the APK)
        let e = verify(b"anything", "9.9.9").unwrap_err();
        assert!(e.contains("no SHA-256 pinned"), "{e}");
    }

    /// Review 8, N8-L3: a FIFO, a symlink to `/dev/zero` (or to anything)
    /// and a file over the cap, under the bundled APK's name, are refused
    /// at once - the lookup neither blocks nor reads without end.
    #[cfg(unix)]
    #[test]
    fn a_bundled_apk_that_is_no_regular_file_or_too_large_is_refused_at_once() {
        use std::time::Instant;
        let base = buddy_fake::scratch::shared(format!("buddy-apk-kinds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let name = apk_name(NEEDED_RELEASE);
        let dir = |k: &str| {
            let d = base.join(k);
            std::fs::create_dir_all(&d).unwrap();
            d
        };
        let fifo = dir("fifo");
        let c = std::ffi::CString::new(fifo.join(&name).to_str().unwrap()).unwrap();
        // SAFETY: a valid C string
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let zero = dir("zero");
        std::os::unix::fs::symlink("/dev/zero", zero.join(&name)).unwrap();
        let link = dir("link");
        std::fs::write(base.join("real.apk"), b"PK\x03\x04 a file").unwrap();
        std::os::unix::fs::symlink(base.join("real.apk"), link.join(&name)).unwrap();
        let big = dir("big");
        std::fs::File::create(big.join(&name))
            .unwrap()
            .set_len(MAX_APK_BYTES + 1)
            .unwrap();
        for (d, why) in [
            (&fifo, "not a regular file"),
            (&zero, ""),
            (&link, ""),
            (&big, "larger than 64 MiB"),
        ] {
            let t = Instant::now();
            let ds = vec![d.clone()];
            // (a guard of the test's own: a lookup that blocks fails here)
            let found = within(Duration::from_secs(5), "test-lookup", move || {
                bundled_in(&ds)
            });
            assert_eq!(found, Ok(None), "{}", d.display());
            let e = read_apk(&d.join(&name), Duration::from_secs(5)).unwrap_err();
            assert!(e.contains(why), "{}: {e}", d.display());
            assert!(
                t.elapsed() < Duration::from_secs(2),
                "{}: {:?}",
                d.display(),
                t.elapsed()
            );
        }
        // nothing there: no APK, no error
        assert_eq!(
            read_apk(&base.join("none.apk"), Duration::from_secs(5)),
            Ok(None)
        );
        // a reader that hangs is given up after its time
        let t = Instant::now();
        let r = within(Duration::from_millis(200), "test-hang", || {
            std::thread::sleep(Duration::from_secs(10))
        });
        assert!(r.unwrap_err().contains("given up"));
        assert!(t.elapsed() < Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&base);
    }
}
