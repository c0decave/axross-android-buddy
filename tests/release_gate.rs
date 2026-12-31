//! The release gate (review 2, N-M4): the companion release the live view
//! needs must have a pinned digest before the buddy is released. With the
//! `release` feature (a release build) this test fails while it has none,
//! as does the build itself (src/lib.rs); without it, it says so.

use buddy_companion::setup::{NEEDED_RELEASE, PINNED, pinned};

#[test]
fn the_gate_reads_the_pins() {
    assert!(pinned("0.1.3"));
    assert!(!pinned("9.9.9"));
    assert!(
        PINNED
            .iter()
            .all(|(_, d)| d.len() == 64 && d.bytes().all(|c| c.is_ascii_hexdigit()))
    );
}

#[test]
fn the_companion_the_live_view_needs_is_pinned_for_a_release() {
    let ok = pinned(NEEDED_RELEASE);
    if cfg!(feature = "release") || std::env::var("BUDDY_RELEASE_GATE").as_deref() == Ok("1") {
        assert!(ok, "companion {NEEDED_RELEASE} is not pinned: no release");
    } else if !ok {
        eprintln!(
            "release gate: companion {NEEDED_RELEASE} is not pinned yet - a release is refused"
        );
    }
}

/// The phone audio's helper is pinned for a release too (src/lib.rs
/// refuses to compile otherwise).
#[test]
fn the_audio_helper_is_pinned_for_a_release() {
    use axross_android_buddy::audio::helper::{AUDIO_RELEASE, PINNED, pinned};
    assert!(
        PINNED
            .iter()
            .all(|(_, d)| d.len() == 64 && d.bytes().all(|c| c.is_ascii_hexdigit()))
    );
    let ok = pinned(AUDIO_RELEASE);
    if cfg!(feature = "release") || std::env::var("BUDDY_RELEASE_GATE").as_deref() == Ok("1") {
        assert!(
            ok,
            "the phone audio's helper {AUDIO_RELEASE} is not pinned: no release"
        );
    } else if !ok {
        eprintln!(
            "release gate: the phone audio's helper {AUDIO_RELEASE} is not pinned yet - a release is refused"
        );
    }
}

/// The fast mode's helper and Cisco's OpenH264 for this platform are
/// pinned for a release too (src/lib.rs refuses to compile otherwise).
#[test]
fn the_helper_and_openh264_are_pinned_for_a_release() {
    use axross_android_buddy::fastmode::{MIRROR_RELEASE, pinned as helper_pinned};
    use buddy_media::openh264::{TARGET, pinned_for};
    let helper = helper_pinned(MIRROR_RELEASE);
    let h264 = pinned_for(TARGET);
    if cfg!(feature = "release") || std::env::var("BUDDY_RELEASE_GATE").as_deref() == Ok("1") {
        assert!(
            helper,
            "the fast mode's helper {MIRROR_RELEASE} is not pinned: no release"
        );
        assert!(
            h264,
            "OpenH264 is not pinned for {TARGET}: no release (scripts/pin_openh264.py)"
        );
    } else {
        if !helper {
            eprintln!(
                "release gate: the fast mode's helper {MIRROR_RELEASE} is not pinned yet - a release is refused"
            );
        }
        if !h264 {
            eprintln!(
                "release gate: OpenH264 is not pinned for {TARGET} yet - a release is refused"
            );
        }
    }
}

/// The screen-off helper is pinned for a release too (src/lib.rs refuses
/// to compile otherwise) - with the companion APK, the audio helper and
/// the fast mode's helper above, all four of the companion release's
/// files.
#[test]
fn the_screen_off_helper_is_pinned_for_a_release() {
    use axross_android_buddy::display::{DISPLAY_RELEASE, PINNED, pinned};
    assert!(
        PINNED
            .iter()
            .all(|(_, d)| d.len() == 64 && d.bytes().all(|c| c.is_ascii_hexdigit()))
    );
    let ok = pinned(DISPLAY_RELEASE);
    if cfg!(feature = "release") || std::env::var("BUDDY_RELEASE_GATE").as_deref() == Ok("1") {
        assert!(
            ok,
            "the screen-off helper {DISPLAY_RELEASE} is not pinned: no release"
        );
    } else if !ok {
        eprintln!(
            "release gate: the screen-off helper {DISPLAY_RELEASE} is not pinned yet - a release is refused"
        );
    }
}

/// The four pins a release needs are each refused at compile time by
/// src/lib.rs's release gate (`--features release`).
#[test]
fn the_release_build_refuses_every_empty_pin() {
    let lib = file("src/lib.rs");
    for gate in [
        "buddy_companion::setup::pinned(buddy_companion::setup::NEEDED_RELEASE)",
        "audio::helper::pinned(audio::helper::AUDIO_RELEASE)",
        "fastmode::pinned(fastmode::MIRROR_RELEASE)",
        "display::pinned(display::DISPLAY_RELEASE)",
        "buddy_media::openh264::pinned_for(buddy_media::openh264::TARGET)",
    ] {
        let at = lib.find(gate).unwrap_or_else(|| panic!("no gate {gate}"));
        let before = &lib[..at];
        let assert_at = before.rfind("const _: () = assert!(").expect("an assert");
        assert!(
            before[..assert_at]
                .trim_end()
                .ends_with("#[cfg(feature = \"release\")]"),
            "{gate}: not a release build's gate"
        );
    }
}

/// Companion updates (src/companion_update.rs): a release is refused while
/// no companion release key is pinned in security/companion-keys.txt (the
/// build itself refuses too, src/lib.rs).
#[test]
fn the_companion_release_key_is_pinned_for_a_release() {
    let ok = axross_android_buddy::companion_update::key_pinned();
    assert_eq!(
        ok,
        !axross_android_buddy::companion_update::trusted_keys().is_empty()
    );
    if cfg!(feature = "release") || std::env::var("BUDDY_RELEASE_GATE").as_deref() == Ok("1") {
        assert!(
            ok,
            "no companion release key in security/companion-keys.txt: no release"
        );
    } else if !ok {
        eprintln!("release gate: no companion release key pinned yet - a release is refused");
    }
}

/// Review 2, N-L9: the tests' "any companion" switch is off in a release.
#[test]
fn the_tests_trust_switch_is_debug_only() {
    // SAFETY: this test binary reads the variable nowhere else
    unsafe { std::env::set_var("BUDDY_COMPANION_UNPINNED", "1") };
    assert_eq!(
        buddy_companion::setup::test_unpinned(),
        cfg!(debug_assertions)
    );
}

/// The lines of one job of ci.yml (from its "  name:" to the next job).
fn ci_job(name: &str) -> String {
    let ci = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/.github/workflows/ci.yml"
    ))
    .unwrap();
    let mut out = String::new();
    let mut inside = false;
    for l in ci.lines() {
        let job_header =
            l.starts_with("  ") && !l.starts_with("   ") && l.trim_end().ends_with(':');
        if job_header {
            inside = l.trim() == format!("{name}:");
        }
        if inside {
            out.push_str(l);
            out.push('\n');
        }
    }
    assert!(!out.is_empty(), "no job {name} in ci.yml");
    out
}

/// Review 3, N3-L1: the release gate builds (build scripts, proc macros)
/// only after the supply-chain gate passed.
#[test]
fn ci_the_release_gate_waits_for_the_supply_chain_gate() {
    let job = ci_job("release-gate");
    assert!(
        job.lines()
            .any(|l| l.trim_start().starts_with("needs:") && l.contains("supply-chain")),
        "{job}"
    );
}

/// Review 3, N3-L2: the binaries a tag publishes are built with the release
/// feature (so never unpinned), and only after the release gate.
#[test]
fn ci_tag_builds_are_release_builds_after_the_gate() {
    let job = ci_job("test");
    assert!(
        job.lines()
            .any(|l| l.trim_start().starts_with("needs:") && l.contains("release-gate")),
        "{job}"
    );
    let build = job
        .lines()
        .find(|l| l.contains("cargo build --release"))
        .expect("a release build");
    assert!(
        build.contains("--features release") && build.contains("refs/tags/"),
        "{build}"
    );
}

// --- the release pipeline (review 4, N4-M3) ------------------------------

fn file(rel: &str) -> String {
    std::fs::read_to_string(format!("{}/{rel}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The lines of one job of a workflow (from its "  name:" to the next job).
fn job(workflow: &str, name: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for l in workflow.lines() {
        let job_header =
            l.starts_with("  ") && !l.starts_with("   ") && l.trim_end().ends_with(':');
        if job_header {
            inside = l.trim() == format!("{name}:");
        }
        if inside {
            out.push_str(l);
            out.push('\n');
        }
    }
    assert!(!out.is_empty(), "no job {name} in release.yml");
    out
}

/// The lines that run (comments left out).
fn code(s: &str) -> Vec<&str> {
    s.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect()
}

/// A tag builds every platform as a release build, after the gates and
/// tests, and makes a draft release with SHA256SUMS.
#[test]
fn a_tag_builds_linux_macos_and_windows_after_the_gates() {
    let wf = file(".github/workflows/release.yml");
    assert!(wf.contains("tags: [\"v*.*.*\"]"), "a tag starts it");
    assert!(
        job(&wf, "ci").contains("uses: ./.github/workflows/ci.yml"),
        "the gates and tests run first"
    );
    for platform in ["linux", "macos", "windows"] {
        let j = job(&wf, platform);
        assert!(j.contains("needs: [check, ci]"), "{platform}: {j}");
        let builds: Vec<&str> = code(&j)
            .into_iter()
            .filter(|l| l.contains("cargo build"))
            .collect();
        assert!(!builds.is_empty(), "{platform} builds nothing");
        for b in builds {
            assert!(
                b.contains("--release --locked --features release"),
                "{platform}: not a release build: {b}"
            );
        }
        // its licences, checked against Cargo.lock, go with it
        assert!(
            j.contains("third_party_licenses.py") && j.contains("--check THIRD_PARTY_LICENSES"),
            "{platform}: {j}"
        );
    }
    let linux = job(&wf, "linux");
    assert!(linux.contains("container: almalinux:9"));
    assert!(linux.contains("scripts/glibc_floor.py target/release/axross-android-buddy 2.34"));
    assert!(linux.contains("scripts/pack_release.sh") && linux.contains("linux-x86_64"));
    let mac = job(&wf, "macos");
    assert!(mac.contains("aarch64-apple-darwin") && mac.contains("x86_64-apple-darwin"));
    assert!(mac.contains("lipo -create"));
    assert!(mac.contains("macos-universal") && mac.contains("build_macos_app.sh"));
    assert!(mac.contains("dist/*.dmg"));
    let win = job(&wf, "windows");
    assert!(win.contains("pe_subsystem.py target/release/axross-android-buddy.exe gui"));
    assert!(win.contains("windows-x64") && win.contains("dist/*.zip"));
    // (no bare .exe without its licences: there is no updater to fetch it;
    // the C runtime linked in - review 5, N5-L13)
    assert!(!win.contains("dist/*.exe") && !win.contains("\"dist/$name.exe\""));
    assert!(win.contains("VCRUNTIME140"));
    for f in ["LICENSE", "THIRD_PARTY_LICENSES.md"] {
        assert!(win.contains(f), "the zip without {f}");
    }
    // (a step's name with ": " in it is no YAML: the workflow would not
    // even load)
    for l in code(&wf) {
        if let Some(name) = l.trim_start().strip_prefix("- name: ") {
            assert!(!name.contains(": "), "not YAML: {l}");
        }
    }
    let rel = job(&wf, "release");
    assert!(rel.contains("needs: [check, linux, macos, windows]"));
    assert!(rel.contains("sha256sum -- * > SHA256SUMS"));
    assert!(rel.contains("attest-build-provenance"));
    assert!(
        rel.contains("--draft"),
        "published only by hand, after signing"
    );
}

/// No key in CI: no secret is used, nothing is signed there (the
/// maintainer signs SHA256SUMS with scripts/sign_release.py).
#[test]
fn the_release_workflow_never_signs_or_reads_a_secret() {
    let wf = file(".github/workflows/release.yml");
    for l in code(&wf) {
        assert!(!l.contains("secrets."), "a secret in the release: {l}");
        for step in [
            "sign_release.py sign",
            "sign_release.py release",
            "sign_release.py pubkey",
        ] {
            assert!(!l.contains(step), "signing in CI: {l}");
        }
        assert!(!l.contains("--key"), "a key in CI: {l}");
    }
    let sign = file("scripts/sign_release.py");
    assert!(sign.contains("security\" / \"release-keys.txt"));
    assert!(sign.contains("is not pinned"));
    file("security/release-keys.txt");
    file("docs/RELEASING.md");
}

/// One version: every crate takes the workspace's, the CHANGELOG has its
/// section (the release workflow checks the tag against both).
#[test]
fn one_version_and_its_changelog_section() {
    let v = env!("CARGO_PKG_VERSION");
    let root = file("Cargo.toml");
    assert!(root.contains("[workspace.package]"));
    assert!(root.contains(&format!("\nversion = \"{v}\"\n")), "{v}");
    assert!(root.contains("version.workspace = true"));
    let crates = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/crates")).unwrap();
    for c in crates {
        let p = c.unwrap().path().join("Cargo.toml");
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(t.contains("\nversion.workspace = true\n"), "{p:?}");
    }
    assert!(!v.starts_with("0.0."), "still {v}");
    let changelog = file("CHANGELOG.md");
    assert!(
        changelog
            .lines()
            .any(|l| l.starts_with(&format!("## {v} "))),
        "no '## {v} ' section in CHANGELOG.md"
    );
}

/// Review 012-ui L6: the README's download table and the full README's
/// status name this version - the README packed into a release never
/// sends people to the one before.
#[test]
fn the_readmes_name_this_version() {
    let v = env!("CARGO_PKG_VERSION");
    let readme = file("README.md");
    assert!(
        readme.contains(&format!(
            "[{v} release](https://github.com/c0decave/axross-android-buddy/releases/tag/v{v})"
        )),
        "README.md's download names another release than {v}"
    );
    for kind in [
        "linux-x86_64.tar.gz",
        "macos-universal.dmg",
        "windows-x64.zip",
    ] {
        assert!(
            readme.contains(&format!("axross-android-buddy-{v}-{kind}")),
            "README.md: no {v} {kind}"
        );
    }
    let full = file("docs/README-full.md");
    assert!(
        full.contains(&format!("**Status: {v}")) && full.contains(&format!("releases/tag/v{v})")),
        "docs/README-full.md's status names another version than {v}"
    );
}

/// crates.io (docs/RELEASING.md, "crates.io"): the workspace's crates are
/// axross-buddy-<x>, buddy_<x> in Rust, each named in
/// [workspace.dependencies] with "=" + the workspace's version; every
/// published crate has the metadata crates.io shows and its LICENSE;
/// buddy-fake stays unpublished; scripts/publish_crates.sh names them all.
#[test]
fn the_crates_are_ready_for_crates_io() {
    let v = env!("CARGO_PKG_VERSION");
    let root: toml::Table = file("Cargo.toml").parse().unwrap();
    let ws = root["workspace"].as_table().unwrap();
    let deps = ws["dependencies"].as_table().unwrap();
    let script = file("scripts/publish_crates.sh");
    let licence = file("LICENSE");
    assert!(
        root["package"].get("publish").is_none(),
        "the program is published"
    );
    for c in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/crates")).unwrap() {
        let dir = c.unwrap().path();
        let folder = dir.file_name().unwrap().to_str().unwrap().to_owned();
        let m: toml::Table = std::fs::read_to_string(dir.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let p = m["package"].as_table().unwrap();
        let name = p["name"].as_str().unwrap();
        if folder == "buddy-fake" {
            assert_eq!(name, "buddy-fake");
            assert_eq!(
                p["publish"].as_bool(),
                Some(false),
                "buddy-fake is the tests' only"
            );
            continue;
        }
        let x = folder.strip_prefix("buddy-").unwrap();
        assert_eq!(name, format!("axross-buddy-{x}"), "{folder}");
        assert_eq!(
            m["lib"]["name"].as_str(),
            Some(format!("buddy_{x}").as_str()),
            "{folder}"
        );
        assert!(p.get("publish").is_none(), "{folder} is published");
        let dep = deps[name].as_table().unwrap();
        assert_eq!(
            dep["path"].as_str(),
            Some(format!("crates/{folder}").as_str())
        );
        assert_eq!(
            dep["version"].as_str(),
            Some(format!("={v}").as_str()),
            "{name}"
        );
        for key in ["description", "readme", "keywords", "categories", "include"] {
            assert!(p.contains_key(key), "{folder}: {key}");
        }
        for key in ["license", "repository", "rust-version"] {
            assert!(
                p[key]["workspace"].as_bool() == Some(true),
                "{folder}: {key}"
            );
        }
        assert!(
            p["keywords"].as_array().unwrap().len() <= 5,
            "{folder}: crates.io takes 5 keywords"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("LICENSE")).unwrap(),
            licence,
            "{folder}"
        );
        assert!(dir.join("README.md").is_file(), "{folder}");
        // (the copyright line beside the verbatim licence text, packed too)
        assert!(dir.join("NOTICE").is_file(), "{folder}: NOTICE");
        assert!(
            p["include"]
                .as_array()
                .unwrap()
                .contains(&toml::Value::from("/NOTICE")),
            "{folder}: NOTICE not in include"
        );
        assert!(
            script.contains(&format!("\n    {name}\n")),
            "publish_crates.sh: {name}"
        );
    }
    assert!(
        script.contains("\n    axross-android-buddy\n)"),
        "the program comes last"
    );
    // (the oldest Rust it builds with - review 9, I5: not newer than the
    // Rust it is built and tested with, and the READMEs name it)
    let msrv = ws["package"]["rust-version"].as_str().unwrap();
    let minor = |v: &str| -> (u32, u32) {
        let mut p = v.split('.').map(|n| n.parse::<u32>().unwrap());
        (p.next().unwrap(), p.next().unwrap())
    };
    let toolchain = file("rust-toolchain.toml");
    let channel = toolchain
        .lines()
        .find_map(|l| l.strip_prefix("channel = \""))
        .and_then(|l| l.strip_suffix('"'))
        .unwrap();
    assert!(
        minor(msrv) <= minor(channel),
        "rust-version {msrv} is newer than rust-toolchain.toml's {channel}"
    );
    assert!(
        file("README.md").contains(&format!("(Rust {msrv}+)")),
        "README.md: Rust {msrv}+"
    );
    assert!(
        file("docs/README-full.md").contains(&format!("(Rust {msrv} or later")),
        "README-full: Rust {msrv} or later"
    );
}

/// A package's `include` patterns ("/LICENSE", "/src/**/*", "/src/**/*.rs",
/// "/src/*.rs") take *rel* (a path in the package, with "/").
fn packed(include: &[toml::Value], rel: &str) -> bool {
    include.iter().filter_map(|p| p.as_str()).any(|p| {
        let p = p.trim_start_matches('/');
        if let Some((dir, tail)) = p.split_once("/**/") {
            let ext = tail.strip_prefix('*').unwrap_or(tail);
            rel.starts_with(&format!("{dir}/")) && rel.ends_with(ext)
        } else if let Some((dir, ext)) = p.split_once("/*") {
            rel.strip_prefix(&format!("{dir}/"))
                .is_some_and(|r| !r.contains('/') && r.ends_with(ext))
        } else {
            rel == p
        }
    })
}

/// Every file the code compiles in (`include_str!`, `include_bytes!`) is
/// in its crate's package: `cargo install` builds from the packages only.
#[test]
fn what_the_code_compiles_in_is_packed() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut dirs = vec![root.to_path_buf()];
    for c in std::fs::read_dir(root.join("crates")).unwrap() {
        dirs.push(c.unwrap().path());
    }
    let mut seen = 0;
    for dir in dirs {
        let m: toml::Table = std::fs::read_to_string(dir.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        if m["package"].get("publish").and_then(|p| p.as_bool()) == Some(false) {
            continue;
        }
        let include = m["package"]["include"].as_array().unwrap().clone();
        let mut todo = vec![dir.join("src")];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let path = e.unwrap().path();
                if path.is_dir() {
                    todo.push(path);
                    continue;
                }
                if path.extension().is_none_or(|x| x != "rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for mac in ["include_str!(\"", "include_bytes!(\""] {
                    for (i, _) in text.match_indices(mac) {
                        let arg = &text[i + mac.len()..];
                        let arg = &arg[..arg.find('"').unwrap()];
                        // (relative to the file, as the macro takes it)
                        let mut abs = path.parent().unwrap().to_path_buf();
                        for part in arg.split('/') {
                            match part {
                                ".." => assert!(abs.pop()),
                                "." => {}
                                p => abs.push(p),
                            }
                        }
                        let rel = abs
                            .strip_prefix(&dir)
                            .unwrap_or_else(|_| panic!("{path:?}: {arg} lies outside its crate"))
                            .to_string_lossy()
                            .replace('\\', "/");
                        assert!(abs.is_file(), "{path:?}: {arg}");
                        assert!(
                            packed(&include, &rel),
                            "{path:?}: {rel} is not in the package"
                        );
                        seen += 1;
                    }
                }
            }
        }
    }
    // (the release keys, buddy-cert's overlay script)
    assert!(seen >= 2, "{seen}");
    // (and the matcher itself)
    let inc = [
        toml::Value::from("/src/**/*.rs"),
        toml::Value::from("/LICENSE"),
    ];
    assert!(packed(&inc, "src/ui/mod.rs") && packed(&inc, "LICENSE"));
    assert!(!packed(&inc, "src/x.sh") && !packed(&inc, "security/k.txt"));
}

/// The packing scripts put LICENSE and the platform's licences in.
#[test]
fn the_archives_carry_the_licences() {
    let pack = file("scripts/pack_release.sh");
    for f in ["LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.md"] {
        assert!(pack.contains(&format!("\"$DIR/{f}\"")), "{f}");
    }
    let app = file("scripts/build_macos_app.sh");
    assert!(app.contains("Resources/LICENSE") && app.contains("Resources/THIRD_PARTY_LICENSES.md"));
    assert!(app.contains("Resources/NOTICE"));
    file("packaging/macos/Info.plist");
    file("scripts/glibc_floor.py");
}

/// The README, SECURITY.md and CHANGELOG.md in every platform's archive
/// (the Linux and macOS tarballs, the DMG, the Windows zip) go through
/// scripts/release_docs.py: their links into the repository - the full
/// README, the screenshots - become GitHub URLs at the release's tag, and
/// a link to nothing fails the packing.
#[test]
fn every_archive_packs_the_documents_with_working_links() {
    let pack = file("scripts/pack_release.sh");
    let pack = code(&pack);
    assert!(
        pack.iter()
            .any(|l| l.contains("scripts/release_docs.py\" \"$DIR\"")),
        "pack_release.sh does not write the documents"
    );
    assert!(
        pack.iter()
            .any(|l| l.contains("scripts/release_docs.py\" --check \"$DIR\"")),
        "pack_release.sh does not check their links"
    );
    let listed = pack
        .iter()
        .find(|l| l.starts_with("for f in"))
        .expect("pack_release.sh's list of what the archive must hold");
    let app = file("scripts/build_macos_app.sh");
    let app = code(&app);
    assert!(
        app.iter()
            .any(|l| l.contains("scripts/release_docs.py\" \"$STAGE\"")),
        "the DMG gets no documents"
    );
    assert!(
        app.iter()
            .any(|l| l.contains("scripts/release_docs.py\" --check \"$STAGE\"")),
        "the DMG's links are not checked"
    );
    let win = job(&file(".github/workflows/release.yml"), "windows");
    let win = code(&win);
    assert!(
        win.iter()
            .any(|l| l.trim() == "python scripts/release_docs.py \"pack/$name\""),
        "the Windows zip does not write the documents"
    );
    assert!(
        win.iter()
            .any(|l| l.trim() == "python scripts/release_docs.py --check \"pack/$name\""),
        "the Windows zip's links are not checked"
    );
    // (the README is not copied unchanged anywhere)
    assert!(
        !win.iter()
            .any(|l| l.contains("Copy-Item") && l.contains("README.md")),
        "the Windows zip copies the README with its repository links"
    );
    let win_list = win
        .iter()
        .find(|l| l.trim_start().starts_with("foreach ($f in"))
        .expect("the Windows zip's list of what it must hold");
    for doc in ["README.md", "SECURITY.md", "CHANGELOG.md"] {
        assert!(
            listed.contains(doc),
            "pack_release.sh does not require {doc}"
        );
        assert!(
            win_list.contains(&format!("\"{doc}\"")),
            "the Windows zip does not require {doc}"
        );
    }
}

/// The ADB helpers a release ships beside the program: each one's
/// fetch_companion.py flag and the variable that carries its jar.
const HELPERS: [(&str, &str); 3] = [
    ("audio", "AUDIO_JAR"),
    ("mirror", "MIRROR_JAR"),
    ("display", "DISPLAY_JAR"),
];
// (the clipboard's is shipped once it is pinned: tests/helper_kinds.rs)

/// Every platform's archive carries the companion APK the program needs:
/// downloaded by its tag and checked against the pinned SHA-256
/// (scripts/fetch_companion.py - a mismatch fails the release) before any
/// packing, then packed beside the program on Linux, macOS (the tarball,
/// and the .app's Resources and the DMG) and Windows.
#[test]
fn every_archive_ships_the_pinned_companion() {
    let fetch = file("scripts/fetch_companion.py");
    assert!(
        fetch.contains("releases/download/v{version}"),
        "not by its tag"
    );
    assert!(!fetch.contains("latest"), "never 'latest'");
    assert!(fetch.contains("hashlib.sha256") && fetch.contains("refused"));
    let wf = file(".github/workflows/release.yml");
    for name in ["linux", "macos", "windows"] {
        let j = job(&wf, name);
        let lines = code(&j);
        let fetched = lines
            .iter()
            .position(|l| l.contains("scripts/fetch_companion.py companion"))
            .unwrap_or_else(|| panic!("{name}: the companion is not fetched"));
        // (its own line, not inside an echo: a failed fetch fails its step -
        // 012-security I5)
        assert!(
            !lines[fetched].contains("echo"),
            "{name}: the fetch inside an echo hides its failure"
        );
        let exported = lines
            .iter()
            .position(|l| l.contains("COMPANION_APK="))
            .unwrap_or_else(|| panic!("{name}: COMPANION_APK is not set"));
        assert!(exported >= fetched, "{name}: set before it was fetched");
        let packed = lines
            .iter()
            .position(|l| l.contains("pack_release.sh") || l.contains("Compress-Archive"))
            .unwrap_or_else(|| panic!("{name}: no packing"));
        assert!(
            fetched < packed,
            "{name}: packed before the companion was fetched"
        );
        // each ADB helper the same way
        for (helper, var) in HELPERS {
            let jar = lines
                .iter()
                .position(|l| {
                    l.contains(&format!("scripts/fetch_companion.py --{helper} companion"))
                })
                .unwrap_or_else(|| panic!("{name}: the {helper} helper is not fetched"));
            assert!(
                !lines[jar].contains("echo"),
                "{name}: the {helper} helper's fetch inside an echo"
            );
            let jar_set = lines
                .iter()
                .position(|l| l.contains(&format!("{var}=")))
                .unwrap_or_else(|| panic!("{name}: {var} is not set"));
            assert!(jar_set >= jar, "{name}: {var} set before it was fetched");
            assert!(
                jar < packed,
                "{name}: packed before the {helper} helper was fetched"
            );
        }
    }
    let win = job(&wf, "windows");
    assert!(win.contains("Copy-Item $env:COMPANION_APK"));
    for script in ["scripts/pack_release.sh", "scripts/build_macos_app.sh"] {
        let s = file(script);
        assert!(
            s.contains("APK=\"${COMPANION_APK:?"),
            "{script} does not require the companion APK"
        );
    }
    for (helper, var) in HELPERS {
        assert!(
            win.contains(&format!("Copy-Item $env:{var}")),
            "the Windows zip does not get the {helper} helper"
        );
        for script in ["scripts/pack_release.sh", "scripts/build_macos_app.sh"] {
            assert!(
                file(script).contains(&format!("=\"${{{var}:?")),
                "{script} does not require the {helper} helper ({var})"
            );
        }
    }
    file("packaging/COMPANION.txt");
}

/// Every link of a packed document: a fragment, a file in `dir`, or a
/// GitHub URL at `tag` of a file in this repository.
#[cfg(unix)]
fn links_work(dir: &std::path::Path, tag: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let md = regex_lite::Regex::new(r#"\]\(\s*<?([^)\s>]+)"#).unwrap();
    let html = regex_lite::Regex::new(r#"(?i)\b(?:src|href)\s*=\s*"([^"]+)""#).unwrap();
    let blob = format!("https://github.com/c0decave/axross-android-buddy/blob/{tag}/");
    let raw = format!("https://raw.githubusercontent.com/c0decave/axross-android-buddy/{tag}/");
    let mut checked = 0;
    for doc in ["README.md", "SECURITY.md", "CHANGELOG.md"] {
        let text = std::fs::read_to_string(dir.join(doc))
            .unwrap_or_else(|e| panic!("{doc} is not in {}: {e}", dir.display()));
        let mut fence = false;
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                fence = !fence;
            }
            if fence {
                continue;
            }
            let targets = md
                .captures_iter(line)
                .chain(html.captures_iter(line))
                .map(|c| c[1].to_owned());
            for t in targets {
                checked += 1;
                let path = t.split('#').next().unwrap_or_default();
                if t.starts_with('#') || t.starts_with("mailto:") {
                    continue;
                }
                if let Some(p) = t.strip_prefix(&blob).or_else(|| t.strip_prefix(&raw)) {
                    let p = p.split('#').next().unwrap_or_default();
                    assert!(
                        root.join(p).exists(),
                        "{doc}: {t} names no file of the repository"
                    );
                } else if t.contains("://") {
                    assert!(
                        !t.contains("github.com/c0decave/axross-android-buddy/blob/")
                            && !t.contains(
                                "raw.githubusercontent.com/c0decave/axross-android-buddy/"
                            ),
                        "{doc}: {t} is not at {tag}"
                    );
                } else {
                    assert!(
                        dir.join(path).is_file(),
                        "{doc}: {t} is not in the archive ({})",
                        dir.display()
                    );
                }
            }
        }
    }
    assert!(checked > 10, "only {checked} links found");
    // the README's pictures and the full README: at the tag
    let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
    assert!(readme.contains(&format!("{raw}docs/screenshots/screen.png")));
    assert!(readme.contains(&format!("{blob}docs/README-full.md")));
}

/// The real packing (Linux's tarball, the DMG's folder) gives documents
/// whose every link works.
#[cfg(unix)]
#[test]
fn a_packed_archive_and_the_dmg_have_working_links() {
    use std::process::Command;
    let root = env!("CARGO_MANIFEST_DIR");
    let v = env!("CARGO_PKG_VERSION");
    let tag = format!("v{v}");
    let tmp = buddy_fake::scratch::shared(format!("buddy-pack-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let bin = tmp.join("axross-android-buddy");
    std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
    // (a stand-in for the companion APK: fetch_companion.py checks the real
    // one against its pin when the release downloads it)
    let apk_name = format!(
        "axross-android-companion-{}.apk",
        buddy_companion::setup::NEEDED_RELEASE
    );
    let apk = tmp.join(&apk_name);
    std::fs::write(&apk, b"PK stand-in").unwrap();
    // (and for the ADB helpers: the phone audio's, the fast mode's)
    let jar_name = axross_android_buddy::audio::helper::jar_name(
        axross_android_buddy::audio::helper::AUDIO_RELEASE,
    );
    let jar = tmp.join(&jar_name);
    std::fs::write(&jar, b"PK stand-in").unwrap();
    let mirror_name =
        axross_android_buddy::fastmode::jar_name(axross_android_buddy::fastmode::MIRROR_RELEASE);
    let mirror = tmp.join(&mirror_name);
    std::fs::write(&mirror, b"PK stand-in").unwrap();
    let display_name =
        axross_android_buddy::display::jar_name(axross_android_buddy::display::DISPLAY_RELEASE);
    let display = tmp.join(&display_name);
    std::fs::write(&display, b"PK stand-in").unwrap();
    let name = format!("axross-android-buddy-{v}-linux-x86_64");
    let out = tmp.join("dist");
    let st = Command::new("bash")
        .arg(format!("{root}/scripts/pack_release.sh"))
        .arg(&bin)
        .arg(&name)
        .arg(&out)
        .arg(format!("{root}/THIRD_PARTY_LICENSES.md"))
        .arg("linux")
        .env("COMPANION_APK", &apk)
        .env("AUDIO_JAR", &jar)
        .env("MIRROR_JAR", &mirror)
        .env("DISPLAY_JAR", &display)
        .status()
        .expect("bash");
    assert!(st.success(), "pack_release.sh failed");
    let x = tmp.join("x");
    std::fs::create_dir_all(&x).unwrap();
    let st = Command::new("tar")
        .arg("-xzf")
        .arg(out.join(format!("{name}.tar.gz")))
        .arg("-C")
        .arg(&x)
        .status()
        .expect("tar");
    assert!(st.success());
    links_work(&x.join(&name), &tag);
    for f in [
        apk_name.as_str(),
        "COMPANION.txt",
        jar_name.as_str(),
        mirror_name.as_str(),
        display_name.as_str(),
        "OPENH264-BINARY-LICENSE.txt",
    ] {
        assert!(x.join(&name).join(f).is_file(), "{f} is not in the tarball");
    }
    // the DMG's folder (hdiutil left out)
    let mac = tmp.join("mac");
    let st = Command::new("bash")
        .arg(format!("{root}/scripts/build_macos_app.sh"))
        .arg(&bin)
        .arg(v)
        .arg(&mac)
        .arg(format!("{root}/THIRD_PARTY_LICENSES-macos.md"))
        .arg("dmg")
        .env("STAGE_ONLY", "1")
        .env("COMPANION_APK", &apk)
        .env("AUDIO_JAR", &jar)
        .env("MIRROR_JAR", &mirror)
        .env("DISPLAY_JAR", &display)
        .status()
        .expect("bash");
    assert!(st.success(), "build_macos_app.sh failed");
    let stage = mac.join("dmg.dmg-folder");
    for f in [
        "LICENSE",
        "THIRD_PARTY_LICENSES.md",
        "axross-android-buddy.app",
        "COMPANION.txt",
        apk_name.as_str(),
    ] {
        assert!(stage.join(f).exists(), "{f} is not in the DMG");
    }
    // (where the program looks for it on macOS: the .app's Resources)
    assert!(
        stage
            .join("axross-android-buddy.app/Contents/Resources")
            .join(&apk_name)
            .is_file()
    );
    for (jar, what) in [
        (&jar_name, "audio"),
        (&mirror_name, "fast mode"),
        (&display_name, "screen-off"),
    ] {
        assert!(
            stage
                .join("axross-android-buddy.app/Contents/Resources")
                .join(jar)
                .is_file(),
            "the {what} helper is not in the .app's Resources"
        );
    }
    links_work(&stage, &tag);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Review 5, N5-L12: a tag is refused while the CHANGELOG section is
/// undated ("unreleased") or no signing key is pinned.
#[test]
fn a_tag_needs_a_dated_changelog_and_a_pinned_key() {
    let wf = file(".github/workflows/release.yml");
    let check = job(&wf, "check");
    assert!(check.contains("unreleased"), "{check}");
    assert!(check.contains("[0-9]{4}-(0[1-9]|1[0-2])-"), "{check}");
    assert!(check.contains("security/release-keys.txt"), "{check}");
    // the pin check's pattern finds the key the repository pins
    let keys = file("security/release-keys.txt");
    assert!(
        keys.lines().any(|l| {
            let w = l.split_whitespace().next().unwrap_or("");
            w.len() == 44 && w.ends_with('=') && !l.starts_with('#')
        }),
        "no key pinned"
    );
}

/// Review 5, N5-L13: the compiler is pinned (rust-toolchain.toml, used by
/// CI and the release); the MSVC C runtime is linked in; the image's glibc
/// is checked, as its tag could move.
#[test]
fn the_toolchain_and_the_runtimes_are_pinned() {
    let tc = file("rust-toolchain.toml");
    let channel = tc
        .lines()
        .find_map(|l| l.strip_prefix("channel = \""))
        .expect("a channel")
        .trim_end_matches('"');
    assert!(
        channel.split('.').count() == 3 && channel.split('.').all(|p| p.parse::<u32>().is_ok()),
        "an exact version, not {channel:?}"
    );
    for wf in [".github/workflows/release.yml", ".github/workflows/ci.yml"] {
        let w = file(wf);
        for l in code(&w) {
            assert!(!l.contains("install stable"), "{wf}: {l}");
            assert!(!l.contains("default-toolchain stable"), "{wf}: {l}");
        }
    }
    let cfg = file(".cargo/config.toml");
    assert!(cfg.contains("[target.x86_64-pc-windows-msvc]") && cfg.contains("+crt-static"));
    let linux = job(&file(".github/workflows/release.yml"), "linux");
    assert!(linux.contains("ldd --version"), "{linux}");
}

/// Review 5, N5-L11: `sign` takes the repository's pins only (no pins file
/// of one's own), and a name listed twice in SHA256SUMS is refused.
#[test]
fn signing_takes_the_repositorys_pins_only() {
    let sign = file("scripts/sign_release.py");
    let parser = &sign[sign.find("sub.add_parser(\"sign\")").unwrap()..];
    let parser = &parser[..parser.find("sub.add_parser(\"verify\")").unwrap()];
    assert!(!parser.contains("--pinned-from"), "{parser}");
    assert!(sign.contains("pinned_keys(args.pinned_from)") == sign.contains("\"verify\""));
    assert!(sign.contains("is listed twice"));
}

/// Review 6, N6-L6: dumpbin must have read the program (its exit code, a
/// KERNEL32.dll line) before "no VCRUNTIME140" means anything; the
/// version's dots are matched as dots and the date is a real one;
/// `release` checks the key's pin before any call to GitHub.
#[test]
fn the_release_checks_mean_what_they_say() {
    let wf = file(".github/workflows/release.yml");
    let win = job(&wf, "windows");
    assert!(
        win.contains("$LASTEXITCODE") && win.contains("KERNEL32"),
        "{win}"
    );
    let check = job(&wf, "check");
    assert!(
        check.contains("V_RE=") && check.contains("(0[1-9]|1[0-2])"),
        "{check}"
    );
    let sign = file("scripts/sign_release.py");
    let release = &sign[sign.find("def release(").unwrap()..];
    let pin = release
        .find("public_raw(key)")
        .expect("the pin checked in release()");
    let net = release.find("gh(").expect("gh");
    assert!(
        pin < net,
        "release() calls GitHub before it checks the key's pin"
    );
    assert!(sign.contains("except subprocess.CalledProcessError"));
}

/// What a distribution installs (PACKAGING.md, "Install"): LICENSE is the
/// licence text alone (GitHub and the distributions' tools recognise it),
/// the copyright line in NOTICE; the AppStream metainfo names this version
/// and the desktop entry it launches; the desktop entry's program and icon
/// exist; the man page has every option of `--help` (src/main.rs).
#[test]
fn the_linux_package_files_are_complete() {
    let v = env!("CARGO_PKG_VERSION");
    let licence = file("LICENSE");
    assert!(licence.contains("Copyright [yyyy] [name of copyright owner]"));
    assert!(file("NOTICE").contains("Copyright 2026"));
    let root: toml::Table = file("Cargo.toml").parse().unwrap();
    assert!(
        root["package"]["include"]
            .as_array()
            .unwrap()
            .contains(&toml::Value::from("/NOTICE"))
    );
    let meta = file("packaging/linux/io.github.c0decave.axross-android-buddy.metainfo.xml");
    assert!(meta.contains("<id>io.github.c0decave.axross-android-buddy</id>"));
    assert!(
        meta.contains(&format!("<release version=\"{v}\"")),
        "the metainfo has no <release> for {v}"
    );
    assert!(meta.contains("<binary>axross-android-buddy</binary>"));
    assert!(meta.contains(&format!(
        "<project_license>{}</project_license>",
        root["workspace"]["package"]["license"].as_str().unwrap()
    )));
    let launch = meta
        .split("<launchable type=\"desktop-id\">")
        .nth(1)
        .and_then(|r| r.split('<').next())
        .expect("a launchable");
    let desktop = file(&format!("packaging/{launch}"));
    assert!(desktop.lines().any(|l| l == "Exec=axross-android-buddy"));
    let icon = desktop
        .lines()
        .find_map(|l| l.strip_prefix("Icon="))
        .expect("Icon=");
    assert!(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("packaging/{icon}.png"))
            .is_file(),
        "packaging/{icon}.png"
    );
    let man = file("packaging/linux/axross-android-buddy.1").replace("\\-", "-");
    // (`--help`'s text, from its literal in src/main.rs)
    let main = file("src/main.rs");
    let help = main
        .split("\"axross-android-buddy {}\\n\\nUsage:")
        .nth(1)
        .and_then(|r| r.split("\",\n").next())
        .expect("--help's text in src/main.rs")
        .replace("\\n", "\n");
    let options: Vec<&str> = help
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|w| w.trim_end_matches(['.', ';', ')']))
        .filter(|w| w.starts_with('-') && w.len() > 1)
        .collect();
    assert!(options.len() >= 8, "{help}");
    for o in options {
        assert!(man.contains(o), "the man page lacks {o}");
    }
    for var in ["BUDDY_LOG=", "BUDDY_FOREGROUND=1"] {
        assert!(help.contains(var) && man.contains(var), "{var}");
    }
}
