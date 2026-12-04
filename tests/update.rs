//! The update (src/update.rs) against a local server standing in for
//! GitHub: a release signed with a key of the test's own. A good release is
//! offered and put in place (the program and the companion APK it ships,
//! atomically, in a folder of the test's); a bad or missing signature, a
//! wrong SHA-256, a downgrade, a pre-release, a redirect off the
//! allow-list, a size over the cap and a server that never answers are all
//! refused - and nothing of the program changes.
//!
//! On every system (review 9, L5): Linux and macOS take the Linux release
//! (a tar.gz; the new "program" a script), Windows its own (a zip; the new
//! program this build's real one, as only an .exe runs there) - and on
//! Windows the old program is replaced while it runs.
#![cfg(feature = "updater")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axross_android_buddy::companion_get::{Allowed, Web, apk_name};
use axross_android_buddy::update::{
    self, Install, Kind, Progress, Source, Version, check, fetch_bytes, install, version_test,
};
use buddy_companion::setup::NEEDED_RELEASE;
use ring::signature::{Ed25519KeyPair, KeyPair};

type Answer = (u16, Vec<(String, String)>, Vec<u8>);
type Routes = Arc<dyn Fn(&str, u16) -> Answer + Send + Sync>;

/// A tiny HTTP/1.1 server; "/hang" is read and never answered.
fn server(routes: Routes) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut first = String::new();
                if r.read_line(&mut first).is_err() {
                    return;
                }
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                }
                let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
                if path == "/hang" {
                    std::thread::sleep(Duration::from_secs(30));
                    return;
                }
                let (status, headers, body) = routes(&path, port);
                let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                let mut has_length = false;
                for (k, v) in headers {
                    has_length |= k.eq_ignore_ascii_case("content-length");
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                if !has_length {
                    out.push_str(&format!("Content-Length: {}\r\n", body.len()));
                }
                out.push_str("\r\n");
                let _ = c.write_all(out.as_bytes());
                let _ = c.write_all(&body);
            });
        }
    });
    port
}

/// One tar entry (ustar, a regular file).
fn tar_entry(out: &mut Vec<u8>, name: &str, data: &[u8], mode: u32) {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
    h[108..115].copy_from_slice(b"0000000");
    h[116..123].copy_from_slice(b"0000000");
    h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
    h[136..147].copy_from_slice(b"00000000000");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    out.extend_from_slice(&h);
    out.extend_from_slice(data);
    out.resize(out.len().div_ceil(512) * 512, 0);
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend(miniz_oxide::deflate::compress_to_vec(data, 6));
    // (the CRC is not read by the update: the signed SHA-256 covers it)
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// A zip of stored files, as Windows' release archive (the CRC is not read
/// by the update either).
fn zip(files: &[(String, &[u8])]) -> Vec<u8> {
    let mut z = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let at = z.len() as u32;
        let size = (data.len() as u32).to_le_bytes();
        let name_len = (name.len() as u16).to_le_bytes();
        z.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&[0; 4]);
        z.extend_from_slice(&size);
        z.extend_from_slice(&size);
        z.extend_from_slice(&name_len);
        z.extend_from_slice(&[0, 0]);
        z.extend_from_slice(name.as_bytes());
        z.extend_from_slice(data);
        central.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(&size);
        central.extend_from_slice(&size);
        central.extend_from_slice(&name_len);
        central.extend_from_slice(&[0; 12]);
        central.extend_from_slice(&at.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd = z.len() as u32;
    z.extend_from_slice(&central);
    let count = (files.len() as u16).to_le_bytes();
    z.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0]);
    z.extend_from_slice(&count);
    z.extend_from_slice(&count);
    z.extend_from_slice(&(central.len() as u32).to_le_bytes());
    z.extend_from_slice(&cd.to_le_bytes());
    z.extend_from_slice(&[0, 0]);
    z
}

const NEW: &str = "9.9.9";
/// The companion APK of the new release.
const APK_NEW: &str = "axross-android-companion-9.9.0.apk";
/// Companion APKs of the user's own beside the program: never touched.
const APK_MINE: [&str; 2] = [
    "axross-android-companion-0.1.0.apk",
    "axross-android-companion-0.2.0-mine.apk",
];

/// The companion APK this build's release put beside the program: the one
/// an update replaces.
fn apk_shipped() -> String {
    apk_name(NEEDED_RELEASE)
}

/// A system's release: its archive and the program's name in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Plat {
    os: &'static str,
    archive: &'static str,
    program: &'static str,
}

const LINUX: Plat = Plat {
    os: "linux",
    archive: "axross-android-buddy-9.9.9-linux-x86_64.tar.gz",
    program: "axross-android-buddy",
};
const WINDOWS: Plat = Plat {
    os: "windows",
    archive: "axross-android-buddy-9.9.9-windows-x64.zip",
    program: "axross-android-buddy.exe",
};
/// The release of the system the tests run on (macOS takes Linux's: a
/// script runs there too).
const HERE: Plat = if cfg!(windows) { WINDOWS } else { LINUX };

impl Plat {
    fn folder(&self) -> &'static str {
        self.archive
            .strip_suffix(".tar.gz")
            .or_else(|| self.archive.strip_suffix(".zip"))
            .unwrap()
    }
}

/// The new program: answers `--version`. A script naming 9.9.9; on
/// Windows this build's real program (an .exe is needed there), which names
/// this version ([`new_version`]); a Windows release's program elsewhere
/// is never run.
fn new_program(p: Plat) -> Vec<u8> {
    static REAL: OnceLock<Vec<u8>> = OnceLock::new();
    if p.os == "windows" {
        if cfg!(windows) {
            REAL.get_or_init(|| std::fs::read(env!("CARGO_BIN_EXE_axross-android-buddy")).unwrap())
                .clone()
        } else {
            b"MZ not run here".to_vec()
        }
    } else {
        format!("#!/bin/sh\necho \"axross-android-buddy {NEW}\"\n").into_bytes()
    }
}

/// What the new program says it is.
fn new_version() -> Version {
    if cfg!(windows) {
        Version::current()
    } else {
        Version(9, 9, 9)
    }
}

/// The update's run of the new program ([`version_test`]) for the
/// version it says ([`new_version`]).
fn tester(p: &Path, _offered: Version) -> Result<(), String> {
    // (on Windows the new program is this build: a pre-release one,
    // 0.2.0-preview.1, says a version no release has - version_test takes
    // only X.Y.Z, as releases are - so its answer is checked here)
    if cfg!(windows) && env!("CARGO_PKG_VERSION").contains('-') {
        let out = std::process::Command::new(p)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("the new program does not run here ({e})"))?;
        let said = String::from_utf8_lossy(&out.stdout);
        let want = concat!("axross-android-buddy ", env!("CARGO_PKG_VERSION"));
        return if out.status.success() && said.trim() == want {
            Ok(())
        } else {
            Err(format!("the new program does not start here: {said:?}"))
        };
    }
    version_test(p, new_version())
}

/// Each system's archive, made once: (os, bytes).
type Archives = Vec<(&'static str, Arc<Vec<u8>>)>;

fn archive(p: Plat) -> Arc<Vec<u8>> {
    static CACHE: Mutex<Archives> = Mutex::new(Vec::new());
    let mut cache = CACHE.lock().unwrap();
    if let Some((_, a)) = cache.iter().find(|(os, _)| *os == p.os) {
        return a.clone();
    }
    let folder = p.folder();
    let program = new_program(p);
    let files: Vec<(String, &[u8])> = vec![
        (format!("{folder}/README.md"), b"readme"),
        (format!("{folder}/{}", p.program), &program),
        (format!("{folder}/{APK_NEW}"), b"PK the new companion"),
    ];
    let bytes = if p.archive.ends_with(".zip") {
        zip(&files)
    } else {
        let mut tar = Vec::new();
        for (name, data) in &files {
            let mode = if name.ends_with(p.program) {
                0o755
            } else {
                0o644
            };
            tar_entry(&mut tar, name, data, mode);
        }
        tar.extend_from_slice(&[0u8; 1024]);
        gzip(&tar)
    };
    let a = Arc::new(bytes);
    cache.push((p.os, a.clone()));
    a
}

fn sha(b: &[u8]) -> String {
    update::hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
}

/// What the stand-in GitHub serves.
#[derive(Clone)]
struct Fake {
    plat: Plat,
    tag: String,
    prerelease: bool,
    archive: Arc<Vec<u8>>,
    /// The archive's line in SHA256SUMS.
    sums_hash: String,
    /// SHA256SUMS.sig: signed by the test's key (else by another one).
    good_signature: bool,
    signed: bool,
    /// The archive's size as the API states it.
    size: Option<u64>,
    /// The archive's download redirects here.
    archive_redirect: Option<String>,
    /// The API's answer redirects here.
    latest_redirect: Option<String>,
}

fn key() -> Ed25519KeyPair {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

impl Fake {
    /// A good release for this system.
    fn good() -> Fake {
        Fake::of(HERE)
    }

    /// A good release for *plat*.
    fn of(plat: Plat) -> Fake {
        let archive = archive(plat);
        Fake {
            plat,
            tag: format!("v{NEW}"),
            prerelease: false,
            sums_hash: sha(&archive),
            archive,
            good_signature: true,
            signed: true,
            size: None,
            archive_redirect: None,
            latest_redirect: None,
        }
    }

    /// The server, and the source that trusts the test's key.
    fn serve(self) -> Source {
        let ours = key();
        let theirs = key();
        let name = self.plat.archive;
        let sums = format!("{}  {name}\n{}  {APK_NEW}\n", self.sums_hash, sha(b"x"));
        let sig = if self.good_signature {
            ours.sign(sums.as_bytes())
        } else {
            theirs.sign(sums.as_bytes())
        }
        .as_ref()
        .to_vec();
        let public: [u8; 32] = ours.public_key().as_ref().try_into().unwrap();
        let f = self.clone();
        let port = server(Arc::new(move |path: &str, port: u16| {
            let base = format!("http://127.0.0.1:{port}");
            let dl = |n: &str| format!("{base}/dl/{}/{n}", f.tag);
            let loc = |to: &str| vec![("Location".to_owned(), to.to_owned())];
            if path == "/latest" {
                if let Some(to) = &f.latest_redirect {
                    return (302, loc(to), vec![]);
                }
                let mut assets = vec![serde_json::json!({
                    "name": name, "browser_download_url": dl(name),
                    "size": f.size.unwrap_or(f.archive.len() as u64)
                })];
                assets.push(serde_json::json!({
                    "name": "SHA256SUMS", "browser_download_url": dl("SHA256SUMS"),
                    "size": sums.len()
                }));
                if f.signed {
                    assets.push(serde_json::json!({
                        "name": "SHA256SUMS.sig", "browser_download_url": dl("SHA256SUMS.sig"),
                        "size": 64
                    }));
                }
                let body = serde_json::json!({
                    "tag_name": f.tag, "draft": false, "prerelease": f.prerelease,
                    "body": "## 9.9.9\n\n- **New:** everything", "assets": assets
                });
                return (200, vec![], body.to_string().into_bytes());
            }
            let Some(file) = path.strip_prefix(&format!("/dl/{}/", f.tag)) else {
                return (404, vec![], vec![]);
            };
            match file {
                "SHA256SUMS" => (200, vec![], sums.clone().into_bytes()),
                "SHA256SUMS.sig" => (200, vec![], sig.clone()),
                n if n == name => match &f.archive_redirect {
                    Some(to) => (302, loc(to), vec![]),
                    None => (200, vec![], f.archive.to_vec()),
                },
                _ => (404, vec![], vec![]),
            }
        }));
        Source {
            latest_url: format!("http://127.0.0.1:{port}/latest"),
            download_prefix: format!("http://127.0.0.1:{port}/dl/"),
            allowed: Allowed {
                scheme: "http",
                hosts: vec![format!("127.0.0.1:{port}")],
            },
            keys: vec![public],
        }
    }
}

fn web() -> Web {
    Web::new(false, Duration::from_secs(5))
}

const OLD_PROGRAM: &[u8] = b"#!/bin/sh\necho old\n";

/// A release folder of the test's own: the old program, the companion APK
/// its release shipped and two APKs of the user's.
fn folder(name: &str, plat: Plat) -> (PathBuf, Install) {
    let d = std::env::temp_dir().join(format!("buddy-update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let exe = d.join(plat.program);
    std::fs::write(&exe, OLD_PROGRAM).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(d.join(apk_shipped()), b"PK the old companion").unwrap();
    for mine in APK_MINE {
        std::fs::write(d.join(mine), b"PK mine").unwrap();
    }
    let install = Install::detect(plat.os, "x86_64", &exe, false);
    assert_eq!(install.kind, Kind::Folder);
    (d, install)
}

fn temps(d: &Path) -> Vec<String> {
    std::fs::read_dir(d)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".axross-android-buddy-update-"))
        .collect()
}

fn unchanged(d: &Path, plat: Plat) {
    assert_eq!(std::fs::read(d.join(plat.program)).unwrap(), OLD_PROGRAM);
    assert!(d.join(apk_shipped()).exists());
    for mine in APK_MINE {
        assert_eq!(std::fs::read(d.join(mine)).unwrap(), b"PK mine", "{mine}");
    }
    assert!(!d.join(APK_NEW).exists());
    assert!(!update::old_of(&d.join(plat.program)).exists());
    assert!(temps(d).is_empty(), "{:?}", temps(d));
}

fn run_install(source: &Source, install_: &Install) -> Result<update::Installed, String> {
    let offer = check(&web(), source, Version::current(), install_)?.expect("an offer");
    install(
        &offer,
        install_,
        &web(),
        source,
        &Progress::default(),
        &AtomicBool::new(false),
        &tester,
    )
}

#[test]
fn a_good_release_is_offered_and_put_in_place() {
    let source = Fake::good().serve();
    let (d, inst) = folder("good", HERE);
    let offer = check(&web(), &source, Version::current(), &inst)
        .unwrap()
        .expect("offered");
    assert_eq!(offer.release.version, Version(9, 9, 9));
    assert!(offer.release.notes.contains("everything"));
    let progress = Progress::default();
    let done = install(
        &offer,
        &inst,
        &web(),
        &source,
        &progress,
        &AtomicBool::new(false),
        &tester,
    )
    .unwrap();
    assert_eq!(done.version, Version(9, 9, 9));
    assert!(done.note.is_none(), "{:?}", done.note);
    let exe = d.join(HERE.program);
    assert_eq!(std::fs::read(&exe).unwrap(), new_program(HERE));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    // the new program runs, the companion APK beside it is the archive's
    tester(&exe, Version(9, 9, 9)).unwrap();
    assert_eq!(
        std::fs::read(d.join(APK_NEW)).unwrap(),
        b"PK the new companion"
    );
    assert!(!d.join(apk_shipped()).exists());
    // (review 9, L3: the user's own APKs are not the release's)
    for mine in APK_MINE {
        assert_eq!(std::fs::read(d.join(mine)).unwrap(), b"PK mine", "{mine}");
    }
    assert!(temps(&d).is_empty(), "{:?}", temps(&d));
    assert_eq!(
        progress.done.load(std::sync::atomic::Ordering::Relaxed),
        Fake::good().archive.len() as u64
    );
    // Windows renamed the old program away; the next start removes it
    let old = update::old_of(&exe);
    assert_eq!(old.exists(), cfg!(windows));
    update::cleanup(&exe);
    assert!(!old.exists());
    std::fs::remove_dir_all(&d).unwrap();
}

/// Review 9, L3: only the companion APK the old program's release shipped
/// is replaced - with none of it beside the program, the user's APKs stay
/// as they are and no new one is added.
#[test]
fn the_users_own_companion_apks_are_left_alone() {
    let source = Fake::good().serve();
    let (d, inst) = folder("apks", HERE);
    std::fs::remove_file(d.join(apk_shipped())).unwrap();
    run_install(&source, &inst).unwrap();
    assert_eq!(
        std::fs::read(d.join(HERE.program)).unwrap(),
        new_program(HERE)
    );
    for mine in APK_MINE {
        assert_eq!(std::fs::read(d.join(mine)).unwrap(), b"PK mine", "{mine}");
    }
    assert!(!d.join(APK_NEW).exists());
    assert!(temps(&d).is_empty(), "{:?}", temps(&d));
    std::fs::remove_dir_all(&d).unwrap();
}

/// Review 9, L3: `<program>.old` is the Windows update's only - elsewhere
/// it is the user's (a backup copy), and the start leaves it.
#[test]
fn the_start_removes_an_old_program_on_windows_only() {
    let (d, inst) = folder("old", HERE);
    let old = update::old_of(&inst.exe);
    std::fs::write(&old, b"my backup").unwrap();
    update::cleanup(&inst.exe);
    assert_eq!(old.exists(), !cfg!(windows));
    std::fs::remove_dir_all(&d).unwrap();
}

/// Review 9, L5: Windows runs only a program named `….exe`: the new
/// program is written and run under such a name (checked on every system:
/// the update is not let past its run).
#[test]
fn a_windows_programs_temporary_file_is_an_exe() {
    let source = Fake::of(WINDOWS).serve();
    let (d, inst) = folder("exe", WINDOWS);
    let offer = check(&web(), &source, Version::current(), &inst)
        .unwrap()
        .expect("offered");
    let ran = Mutex::new(None);
    let e = install(
        &offer,
        &inst,
        &web(),
        &source,
        &Progress::default(),
        &AtomicBool::new(false),
        &|p: &Path, _| {
            *ran.lock().unwrap() = Some(p.to_path_buf());
            Err("not run here".into())
        },
    )
    .unwrap_err();
    assert!(e.contains("not run here"), "{e}");
    let ran = ran.lock().unwrap().clone().expect("the new program's run");
    assert_eq!(ran.parent(), Some(d.as_path()));
    let name = ran.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with(".axross-android-buddy-update-") && name.ends_with(".exe"),
        "{name}"
    );
    unchanged(&d, WINDOWS);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_bad_or_missing_signature_is_never_offered() {
    let (d, inst) = folder("sig", HERE);
    let source = Fake {
        good_signature: false,
        ..Fake::good()
    }
    .serve();
    let e = check(&web(), &source, Version::current(), &inst).unwrap_err();
    assert!(e.contains("not signed with"), "{e}");
    let source = Fake {
        signed: false,
        ..Fake::good()
    }
    .serve();
    let e = check(&web(), &source, Version::current(), &inst).unwrap_err();
    assert!(e.contains("not signed"), "{e}");
    // (and with no key pinned at all, nothing verifies)
    let mut source = Fake::good().serve();
    source.keys.clear();
    assert!(check(&web(), &source, Version::current(), &inst).is_err());
    unchanged(&d, HERE);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_wrong_sha256_changes_nothing() {
    let (d, inst) = folder("hash", HERE);
    let source = Fake {
        sums_hash: sha(b"another archive"),
        ..Fake::good()
    }
    .serve();
    let e = run_install(&source, &inst).unwrap_err();
    assert!(e.contains("SHA-256 is not the signed one"), "{e}");
    unchanged(&d, HERE);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_downgrade_or_a_pre_release_is_not_offered() {
    let (d, inst) = folder("down", HERE);
    // (this program's own version - for a pre-release build, 0.2.0-preview.1,
    // the version just below its 0.2.0 that it counts as)
    let own = format!("v{}", Version::current());
    for tag in ["v0.1.0", own.as_str()] {
        let source = Fake {
            tag: tag.into(),
            ..Fake::good()
        }
        .serve();
        let found = check(&web(), &source, Version::current(), &inst).unwrap();
        assert!(found.is_none(), "{tag}");
    }
    let source = Fake {
        prerelease: true,
        ..Fake::good()
    }
    .serve();
    let e = check(&web(), &source, Version::current(), &inst).unwrap_err();
    assert!(e.contains("pre-release"), "{e}");
    // (a tag that is no plain version: refused too)
    let source = Fake {
        tag: "v9.9.9-rc1".into(),
        ..Fake::good()
    }
    .serve();
    assert!(check(&web(), &source, Version::current(), &inst).is_err());
    unchanged(&d, HERE);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_redirect_off_the_allow_list_is_not_followed() {
    let (d, inst) = folder("redirect", HERE);
    let source = Fake {
        archive_redirect: Some("http://evil.example/archive".into()),
        ..Fake::good()
    }
    .serve();
    let e = run_install(&source, &inst).unwrap_err();
    assert!(e.contains("not an allowed host"), "{e}");
    let source = Fake {
        latest_redirect: Some("https://evil.example/latest".into()),
        ..Fake::good()
    }
    .serve();
    let e = check(&web(), &source, Version::current(), &inst).unwrap_err();
    assert!(
        e.contains("not an http address") || e.contains("not an allowed host"),
        "{e}"
    );
    unchanged(&d, HERE);
    // GitHub's own: api.github.com and the download hosts, https only
    let gh = Source::github();
    assert!(gh.allowed.check(update::LATEST_URL).is_ok());
    assert!(
        gh.allowed
            .check("https://release-assets.githubusercontent.com/x")
            .is_ok()
    );
    assert!(gh.allowed.check("http://api.github.com/x").is_err());
    assert!(
        gh.allowed
            .check("https://api.github.com.evil.example/x")
            .is_err()
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn the_size_cap_holds() {
    let (d, inst) = folder("size", HERE);
    // stated over the cap: not offered
    let source = Fake {
        size: Some(update::MAX_ARCHIVE_BYTES + 1),
        ..Fake::good()
    }
    .serve();
    let e = check(&web(), &source, Version::current(), &inst).unwrap_err();
    assert!(e.contains("at most"), "{e}");
    // more bytes than the release states: refused as they come
    let source = Fake {
        size: Some(100),
        ..Fake::good()
    }
    .serve();
    let e = run_install(&source, &inst).unwrap_err();
    assert!(e.contains("larger than 100 bytes"), "{e}");
    unchanged(&d, HERE);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_server_that_never_answers_times_out() {
    let (d, inst) = folder("hang", HERE);
    let mut source = Fake::good().serve();
    source.latest_url = source.latest_url.replace("/latest", "/hang");
    let t = Instant::now();
    let e = check(
        &Web::new(false, Duration::from_secs(1)),
        &source,
        Version::current(),
        &inst,
    )
    .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    assert!(!e.is_empty());
    unchanged(&d, HERE);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_cancel_or_a_program_that_does_not_run_changes_nothing() {
    let source = Fake::good().serve();
    let (d, inst) = folder("cancel", HERE);
    let offer = check(&web(), &source, Version::current(), &inst)
        .unwrap()
        .unwrap();
    let e = install(
        &offer,
        &inst,
        &web(),
        &source,
        &Progress::default(),
        &AtomicBool::new(true),
        &tester,
    )
    .unwrap_err();
    assert!(e.contains("cancelled"), "{e}");
    unchanged(&d, HERE);
    let e = install(
        &offer,
        &inst,
        &web(),
        &source,
        &Progress::default(),
        &AtomicBool::new(false),
        &|_: &Path, _| Err("it does not start here".into()),
    )
    .unwrap_err();
    assert!(e.contains("does not start"), "{e}");
    unchanged(&d, HERE);
    std::fs::remove_dir_all(&d).unwrap();
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written_is_left_alone() {
    let (d, inst) = folder("readonly", HERE);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555)).unwrap();
    // (root writes anyway: then there is nothing to show here)
    let probe = std::fs::write(d.join("probe"), b"x").is_ok();
    if !probe {
        let source = Fake::good().serve();
        let e = run_install(&source, &inst).unwrap_err();
        assert!(e.contains("package manager"), "{e}");
    }
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_file(d.join("probe"));
    unchanged(&d, HERE);
    std::fs::remove_dir_all(&d).unwrap();
}

// --------------------------------------------------------------------------
// The archive's time limits (review 9, L4)
// --------------------------------------------------------------------------

/// A server that states `length` bytes, sends `total` in pieces of
/// `piece`, one every `every`, then (`hold`) keeps the connection open
/// without a byte more.
fn trickle(length: usize, total: usize, piece: usize, every: Duration, hold: Duration) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let Ok((mut c, _)) = l.accept() else { return };
        let mut r = BufReader::new(c.try_clone().unwrap());
        loop {
            let mut h = String::new();
            if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                break;
            }
        }
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        if c.write_all(head.as_bytes()).is_err() {
            return;
        }
        let mut sent = 0;
        while sent < total {
            let n = piece.min(total - sent);
            if c.write_all(&vec![7u8; n]).is_err() {
                return;
            }
            sent += n;
            std::thread::sleep(every);
        }
        std::thread::sleep(hold);
    });
    port
}

fn local(port: u16) -> Allowed {
    Allowed {
        scheme: "http",
        hosts: vec![format!("127.0.0.1:{port}")],
    }
}

/// The time an archive may take is scaled to its size: a slow link (about
/// 1 Mbit/s) fetches a release archive (8 to 13 MB, and the companion APK)
/// with room to spare; even the largest one allowed has a bound.
#[test]
fn the_archives_time_limit_grows_with_its_size() {
    let mbit = |bytes: u64| Duration::from_secs(bytes * 8 / 1_000_000);
    for size in [8_000_000u64, 15_000_000, 40_000_000] {
        let limit = update::archive_time_limit(update::STALL, size);
        assert!(limit >= mbit(size) * 2, "{size}: {limit:?}");
    }
    let most = update::archive_time_limit(update::STALL, update::MAX_ARCHIVE_BYTES);
    assert!(most <= Duration::from_secs(4 * 3600), "{most:?}");
    // (no less than the time-outs that were there before)
    assert!(update::archive_time_limit(update::STALL, 0) >= update::STALL * 4);
}

/// A download that keeps coming is not cut by a fixed time: 60 kB in 6 s,
/// each piece well within the stall limit of 1 s.
#[test]
fn a_slow_steady_download_is_not_cut() {
    let port = trickle(
        60_000,
        60_000,
        1000,
        Duration::from_millis(100),
        Duration::ZERO,
    );
    let stall = Duration::from_secs(1);
    let web = Web::with_limits(false, stall, update::archive_time_limit(stall, 1 << 20));
    let t = Instant::now();
    let got = fetch_bytes(
        &web,
        &local(port),
        &format!("http://127.0.0.1:{port}/a"),
        1 << 20,
    )
    .unwrap_or_else(|e| panic!("after {:?}: {e}", t.elapsed()));
    assert_eq!(got.len(), 60_000);
    assert!(t.elapsed() > Duration::from_secs(5), "{:?}", t.elapsed());
}

/// A download that stops coming fails once nothing came for the stall
/// limit - long before its overall limit - and safely: nothing is kept.
#[test]
fn a_stalled_download_fails_at_the_stall_limit() {
    // (100 kB stated, 10 kB sent)
    let port = trickle(
        100_000,
        10_000,
        10_000,
        Duration::ZERO,
        Duration::from_secs(30),
    );
    let stall = Duration::from_secs(1);
    let web = Web::with_limits(false, stall, Duration::from_secs(60));
    let t = Instant::now();
    let r = fetch_bytes(
        &web,
        &local(port),
        &format!("http://127.0.0.1:{port}/a"),
        1 << 20,
    );
    assert!(r.is_err(), "{:?}", r.map(|b| b.len()));
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
}

/// A server that trickles for ever is still cut by the overall limit.
#[test]
fn a_trickle_without_end_is_cut_by_the_overall_limit() {
    let port = trickle(
        1_000_000,
        1_000_000,
        100,
        Duration::from_millis(100),
        Duration::ZERO,
    );
    let web = Web::with_limits(false, Duration::from_secs(1), Duration::from_secs(3));
    let t = Instant::now();
    let r = fetch_bytes(
        &web,
        &local(port),
        &format!("http://127.0.0.1:{port}/a"),
        1 << 20,
    );
    assert!(r.is_err(), "{:?}", r.map(|b| b.len()));
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
}

// --------------------------------------------------------------------------
// Windows: the running program renamed away (review 9, L5)
// --------------------------------------------------------------------------

/// Not a test of its own: the old program of
/// `windows_replaces_the_running_program` (a copy of this test program)
/// waits here while the update replaces it.
#[cfg(windows)]
#[test]
fn helper_the_old_program_waits() {
    if std::env::var_os("BUDDY_UPDATE_TEST_WAIT").is_some() {
        std::thread::sleep(Duration::from_secs(60));
    }
}

/// The whole update on Windows with the old program running: it cannot be
/// overwritten, so it is renamed to `.old`, the new one put in its place
/// and run; the `.old` goes at the first start after the old program
/// ended.
#[cfg(windows)]
#[test]
fn windows_replaces_the_running_program() {
    let source = Fake::good().serve();
    let (d, inst) = folder("running", HERE);
    std::fs::copy(std::env::current_exe().unwrap(), &inst.exe).unwrap();
    let old_bytes = std::fs::read(&inst.exe).unwrap();
    let mut running = std::process::Command::new(&inst.exe)
        .args([
            "helper_the_old_program_waits",
            "--exact",
            "--test-threads=1",
        ])
        .env("BUDDY_UPDATE_TEST_WAIT", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        running.try_wait().unwrap().is_none(),
        "the old program runs"
    );
    // (a running program's file is not opened for writing)
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(&inst.exe)
            .is_err(),
        "the old program's file is in use"
    );
    let done = run_install(&source, &inst);
    let still = running.try_wait().unwrap().is_none();
    let _ = running.kill();
    let _ = running.wait();
    let done = done.unwrap();
    assert!(still, "the old program ran through the update");
    assert_eq!(done.exe, inst.exe);
    assert_eq!(std::fs::read(&inst.exe).unwrap(), new_program(HERE));
    tester(&inst.exe, Version(9, 9, 9)).unwrap();
    let old = update::old_of(&inst.exe);
    assert_eq!(std::fs::read(&old).unwrap(), old_bytes);
    assert!(d.join(APK_NEW).exists());
    assert!(!d.join(apk_shipped()).exists());
    assert!(temps(&d).is_empty(), "{:?}", temps(&d));
    // the start after: the .old removed (Windows lets go of an ended
    // program's file a moment later)
    let t = Instant::now();
    loop {
        update::cleanup(&inst.exe);
        if !old.exists() {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "the .old stays");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(std::fs::read(&inst.exe).unwrap(), new_program(HERE));
    std::fs::remove_dir_all(&d).unwrap();
}
