//! SPEC 8.4 (buddy review 1, L16): no command of the buddy touches what
//! guards the phone user's consent - the accessibility setting, the media
//! projection appop, the VPN appops, the companion's own preferences - and
//! `settings` is only ever read - but by the quick switches
//! (src/switches.rs, 0.2.0), which write their own fixed keys only, none of
//! them in the `secure` namespace. A text scan of every source file: a new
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
            if code.contains("Cmd::new(\"settings\")") {
                let rest: String = text.lines().skip(n).take(3).collect();
                if !rest.contains(".lit(\"get\")") && !f.ends_with("src/switches.rs") {
                    hits.push(format!("{}:{}: settings without get", f.display(), n + 1));
                }
            }
        }
    }
    assert!(hits.is_empty(), "{hits:#?}");
}

/// The quick switches write `settings` - only the keys the user asked for
/// (dark mode, animations, font, timeout, stay awake, taps, pointer, the
/// radios), from fixed literals, never a `secure` one, and nothing that
/// guards consent.
#[test]
fn the_quick_switches_write_only_their_own_keys() {
    const ALLOWED: &[&str] = &[
        "window_animation_scale",
        "transition_animation_scale",
        "animator_duration_scale",
        "font_scale",
        "screen_off_timeout",
        "stay_on_while_plugged_in",
        "show_touches",
        "pointer_location",
        "development_settings_enabled",
        "wifi_on",
        "bluetooth_on",
        "mobile_data",
        "airplane_mode_on",
    ];
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/switches.rs"))
            .unwrap();
    // every ("<namespace>", "<key>") pair in it
    let mut pairs = Vec::new();
    for part in text.split("(\"").skip(1) {
        let Some((ns, rest)) = part.split_once("\", \"") else {
            continue;
        };
        if !matches!(ns, "global" | "system" | "secure") {
            continue;
        }
        let key = rest.split('"').next().unwrap_or("");
        pairs.push((ns.to_owned(), key.to_owned()));
    }
    assert!(pairs.len() >= 10, "{pairs:?}");
    for (ns, key) in &pairs {
        assert_ne!(ns, "secure", "{key}: a secure setting");
        assert!(
            ALLOWED.contains(&key.as_str()),
            "{ns} {key}: not a quick switch's key"
        );
    }
    assert!(!text.contains("\"secure\""), "the secure namespace");
    // the animation keys are a list of their own
    for k in &ALLOWED[..3] {
        assert!(text.contains(&format!("\"{k}\"")));
    }
}

/// The exemption above is for src/switches.rs's two helpers only: every
/// `settings` command there is get, put or delete of a namespace and key
/// that are `&'static str` (literals, never text from elsewhere), built in
/// `get_setting` / `put_setting` and nowhere else; the namespaces given to
/// them are "global" or "system"; the animation keys are the three above.
#[test]
fn the_quick_switches_build_settings_commands_in_one_place() {
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/switches.rs"))
            .unwrap();
    let flat: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let n = flat.matches("Cmd::new(\"settings\")").count();
    let shapes = [
        "Cmd::new(\"settings\").lit(\"get\").lit(ns).arg(key)",
        "Cmd::new(\"settings\").lit(\"delete\").lit(ns).lit(key)",
        "Cmd::new(\"settings\").lit(\"put\").lit(ns).lit(key).arg(v)",
    ];
    for shape in shapes {
        assert_eq!(flat.matches(shape).count(), 1, "{shape}");
    }
    assert_eq!(
        n,
        shapes.len(),
        "a settings command outside the two helpers"
    );
    for sig in [
        "fnget_setting(dev:&Device,ns:&'staticstr,key:&'staticstr)",
        // (a subscription's setting: a literal key and a number - review
        // 0.2.0 correctness L5)
        "fnget_setting_of_sub(dev:&Device,ns:&'staticstr,key:&'staticstr,sub:u32,)",
        "fnput_setting(dev:&Device,ns:&'staticstr,key:&'staticstr,v:&str)",
    ] {
        assert!(flat.contains(sig), "{sig}");
    }
    // (the raw getter: only behind the two above)
    assert_eq!(flat.matches("get_setting_raw(").count(), 3);
    for call in [
        "get_setting(dev,\"",
        "get_setting_of_sub(dev,\"",
        "put_setting(dev,\"",
    ] {
        for part in flat.split(call).skip(1) {
            let ns = part.split('"').next().unwrap_or("");
            assert!(matches!(ns, "global" | "system"), "{call}{ns}");
        }
    }
    assert!(flat.contains(
        "constANIMATION_KEYS:[&str;3]=[\"window_animation_scale\",\"transition_animation_scale\",\"animator_duration_scale\",]"
    ));
}
