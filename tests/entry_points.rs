//! Review net-9 R9-1: every way into an action on a phone goes through the
//! connection's gate - not only the page that is not drawn behind the card.
//! A source scan (like the wording scan) so that a NEW entry point cannot be
//! added without one of these failing and saying what to do:
//!
//! * the adb layer asks the gate for every service it opens (net-10 R10-1:
//!   what a closed link may carry is its allow-list, proved in
//!   tests/net10.rs);
//! * the window's drop handler asks the gate itself;
//! * the workers that write to a phone (changes, installs, the companion's
//!   install and update) ask the gate's worker half;
//! * the command box and the keyboard only navigate (every `Act`);
//! * the command line has no phone verb.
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

/// Review net-10 R10-1: the count of `.ready()` call sites that stood here
/// (a ratchet blind to `s.device`) is gone. What it was after is now held at
/// the lowest layer - `buddy_adb::gate`, asked by `Adb::open` for every
/// service of every stream - and proved by driving the window against the
/// fake adb server and recording what it receives before the answer:
/// `tests/net10.rs` (`r10_1_*`). What is left here are the scans that name
/// the entry points a person adds to.
#[test]
fn the_lowest_layer_asks_the_gate_for_every_service() {
    let src = read("crates/buddy-adb/src/host.rs");
    let body = body_of(&src, "    pub fn open(&self, t: &Transport");
    let check = body
        .find("crate::gate::check(")
        .expect("Adb::open does not ask buddy_adb::gate: the lowest layer is open");
    let conn = body.find("Conn::connect").expect("Adb::open moved");
    assert!(
        check < conn,
        "the gate is asked after the connection is made"
    );
    // (and nothing else in the adb crate opens a device stream by itself)
    let mut files = Vec::new();
    rs_files(&root().join("crates/buddy-adb/src"), &mut files);
    for f in files {
        let t = std::fs::read_to_string(&f).unwrap();
        for (i, l) in t.lines().enumerate() {
            if l.contains("switch_request()")
                && !f.ends_with("host.rs")
                && !f.ends_with("devices.rs")
            {
                panic!(
                    "{}:{}: a device stream opened outside Adb::open",
                    f.display(),
                    i + 1
                );
            }
        }
    }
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
            // (a page of its own that needs no phone; it reads the selected
            // phone's profile only through Session::acting - reviewed at the
            // merge of Fetch APK)
            "FetchApk",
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

/// The Fetch APK page needs no phone, but reads the selected one's profile:
/// through [`Session::acting`], so a phone whose question is open (or a
/// relay's carrier entry) is not read.
#[test]
fn the_fetch_page_reads_a_phone_only_through_the_gate() {
    let src = read("src/ui/mod.rs");
    let at = src
        .find("if self.pc_fetch_shown {")
        .expect("the fetch page moved");
    let block = &src[at..at + src[at..].find("self.play.ui(").unwrap()];
    // (the device handed to the page; `ready()` only says a phone is there)
    let phone = &block[..block.find("phone_held").expect("the held note")];
    assert!(phone.contains(".acting()"), "{block}");
    assert!(!phone.contains(".ready()"), "{block}");
    assert!(block.contains(".ready().is_some()"), "{block}");
}

/// "Sealed" has one source: the supervisor's model. The window can take the
/// relay's word away from a network connection, never put one there, and no
/// other file speaks to the registry at all.
#[test]
fn only_the_supervisor_tells_the_gate_about_the_relay() {
    let mut files = Vec::new();
    rs_files(&root().join("src"), &mut files);
    for c in std::fs::read_dir(root().join("crates")).unwrap() {
        let c = c.unwrap().path();
        // (the fakes are no part of the program)
        if !c.ends_with("buddy-fake") {
            rs_files(&c.join("src"), &mut files);
        }
    }
    let mut seen = 0;
    for f in files {
        if f.ends_with("buddy-adb/src/gate.rs") {
            continue;
        }
        let t = std::fs::read_to_string(&f).unwrap();
        for (i, l) in t
            .lines()
            .enumerate()
            .filter(|(_, l)| l.contains("set_relay("))
        {
            let at = format!("{}:{}: {l}", f.display(), i + 1);
            if f.ends_with("src/ui/relay.rs") {
                assert!(l.contains(", None)"), "{at}");
            } else {
                assert!(
                    f.ends_with("src/relaysup.rs")
                        || f.ends_with("buddy-companion/src/relay/supervisor.rs"),
                    "{at}"
                );
                assert!(!l.contains("Sealed"), "{at}");
            }
            seen += 1;
        }
    }
    assert!(seen >= 5, "the scan found {seen}");
}
