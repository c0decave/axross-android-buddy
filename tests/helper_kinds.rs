//! Every ADB helper is known in every place a release needs it: a new kind
//! that is missing somewhere fails here (review clipboard-1, H3).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axross_android_buddy::companion_update::{JAR_KINDS, min_helper};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn file(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn every_jar_the_program_names_is_a_known_kind() {
    let mut files = Vec::new();
    sources(&root().join("src"), &mut files);
    let mut named = BTreeSet::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for part in text.split("\"axross-adb-").skip(1) {
            if let Some((kind, rest)) = part.split_once('-')
                && rest.starts_with("{version}.jar")
                && !kind.contains('{')
            {
                named.insert(kind.to_owned());
            }
        }
    }
    let known: BTreeSet<String> = JAR_KINDS.iter().map(|k| (*k).to_owned()).collect();
    assert_eq!(named, known, "a helper jar_name() and JAR_KINDS differ");
}

#[test]
fn every_kind_is_fetched_packed_and_trusted() {
    let fetch = file("scripts/fetch_companion.py");
    let workflow = file(".github/workflows/release.yml");
    let windows = &workflow[workflow.find("\n  windows:\n").expect("the windows job")..];
    for kind in JAR_KINDS {
        assert!(min_helper(kind).is_some(), "{kind}: no min_helper");
        assert!(
            fetch.contains(&format!("\n    \"{kind}\": (ROOT")),
            "{kind}: fetch_companion.py does not fetch it"
        );
        let var = format!("{}_JAR", kind.to_uppercase());
        assert_eq!(
            workflow
                .matches(&format!("fetch_companion.py --{kind} companion"))
                .count(),
            3,
            "{kind}: not fetched by all three release jobs"
        );
        assert_eq!(
            workflow.matches(&format!("echo \"{var}=$jar\"")).count(),
            3,
            "{kind}: {var} not set by all three release jobs"
        );
        assert!(
            windows.contains(&format!("Copy-Item $env:{var} ")),
            "{kind}: not in the Windows zip"
        );
        for script in ["scripts/pack_release.sh", "scripts/build_macos_app.sh"] {
            let s = file(script);
            assert!(
                s.contains(&format!("${{{var}:"))
                    && s.contains(&format!("axross-adb-{kind}-*.jar")),
                "{script}: does not take the {kind} helper"
            );
        }
    }
}

/// The clipboard's helper has no released pin yet: the fetch says so and
/// ships nothing, instead of failing the release.
#[cfg(unix)]
#[test]
fn the_unpinned_clipboard_helper_is_left_out() {
    if !axross_android_buddy::clipboard::helper::PINNED.is_empty() {
        return;
    }
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg(root().join("scripts/fetch_companion.py"))
        .args(["--clipboard", "/nonexistent/never-written"])
        .output()
        .expect("python3");
    assert!(out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty());
}
