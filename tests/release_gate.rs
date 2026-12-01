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

/// The packing scripts put LICENSE and the platform's licences in.
#[test]
fn the_archives_carry_the_licences() {
    let pack = file("scripts/pack_release.sh");
    for f in ["LICENSE", "THIRD_PARTY_LICENSES.md"] {
        assert!(pack.contains(&format!("\"$DIR/{f}\"")), "{f}");
    }
    let app = file("scripts/build_macos_app.sh");
    assert!(app.contains("Resources/LICENSE") && app.contains("Resources/THIRD_PARTY_LICENSES.md"));
    file("packaging/macos/Info.plist");
    file("scripts/glibc_floor.py");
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
