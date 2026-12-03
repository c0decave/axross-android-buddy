//! The update (src/update.rs) against a local server standing in for
//! GitHub: a release signed with a key of the test's own. A good release is
//! offered and put in place (the program and the companion APK, atomically,
//! in a folder of the test's); a bad or missing signature, a wrong SHA-256,
//! a downgrade, a pre-release, a redirect off the allow-list, a size over
//! the cap and a server that never answers are all refused - and nothing
//! of the program changes.
#![cfg(all(unix, feature = "updater"))]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use axross_android_buddy::companion_get::{Allowed, Web};
use axross_android_buddy::update::{
    self, Install, Kind, Progress, Source, Version, check, install, version_test,
};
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

const NEW: &str = "9.9.9";
const ARCHIVE: &str = "axross-android-buddy-9.9.9-linux-x86_64.tar.gz";
const APK_NEW: &str = "axross-android-companion-0.3.0.apk";
const APK_OLD: &str = "axross-android-companion-0.2.0.apk";

/// The new "program": answers --version as the release would.
fn new_program() -> Vec<u8> {
    format!("#!/bin/sh\necho \"axross-android-buddy {NEW}\"\n").into_bytes()
}

fn archive() -> Vec<u8> {
    let mut tar = Vec::new();
    let folder = ARCHIVE.trim_end_matches(".tar.gz");
    tar_entry(&mut tar, &format!("{folder}/README.md"), b"readme", 0o644);
    tar_entry(
        &mut tar,
        &format!("{folder}/axross-android-buddy"),
        &new_program(),
        0o755,
    );
    tar_entry(
        &mut tar,
        &format!("{folder}/{APK_NEW}"),
        b"PK the new companion",
        0o644,
    );
    tar.extend_from_slice(&[0u8; 1024]);
    gzip(&tar)
}

fn sha(b: &[u8]) -> String {
    update::hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
}

/// What the stand-in GitHub serves.
#[derive(Clone)]
struct Fake {
    tag: String,
    prerelease: bool,
    archive: Vec<u8>,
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
    fn good() -> Fake {
        let archive = archive();
        Fake {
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
        let sums = format!("{}  {ARCHIVE}\n{}  {APK_NEW}\n", self.sums_hash, sha(b"x"));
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
                    "name": ARCHIVE, "browser_download_url": dl(ARCHIVE),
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
            let Some(name) = path.strip_prefix(&format!("/dl/{}/", f.tag)) else {
                return (404, vec![], vec![]);
            };
            match name {
                "SHA256SUMS" => (200, vec![], sums.clone().into_bytes()),
                "SHA256SUMS.sig" => (200, vec![], sig.clone()),
                n if n == ARCHIVE => match &f.archive_redirect {
                    Some(to) => (302, loc(to), vec![]),
                    None => (200, vec![], f.archive.clone()),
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

/// A release folder of the test's own: the old program and the old APK.
fn folder(name: &str) -> (PathBuf, Install) {
    let d = std::env::temp_dir().join(format!("buddy-update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let exe = d.join("axross-android-buddy");
    std::fs::write(&exe, b"#!/bin/sh\necho old\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(d.join(APK_OLD), b"PK the old companion").unwrap();
    let install = Install::detect("linux", "x86_64", &exe, false);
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

fn unchanged(d: &Path) {
    assert_eq!(
        std::fs::read(d.join("axross-android-buddy")).unwrap(),
        b"#!/bin/sh\necho old\n"
    );
    assert!(d.join(APK_OLD).exists());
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
        &version_test,
    )
}

#[test]
fn a_good_release_is_offered_and_put_in_place() {
    let source = Fake::good().serve();
    let (d, inst) = folder("good");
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
        &version_test,
    )
    .unwrap();
    assert_eq!(done.version, Version(9, 9, 9));
    assert!(done.note.is_none(), "{:?}", done.note);
    let exe = d.join("axross-android-buddy");
    assert_eq!(std::fs::read(&exe).unwrap(), new_program());
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
        0o755
    );
    // the new program runs, the companion APK beside it is the archive's
    version_test(&exe, Version(9, 9, 9)).unwrap();
    assert_eq!(
        std::fs::read(d.join(APK_NEW)).unwrap(),
        b"PK the new companion"
    );
    assert!(!d.join(APK_OLD).exists());
    assert!(temps(&d).is_empty(), "{:?}", temps(&d));
    assert_eq!(
        progress.done.load(std::sync::atomic::Ordering::Relaxed),
        Fake::good().archive.len() as u64
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_bad_or_missing_signature_is_never_offered() {
    let (d, inst) = folder("sig");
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
    unchanged(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_wrong_sha256_changes_nothing() {
    let (d, inst) = folder("hash");
    let source = Fake {
        sums_hash: sha(b"another archive"),
        ..Fake::good()
    }
    .serve();
    let e = run_install(&source, &inst).unwrap_err();
    assert!(e.contains("SHA-256 is not the signed one"), "{e}");
    unchanged(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_downgrade_or_a_pre_release_is_not_offered() {
    let (d, inst) = folder("down");
    for tag in ["v0.1.0", concat!("v", env!("CARGO_PKG_VERSION"))] {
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
    unchanged(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_redirect_off_the_allow_list_is_not_followed() {
    let (d, inst) = folder("redirect");
    let source = Fake {
        archive_redirect: Some("http://evil.example/archive".into()),
        ..Fake::good()
    }
    .serve();
    let e = run_install(&source, &inst).unwrap_err();
    assert!(e.contains("not GitHub"), "{e}");
    let source = Fake {
        latest_redirect: Some("https://evil.example/latest".into()),
        ..Fake::good()
    }
    .serve();
    let e = check(&web(), &source, Version::current(), &inst).unwrap_err();
    assert!(
        e.contains("not an http address") || e.contains("not GitHub"),
        "{e}"
    );
    unchanged(&d);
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
    let (d, inst) = folder("size");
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
    unchanged(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_server_that_never_answers_times_out() {
    let (d, inst) = folder("hang");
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
    unchanged(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_cancel_or_a_program_that_does_not_run_changes_nothing() {
    let source = Fake::good().serve();
    let (d, inst) = folder("cancel");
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
        &version_test,
    )
    .unwrap_err();
    assert!(e.contains("cancelled"), "{e}");
    unchanged(&d);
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
    unchanged(&d);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_folder_that_cannot_be_written_is_left_alone() {
    let (d, inst) = folder("readonly");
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
    unchanged(&d);
    std::fs::remove_dir_all(&d).unwrap();
}
