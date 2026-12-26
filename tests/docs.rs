//! The documents say what the program does (review 4, N4-L7): claims that
//! were once true, or never were, are kept out.

/// The long README: an overview of every feature, linking its topic file
/// (README.md is the short one: what it is, pictures, a quickstart).
const FULL: &str = "docs/README-full.md";

/// The topic files the long README links: every feature's details.
const TOPICS: [&str; 16] = [
    "docs/INSTALL.md",
    "docs/COMPANION.md",
    "docs/PHONES.md",
    "docs/PHONE-NETWORK.md",
    "docs/SCREEN.md",
    "docs/MESSENGERS.md",
    "docs/MESSAGES.md",
    "docs/FILES.md",
    "docs/APPS.md",
    "docs/TOOLS.md",
    "docs/MODEM.md",
    "docs/BOOT-AND-ROOT.md",
    "docs/KEYS.md",
    "docs/SETTINGS.md",
    "docs/TROUBLESHOOTING.md",
    "docs/BUILDING.md",
];

fn file(rel: &str) -> String {
    std::fs::read_to_string(format!("{}/{rel}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// Lines joined: a claim broken across lines is still found.
fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The long README and all its topic files, each flattened.
fn all_docs() -> Vec<(&'static str, String)> {
    std::iter::once(FULL)
        .chain(TOPICS)
        .map(|f| (f, flat(&file(f))))
        .collect()
}

/// The long README links every topic file, and every topic file links back.
#[test]
fn the_full_readme_links_every_topic_file() {
    let full = file(FULL);
    for t in TOPICS {
        let name = t.strip_prefix("docs/").unwrap();
        assert!(
            full.contains(&format!("]({name}")),
            "README-full lacks {name}"
        );
        assert!(
            file(t).contains("](README-full.md#"),
            "{t} lacks its way back"
        );
    }
}

#[test]
fn the_readme_makes_no_stale_or_false_claims() {
    let docs = all_docs();
    let short = flat(&file("README.md"));
    for wrong in [
        // since review 2 (N-M1) input never falls back to ADB by itself
        "fall back to `adb shell input` when a switch is off",
        "fall back to adb shell input when a switch is off",
        // they work now
        "Messages, network and certificates follow in later phases",
        "`fastboot` later",
        "Nothing is released yet",
        "protocol 2 (revision 3) client",
        // N4-M1: a chat reusing its view can't be told apart
        "never lands in another chat",
        "it never goes into another chat",
    ] {
        for (f, d) in &docs {
            assert!(!d.contains(wrong), "{f}: {wrong:?}");
        }
        assert!(!short.contains(wrong), "README: {wrong:?}");
    }
    assert!(
        flat(&file("docs/SCREEN.md"))
            .contains("never fall back to `adb shell input` by themselves")
    );
}

/// Every crate of the workspace is in BUILDING's table and the SPEC's.
#[test]
fn every_crate_is_in_the_workspace_tables() {
    let readme = file("docs/BUILDING.md");
    let spec = file("docs/SPEC.md");
    for c in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/crates")).unwrap() {
        let name = c.unwrap().file_name().into_string().unwrap();
        assert!(
            readme.contains(&format!("| `crates/{name}` |")),
            "BUILDING lacks {name}"
        );
        assert!(spec.contains(&format!("| `{name}`")), "SPEC lacks {name}");
    }
}

/// SPEC 5.6 says how the clipboard is read as built: the PC user asks,
/// sensitive clips are never sent; no "Send clipboard to computer".
#[test]
fn the_spec_describes_the_clipboard_as_built() {
    let spec = file("docs/SPEC.md");
    let s = &spec[spec.find("### 5.6 Clipboard").unwrap()..spec.find("### 5.7").unwrap()];
    let s = flat(s);
    assert!(s.contains("clipboard.get"));
    assert!(s.contains("sensitive"));
    assert!(s.contains("clipboard_read"));
    assert!(!s.contains("fires when the user taps"));
    let table = flat(&spec);
    assert!(!table.contains("the phone user taps \"Send clipboard to computer\""));
}

/// Review 5, N5-L6/L13: the typing claims say their limits, the clipboard
/// claim says "marked sensitive", and an unsigned macOS app is explained.
#[test]
fn the_claims_say_their_limits() {
    let messengers = flat(&file("docs/MESSENGERS.md"));
    let security = flat(&file("SECURITY.md"));
    for d in [&messengers, &security] {
        assert!(d.contains("same title"), "the same-title limit");
    }
    for (f, d) in all_docs()
        .iter()
        .chain([&("SECURITY.md", security.clone())])
    {
        assert!(!d.contains("password-manager clips are never"), "{f}");
        assert!(
            !d.contains("(a password manager's copy) is never sent"),
            "{f}"
        );
    }
    assert!(messengers.contains("never lets a held Enter go"));
    assert!(security.contains("no key lets it go"));
    let install = flat(&file("docs/INSTALL.md"));
    assert!(install.contains("not signed or notarised"));
    assert!(install.contains("Privacy & Security"));
    let changelog = flat(&file("CHANGELOG.md"));
    assert!(!changelog.contains("password-manager clips are never read"));
}

/// Review 6: no "never mangled" / "no hole" / "a few milliseconds" claims;
/// the gap is said per path; a failed piece holds the run.
#[test]
fn the_typing_claims_hold_for_failures_too() {
    let messengers = flat(&file("docs/MESSENGERS.md"));
    let security = flat(&file("SECURITY.md"));
    for (f, d) in all_docs()
        .iter()
        .chain([&("SECURITY.md", security.clone())])
    {
        assert!(!d.contains("never mangled"), "{f}");
        assert!(!d.contains("hole in"), "{f}");
        assert!(!d.contains("a few milliseconds"), "{f}");
    }
    assert!(messengers.contains("refused whole"));
    assert!(messengers.contains("at the cursor"));
    assert!(security.contains("Companion with `input.key`"));
    assert!(security.contains("one `adb shell input` call"));
}

/// The short README links the long one, and every picture it shows is
/// there and small (docs/screenshots, made by examples/screenshots.rs).
#[test]
fn the_short_readme_links_the_full_one_and_its_pictures() {
    let short = file("README.md");
    assert!(short.contains("](docs/README-full.md)"));
    assert!(short.contains("sign_release.py verify"));
    assert!(short.contains(&format!(
        "axross-android-companion/releases/tag/v{}",
        buddy_companion::setup::NEEDED_RELEASE
    )));
    let mut n = 0;
    for part in short.split("docs/screenshots/").skip(1) {
        let name: String = part
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
            .collect();
        assert!(name.ends_with(".png"), "{name}");
        let path = format!("{}/docs/screenshots/{name}", env!("CARGO_MANIFEST_DIR"));
        let len = std::fs::metadata(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
            .len();
        assert!(len < 400 * 1024, "{name}: {len} bytes");
        n += 1;
    }
    assert!(n >= 5, "only {n} pictures");
    // the long README keeps its way back and says how the pictures are made
    let full = file(FULL);
    assert!(full.contains("](../README.md)"));
    assert!(full.contains("cargo run --example screenshots"));
}

/// A phone that keeps disconnecting: the full README's Troubleshooting,
/// linked from the short one, and docs/TROUBLESHOOTING.md it links - the
/// cable or port first, the causes, the commands to check, how to send a
/// log; and the network access and the log in SECURITY.md.
#[test]
fn troubleshooting_the_log_and_the_network_are_documented() {
    let short = file("README.md");
    assert!(short.contains("](docs/README-full.md#troubleshooting)"));
    let full = file(FULL);
    let section = full
        .split("## Troubleshooting")
        .nth(1)
        .and_then(|r| r.split("\n## ").next())
        .expect("a Troubleshooting section");
    assert!(section.contains("](TROUBLESHOOTING.md)"));
    assert!(section.contains("another USB cable or port first"));
    let t = file("docs/TROUBLESHOOTING.md");
    let t = t.as_str();
    let first = t
        .find("another USB cable or port")
        .expect("the cable or port");
    for later in [
        "Two adb versions",
        "MTP/gvfs",
        "KDE Connect",
        "ModemManager",
        "autosuspend",
    ] {
        let at = t.find(later).unwrap_or_else(|| panic!("{later}"));
        assert!(first < at, "the cable or port comes after {later}");
    }
    for cmd in [
        "adb track-devices -l",
        "which -a adb",
        "adb version",
        "/tmp/adb.$UID.log",
        "journalctl -f",
        "How to send a log",
        "Connection log",
    ] {
        assert!(t.contains(cmd), "{cmd}");
    }
    assert!(t.contains("kernel log") && t.contains("silent"));
    let security = file("SECURITY.md");
    assert!(security.contains("## Network access") && security.contains("## The log"));
    assert!(security.contains("explicit click"));
}

/// Review 8, N8-L2: the download uses a proxy from the environment, and
/// SECURITY.md and docs/COMPANION.md say so exactly: which variables, what
/// the proxy sees, how to turn it off - not "GitHub only" alone.
#[test]
fn the_proxy_is_documented() {
    for f in ["SECURITY.md", "docs/COMPANION.md"] {
        let t = flat(&file(f));
        for must in [
            "`ALL_PROXY`",
            "`HTTPS_PROXY`",
            "`HTTP_PROXY`",
            "`NO_PROXY=*`",
            "`CONNECT github.com:443`",
            "end to end",
            "SOCKS",
        ] {
            assert!(t.contains(must), "{f}: {must}");
        }
    }
}

/// crash.log and the thread dumps (src/diag.rs) are documented where a
/// user looks: the full README, SECURITY.md, `--help` and the CHANGELOG.
#[test]
fn crash_log_and_thread_dumps_are_documented() {
    let full = flat(&file(FULL));
    for w in [
        "kill -USR1 <pid>",
        "`crash.log`",
        "TROUBLESHOOTING.md#logs-and-crash-reports",
    ] {
        assert!(full.contains(w), "README-full: {w}");
    }
    let topic = flat(&file("docs/TROUBLESHOOTING.md"));
    assert!(topic.contains("## Logs and crash reports"));
    for w in [
        "kill -USR1 <pid>",
        "`crash.log`",
        "never the panic's text",
        "AXROSS_DIAG_STALL_SECS",
    ] {
        assert!(topic.contains(w), "TROUBLESHOOTING: {w}");
    }
    let security = flat(&file("SECURITY.md"));
    assert!(security.contains("`crash.log`") && security.contains("never its text"));
    assert!(file("src/main.rs").contains("crash.log beside it"));
    assert!(flat(&file("CHANGELOG.md")).contains("**crash.log** beside `buddy.log`"));
}

/// Leaving the terminal (src/detach.rs) is documented where it is used:
/// the quickstart, docs/INSTALL.md, `--help` and the CHANGELOG.
#[test]
fn leaving_the_terminal_is_documented() {
    let full = flat(&file("docs/INSTALL.md"));
    assert!(full.contains("## Starting from a terminal"));
    for w in [
        "`--foreground`",
        "`BUDDY_FOREGROUND=1`",
        "`--log-stderr`",
        "GUI program",
    ] {
        assert!(full.contains(w), "INSTALL: {w}");
    }
    assert!(flat(&file("README.md")).contains("`--foreground` keeps it there"));
    assert!(file("src/main.rs").contains("-f, --foreground"));
    assert!(flat(&file("CHANGELOG.md")).contains("Started from a terminal, the program leaves it"));
}

/// docs/MODEM.md's Pixel table is the code's (buddy_modem::pixel), row for
/// row; the hard limits are in SECURITY.md and docs/MODEM.md.
#[test]
fn the_modem_docs_match_the_code() {
    let readme = file("docs/MODEM.md");
    let table = buddy_modem::pixel::markdown_table();
    assert!(
        readme.contains(&table),
        "docs/MODEM.md's Pixel table differs from pixel::markdown_table():\n{table}"
    );
    let security = flat(&file("SECURITY.md"));
    for claim in [
        "AT+GOOGSETNV",
        "AT+GOOGSETFTM",
        "no IMEI, MEID, serial number or MAC address is ever written",
        "Research Mode is per session and never saved",
    ] {
        assert!(security.contains(claim), "SECURITY.md: {claim}");
    }
    assert!(flat(&readme).contains("The AT terminal needs root"));
}

/// Boot and root: the full README warns, docs/BOOT-AND-ROOT.md lists every
/// wizard, SECURITY.md names the hard limits, the relock rule and every pin
/// the code holds.
#[test]
fn boot_and_root_is_documented_with_its_pins() {
    let full = flat(&file(FULL));
    assert!(full.contains("## Boot and root"));
    for w in [
        "erase everything on the phone",
        "unable to start",
        "can brick the phone for good",
    ] {
        assert!(full.contains(w), "README-full: {w}");
    }
    let wizards = flat(&file("docs/BOOT-AND-ROOT.md"));
    for w in [
        "I accept the brick risk",
        "never flashed",
        "The wipe is off",
    ] {
        assert!(wizards.contains(w), "BOOT-AND-ROOT: {w}");
    }
    let security = flat(&file("SECURITY.md"));
    assert!(security.contains("## Boot and root"));
    for w in [
        "FRP bypass",
        "EDL",
        "IMEI",
        "FTM",
        "`get_unlock_ability: 0`",
        "I accept the brick risk",
    ] {
        assert!(security.contains(w), "SECURITY: {w}");
    }
    for (tag, sha, _) in axross_android_buddy::bootroot::MAGISK_PINS {
        assert!(
            security.contains(tag) && security.contains(sha),
            "SECURITY lacks the pin of {tag}"
        );
    }
    assert!(security.contains(axross_android_buddy::bootroot::MAGISK_CERT_SHA256));
    assert!(flat(&file("CHANGELOG.md")).contains("Boot and root"));
}
