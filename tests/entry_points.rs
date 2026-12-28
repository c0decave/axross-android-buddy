//! Review net-9 R9-1: every way into an action on a phone goes through the
//! connection's gate - not only the page that is not drawn behind the card.
//! A source scan (like the wording scan) so that a NEW entry point cannot be
//! added without one of these failing and saying what to do:
//!
//! * a session's device for an action that moves data comes from
//!   `Session::acting()` (the gate), never from `Session::ready()` - the
//!   `.ready()` call sites are listed with why each is allowed;
//! * the window's drop handler asks the gate itself;
//! * the workers that write to a phone (changes, installs, the companion's
//!   install and update) ask the gate's worker half;
//! * the command box and the keyboard only navigate (every `Act`);
//! * the command line has no phone verb.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The text of the function `name` (from its `fn` to the next item of the
/// same indentation).
fn body_of<'a>(src: &'a str, signature: &str) -> &'a str {
    let at = src
        .find(signature)
        .unwrap_or_else(|| panic!("`{signature}` is gone: update this test with where it went"));
    let rest = &src[at..];
    // (the end: the first line that starts at the indentation of the `fn`
    // with a closing brace)
    let indent = src[..at]
        .rsplit('\n')
        .next()
        .map(|l| l.len() - l.trim_start().len())
        .unwrap_or(0);
    let close = format!("\n{}}}\n", " ".repeat(indent));
    let end = rest
        .find(&close)
        .map(|e| e + close.len())
        .unwrap_or(rest.len());
    &rest[..end]
}

/// Where `Session::ready()` may still be used, and why. Anything else that
/// moves data takes `Session::acting()`.
const READY_SITES: &[(&str, usize, &str)] = &[
    (
        "src/ui/mod.rs",
        10,
        "acting() itself; the phones' state tags and words; the page header; the page's own draw (behind the card); the drop handler (which asks the gate on the next lines); the identity reads of a question (no phone data); the notice that tells a shut gate from a gone phone",
    ),
    ("src/ui/nav.rs", 1, "the sidebar's 'ready' dot: state only"),
    (
        "src/ui/netlink.rs",
        1,
        "the link measurement's random test traffic: no phone data",
    ),
    ("src/ui/wifi.rs", 1, "the Wi-Fi signal read: a number"),
    (
        "src/ui/files.rs",
        1,
        "the text editor's own ready(), not a session's",
    ),
    (
        "src/ui/editor.rs",
        5,
        "the text editor's own ready(), not a session's",
    ),
    (
        "src/ops.rs",
        3,
        "a progress throttle's ready(), not a session's",
    ),
];

#[test]
fn a_session_device_for_an_action_comes_from_the_gate() {
    let mut files = Vec::new();
    rs_files(&root().join("src"), &mut files);
    rs_files(&root().join("crates"), &mut files);
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for f in files {
        let n = std::fs::read_to_string(&f)
            .unwrap()
            .matches(".ready()")
            .count();
        if n > 0 {
            seen.insert(f.strip_prefix(root()).unwrap().display().to_string(), n);
        }
    }
    let want: BTreeMap<String, usize> = READY_SITES
        .iter()
        .map(|(f, n, _)| ((*f).to_owned(), *n))
        .collect();
    assert_eq!(
        seen, want,
        "a use of `.ready()` was added or removed: a Session's device for anything that moves data over adb must come from `Session::acting()` (it asks the connection's gate); if this use only reads state, update READY_SITES with the reason"
    );
}

#[test]
fn the_window_s_drop_handler_asks_the_gate() {
    let src = read("src/ui/mod.rs");
    let body = body_of(&src, "    fn dropped_files(");
    let guard = body
        .find("linkgate::private_adb_ok")
        .expect("dropped_files does not ask linkgate::private_adb_ok");
    // (before it acts on any tab)
    let acts = body.find("match s.tab").expect("the drop's tabs moved");
    assert!(guard < acts, "the gate is asked after the drop acts");
    assert!(body.contains("DROP_REFUSED"), "a refused drop says why");
}

#[test]
fn the_workers_that_write_to_a_phone_ask_the_gate() {
    for (file, signature) in [
        ("src/ops.rs", "pub fn change("),
        ("src/ops.rs", "pub fn install_apks("),
        ("src/ops.rs", "pub fn companion_install("),
        ("src/ui/companion_update.rs", "pub fn start_install("),
    ] {
        let src = read(file);
        let body = body_of(&src, signature);
        assert!(
            body.contains("linkgate::private_adb_ok"),
            "{file}: {signature} does not ask the gate's worker half"
        );
    }
}

/// The command box and the keyboard shortcuts only go somewhere: a page, a
/// phone, a window. A new variant is a new thing the box can do - it must be
/// reviewed against the gate before it is listed here.
#[test]
fn the_command_box_only_navigates() {
    let src = read("src/ui/nav.rs");
    let at = src.find("pub enum Act {").expect("nav::Act moved");
    let end = src[at..].find("\n}").unwrap() + at;
    let variants: Vec<&str> = src[at..end]
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.starts_with("//") && !l.is_empty())
        .map(|l| l.trim_end_matches(','))
        .collect();
    assert_eq!(
        variants,
        [
            "Page(Tab)",
            "Phone(DeviceKey)",
            "AllPhones",
            "Settings",
            "Wifi",
            "NewMessage",
            "Privacy",
            "ConnLog",
            "Keys",
            "Quit",
            "Modems",
        ],
        "a new command-box entry: it must not act on a phone without the gate (a page that is drawn behind the card is fine); then list it here"
    );
}

#[test]
fn the_command_line_has_no_phone_verb() {
    let src = read("src/main.rs");
    let mut flags: Vec<String> = Vec::new();
    for l in src.lines() {
        let mut rest = l;
        while let Some(i) = rest.find("\"-") {
            let tail = &rest[i + 1..];
            let Some(j) = tail.find('"') else { break };
            flags.push(tail[..j].to_owned());
            rest = &tail[j + 1..];
        }
    }
    flags.sort();
    flags.dedup();
    let allowed = [
        "--debug",
        "--foreground",
        "--help",
        "--log-level",
        "--log-level=",
        "--log-paths",
        "--log-stderr",
        "--no-adb-autostart",
        "--version",
        "-V",
        // (the macOS Finder's launch argument, ignored)
        "-psn_",
        "-f",
        "-h",
    ];
    for f in &flags {
        assert!(
            allowed.contains(&f.as_str()),
            "a new command-line flag `{f}`: a flag that does something on a phone must go through the gate (linkgate); list it here once it does"
        );
    }
}
