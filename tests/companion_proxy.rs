//! Review 8, N8-L2: the download and a proxy from the environment - the
//! choice pinned. An http:// proxy is used, and it is asked only for a
//! CONNECT tunnel to a host the allow-list let through (TLS then runs end
//! to end through it); a host off the list never reaches it; `NO_PROXY=*`
//! turns it off; a SOCKS proxy (this build has none) is refused, never
//! gone around. One test: the variables are the process's.
#![cfg(feature = "net")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axross_android_buddy::companion_get::{Allowed, Web, fetch};

/// A stand-in proxy: the first line of every request kept, each refused
/// (403), so nothing goes further.
fn proxy() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            let s = s.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut first = String::new();
                let _ = r.read_line(&mut first);
                s.lock().unwrap().push(first.trim().to_owned());
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                }
                let _ = c.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
            });
        }
    });
    (port, seen)
}

/// A stand-in origin: every request counted, each answered with "PK...".
fn origin() -> (u16, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let n = Arc::new(AtomicUsize::new(0));
    let k = n.clone();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            k.fetch_add(1, Ordering::SeqCst);
            let mut r = BufReader::new(c.try_clone().unwrap());
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                    break;
                }
            }
            let _ = c.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nPK\x03\x04ok",
            );
        }
    });
    (port, n)
}

const VARS: [&str; 8] = [
    "ALL_PROXY",
    "all_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
];

fn set(vars: &[(&str, String)]) {
    // SAFETY: the one test of this binary; no other thread reads them
    unsafe {
        for v in VARS {
            std::env::remove_var(v);
        }
        for (k, v) in vars {
            std::env::set_var(k, v);
        }
    }
}

#[test]
fn the_download_uses_an_environment_proxy_for_allowed_hosts_only() {
    let (pp, seen) = proxy();
    let (op, asked) = origin();
    let via = format!("http://127.0.0.1:{pp}");
    let t = Duration::from_secs(2);

    // HTTPS_PROXY: a CONNECT to the checked host, nothing else
    set(&[("HTTPS_PROXY", via.clone())]);
    let web = Web::new(true, t);
    let gh = Allowed::github();
    let e = fetch(&web, "https://github.com/c0decave/x", 1024, &gh).unwrap_err();
    assert_eq!(
        *seen.lock().unwrap(),
        ["CONNECT github.com:443 HTTP/1.1"],
        "{e}"
    );
    // a host off the list: refused before any request, the proxy sees none
    for bad in [
        "https://evil.example/x",
        "https://github.com.evil.example/x",
        "https://github.com:8443/x",
        "http://github.com/x",
    ] {
        assert!(fetch(&web, bad, 1024, &gh).is_err(), "{bad}");
    }
    assert_eq!(seen.lock().unwrap().len(), 1);

    // HTTP_PROXY and ALL_PROXY are taken too (ureq: for every scheme)
    for var in ["HTTP_PROXY", "ALL_PROXY", "http_proxy"] {
        set(&[(var, via.clone())]);
        let _ = fetch(&Web::new(true, t), "https://github.com/x", 1024, &gh);
        assert_eq!(
            seen.lock().unwrap().last().map(String::as_str),
            Some("CONNECT github.com:443 HTTP/1.1"),
            "{var}"
        );
    }
    let through = seen.lock().unwrap().len();

    // NO_PROXY=*: no proxy - straight to the host
    set(&[("HTTPS_PROXY", via.clone()), ("NO_PROXY", "*".into())]);
    let local = Allowed {
        scheme: "http",
        hosts: vec![format!("127.0.0.1:{op}")],
    };
    let url = format!("http://127.0.0.1:{op}/asset");
    assert_eq!(
        fetch(&Web::new(false, t), &url, 1024, &local).unwrap(),
        b"PK\x03\x04ok"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(
        seen.lock().unwrap().len(),
        through,
        "NO_PROXY=* used the proxy"
    );

    // a SOCKS proxy: refused, neither the proxy nor the host is asked
    for socks in ["socks5://127.0.0.1:{pp}", "socks5h://127.0.0.1:{pp}"] {
        set(&[("ALL_PROXY", socks.replace("{pp}", &pp.to_string()))]);
        let e = fetch(&Web::new(false, t), &url, 1024, &local).unwrap_err();
        assert!(e.contains("SOCKS") && e.contains("NO_PROXY=*"), "{e}");
    }
    assert_eq!(
        asked.load(Ordering::SeqCst),
        1,
        "a SOCKS proxy was gone around"
    );
    assert_eq!(seen.lock().unwrap().len(), through);
    // ... unless NO_PROXY leaves the host out
    set(&[
        ("ALL_PROXY", format!("socks5://127.0.0.1:{pp}")),
        ("NO_PROXY", "*".into()),
    ]);
    assert!(fetch(&Web::new(false, t), &url, 1024, &local).is_ok());
    set(&[]);
}
