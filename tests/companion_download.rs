//! The companion's download (src/companion_get.rs) against a local server
//! standing in for GitHub: redirects followed to allowed hosts only, the
//! size cap (said and streamed), a time-out on a server that never
//! answers, and the pin checked before anything is kept.
#![cfg(feature = "net")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use axross_android_buddy::companion_get::{Allowed, Web, apk_name, download, fetch, sha256};

/// A tiny HTTP/1.1 server: each request's path → (status, headers, body);
/// "/hang" is read and never answered.
/// An answer: status, headers, body.
type Answer = (u16, Vec<(String, String)>, Vec<u8>);

fn server(routes: fn(&str, u16) -> Answer) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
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

const APK: &[u8] = b"PK\x03\x04 the stand-in companion release";

fn routes(path: &str, port: u16) -> Answer {
    let loc = |to: String| vec![("Location".to_owned(), to)];
    match path {
        "/releases/download/v0.2.0/apk" => {
            (302, loc(format!("http://127.0.0.1:{port}/asset")), vec![])
        }
        "/asset" => (200, vec![], APK.to_vec()),
        "/away" => (302, loc("http://evil.example/asset".into()), vec![]),
        "/loop" => (302, loc(format!("http://127.0.0.1:{port}/loop")), vec![]),
        "/big-said" => (
            200,
            vec![("Content-Length".into(), "999999999".into())],
            vec![],
        ),
        "/big" => (200, vec![], vec![b'x'; 4096]),
        "/wrong" => (200, vec![], b"PK\x03\x04 not the release".to_vec()),
        _ => (404, vec![], vec![]),
    }
}

fn local(port: u16) -> Allowed {
    Allowed {
        scheme: "http",
        hosts: vec![format!("127.0.0.1:{port}")],
    }
}

#[test]
fn the_download_follows_only_allowed_redirects_within_its_cap_and_time() {
    let port = server(routes);
    let web = Web::new(false, Duration::from_secs(2));
    let a = local(port);
    let u = |p: &str| format!("http://127.0.0.1:{port}{p}");
    // by the tag's address, redirected on the same host: the bytes
    assert_eq!(
        fetch(&web, &u("/releases/download/v0.2.0/apk"), 1 << 20, &a).unwrap(),
        APK
    );
    // a redirect elsewhere is not followed
    let e = fetch(&web, &u("/away"), 1 << 20, &a).unwrap_err();
    assert!(
        e.contains("evil.example") && e.contains("not followed"),
        "{e}"
    );
    // nor are redirects without end
    assert!(
        fetch(&web, &u("/loop"), 1 << 20, &a)
            .unwrap_err()
            .contains("redirects")
    );
    // the size cap: said by the server, and counted while reading
    assert!(
        fetch(&web, &u("/big-said"), 1024, &a)
            .unwrap_err()
            .contains("larger")
    );
    assert!(
        fetch(&web, &u("/big"), 1024, &a)
            .unwrap_err()
            .contains("larger")
    );
    // a server that never answers: a time-out, not a hang
    let t = Instant::now();
    assert!(fetch(&web, &u("/hang"), 1024, &a).is_err());
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    // the program's own rules: https and GitHub only
    assert!(fetch(&web, &u("/asset"), 1024, &Allowed::github()).is_err());
}

#[test]
fn a_download_that_is_not_the_pinned_release_is_never_kept() {
    let port = server(routes);
    let web = Web::new(false, Duration::from_secs(2));
    let cache = buddy_fake::scratch::shared(format!("buddy-dl-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let pin: String = sha256(APK).iter().map(|b| format!("{b:02x}")).collect();
    // SAFETY: set before anything of this binary reads them
    unsafe {
        std::env::set_var("BUDDY_CACHE_DIR", &cache);
        std::env::set_var("BUDDY_COMPANION_TEST_PIN", &pin);
    }
    let a = local(port);
    let e = download(&web, &a, &format!("http://127.0.0.1:{port}/wrong"), "0.2.0").unwrap_err();
    assert!(e.contains("not the companion"), "{e}");
    assert!(
        !cache
            .join("axross-android-buddy/companion")
            .join(apk_name("0.2.0"))
            .exists(),
        "a wrong APK was kept"
    );
    // review 8, N8-L4: a part file under the old fixed name - here a
    // symlink to someone's file - is never written through
    let dir = cache.join("axross-android-buddy/companion");
    std::fs::create_dir_all(&dir).unwrap();
    let victim = cache.join("victim");
    std::fs::write(&victim, b"someone's file").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim, dir.join(format!("{}.part", apk_name("0.2.0")))).unwrap();
    let url = format!("http://127.0.0.1:{port}/releases/download/v0.2.0/apk");
    let d = download(&web, &a, &url, "0.2.0").unwrap();
    assert_eq!(d.bytes, APK);
    let kept = d.kept.expect("kept in the cache folder");
    assert_eq!(kept, dir.join(apk_name("0.2.0")));
    assert_eq!(std::fs::read(&kept).unwrap(), APK);
    assert_eq!(std::fs::read(&victim).unwrap(), b"someone's file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    }
    // two downloads at once: each its own part file, both whole
    let downloads: Vec<_> = (0..2)
        .map(|_| {
            let (a, url) = (a.clone(), url.clone());
            std::thread::spawn(move || {
                download(&Web::new(false, Duration::from_secs(2)), &a, &url, "0.2.0")
            })
        })
        .collect();
    for t in downloads {
        let d = t.join().unwrap().unwrap();
        assert_eq!(d.bytes, APK);
        assert!(d.kept.is_some());
    }
    assert_eq!(std::fs::read(&kept).unwrap(), APK);
    // no part file of ours is left (the planted one is not ours)
    let parts: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".part-"))
        .collect();
    assert!(parts.is_empty(), "{parts:?}");
    let _ = std::fs::remove_dir_all(&cache);
}
