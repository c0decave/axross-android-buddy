//! Cisco's OpenH264 for this computer (buddy_media::openh264): downloaded
//! on the user's explicit click only - after a notice that says what is
//! fetched from where and shows Cisco's licence - from
//! ciscobinary.openh264.org only (https, no redirect to anywhere else), at
//! the pinned version; the `.bz2` and the library in it are checked
//! against their pinned SHA-256 before anything is kept, and the library
//! again before every load. Cisco's licence asks for this: the binary is
//! the user's own download from Cisco, never shipped with the program, and
//! the user can turn its use off and on again (the Screen tab's switch,
//! where "OpenH264 Video Codec provided by Cisco Systems, Inc." is shown).

use std::path::PathBuf;
use std::sync::OnceLock;
#[cfg(feature = "net")]
use std::time::Duration;

use buddy_media::openh264::{self, Library};
use buddy_rt::Watch;

/// Cisco's licence of its binary (BINARY_LICENSE.txt, v1.0, as
/// openh264.org publishes it): shown in the notice before the download.
pub const LICENCE: &str = include_str!("../docs/OPENH264-BINARY-LICENSE.txt");
/// The `.bz2` is larger than this: not Cisco's library.
pub const MAX_DOWNLOAD: u64 = 16 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Not looked yet.
    Unknown,
    /// No pinned binary for this platform in this build.
    NotPinned,
    /// Not downloaded.
    Absent,
    Downloading,
    Loading,
    /// Loaded: H.264 can be decoded.
    Ready,
    /// It failed (why); the stream stays JPEG.
    Failed(String),
}

fn status_cell() -> &'static Watch<Status> {
    static S: OnceLock<Watch<Status>> = OnceLock::new();
    S.get_or_init(|| Watch::new(Status::Unknown, None))
}

/// Where things stand (an O(1) read: the GUI asks every frame).
pub fn status() -> Status {
    (*status_cell().get()).clone()
}

fn set(s: Status) {
    status_cell().set(s);
}

/// Where the library is kept.
pub fn lib_path() -> Option<PathBuf> {
    let p = openh264::platform()?;
    // (beside the companion's folder; None without a private cache folder -
    // never a shared temporary one: review 8, N8-L4)
    let dir = crate::companion_get::cache_dir()?;
    let base = dir.parent().map(|d| d.to_path_buf()).unwrap_or(dir);
    Some(base.join("openh264").join(openh264::lib_name(p)))
}

/// Looks for a library downloaded earlier and loads it (start-up, a
/// worker): Ready, Absent, NotPinned or Failed.
// gui-worker: on a worker only (ops::openh264_check)
pub fn check_and_load() {
    let Some(path) = lib_path() else {
        set(Status::NotPinned);
        return;
    };
    if !path.is_file() {
        set(Status::Absent);
        return;
    }
    load(&path);
}

// gui-worker: on a worker only
fn load(path: &std::path::Path) {
    set(Status::Loading);
    // (the library runs in this process: its file and folder must be the
    // user's own, writable by no one else - the digest is checked on the
    // bytes read, and nobody else can swap the file before the load)
    if let Err(e) = private_enough(path) {
        log::warn!("OpenH264: {e}");
        set(Status::Failed(e));
        return;
    }
    match Library::load(path) {
        Ok(lib) => {
            buddy_media::set_h264(Some(std::sync::Arc::new(move || {
                lib.decoder()
                    .map(|d| Box::new(d) as Box<dyn buddy_media::FrameDecoder>)
            })));
            log::info!("OpenH264 {} loaded", openh264::VERSION_TEXT);
            set(Status::Ready);
        }
        Err(e) => {
            log::warn!("OpenH264: {e}");
            set(Status::Failed(e));
        }
    }
}

/// The library's file is a regular file (no link) and it and its folder
/// belong to this user and can be written by no one else (Unix; Windows'
/// user profile is the user's own).
// gui-worker: on a worker only (load)
pub fn private_enough(path: &std::path::Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions
        let me = unsafe { libc::geteuid() };
        let file = std::fs::symlink_metadata(path).map_err(|e| format!("the library: {e}"))?;
        if !file.file_type().is_file() {
            return Err("the library is not a plain file: not loaded".into());
        }
        let dir = path
            .parent()
            .ok_or("the library has no folder")
            .and_then(|d| std::fs::metadata(d).map_err(|_| "the library's folder can't be read"))?;
        for (m, what) in [(&file, "file"), (&dir, "folder")] {
            if m.uid() != me || m.mode() & 0o022 != 0 {
                return Err(format!(
                    "the library's {what} can be changed by another user: not loaded (delete it and download it again)"
                ));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// The download (the user's click), checked, kept, loaded.
// gui-worker: on a worker only (ops::openh264_download)
pub fn download_and_load() {
    set(Status::Downloading);
    match download() {
        Ok(path) => load(&path),
        Err(e) => {
            log::warn!("OpenH264: {e}");
            set(Status::Failed(e));
        }
    }
}

/// The hosts the OpenH264 download may reach (https): Cisco's only.
pub fn allowed() -> crate::companion_get::Allowed {
    crate::companion_get::Allowed {
        scheme: "https",
        hosts: crate::companion_get::CISCO_HOSTS
            .iter()
            .map(|h| (*h).to_owned())
            .collect(),
    }
}

// gui-worker: on a worker only
fn download() -> Result<PathBuf, String> {
    let p = openh264::platform().ok_or("OpenH264 is not pinned for this platform")?;
    let path = lib_path().ok_or("OpenH264 is not pinned for this platform")?;
    let bz2 = fetch(&openh264::url(p))?;
    let lib = openh264::unpack(p, &bz2)?;
    let dir = path.parent().ok_or("no cache folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("the cache folder: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("the cache folder: {e}"))?;
    }
    // (written new, 0600, then renamed over the old one)
    let tmp = path.with_extension("part");
    let _ = std::fs::remove_file(&tmp);
    {
        use std::io::Write;
        let mut f =
            crate::ops::private_create_new(&tmp).map_err(|e| format!("the cache folder: {e}"))?;
        f.write_all(&lib)
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("the cache folder: {e}"))?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| format!("the cache folder: {e}"))?;
    log::info!(
        "OpenH264 {} downloaded from {} and checked against its pinned SHA-256",
        openh264::VERSION_TEXT,
        openh264::HOST
    );
    Ok(path)
}

#[cfg(feature = "net")]
// gui-worker: on a worker only
fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let web = crate::companion_get::Web::new(true, Duration::from_secs(30));
    crate::companion_get::fetch(&web, url, MAX_DOWNLOAD, &allowed())
}

#[cfg(not(feature = "net"))]
fn fetch(_url: &str) -> Result<Vec<u8>, String> {
    Err("this build has no network access".into())
}

/// The tests: H.264 decoded by `f` (the fixture decoder), as if OpenH264
/// were loaded.
#[doc(hidden)]
pub fn set_for_tests(f: buddy_media::H264Factory) {
    buddy_media::set_h264(Some(f));
    set(Status::Ready);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_licence_is_cisco_s_and_names_the_conditions() {
        assert!(LICENCE.contains("About The Cisco-Provided Binary of OpenH264 Video Codec"));
        assert!(LICENCE.contains(openh264::PROVIDED_BY));
        assert!(LICENCE.contains("AVC/H.264 Patent Portfolio License Conditions"));
    }

    #[cfg(unix)]
    #[test]
    fn a_library_others_can_change_is_not_loaded() {
        use std::os::unix::fs::PermissionsExt;
        let d = buddy_fake::scratch::shared(format!("buddy-h264-perm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        let f = d.join("libopenh264.so");
        std::fs::write(&f, b"x").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(private_enough(&f).is_ok());
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(private_enough(&f).is_err());
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(private_enough(&f).is_err());
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        let l = d.join("link.so");
        std::os::unix::fs::symlink(&f, &l).unwrap();
        assert!(private_enough(&l).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_cisco_over_https() {
        let a = allowed();
        assert!(a.check("https://ciscobinary.openh264.org/x.bz2").is_ok());
        for bad in [
            "http://ciscobinary.openh264.org/x",
            "https://github.com/x",
            "https://ciscobinary.openh264.org.evil.example/x",
            "https://ciscobinary.openh264.org:8443/x",
        ] {
            assert!(a.check(bad).is_err(), "{bad}");
        }
    }
}
