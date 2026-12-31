//! "Also offer pre-releases" (src/update.rs, check_channel): against a
//! local server standing in for GitHub with a release, a newer
//! pre-release and a newer draft, each signed with the test's key.
//! - off: only the latest release is read (`releases/latest`) - the
//!   pre-release is never offered; a preview user is offered the final
//!   release once it is out;
//! - on: the list is read, drafts are left out, the highest version - the
//!   pre-release - is offered, checked as a release is (signed sums, its
//!   archive's entry), and shown with its channel;
//! - never a downgrade, on either channel;
//! - the window never waits for a check (the check runs on a worker).
#![cfg(feature = "updater")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use axross_android_buddy::companion_get::{Allowed, Web};
use axross_android_buddy::update::{
    Install, Kind, SemVer, Source, Version, check_channel, parse_releases,
};
use ring::signature::{Ed25519KeyPair, KeyPair};

type Routes = Arc<dyn Fn(&str, u16) -> (u16, Vec<u8>) + Send + Sync>;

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
                let (status, body) = routes(&path, port);
                let _ = c.write_all(
                    format!(
                        "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                );
                let _ = c.write_all(&body);
            });
        }
    });
    port
}

fn install() -> Install {
    Install {
        kind: Kind::Folder,
        exe: buddy_fake::scratch::shared("axross-android-buddy"),
        os: "linux",
        arch: "x86_64",
    }
}

/// One release on the fake GitHub: (version, prerelease, draft).
type Rel = (&'static str, bool, bool);

/// The fake GitHub with `releases` (the first that is no draft and no
/// pre-release is `latest`), each with its archive, signed sums and
/// signature.
fn github(releases: &'static [Rel]) -> Source {
    let ours = Arc::new({
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    });
    let public: [u8; 32] = ours.public_key().as_ref().try_into().unwrap();
    let inst = install();
    let key = ours.clone();
    let port = server(Arc::new(move |path: &str, port: u16| {
        let base = format!("http://127.0.0.1:{port}");
        let archive = |v: &str| inst.asset_name(v).unwrap();
        let sums = |v: &str| {
            let a = archive(v);
            let digest: String = ring::digest::digest(&ring::digest::SHA256, a.as_bytes())
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            format!("{digest}  {a}\n")
        };
        let json = |(v, pre, draft): &Rel| {
            let dl = |n: &str| format!("{base}/dl/v{v}/{n}");
            let a = archive(v);
            serde_json::json!({
                "tag_name": format!("v{v}"), "draft": draft, "prerelease": pre,
                "body": format!("notes of {v}"),
                "assets": [
                    {"name": a, "browser_download_url": dl(&a), "size": 1000},
                    {"name": "SHA256SUMS", "browser_download_url": dl("SHA256SUMS"), "size": 100},
                    {"name": "SHA256SUMS.sig", "browser_download_url": dl("SHA256SUMS.sig"), "size": 64},
                ]
            })
        };
        if path == "/latest" {
            return match releases.iter().find(|(_, pre, draft)| !pre && !draft) {
                Some(r) => (200, json(r).to_string().into_bytes()),
                None => (404, Vec::new()),
            };
        }
        if path == "/releases" {
            let list: Vec<_> = releases.iter().map(json).collect();
            return (200, serde_json::Value::Array(list).to_string().into_bytes());
        }
        for (v, _, _) in releases {
            if let Some(f) = path.strip_prefix(&format!("/dl/v{v}/")) {
                return match f {
                    "SHA256SUMS" => (200, sums(v).into_bytes()),
                    "SHA256SUMS.sig" => (200, key.sign(sums(v).as_bytes()).as_ref().to_vec()),
                    _ => (404, Vec::new()),
                };
            }
        }
        (404, Vec::new())
    }));
    Source {
        latest_url: format!("http://127.0.0.1:{port}/latest"),
        releases_url: format!("http://127.0.0.1:{port}/releases"),
        download_prefix: format!("http://127.0.0.1:{port}/dl/"),
        allowed: Allowed {
            scheme: "http",
            hosts: vec![format!("127.0.0.1:{port}")],
        },
        keys: vec![public],
    }
}

fn web() -> Web {
    Web::new(false, Duration::from_secs(5))
}

fn v(s: &str) -> SemVer {
    SemVer::parse(s).unwrap()
}

/// What a check offers: (version, label), or None.
fn offered(source: &Source, current: &str, pre: bool) -> Option<(String, String)> {
    check_channel(&web(), source, &v(current), &install(), pre)
        .unwrap()
        .map(|o| (o.release.version.to_string(), o.release.label()))
}

const LIST: &[Rel] = &[
    // (newest first, as GitHub lists them: a draft, a pre-release, the
    // release)
    ("9.10.0", false, true),
    ("9.10.0-preview.2", true, false),
    ("9.9.9", false, false),
    ("9.10.0-preview.1", true, false),
];

#[test]
fn off_only_the_latest_release_is_offered() {
    let s = github(LIST);
    assert_eq!(
        offered(&s, "9.9.0", false),
        Some(("9.9.9".into(), "9.9.9".into()))
    );
    // (on the release itself: nothing; the pre-release is not offered)
    assert_eq!(offered(&s, "9.9.9", false), None);
}

#[test]
fn on_the_highest_version_is_offered_drafts_never() {
    let s = github(LIST);
    assert_eq!(
        offered(&s, "9.9.0", true),
        Some((
            "9.10.0-preview.2".into(),
            "9.10.0-preview.2 (pre-release)".into()
        ))
    );
    assert_eq!(
        offered(&s, "9.10.0-preview.1", true),
        Some((
            "9.10.0-preview.2".into(),
            "9.10.0-preview.2 (pre-release)".into()
        ))
    );
    // (the draft 9.10.0 is never taken: on preview.2 there is nothing)
    assert_eq!(offered(&s, "9.10.0-preview.2", true), None);
}

#[test]
fn a_preview_user_is_offered_the_final_release_and_never_a_downgrade() {
    let s = github(&[
        ("9.10.0", false, false),
        ("9.10.0-rc.1", true, false),
        ("9.9.9", false, false),
    ]);
    // off: the final release is offered to a preview
    assert_eq!(
        offered(&s, "9.10.0-preview.3", false),
        Some(("9.10.0".into(), "9.10.0".into()))
    );
    // on: the release is the highest (an rc is below it)
    assert_eq!(
        offered(&s, "9.10.0-preview.3", true),
        Some(("9.10.0".into(), "9.10.0".into()))
    );
    // never a downgrade: on the release, an rc or an older release is not
    // offered, on either channel
    for pre in [false, true] {
        assert_eq!(offered(&s, "9.10.0", pre), None);
        assert_eq!(offered(&s, "9.11.0-preview.1", pre), None);
    }
}

#[test]
fn a_pre_release_is_checked_as_a_release_is() {
    // a pre-release signed with another key: an error, never an offer
    let s = github(&[("9.10.0-preview.1", true, false), ("9.9.9", false, false)]);
    let mut other = s.clone();
    other.keys = vec![[7u8; 32]];
    let e = check_channel(&web(), &other, &v("9.9.0"), &install(), true).unwrap_err();
    assert!(e.contains("not signed"), "{e}");
}

#[test]
fn semver_order() {
    let mut list = [
        "0.2.0",
        "0.2.0-rc.1",
        "0.2.0-preview.10",
        "0.2.0-preview.2",
        "0.1.2",
        "0.2.0-preview.1",
    ]
    .map(v);
    list.sort();
    assert_eq!(
        list.map(|x| x.to_string()),
        [
            "0.1.2",
            "0.2.0-preview.1",
            "0.2.0-preview.2",
            "0.2.0-preview.10",
            "0.2.0-rc.1",
            "0.2.0"
        ]
    );
    assert!(v("0.2.0") == Version(0, 2, 0));
    for bad in [
        "0.2",
        "0.2.0-",
        "0.2.0-a..b",
        "0.2.0-01",
        "0.2.0+build",
        "0.2.0-a b",
    ] {
        assert!(SemVer::parse(bad).is_none(), "{bad}");
    }
    // (a list's drafts and non-version tags are left out)
    let body = serde_json::json!([
        {"tag_name": "v1.0.0", "draft": true, "prerelease": false, "assets": []},
        {"tag_name": "nightly", "draft": false, "prerelease": true, "assets": []},
        {"tag_name": "v0.9.0-rc.1", "draft": false, "prerelease": true, "assets": []},
    ])
    .to_string();
    let r = parse_releases(body.as_bytes(), "https://x/").unwrap();
    assert_eq!(r.len(), 1);
    assert!(r[0].prerelease && r[0].version == v("0.9.0-rc.1"));
}
