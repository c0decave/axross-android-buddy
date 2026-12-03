//! Themes: every built-in one's contrast (WCAG AA; AAA for High contrast),
//! the danger colour unmistakable in each, custom themes from TOML checked
//! value by value, the settings' theme falling back with a notice, a live
//! switch when the system goes dark or light, and switching never costing
//! a long frame.
// (it checks the theme module's colours, so it names them)
#![allow(clippy::disallowed_types, clippy::disallowed_methods)]

use std::time::{Duration, Instant};

/// `#rrggbb` (the theme module's own parser is private to it).
fn hex(s: &str) -> egui::Color32 {
    egui::Color32::from_hex(s).unwrap()
}

use axross_android_buddy::App;
use axross_android_buddy::theme::{self, Palette, TEXT_PAIRS};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};

#[test]
fn every_built_in_theme_reads_well() {
    let all = theme::all_built_in();
    assert_eq!(all.len(), 6, "dark, light, high contrast and three designs");
    for p in &all {
        let need = if p.id == "high-contrast" { 7.0 } else { 4.5 };
        let weak = theme::weak_pairs(p, need);
        assert!(weak.is_empty(), "{}: below {need}:1: {weak:?}", p.name);
        assert!(
            theme::danger_ok(p),
            "{}: the danger colour can be missed",
            p.name
        );
        // the gate's danger is never the accent, the warning or an ok
        for other in [p.accent, p.warn, p.ok, p.info] {
            assert_ne!(p.danger, other, "{}", p.name);
        }
    }
    // (every pair names real tokens)
    for (a, b) in TEXT_PAIRS {
        assert!(theme::dark().get(a).is_some() && theme::dark().get(b).is_some());
    }
}

#[test]
fn the_wcag_formula() {
    let (black, white) = (hex("#000000"), hex("#ffffff"));
    assert!((theme::contrast(black, white) - 21.0).abs() < 1e-9);
    assert!((theme::contrast(white, white) - 1.0).abs() < 1e-9);
    // #777777 on white is the textbook 4.48:1
    let grey = hex("#777777");
    assert!((theme::contrast(grey, white) - 4.48).abs() < 0.01);
}

#[test]
fn egui_draws_what_the_palette_says() {
    for p in theme::all_built_in() {
        let v = theme::visuals(&p, 4);
        assert_eq!(v.panel_fill, p.bg);
        assert_eq!(v.window_fill, p.window);
        assert_eq!(v.selection.bg_fill, p.accent);
        assert_eq!(v.hyperlink_color, p.hyperlink);
        assert_eq!(v.warn_fg_color, p.warn);
        assert_eq!(v.error_fg_color, p.error);
        assert_eq!(v.widgets.inactive.bg_fill, p.widget);
        assert_eq!(v.widgets.noninteractive.fg_stroke.color, p.text);
        assert_eq!(v.dark_mode, p.dark);
        // the text egui draws on its widgets reads, too
        for w in [&v.widgets.inactive, &v.widgets.hovered, &v.widgets.active] {
            assert!(
                theme::contrast(w.fg_stroke.color, w.bg_fill) >= 4.5,
                "{}",
                p.name
            );
        }
    }
}

// --- custom themes ------------------------------------------------------------------------

#[test]
fn a_custom_theme_is_read_value_by_value() {
    let (list, notes) = theme::parse_custom(
        r##"
[themes.harbour]
name = "Harbour"
base = "dark"
[themes.harbour.colors]
bg = "#10202a"
text = "#e8f0f4"
hyperlink = "nope"
glitter = "#ffffff"

[themes.paperish]
base = "paper"
sparkle = 1
"##,
    );
    assert_eq!(list.len(), 2, "{notes:?}");
    let h = &list[0];
    assert_eq!(h.name, "Harbour");
    assert_eq!(h.bg, hex("#10202a"));
    assert_eq!(
        h.hyperlink,
        theme::dark().hyperlink,
        "a bad value: the base's"
    );
    let all = notes.join("\n");
    assert!(all.contains("\"hyperlink\" must be"), "{all}");
    assert!(all.contains("\"glitter\" is not known"), "{all}");
    assert!(all.contains("\"sparkle\" is not known"), "{all}");
    assert!(!list[1].dark && list[1].name == "paperish");
}

#[test]
fn a_custom_theme_can_not_hide_the_text_or_the_danger() {
    let (list, notes) = theme::parse_custom(
        r##"
[themes.invisible.colors]
bg = "#202020"
text = "#212121"

[themes.no-red.colors]
danger = "#3060ff"
"##,
    );
    let all = notes.join("\n");
    assert_eq!(list.len(), 1, "{all}");
    assert!(
        all.contains("\"invisible\": its text could not be read"),
        "{all}"
    );
    let p = &list[0];
    assert_eq!(p.danger, theme::dark().danger, "the base's danger kept");
    assert!(theme::danger_ok(p));
    assert!(all.contains("\"no-red\": the danger colour"), "{all}");
}

#[test]
fn a_broken_file_is_no_theme_and_a_notice_never_a_panic() {
    for text in [
        "not = [toml",
        "themes = 3",
        "[themes.\"Bad Id!\"]\nname = \"x\"",
        "[themes.x]\nbase = 7\nname = \"\"\ncolors = 5",
        &"#".repeat(300 * 1024),
    ] {
        let (list, notes) = theme::parse_custom(text);
        assert!(!notes.is_empty(), "{text:.40}");
        for p in &list {
            assert!(theme::danger_ok(p));
        }
    }
    // random bytes as text: never a panic
    let mut x = 0x1234_5678_9abc_def0u64;
    for _ in 0..2000 {
        let n = (x % 200) as usize;
        let s: String = (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                b"[]=\"#.abcdefthemescolors 0123456789\n"[(x % 36) as usize] as char
            })
            .collect();
        let _ = theme::parse_custom(&s);
    }
    // a lot of themes: the first 32
    let many: String = (0..40)
        .map(|i| format!("[themes.t{i}]\nname = \"T{i}\"\n"))
        .collect();
    let (list, notes) = theme::parse_custom(&many);
    assert_eq!(list.len(), theme::MAX_CUSTOM);
    assert!(!notes.is_empty());
}

// --- in the window --------------------------------------------------------------------------

fn frame(ctx: &egui::Context, app: &mut App, system: Option<egui::Theme>) -> Duration {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        system_theme: system,
        ..Default::default()
    };
    let t = Instant::now();
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    t.elapsed()
}

fn app_with(
    f: &FakeServer,
    settings: axross_android_buddy::settings::Settings,
) -> (egui::Context, App) {
    let ctx = egui::Context::default();
    let app = App::with_settings(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
        settings,
    );
    (ctx, app)
}

#[test]
fn choosing_a_theme_applies_at_once_and_follows_the_system() {
    let f = FakeServer::start();
    f.add_phone("TH1", Phone::default());
    let (ctx, mut app) = app_with(&f, Default::default());
    // Follow system: the system's light and dark, switched live
    frame(&ctx, &mut app, Some(egui::Theme::Dark));
    frame(&ctx, &mut app, Some(egui::Theme::Dark));
    assert_eq!(theme::palette(&ctx).id, "dark");
    assert_eq!(
        ctx.style_of(ctx.theme()).visuals.panel_fill,
        theme::dark().bg
    );
    frame(&ctx, &mut app, Some(egui::Theme::Light));
    frame(&ctx, &mut app, Some(egui::Theme::Light));
    assert_eq!(theme::palette(&ctx).id, "light");
    assert_eq!(
        ctx.style_of(ctx.theme()).visuals.panel_fill,
        theme::light().bg
    );
    // a theme chosen: the next frame shows it, whatever the system says
    for id in ["neon-dusk", "slate", "paper", "high-contrast"] {
        app.settings.theme = id.into();
        frame(&ctx, &mut app, Some(egui::Theme::Light));
        frame(&ctx, &mut app, Some(egui::Theme::Light));
        let p: Palette = theme::built_in(id).unwrap();
        assert_eq!(theme::palette(&ctx).id, id);
        assert_eq!(ctx.style_of(ctx.theme()).visuals.panel_fill, p.bg, "{id}");
    }
    // the design: scale, density, corners
    app.settings.ui_scale = 1.3;
    app.settings.density = "compact".into();
    app.settings.rounding = 9;
    frame(&ctx, &mut app, Some(egui::Theme::Light));
    frame(&ctx, &mut app, Some(egui::Theme::Light));
    assert!((ctx.zoom_factor() - 1.3).abs() < 1e-6);
    assert_eq!(ctx.style_of(ctx.theme()).spacing.item_spacing.y, 2.0);
    assert_eq!(
        ctx.style_of(ctx.theme())
            .visuals
            .widgets
            .inactive
            .corner_radius
            .nw,
        9
    );
    assert!(app.appearance.notice.is_none());
}

#[test]
fn unknown_values_fall_back_with_a_notice() {
    let f = FakeServer::start();
    let settings = axross_android_buddy::settings::Settings {
        theme: "custom:gone".into(),
        ui_scale: 7.0,
        density: "dense".into(),
        rounding: 99,
        ..Default::default()
    };
    let (ctx, mut app) = app_with(&f, settings);
    frame(&ctx, &mut app, Some(egui::Theme::Dark));
    // shown as Follow system, said - the user's choice kept (review 3,
    // N3-L8: fixed in themes.toml and reloaded, it is back)
    assert_eq!(app.settings.theme, "custom:gone");
    assert!((app.settings.ui_scale - 1.0).abs() < 1e-6);
    assert_eq!(app.settings.density, "comfortable");
    assert_eq!(app.settings.rounding, 4);
    let n = app.appearance.notice.clone().unwrap();
    assert!(
        n.contains("custom:gone") && n.contains("scale") && n.contains("density"),
        "{n}"
    );
    // the custom themes read: one of them is chosen and shown
    let (list, notes) = theme::parse_custom("[themes.gone.colors]\nbg = \"#101820\"\n");
    assert!(notes.is_empty(), "{notes:?}");
    app.appearance.set_custom(list, notes);
    frame(&ctx, &mut app, Some(egui::Theme::Dark));
    assert_eq!(ctx.style_of(ctx.theme()).visuals.panel_fill, hex("#101820"));
}

/// Freeze rule: switching themes - every one, scale and density - never
/// takes a long frame (only styles are built; no file, no wait).
#[test]
fn switching_themes_is_cheap() {
    let f = FakeServer::start();
    f.add_phone("TH2", Phone::default());
    let (ctx, mut app) = app_with(&f, Default::default());
    for _ in 0..5 {
        frame(&ctx, &mut app, Some(egui::Theme::Dark));
    }
    let ids: Vec<&str> = theme::BUILT_IN.iter().map(|(id, _)| *id).collect();
    let mut worst = Duration::ZERO;
    for round in 0..40 {
        app.settings.theme = ids[round % ids.len()].into();
        app.settings.ui_scale = [0.9, 1.0, 1.2, 1.5][round % 4];
        app.settings.density = if round % 2 == 0 {
            "compact"
        } else {
            "comfortable"
        }
        .into();
        worst = worst.max(frame(&ctx, &mut app, Some(egui::Theme::Dark)));
    }
    assert!(worst < Duration::from_millis(250), "{worst:?}");
}

// --- review 3 ---

/// N3-L4 (a): a danger colour put back from the base is checked again; one
/// that still can't be read (the background is the base's red) leaves the
/// theme out.
#[test]
fn a_danger_put_back_is_checked_again() {
    let (list, notes) = theme::parse_custom(
        r##"
[themes.redroom]
base = "dark"
[themes.redroom.colors]
bg = "#ff6e60"
window = "#ff6e60"
widget = "#ff7a6e"
text = "#000000"
"##,
    );
    for p in &list {
        assert!(
            theme::gates_ok(p),
            "{} kept with a danger colour that can't be seen",
            p.id
        );
    }
    assert!(list.iter().all(|p| p.id != "redroom"), "{notes:?}");
    assert!(
        notes
            .iter()
            .any(|n| n.contains("redroom") && n.contains("left out")),
        "{notes:?}"
    );
}

/// N3-L4 (b): the gate banner (danger_bg / danger_text) and the alert bar
/// are checked: hidden text or a green banner are not kept.
#[test]
fn the_gate_banner_and_the_alert_bar_are_checked() {
    let (list, notes) = theme::parse_custom(
        r##"
[themes.hide.colors]
danger_bg = "#5a1a16"
danger_text = "#5a1a16"
alert_bg = "#4a1714"
alert_text = "#4a1714"
[themes.go.colors]
danger_bg = "#1c7a3c"
danger_text = "#ffffff"
"##,
    );
    for id in ["hide", "go"] {
        let p = list
            .iter()
            .find(|p| p.id == id)
            .expect("kept, with the base's banner");
        assert!(theme::gates_ok(p), "{id}");
        assert!(theme::contrast(p.danger_text, p.danger_bg) >= 4.5, "{id}");
        let (h, _) = theme::hue_saturation(p.danger_bg);
        assert!(
            !(25.0..345.0).contains(&h),
            "{id}: the gate banner is not red ({h})"
        );
    }
    let hide = list.iter().find(|p| p.id == "hide").unwrap();
    assert!(theme::contrast(hide.alert_text, hide.alert_bg) >= 4.5);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("\"go\"") && n.contains("gate banner")),
        "{notes:?}"
    );
}

/// N3-L4 (c): a theme's name never carries bidi controls or zero widths.
#[test]
fn a_name_with_invisible_controls_is_not_taken() {
    let (list, notes) = theme::parse_custom("[themes.bidi]\nname = \"abc\u{202e}cba\"\n");
    let p = list.iter().find(|p| p.id == "bidi").unwrap();
    assert_eq!(p.name, "bidi", "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("name")));
}

/// N3-L5: in every built-in theme the danger colour is not the error
/// colour (in Light and Paper clearly apart), the gate banner is red, and
/// danger reads on a hovered and a pressed button (in TEXT_PAIRS now).
#[test]
fn built_in_gate_colours_stand_apart() {
    for p in theme::all_built_in() {
        assert_ne!(p.danger, p.error, "{}", p.id);
        if p.id == "light" || p.id == "paper" {
            assert!(
                theme::contrast(p.danger, p.error) >= 1.2,
                "{}: danger and error look alike",
                p.id
            );
        }
        assert!(theme::gates_ok(&p), "{}", p.id);
        let need = if p.id == "high-contrast" { 7.0 } else { 4.5 };
        for s in ["widget_hover", "widget_active"] {
            let c = theme::contrast(p.danger, p.get(s).unwrap());
            assert!(c >= need, "{}: danger on {s} {c:.2}", p.id);
        }
    }
}

/// N3-L6: a themes file that is a FIFO (or another special file) never
/// blocks: it is refused at once, said.
#[cfg(unix)]
#[test]
fn a_special_themes_file_never_blocks() {
    let dir = std::env::temp_dir().join(format!("buddy-fifo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("themes.toml");
    let _ = std::fs::remove_file(&fifo);
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: a path we own, a plain mkfifo
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let (tx, rx) = std::sync::mpsc::channel();
    let f2 = fifo.clone();
    std::thread::spawn(move || {
        let _ = tx.send(axross_android_buddy::settings::read_regular(
            &f2,
            theme::MAX_FILE,
        ));
    });
    let r = rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("still blocked on a FIFO after 3 s");
    assert!(r.is_err(), "{r:?}");
    // /dev/zero: not a regular file either (never read without end)
    assert!(
        axross_android_buddy::settings::read_regular(std::path::Path::new("/dev/zero"), 1024)
            .is_err()
    );
    // a regular file: read, capped
    let plain = dir.join("plain.toml");
    std::fs::write(&plain, vec![b'#'; 2048]).unwrap();
    assert!(axross_android_buddy::settings::read_regular(&plain, 1024).is_err());
    assert_eq!(
        axross_android_buddy::settings::read_regular(&plain, 4096)
            .unwrap()
            .unwrap()
            .len(),
        2048
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Review 012-ui I8: the borders of fields and buttons (`widget_stroke`)
/// are at least 3:1 against the window's grounds in every built-in theme
/// (WCAG 1.4.11: a text field's boundary).
#[test]
fn widget_borders_meet_3_to_1() {
    for p in axross_android_buddy::theme::all_built_in() {
        for ground in ["bg", "window", "extreme"] {
            let c = axross_android_buddy::theme::contrast(
                p.get("widget_stroke").unwrap(),
                p.get(ground).unwrap(),
            );
            assert!(c >= 3.0, "{}: widget_stroke on {ground}: {c:.2}", p.id);
        }
    }
}
