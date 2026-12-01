//! SPEC 8.4 (buddy review 1, L16): no command of the buddy touches what
//! guards the phone user's consent - the accessibility setting, the media
//! projection appop, the VPN appops, the companion's own preferences - and
//! `settings` is only ever read (but for putting the screen's stay-on
//! back after the live view). A text scan of every source file: a new
//! command that needs one of these has to change this test, in review.

use std::path::Path;

const FORBIDDEN: &[&str] = &[
    "enabled_accessibility_services",
    "accessibility_enabled",
    "PROJECT_MEDIA",
    "ACTIVATE_VPN",
    "ACTIVATE_PLATFORM_VPN",
    "shared_prefs",
    "optins.xml",
];

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            // (the fake phone and the tests are not the program)
            let n = p.file_name().unwrap().to_string_lossy().into_owned();
            if n != "buddy-fake" && n != "tests" && n != "target" {
                sources(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_command_touches_the_opt_ins() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    sources(&root.join("crates"), &mut files);
    assert!(files.len() > 20, "{}", files.len());
    let mut hits = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for w in FORBIDDEN {
                if code.contains(w) {
                    hits.push(format!("{}:{}: {w}", f.display(), n + 1));
                }
            }
            // `settings` only as `settings get`; no `appops` at all
            if code.contains("Cmd::new(\"appops\")") {
                hits.push(format!("{}:{}: appops", f.display(), n + 1));
            }
            // (one write allowed, reviewed: the screen's stay-on while the
            // live view runs, put back to the value saved before - it
            // guards no consent)
            if code.contains("Cmd::new(\"settings\")") {
                let rest: String = text.lines().skip(n).take(4).collect();
                let stay_on = rest.contains(".lit(\"put\")")
                    && rest.contains(".lit(\"stay_on_while_plugged_in\")");
                if !rest.contains(".lit(\"get\")") && !stay_on {
                    hits.push(format!("{}:{}: settings without get", f.display(), n + 1));
                }
            }
        }
    }
    assert!(hits.is_empty(), "{hits:#?}");
}
