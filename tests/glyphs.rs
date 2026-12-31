//! The program draws every symbol with its own fonts (src/fonts.rs): on a
//! system without Noto Symbols the real window showed tofu for the live
//! view's ⏺ ⏹ ⏸ and the folder and file icons, which only the tests' and
//! the pictures' extra fonts had. Here no system font is there at all: a
//! character the program's fonts lack panics the frame (kittest's
//! missing-glyph policy) or is named.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

/// The non-ASCII characters of the program's code (comments left out):
/// what it can draw.
fn drawn_characters() -> std::collections::BTreeMap<char, String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut found = std::collections::BTreeMap::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for (n, line) in text.lines().enumerate() {
            // the line up to a comment (a "//" outside a string)
            let mut in_str = false;
            let mut escaped = false;
            let mut code = String::new();
            let mut prev = '\0';
            for c in line.chars() {
                if in_str {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        in_str = false;
                    }
                } else if c == '"' {
                    in_str = true;
                } else if c == '/' && prev == '/' {
                    code.pop();
                    break;
                }
                code.push(c);
                prev = c;
            }
            for c in code.chars().filter(|c| !c.is_ascii()) {
                found
                    .entry(c)
                    .or_insert_with(|| format!("{}:{}", f.display(), n + 1));
            }
        }
    }
    found
}

/// Every character the program's code can draw is in its own fonts, in
/// both families - with no system font to fall back on.
#[test]
fn the_programs_fonts_have_every_character_it_draws() {
    let defs = axross_android_buddy::fonts::definitions();
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        for f in axross_android_buddy::fonts::SYMBOL_FONTS {
            assert!(
                defs.families[&family].iter().any(|n| n == f),
                "{f} is not in the program's {family:?} fonts (egui's monochrome_emoji_fonts off?)"
            );
        }
    }
    let ctx = egui::Context::default();
    ctx.set_font_providers(Vec::new());
    axross_android_buddy::fonts::install(&ctx);
    let mut out = ctx.run_ui(Default::default(), |_| {});
    // (no renderer here: the font atlas is let go)
    out.textures_delta.clear();
    let chars = drawn_characters();
    assert!(
        // (0.2.0: the live view's ⏺ became a drawn icon; Logcat's ⏸ is
        // still a glyph)
        chars.contains_key(&'⏸') && chars.contains_key(&'🗀'),
        "the scan found too little: {chars:?}"
    );
    let mut missing = Vec::new();
    for (c, at) in &chars {
        for font in [
            egui::FontId::proportional(14.0),
            egui::FontId::monospace(14.0),
        ] {
            if !ctx.fonts_mut(|f| f.has_glyph(&font, *c)) {
                missing.push(format!(
                    "{c:?} (U+{:04X}, {:?}) at {at}",
                    *c as u32, font.family
                ));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "not in the program's fonts:\n{}",
        missing.join("\n")
    );
}

/// 0.2.0: the design's two faces lead their families (Host Grotesk the
/// text, Atkinson Hyperlegible Mono what was measured); the files are the
/// pinned ones (a font can't change unnoticed); Greek and Cyrillic names
/// draw through Ubuntu-Light behind them (the fallback kept), and the
/// numbers in the mono face tell 0 from O and 1 from l.
#[test]
fn the_design_fonts_lead_are_pinned_and_fall_back_for_other_scripts() {
    use axross_android_buddy::fonts;
    let defs = fonts::definitions();
    assert_eq!(
        defs.families[&egui::FontFamily::Proportional]
            .first()
            .map(String::as_str),
        Some(fonts::UI_FONT)
    );
    assert_eq!(
        defs.families[&egui::FontFamily::Monospace]
            .first()
            .map(String::as_str),
        Some(fonts::MEASURED_FONT)
    );
    assert!(
        defs.families[&egui::FontFamily::Proportional]
            .iter()
            .any(|f| f == "Ubuntu-Light"),
        "the Greek and Cyrillic fallback is gone"
    );
    for (name, pin) in fonts::PINS {
        let bytes = fonts::bytes(name).unwrap();
        let d = ring::digest::digest(&ring::digest::SHA256, bytes);
        let hex: String = d.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, pin, "{name} is not the pinned file");
        // (each well under the size the design names: 82 and 54 KB)
        assert!(bytes.len() < 100 * 1024, "{name}: {} bytes", bytes.len());
    }
    // the licences beside the files, and in the package
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for f in ["HostGrotesk-OFL.txt", "AtkinsonHyperlegibleMono-OFL.txt"] {
        let t = std::fs::read_to_string(root.join("assets/fonts").join(f)).unwrap();
        assert!(t.contains("SIL Open Font License"), "{f}");
    }
    let ctx = egui::Context::default();
    ctx.set_font_providers(Vec::new());
    fonts::install(&ctx);
    let mut out = ctx.run_ui(Default::default(), |_| {});
    out.textures_delta.clear();
    for c in "Ελένη Παπαδοπούλου Анна Иванова ЁЖЩ αβγ"
        .chars()
        .filter(|c| !c.is_whitespace())
    {
        for font in [
            egui::FontId::proportional(14.0),
            egui::FontId::monospace(13.0),
        ] {
            assert!(
                ctx.fonts_mut(|f| f.has_glyph(&font, c)),
                "{c:?} can't be drawn in {:?}",
                font.family
            );
        }
    }
}

/// The text a frame painted (the glyphs laid out).
fn painted(out: &egui::FullOutput) -> String {
    fn walk(s: &egui::Shape, out: &mut String) {
        match s {
            egui::Shape::Text(t) => {
                for r in &t.galley.rows {
                    out.extend(r.row.glyphs.iter().map(|g| g.chr));
                    out.push('\n');
                }
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut s = String::new();
    for c in &out.shapes {
        walk(&c.shape, &mut s);
    }
    s
}

/// The real window's frames with the program's fonts only (no system
/// fonts; a missing glyph panics): the live view's toolbar in each state,
/// Logcat's follow switch, and both sides of the Files tab with folders
/// and files.
#[test]
fn the_live_view_toolbar_and_the_file_icons_need_no_system_font() {
    let home = buddy_fake::scratch::shared(format!("buddy-glyphs-{}", std::process::id()));
    std::fs::create_dir_all(home.join("A folder")).unwrap();
    std::fs::write(home.join("a file.txt"), b"x").unwrap();
    let f = FakeServer::start();
    f.add_phone(
        "GLY1",
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
    );
    let addr = f.addr;
    let home2 = home.clone();
    // (kittest's default: a missing glyph panics - no allow_missing_glyphs)
    let mut h = Harness::builder()
        .with_size([1400.0, 900.0])
        .with_context_setup(|ctx| ctx.set_font_providers(Vec::new()))
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home2.clone(),
                        Default::default(),
                    )
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    let until = |h: &mut Harness<'_, State>, what: &str, done: &dyn Fn(&App) -> bool| {
        let t = Instant::now();
        while !h.state().as_ref().is_some_and(done) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "not within 20 s: {what}"
            );
            h.step();
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    until(&mut h, "opened", &|a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
    }
    until(&mut h, "streaming", &|a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .screen
            .has_picture()
    });
    h.step();
    // (0.2.0: the toolbar's buttons are the design's own icons, drawn by the
    // program - no font needed at all. Each still has its own accessible
    // name, and a tooltip of its own on hover)
    let toolbar = [
        ("Stop", "Stops the live view"),
        ("Back", "The phone's Back"),
        ("Home", "The phone's Home"),
        ("Recent apps", "The phone's recent apps"),
        ("Notifications", "Pull down the phone's notifications"),
        ("Power", "The phone's power button"),
        ("Volume down", "The phone's volume down"),
        ("Volume up", "The phone's volume up"),
        ("Record view", "An MJPEG AVI into"),
    ];
    let mut names: Vec<&str> = toolbar.iter().map(|(n, _)| *n).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), toolbar.len(), "two buttons share a name");
    for (name, tip) in toolbar {
        let n = h.get_by_label(name);
        assert_eq!(
            n.accesskit_node().role(),
            egui::accesskit::Role::Button,
            "{name}"
        );
        n.hover();
        // (egui shows a tooltip once the pointer rests: about half a second)
        for _ in 0..20 {
            h.step();
            std::thread::sleep(Duration::from_millis(50));
        }
        let text = painted(h.output());
        assert!(text.contains(tip), "{name}: no tooltip {tip:?}:\n{text}");
    }
    // recording (the view and on the phone)
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let s = app.sessions.get_mut(&key).unwrap();
        s.screen.recording = Some("screen.avi".into());
        s.screen.phone_recording = true;
    }
    h.step();
    for name in ["Stop recording", "Stop phone recording"] {
        assert!(h.query_by_label(name).is_some(), "{name:?} not named");
    }
    // Logcat: ⏸ / ▶
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        app.sessions.get_mut(&key).unwrap().tab = Tab::Logcat;
    }
    for _ in 0..4 {
        h.step();
    }
    let text = painted(h.output());
    assert!(
        text.contains("⏸ Stop") || text.contains("▶ Follow"),
        "Logcat's switch not drawn:\n{text}"
    );
    // Files: this computer's folder and file, the phone's folders
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        app.sessions.get_mut(&key).unwrap().tab = Tab::Files;
    }
    until(&mut h, "both sides listed", &|a| {
        let s = &a.sessions[a.selected.as_ref().unwrap()];
        !s.files.remote.items.is_empty()
    });
    for _ in 0..4 {
        h.step();
    }
    let text = painted(h.output());
    for s in ["🗀 A folder", "🗋 a file.txt"] {
        assert!(text.contains(s), "{s:?} not drawn:\n{text}");
    }
    // (0.2.0: the panes' Up, Back, Forward and Refresh are the design's
    // drawn icons - named for a screen reader, each pane its own)
    for name in ["Up", "Back", "Forward", "Refresh"] {
        assert!(
            h.query_all_by_label(name)
                .any(|n| n.accesskit_node().role() == egui::accesskit::Role::Button),
            "no {name:?} button"
        );
    }
    assert!(
        text.contains("🗀 Download") || text.contains("🗀 DCIM") || text.contains("⮫"),
        "the phone's folders not drawn:\n{text}"
    );
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&home);
}
