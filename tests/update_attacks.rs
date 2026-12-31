//! Review 9's attacks on the updater (src/update.rs), kept as regression
//! tests: a malicious local release server signing with a test key -
//! crafted SHA256SUMS, archives (traversal, links, device entries, setuid
//! modes, bombs, duplicates) and redirect chains - and the findings L3
//! (`.old`, other APKs) and L4 (the archive's time limits) as fixed.
//!
//! `a12` reads the real v0.1.0 release: `REV9_REL=<folder>` with its
//! `SHA256SUMS`, `SHA256SUMS.sig` and three archives (`gh release download
//! v0.1.0`); skipped without it.
#![cfg(all(unix, feature = "updater"))]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use axross_android_buddy::companion_get::{Allowed, Web};
use axross_android_buddy::update::{
    self, Install, Kind, Progress, Source, Version, check, fetch_bytes, gunzip, install,
    parse_release, parse_sums, tar_files, unpack, verify_signature, zip_files,
};
use ring::signature::{Ed25519KeyPair, KeyPair};

type Answer = (u16, Vec<(String, String)>, Vec<u8>);
type Routes = Arc<dyn Fn(&str, u16) -> Answer + Send + Sync>;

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
                let (status, headers, body) = routes(&path, port);
                let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                for (k, v) in headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                let _ = c.write_all(out.as_bytes());
                let _ = c.write_all(&body);
            });
        }
    });
    port
}

fn web() -> Web {
    Web::new(false, Duration::from_secs(5))
}

fn local(port: u16) -> Allowed {
    Allowed {
        scheme: "http",
        hosts: vec![format!("127.0.0.1:{port}")],
    }
}

fn tar_raw(out: &mut Vec<u8>, name: &str, data: &[u8], mode: u32, kind: u8, link: &str) {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
    h[108..115].copy_from_slice(b"0000000");
    h[116..123].copy_from_slice(b"0000000");
    h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
    h[136..147].copy_from_slice(b"00000000000");
    h[156] = kind;
    h[157..157 + link.len()].copy_from_slice(link.as_bytes());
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
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

const NEW: &str = "9.9.9";
const ARCHIVE: &str = "axross-android-buddy-9.9.9-linux-x86_64.tar.gz";
const FOLDER: &str = "axross-android-buddy-9.9.9-linux-x86_64";
const PROG: &str = "axross-android-buddy";

fn sha(b: &[u8]) -> String {
    update::hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
}

fn key() -> Ed25519KeyPair {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

// ---------------------------------------------------------------- sums

#[test]
fn a01_sums_edges() {
    let h = "ab".repeat(32);
    // CRLF: accepted (lines() drops the \r)
    let s = parse_sums(&format!("{h}  a.tar.gz\r\n{h} *b.zip\r\n")).unwrap();
    assert_eq!(s[0].0, "a.tar.gz");
    // uppercase hex: accepted
    assert!(parse_sums(&format!("{}  a\n", h.to_uppercase())).is_ok());
    // sub folders, traversal, absolute, dot names: the whole file refused
    for bad in ["sub/a", "../a", "/a", ".a", "a b", "a\\b", "./a", "a\u{0}"] {
        assert!(parse_sums(&format!("{h}  {bad}\n")).is_err(), "{bad:?}");
    }
    // tab, leading space, three spaces, "**", missing name, short hash
    for bad in [
        format!("{h}\ta\n"),
        format!(" {h}  a\n"),
        format!("{h}   a\n"),
        format!("{h} **a\n"),
        format!("{h}\n"),
        format!("{}  a\n", &h[..62]),
        format!("\u{feff}{h}  a\n"),
    ] {
        assert!(parse_sums(&bad).is_err(), "{bad:?}");
    }
    // duplicates, also " " vs "*" forms of one name
    assert!(parse_sums(&format!("{h}  a\n{h} *a\n")).is_err());
    // a lone \r line break (old Mac): one line, name with \r -> refused
    assert!(parse_sums(&format!("{h}  a\r{h}  b\n")).is_err());
}

// ---------------------------------------------------------------- versions

#[test]
fn a02_versions_and_tags() {
    for bad in [
        "v1.2.3-rc.1",
        "v1.2.3+build",
        "V1.2.3",
        "v 1.2.3",
        "v1.2.3\n",
        "v1.2",
        "v1.2.3.4",
        "v+1.2.3",
        "v1.2.3 ",
        "v１.2.3",
        "v1234567.0.0",
    ] {
        assert!(Version::parse(bad).is_none(), "{bad:?}");
    }
    let rel = |tag: &str, pre: bool, draft: bool| {
        let j =
            serde_json::json!({"tag_name": tag, "prerelease": pre, "draft": draft, "assets": []});
        parse_release(j.to_string().as_bytes(), "https://x/")
    };
    assert!(rel("v1.2.3", false, false).is_ok());
    assert!(rel("1.2.3", false, false).is_err(), "no v");
    assert!(rel("v01.2.3", false, false).is_err(), "leading zero");
    assert!(rel("v1.2.3", true, false).is_err());
    assert!(rel("v1.2.3", false, true).is_err());
    // "prerelease": "true" (a string) - not a bool: let through (review 9,
    // I1: the signed SHA256SUMS is what counts; noted, not changed)
    let j = serde_json::json!({"tag_name": "v1.2.3", "prerelease": "true", "assets": []});
    assert!(parse_release(j.to_string().as_bytes(), "https://x/").is_ok());
    // an asset at another URL or with a path name is dropped
    let j = serde_json::json!({"tag_name": "v1.2.3", "assets": [
        {"name": "a.tar.gz", "browser_download_url": "https://evil/v1.2.3/a.tar.gz", "size": 1},
        {"name": "../a", "browser_download_url": "https://x/v1.2.3/../a", "size": 1},
        {"name": "b.tar.gz", "browser_download_url": "https://x/v1.2.3/b.tar.gz", "size": 1}
    ]});
    let r = parse_release(j.to_string().as_bytes(), "https://x/").unwrap();
    assert_eq!(r.assets.len(), 1);
    assert_eq!(r.assets[0].name, "b.tar.gz");
}

// ---------------------------------------------------------------- signature

#[test]
fn a03_signature_strictness() {
    let k = key();
    let pk: [u8; 32] = k.public_key().as_ref().try_into().unwrap();
    let data = b"sums";
    let sig = k.sign(data).as_ref().to_vec();
    assert!(verify_signature(data, &sig, &[pk]).is_ok());
    // s + L (non-canonical): ring refuses
    const L: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let mut m = sig.clone();
    let mut carry = 0u16;
    for i in 0..32 {
        let v = u16::from(m[32 + i]) + u16::from(L[i]) + carry;
        m[32 + i] = v as u8;
        carry = v >> 8;
    }
    assert!(
        verify_signature(data, &m, &[pk]).is_err(),
        "malleated s accepted"
    );
    // sizes, all-zero key, empty key list
    assert!(verify_signature(data, &sig[..63], &[pk]).is_err());
    let mut long = sig.clone();
    long.push(0);
    assert!(verify_signature(data, &long, &[pk]).is_err());
    assert!(verify_signature(data, &sig, &[[0u8; 32]]).is_err());
    assert!(verify_signature(data, &sig, &[]).is_err());
    // the compiled-in keys: exactly one, and the test's key is not one
    assert_eq!(update::trusted_keys().len(), 1);
    assert!(!update::trusted_keys().contains(&pk));
}

// ---------------------------------------------------------------- redirects

#[test]
fn a04_redirect_chains() {
    // (a user-info "@" put together here: the address itself is the attack)
    const AT: char = '@';
    let port = server(Arc::new(|path: &str, port: u16| {
        let loc = |to: String| vec![("Location".to_owned(), to)];
        if let Some(n) = path.strip_prefix("/r/") {
            let n: usize = n.parse().unwrap();
            if n == 0 {
                return (200, vec![], b"end".to_vec());
            }
            return (
                302,
                loc(format!("http://127.0.0.1:{port}/r/{}", n - 1)),
                vec![],
            );
        }
        match path {
            "/at" => (
                301,
                loc(format!("http://127.0.0.1:{port}{AT}evil.example/x")),
                vec![],
            ),
            "/bs" => (
                307,
                loc(format!("http://127.0.0.1:{port}\\{AT}evil.example/x")),
                vec![],
            ),
            "/rel" => (302, loc("/r/0".into()), vec![]),
            "/proto" => (302, loc("//evil.example/x".into()), vec![]),
            "/none" => (302, vec![], vec![]),
            "/big" => (200, vec![], vec![0u8; 5000]),
            "/304" => (304, vec![], vec![]),
            _ => (404, vec![], vec![]),
        }
    }));
    let a = local(port);
    let u = |p: &str| format!("http://127.0.0.1:{port}{p}");
    assert_eq!(fetch_bytes(&web(), &a, &u("/r/5"), 100).unwrap(), b"end");
    let e = fetch_bytes(&web(), &a, &u("/r/6"), 100).unwrap_err();
    assert!(e.contains("redirects"), "{e}");
    for p in ["/at", "/bs", "/rel", "/proto", "/none", "/304"] {
        let e = fetch_bytes(&web(), &a, &u(p), 100).unwrap_err();
        eprintln!("{p}: {e}");
    }
    let e = fetch_bytes(&web(), &a, &u("/big"), 4999).unwrap_err();
    assert!(e.contains("larger"), "{e}");
    // allow-list parse corner cases (production, https)
    let gh = Source::github().allowed;
    for bad in [
        "https://github.com@evil.example/",
        "https://evil.example\\@github.com/",
        "https://github.com:8443/",
        "https://github.com./",
        "https://GITHUB.COM.evil.example/",
        "http://github.com/",
        "HTTPS://evil.example/",
        "https://[::1]/",
        "https://github.com%2eevil.example/",
    ] {
        assert!(gh.check(bad).is_err(), "{bad}");
    }
    assert!(gh.check("https://GitHub.com:443/x").is_ok());
}

// ---------------------------------------------------------------- archives

fn tar_with(entries: &[(&str, &[u8], u32, u8, &str)]) -> Vec<u8> {
    let mut t = Vec::new();
    for (n, d, m, k, l) in entries {
        tar_raw(&mut t, n, d, *m, *k, l);
    }
    t.extend_from_slice(&[0u8; 1024]);
    gzip(&t)
}

#[test]
fn a05_tar_traversal_links_and_types() {
    let p = format!("{FOLDER}/{PROG}");
    // symlink, hardlink, fifo, char device, dir named as the program: no program
    for kind in *b"123456" {
        let g = tar_with(&[(&p, b"", 0o755, kind, "/bin/sh")]);
        assert!(unpack(ARCHIVE, &g, PROG).is_err(), "type {}", kind as char);
    }
    // traversal and absolute and other folders: no program
    for name in [
        format!("../{PROG}"),
        format!("/{FOLDER}/{PROG}"),
        format!("{FOLDER}/../{PROG}"),
        format!("{FOLDER}/sub/{PROG}"),
        format!("{FOLDER}//{PROG}"),
        format!("other/{PROG}"),
        PROG.to_string(),
    ] {
        let g = tar_with(&[(&name, b"x", 0o755, b'0', "")]);
        assert!(unpack(ARCHIVE, &g, PROG).is_err(), "{name}");
    }
    // "./folder/prog" is accepted (as GNU tar writes it with ./)
    let g = tar_with(&[(&format!("./{p}"), b"x", 0o755, b'0', "")]);
    assert!(unpack(ARCHIVE, &g, PROG).is_ok());
    // APK named with traversal: refused as an APK
    let g = tar_with(&[
        (&p, b"x", 0o755, b'0', ""),
        (
            &format!("{FOLDER}/../axross-android-companion-1.apk"),
            b"PK",
            0o644,
            b'0',
            "",
        ),
    ]);
    assert!(unpack(ARCHIVE, &g, PROG).unwrap().apk.is_none());
    // a GNU long name ("L") onto a symlink: ignored
    let mut t = Vec::new();
    let long = format!("{p}\0");
    tar_raw(&mut t, "././@LongLink", long.as_bytes(), 0o644, b'L', "");
    tar_raw(&mut t, "x", b"", 0o777, b'2', "/bin/sh");
    t.extend_from_slice(&[0u8; 1024]);
    assert!(unpack(ARCHIVE, &gzip(&t), PROG).is_err());
    // duplicate program entries: the LAST wins
    let g = tar_with(&[
        (&p, b"first", 0o755, b'0', ""),
        (&p, b"second", 0o755, b'0', ""),
    ]);
    assert_eq!(unpack(ARCHIVE, &g, PROG).unwrap().program, b"second");
}

#[test]
fn a06_bombs() {
    // a gzip bomb: 8 MB of zeros, limit 1 MB
    let z = gzip(&vec![0u8; 8 << 20]);
    assert!(z.len() < 64 << 10);
    assert!(gunzip(&z, 1 << 20).is_err());
    // a lying ISIZE
    let mut z2 = gzip(b"hello");
    let n = z2.len();
    z2[n - 4..].copy_from_slice(&1u32.to_le_bytes());
    assert!(gunzip(&z2, 1 << 20).is_err());
    // a gzip with FEXTRA length past the end
    let mut z3 = vec![0x1f, 0x8b, 8, 4, 0, 0, 0, 0, 0, 3, 0xff, 0xff];
    z3.extend_from_slice(&[0u8; 20]);
    assert!(gunzip(&z3, 1 << 20).is_err());
    // a tar size field past the end
    let mut t = Vec::new();
    tar_raw(&mut t, "a", b"", 0o644, b'0', "");
    t[124..135].copy_from_slice(b"77777777777");
    t[148..156].copy_from_slice(b"        ");
    let sum: u32 = t[..512].iter().map(|&b| u32::from(b)).sum();
    t[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    assert!(tar_files(&t).is_err());
}

/// A zip whose central directory names one deflated entry `copies` times
/// (each pointing at the same local data).
fn zip_dupes(name: &str, data: &[u8], copies: u16, lie_size: Option<u32>) -> Vec<u8> {
    let comp = miniz_oxide::deflate::compress_to_vec(data, 9);
    let usize_ = lie_size.unwrap_or(data.len() as u32);
    let mut z = Vec::new();
    z.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
    z.extend_from_slice(&[0; 4]);
    z.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    z.extend_from_slice(&usize_.to_le_bytes());
    z.extend_from_slice(&(name.len() as u16).to_le_bytes());
    z.extend_from_slice(&[0, 0]);
    z.extend_from_slice(name.as_bytes());
    z.extend_from_slice(&comp);
    let cd = z.len();
    for _ in 0..copies {
        z.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&[0; 4]);
        z.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        z.extend_from_slice(&usize_.to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&[0; 12]);
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(name.as_bytes());
    }
    let cd_size = z.len() - cd;
    z.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0]);
    z.extend_from_slice(&copies.to_le_bytes());
    z.extend_from_slice(&copies.to_le_bytes());
    z.extend_from_slice(&(cd_size as u32).to_le_bytes());
    z.extend_from_slice(&(cd as u32).to_le_bytes());
    z.extend_from_slice(&[0, 0]);
    z
}

#[test]
fn a07_zip_bombs_and_duplicates() {
    let name = "pack/axross-android-buddy.exe";
    // a size that lies small: inflating past the cap is refused
    let z = zip_dupes(name, &vec![0u8; 4 << 20], 1, Some(10));
    assert!(unpack("pack.zip", &z, "axross-android-buddy.exe").is_err());
    // the same entry named 200 times in the central directory: each one is
    // inflated and kept (no de-duplication) - memory = copies x size
    // (review 9, I2: reachable through a signed archive only; noted)
    let z = zip_dupes(name, &vec![0u8; 1 << 20], 200, None);
    eprintln!("zip of {} bytes", z.len());
    let files = zip_files(&z, &|_| Some(256 << 20)).unwrap();
    let total: usize = files.iter().map(|(_, d)| d.len()).sum();
    eprintln!("zip_files kept {} entries, {} MB", files.len(), total >> 20);
    assert_eq!(files.len(), 200);
    // backslash and drive-style names are never the program
    for n in [
        "pack\\..\\axross-android-buddy.exe",
        "C:/pack/axross-android-buddy.exe",
    ] {
        let z = zip_dupes(n, b"MZ", 1, None);
        assert!(
            unpack("pack.zip", &z, "axross-android-buddy.exe").is_err(),
            "{n}"
        );
    }
}

// ---------------------------------------------------------------- install

struct Release {
    archive: Vec<u8>,
    sums: String,
}

fn serve(r: Release) -> Source {
    let k = key();
    let sig = k.sign(r.sums.as_bytes()).as_ref().to_vec();
    let pk: [u8; 32] = k.public_key().as_ref().try_into().unwrap();
    let port = server(Arc::new(move |path: &str, port: u16| {
        let dl = |n: &str| format!("http://127.0.0.1:{port}/dl/v{NEW}/{n}");
        match path {
            "/latest" => {
                let j = serde_json::json!({"tag_name": format!("v{NEW}"), "draft": false,
                    "prerelease": false, "body": "notes", "assets": [
                    {"name": ARCHIVE, "browser_download_url": dl(ARCHIVE), "size": r.archive.len()},
                    {"name": "SHA256SUMS", "browser_download_url": dl("SHA256SUMS"), "size": r.sums.len()},
                    {"name": "SHA256SUMS.sig", "browser_download_url": dl("SHA256SUMS.sig"), "size": 64}]});
                (200, vec![], j.to_string().into_bytes())
            }
            p if p.ends_with("/SHA256SUMS") => (200, vec![], r.sums.clone().into_bytes()),
            p if p.ends_with("/SHA256SUMS.sig") => (200, vec![], sig.clone()),
            p if p.ends_with(ARCHIVE) => (200, vec![], r.archive.clone()),
            _ => (404, vec![], vec![]),
        }
    }));
    Source {
        latest_url: format!("http://127.0.0.1:{port}/latest"),
        releases_url: format!("http://127.0.0.1:{port}/releases"),
        download_prefix: format!("http://127.0.0.1:{port}/dl/"),
        allowed: local(port),
        keys: vec![pk],
    }
}

fn folder(name: &str, mode: u32) -> (std::path::PathBuf, Install) {
    let d = buddy_fake::scratch::shared(format!("rev9-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let exe = d.join(PROG);
    std::fs::write(&exe, b"#!/bin/sh\necho old\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(mode)).unwrap();
    let i = Install::detect("linux", "x86_64", &exe, false);
    assert_eq!(i.kind, Kind::Folder);
    (d, i)
}

fn program() -> Vec<u8> {
    format!("#!/bin/sh\necho \"axross-android-buddy {NEW}\"\n").into_bytes()
}

#[test]
fn a08_setuid_in_the_archive_or_on_the_old_program_is_not_kept() {
    use std::os::unix::fs::PermissionsExt;
    let p = format!("{FOLDER}/{PROG}");
    let g = tar_with(&[(&p, &program(), 0o6777, b'0', "")]);
    let source = serve(Release {
        sums: format!("{}  {ARCHIVE}\r\n", sha(&g)),
        archive: g,
    });
    let (d, inst) = folder("suid", 0o4755);
    let offer = check(&web(), &source, Version::current(), &inst)
        .unwrap()
        .unwrap();
    install(
        &offer,
        &inst,
        &web(),
        &source,
        &Progress::default(),
        &AtomicBool::new(false),
        &update::version_test,
    )
    .unwrap();
    let mode = std::fs::metadata(&inst.exe).unwrap().permissions().mode() & 0o7777;
    eprintln!("mode after: {mode:o}");
    assert_eq!(mode & 0o7000, 0);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a09_nothing_runs_before_the_hash_is_checked() {
    let p = format!("{FOLDER}/{PROG}");
    let g = tar_with(&[(&p, &program(), 0o755, b'0', "")]);
    // the signed sums name another archive's hash
    let source = serve(Release {
        sums: format!("{}  {ARCHIVE}\n", sha(b"other")),
        archive: g,
    });
    let (d, inst) = folder("order", 0o755);
    let offer = check(&web(), &source, Version::current(), &inst)
        .unwrap()
        .unwrap();
    let ran = Mutex::new(0);
    let e = install(
        &offer,
        &inst,
        &web(),
        &source,
        &Progress::default(),
        &AtomicBool::new(false),
        &|_: &Path, _| {
            *ran.lock().unwrap() += 1;
            Ok(())
        },
    )
    .unwrap_err();
    assert!(e.contains("SHA-256"), "{e}");
    assert_eq!(*ran.lock().unwrap(), 0);
    let left: Vec<_> = std::fs::read_dir(&d)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left.len(), 1, "{left:?}");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a10_sums_with_a_path_or_missing_entry_is_not_offered() {
    let p = format!("{FOLDER}/{PROG}");
    let g = tar_with(&[(&p, &program(), 0o755, b'0', "")]);
    let (d, inst) = folder("sums", 0o755);
    for sums in [
        format!("{}  ./{ARCHIVE}\n", sha(&g)),
        format!("{}  dir/{ARCHIVE}\n", sha(&g)),
        format!("{}  {}\n", sha(&g), ARCHIVE.replace("9.9.9", "9.9.8")),
        format!("{}  {ARCHIVE}\n{}  {ARCHIVE}\n", sha(&g), sha(&g)),
    ] {
        let source = serve(Release {
            sums: sums.clone(),
            archive: g.clone(),
        });
        let e = check(&web(), &source, Version::current(), &inst).unwrap_err();
        eprintln!("{sums:?}: {e}");
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a11_a_symlink_program_in_the_archive_is_not_followed() {
    // a symlink entry named as the program followed by nothing: refused,
    // nothing written
    let p = format!("{FOLDER}/{PROG}");
    let g = tar_with(&[(&p, b"", 0o777, b'2', "/bin/sh")]);
    let source = serve(Release {
        sums: format!("{}  {ARCHIVE}\n", sha(&g)),
        archive: g,
    });
    let (d, inst) = folder("symlink", 0o755);
    let offer = check(&web(), &source, Version::current(), &inst)
        .unwrap()
        .unwrap();
    let e = install(
        &offer,
        &inst,
        &web(),
        &source,
        &Progress::default(),
        &AtomicBool::new(false),
        &update::version_test,
    )
    .unwrap_err();
    assert!(e.contains("holds no"), "{e}");
    assert_eq!(std::fs::read(&inst.exe).unwrap(), b"#!/bin/sh\necho old\n");
    std::fs::remove_dir_all(&d).unwrap();
}

/// The real v0.1.0 release (REV9_REL = a folder with its SHA256SUMS(.sig)
/// and three archives): the compiled-in key verifies the real sums, and
/// the updater's own tar/zip readers find the program in each real archive.
#[test]
fn a12_the_real_010_release_reads() {
    let Some(dir) = std::env::var_os("REV9_REL") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let sums = std::fs::read(dir.join("SHA256SUMS")).unwrap();
    let sig = std::fs::read(dir.join("SHA256SUMS.sig")).unwrap();
    verify_signature(&sums, &sig, &update::trusted_keys()).expect("real signature");
    let parsed = parse_sums(std::str::from_utf8(&sums).unwrap()).unwrap();
    for (os, arch, prog) in [
        ("linux", "x86_64", "axross-android-buddy"),
        ("macos", "aarch64", "axross-android-buddy"),
        ("windows", "x86_64", "axross-android-buddy.exe"),
    ] {
        let i = Install::detect(os, arch, Path::new("/opt/b/x"), false);
        let name = i.asset_name(Version(0, 1, 0)).unwrap();
        let bytes = std::fs::read(dir.join(&name)).unwrap();
        let want = parsed.iter().find(|(n, _)| *n == name).unwrap().1;
        assert_eq!(
            ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref(),
            want
        );
        let t = std::time::Instant::now();
        let u = unpack(&name, &bytes, prog).unwrap_or_else(|e| panic!("{name}: {e}"));
        eprintln!(
            "{name}: program {} bytes in {:?}",
            u.program.len(),
            t.elapsed()
        );
        assert!(u.program.len() > 1 << 20);
    }
}

/// Review 9, L3: on Linux and macOS the start leaves a user's own
/// `<program>.old` (only Windows' update makes one).
#[test]
fn a13_cleanup_keeps_a_users_old_copy_on_unix() {
    let d = buddy_fake::scratch::shared(format!("rev9-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let exe = d.join(PROG);
    std::fs::write(&exe, b"x").unwrap();
    std::fs::write(d.join(format!("{PROG}.old")), b"my backup").unwrap();
    update::cleanup(&exe);
    assert_eq!(
        std::fs::read(d.join(format!("{PROG}.old"))).unwrap(),
        b"my backup"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

/// Review 9, L3: an update replaces the companion APK the old program's
/// release shipped (`NEEDED_RELEASE`) and no other - not the earlier
/// release beside it (0.2.0), nor a build of the user's own.
#[test]
fn a14_update_replaces_only_the_shipped_companion_apk() {
    let p = format!("{FOLDER}/{PROG}");
    let g = tar_with(&[
        (&p, &program(), 0o755, b'0', ""),
        (
            // (the next release's companion: newer than the one shipped,
            // NEEDED_RELEASE)
            &format!("{FOLDER}/axross-android-companion-99.0.0.apk"),
            b"PK new",
            0o644,
            b'0',
            "",
        ),
    ]);
    let source = serve(Release {
        sums: format!("{}  {ARCHIVE}\n", sha(&g)),
        archive: g,
    });
    let (d, inst) = folder("apks", 0o755);
    let shipped =
        axross_android_buddy::companion_get::apk_name(buddy_companion::setup::NEEDED_RELEASE);
    for v in ["0.1.0", "0.2.0", "0.2.0-mine"] {
        std::fs::write(d.join(format!("axross-android-companion-{v}.apk")), b"PK").unwrap();
    }
    // (the shipped one is there too: the update must take it away)
    std::fs::write(d.join(&shipped), b"PK").unwrap();
    let offer = check(&web(), &source, Version::current(), &inst)
        .unwrap()
        .unwrap();
    install(
        &offer,
        &inst,
        &web(),
        &source,
        &Progress::default(),
        &AtomicBool::new(false),
        &update::version_test,
    )
    .unwrap();
    let mut left: Vec<_> = std::fs::read_dir(&d)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    eprintln!("left: {left:?}");
    let mut want: Vec<String> = [
        PROG,
        "axross-android-companion-0.1.0.apk",
        "axross-android-companion-0.2.0-mine.apk",
        "axross-android-companion-0.2.0.apk",
        "axross-android-companion-99.0.0.apk",
    ]
    .iter()
    .map(|s| s.to_string())
    .filter(|n| *n != shipped)
    .collect();
    want.sort();
    assert_eq!(left, want);
    std::fs::remove_dir_all(&d).unwrap();
}

/// Review 9, L4: a download that keeps coming (every read well within the
/// stall limit) is not cut by a fixed time: the archive's overall limit
/// grows with its size (here 1 MB stated: 4 s + 32 s).
#[test]
fn a15_a_slow_steady_download_is_not_cut() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut r = BufReader::new(c.try_clone().unwrap());
        loop {
            let mut h = String::new();
            if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                break;
            }
        }
        let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n");
        for _ in 0..100 {
            if c.write_all(&[0u8; 1000]).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let t = std::time::Instant::now();
    let stall = Duration::from_secs(1);
    let r = fetch_bytes(
        &Web::with_limits(false, stall, update::archive_time_limit(stall, 1 << 20)),
        &local(port),
        &format!("http://127.0.0.1:{port}/a"),
        1 << 20,
    );
    eprintln!("after {:?}: {:?}", t.elapsed(), r.as_ref().map(Vec::len));
    assert_eq!(r.unwrap().len(), 100_000);
}
