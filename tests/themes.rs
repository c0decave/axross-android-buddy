//! Themes: every built-in one's contrast (WCAG AA; AAA for High contrast),
//! the danger colour unmistakable in each, custom themes from TOML checked
//! value by value, the settings' theme falling back with a notice, a live
//! switch when the system goes dark or light, and switching never costing
//! a long frame.
// (it checks the theme module's colours, so it names them)
#![allow(clippy::disallowed_types, clippy::disallowed_methods)]

mod common;
use std::time::{Duration, Instant};

/// `#rrggbb` (the theme module's own parser is private to it).
fn hex(s: &str) -> egui::Color32 {
    egui::Color32::from_hex(s).unwrap()
}

use axross_android_buddy::App;
use axross_android_buddy::theme::{self, Need, PAIRS, Palette};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};

#[test]
fn every_built_in_theme_reads_well() {
    let all = theme::all_built_in();
    assert_eq!(
        all.len(),
        8,
        "Graphite, Daylight, High contrast and the five of 0.1"
    );
    for p in &all {
        // every pair at its need: text 4.5:1 (7:1 in High contrast, the
        // accent and the phone's colour as text included), graphics 3:1,
        // the QR code 7:1
        let weak = theme::weak_pairs_of(p);
        assert!(weak.is_empty(), "{}: {weak:?}", p.name);
        assert!(
            theme::danger_ok(p),
            "{}: the danger colour can be missed",
            p.name
        );
        // the two meanings told apart: you (the accent) and the phone
        // (cool) far apart in hue
        assert!(
            theme::meanings_apart(p),
            "{}: the accent and the phone's colour look alike",
            p.name
        );
        // the gate's danger is never the accent, the warning or an ok
        for other in [p.accent, p.warn, p.ok, p.cool] {
            assert_ne!(p.bad, other, "{}", p.name);
        }
        assert!(theme::gates_ok(p), "{}", p.name);
    }
    let hc = theme::high_contrast();
    assert!(hc.high_contrast());
    for (a, b, n) in PAIRS {
        let c = theme::contrast(hc.get(a).unwrap(), hc.get(b).unwrap());
        if *n == Need::Text {
            assert!(c >= 7.0, "High contrast: {a} on {b} {c:.2}");
        }
    }
    // (every pair names real tokens)
    for (a, b, _) in PAIRS {
        assert!(theme::graphite().get(a).is_some() && theme::graphite().get(b).is_some());
    }
    // the accent as text is checked on every ground it is drawn on
    for g in ["bg", "raised", "chrome"] {
        assert!(
            PAIRS
                .iter()
                .any(|(a, b, _)| *a == "accent_strong" && *b == g)
        );
    }
}

/// The pairs the window draws beyond the checked list (review 0.2.0 UI
/// L4): the status bar's states on the chrome, the accent as text on a
/// hovered row and in a field, the focus ring and the edges on hovered
/// rows and banners, the switch's "on" edge - every built-in theme, at its
/// need (text 4.5:1, 7:1 in High contrast; graphics 3:1).
#[test]
fn the_windows_other_pairs_read_in_every_built_in_theme() {
    let pairs: &[(&str, &str, f64)] = &[
        ("bad", "chrome", 4.5),
        ("warn", "chrome", 4.5),
        ("ok", "chrome", 4.5),
        ("accent_strong", "raised_2", 4.5),
        ("accent_strong", "sunken", 4.5),
        ("focus", "raised_2", 3.0),
        ("focus", "warn_soft", 3.0),
        ("focus", "bad_soft", 3.0),
        ("focus", "cool_soft", 3.0),
        ("rule_strong", "raised_2", 3.0),
        ("rule_strong", "chrome", 3.0),
        ("rule_strong", "warn_soft", 3.0),
        ("rule_strong", "bad_soft", 3.0),
        ("cool", "accent_soft", 4.5),
        ("muted", "cool_soft", 4.5),
        // the switch's "on" track: its edge (kit::switch), on a page and
        // in a panel
        ("accent_strong", "bg", 3.0),
        ("accent_strong", "raised", 3.0),
    ];
    let mut bad = Vec::new();
    for p in theme::all_built_in() {
        for (a, b, need) in pairs {
            let need = if p.high_contrast() && *need >= 4.5 {
                7.0
            } else {
                *need
            };
            let r = theme::contrast(p.get(a).unwrap(), p.get(b).unwrap());
            if r < need {
                bad.push(format!("{}: {a} on {b} {r:.2} < {need}", p.name));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The design's tokens (build/tokens.mjs, OKLCH) and the hex values of
/// Graphite, Daylight and High contrast agree (to one step of rounding).
/// One deliberate change: the bad colour's hue is 15 (the design's 25),
/// so the danger stays 40° and more from the amber accent (danger_ok).
#[test]
fn the_three_themes_are_the_designs_tokens() {
    const H: f64 = 250.0;
    type T = (&'static str, f64, f64, f64);
    let graphite: &[T] = &[
        ("chrome", 20.0, 0.009, H),
        ("bg", 22.5, 0.009, H),
        ("raised", 26.5, 0.010, H),
        ("raised_2", 30.0, 0.011, H),
        ("sunken", 18.5, 0.008, H),
        ("rule", 34.0, 0.011, H),
        ("rule_strong", 60.0, 0.012, H),
        ("ink", 95.0, 0.005, H),
        ("ink_2", 84.0, 0.008, H),
        ("muted", 75.0, 0.010, H),
        ("accent", 82.0, 0.15, 80.0),
        ("accent_hover", 86.0, 0.13, 82.0),
        ("accent_ink", 20.0, 0.04, 75.0),
        ("accent_strong", 82.0, 0.15, 80.0),
        ("accent_soft", 35.0, 0.055, 80.0),
        ("cool", 78.0, 0.11, 245.0),
        ("cool_soft", 33.0, 0.05, 245.0),
        ("ok", 77.0, 0.14, 150.0),
        ("ok_soft", 31.0, 0.04, 150.0),
        ("warn", 78.0, 0.13, 55.0),
        ("warn_soft", 32.0, 0.05, 55.0),
        ("bad", 72.0, 0.16, 15.0),
        ("bad_soft", 31.0, 0.055, 15.0),
        ("bad_fill", 72.0, 0.16, 15.0),
        ("bad_ink", 18.0, 0.03, 15.0),
        ("focus", 82.0, 0.15, 80.0),
        ("avatar_ink", 95.0, 0.01, H),
        ("qr_paper", 98.5, 0.003, H),
        ("qr_ink", 16.0, 0.01, H),
        ("avatar_0", 40.0, 0.065, 25.0),
        ("avatar_7", 40.0, 0.065, 320.0),
    ];
    let daylight: &[T] = &[
        ("chrome", 95.0, 0.005, H),
        ("bg", 97.5, 0.003, H),
        ("raised", 99.4, 0.002, H),
        ("raised_2", 94.5, 0.006, H),
        ("sunken", 95.5, 0.004, H),
        ("rule", 89.0, 0.007, H),
        ("rule_strong", 56.0, 0.012, H),
        ("ink", 21.0, 0.012, H),
        ("ink_2", 35.0, 0.012, H),
        ("muted", 47.0, 0.012, H),
        ("accent", 80.0, 0.15, 80.0),
        ("accent_strong", 50.0, 0.12, 68.0),
        ("accent_soft", 93.5, 0.045, 85.0),
        ("cool", 48.0, 0.13, 250.0),
        ("cool_soft", 94.0, 0.025, 245.0),
        ("ok", 47.0, 0.12, 150.0),
        ("warn", 50.0, 0.12, 55.0),
        ("bad", 50.0, 0.18, 15.0),
        ("bad_soft", 94.5, 0.03, 15.0),
        ("focus", 50.0, 0.12, 68.0),
        ("avatar_3", 90.0, 0.05, 150.0),
    ];
    let contrast: &[T] = &[
        ("bg", 9.0, 0.004, H),
        ("raised", 16.0, 0.005, H),
        ("ink", 99.0, 0.003, H),
        ("muted", 88.0, 0.005, H),
        ("accent", 93.0, 0.19, 105.0),
        ("cool", 86.0, 0.10, 230.0),
        ("ok", 88.0, 0.16, 150.0),
        ("warn", 86.0, 0.14, 65.0),
        ("bad", 82.0, 0.12, 25.0),
        ("rule_strong", 92.0, 0.004, H),
        ("focus", 93.0, 0.19, 105.0),
    ];
    for (p, spec) in [
        (theme::graphite(), graphite),
        (theme::daylight(), daylight),
        (theme::high_contrast(), contrast),
    ] {
        for (name, l, c, h) in spec {
            let want = theme::oklch(*l, *c, *h);
            let got = p.get(name).unwrap();
            let near = |a: u8, b: u8| (a as i32 - b as i32).abs() <= 1;
            assert!(
                near(want.r(), got.r()) && near(want.g(), got.g()) && near(want.b(), got.b()),
                "{} {name}: {got:?}, the design says {want:?}",
                p.id
            );
        }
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
        let v = theme::visuals(&p, 6);
        assert_eq!(v.panel_fill, p.bg);
        assert_eq!(v.window_fill, p.raised);
        assert_eq!(v.extreme_bg_color, p.sunken);
        assert_eq!(v.selection.bg_fill, p.accent_soft);
        assert_eq!(v.hyperlink_color, p.cool);
        assert_eq!(v.warn_fg_color, p.warn);
        assert_eq!(v.error_fg_color, p.bad);
        assert_eq!(v.widgets.inactive.weak_bg_fill, p.raised);
        assert_eq!(v.widgets.hovered.weak_bg_fill, p.raised_2);
        assert_eq!(v.widgets.inactive.bg_stroke.color, p.rule_strong);
        assert_eq!(v.widgets.noninteractive.fg_stroke.color, p.ink);
        assert_eq!(v.text_cursor.stroke.color, p.accent_strong);
        assert_eq!(v.dark_mode, p.dark);
        // no shadows: elevation is lightness
        assert_eq!(v.window_shadow, egui::Shadow::NONE);
        assert_eq!(v.popup_shadow, egui::Shadow::NONE);
        // the text egui draws on its widgets reads, too (on the fill a
        // button shows: weak_bg_fill)
        for w in [&v.widgets.inactive, &v.widgets.hovered, &v.widgets.active] {
            assert!(
                theme::contrast(w.fg_stroke.color, w.weak_bg_fill) >= 4.5,
                "{}",
                p.name
            );
        }
        // selected text (ink on the accent's soft colour) reads
        assert!(theme::contrast(v.selection.stroke.color, v.selection.bg_fill) >= 4.5);
    }
}

// --- custom themes ------------------------------------------------------------------------

#[test]
fn a_custom_theme_is_read_value_by_value() {
    let (list, notes) = theme::parse_custom(
        r##"
[themes.harbour]
name = "Harbour"
base = "graphite"
[themes.harbour.colors]
bg = "#10202a"
ink = "#e8f0f4"
cool = "nope"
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
    assert_eq!(h.ink, hex("#e8f0f4"));
    assert_eq!(h.cool, theme::graphite().cool, "a bad value: the base's");
    let all = notes.join("\n");
    assert!(all.contains("\"cool\" must be"), "{all}");
    assert!(all.contains("\"glitter\" is not known"), "{all}");
    assert!(all.contains("\"sparkle\" is not known"), "{all}");
    assert!(!list[1].dark && list[1].name == "paperish");
}

/// A themes.toml of 0.1 (its token names, its bases) still loads: each old
/// name is the token that took over its job, and that is said.
#[test]
fn a_themes_file_of_0_1_still_loads() {
    let (list, notes) = theme::parse_custom(
        r##"
[themes.harbour]
name = "Harbour"
base = "dark"
[themes.harbour.colors]
bg = "#10202a"
text = "#e8f0f4"
window = "#14262f"
hyperlink = "#7fd0ff"
danger = "#ff8a80"
danger_bg = "#5a1a16"
row_stripe = "#11222c"
"##,
    );
    assert_eq!(list.len(), 1, "{notes:?}");
    let h = &list[0];
    assert_eq!(h.ink, hex("#e8f0f4"));
    assert_eq!(h.raised, hex("#14262f"));
    assert_eq!(h.cool, hex("#7fd0ff"));
    assert_eq!(h.bad, hex("#ff8a80"));
    assert_eq!(h.bad_soft, hex("#5a1a16"));
    let all = notes.join("\n");
    assert!(
        all.contains("text → ink") && all.contains("hyperlink → cool"),
        "{all}"
    );
    assert!(all.contains("row_stripe"), "{all}");
    // a new name beside the old one: the new one wins
    let (list, _) =
        theme::parse_custom("[themes.x.colors]\ntext = \"#e0e0e0\"\nink = \"#f0f0f0\"\n");
    assert_eq!(list[0].ink, hex("#f0f0f0"));
    // every old name has a successor
    for (old, new) in theme::LEGACY_TOKENS {
        assert!(theme::TOKENS.contains(new), "{old} → {new}");
    }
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
    assert_eq!(p.bad, theme::dark().bad, "the base's danger kept");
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
    let t = common::Wall::now();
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
    assert_eq!(theme::palette(&ctx).id, "graphite");
    assert_eq!(
        ctx.style_of(ctx.theme()).visuals.panel_fill,
        theme::graphite().bg
    );
    frame(&ctx, &mut app, Some(egui::Theme::Light));
    frame(&ctx, &mut app, Some(egui::Theme::Light));
    assert_eq!(theme::palette(&ctx).id, "daylight");
    assert_eq!(
        ctx.style_of(ctx.theme()).visuals.panel_fill,
        theme::daylight().bg
    );
    // a theme chosen: the next frame shows it, whatever the system says
    // (the themes of 0.1 too)
    for id in [
        "graphite",
        "daylight",
        "dark",
        "light",
        "neon-dusk",
        "slate",
        "paper",
        "high-contrast",
    ] {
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
    assert_eq!(ctx.style_of(ctx.theme()).spacing.item_spacing.y, 4.0);
    assert_eq!(ctx.style_of(ctx.theme()).spacing.interact_size.y, 26.0);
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
    assert_eq!(app.settings.rounding, theme::DEFAULT_ROUNDING);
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

/// N3-L4 (b): the gate banner (bad_soft, with the ink on it) and the
/// gate's confirm button (bad_fill / bad_ink) are checked: hidden text or a
/// green banner are not kept (in 0.2.0 the alert bar is the same banner).
#[test]
fn the_gate_banner_and_the_alert_bar_are_checked() {
    let (list, notes) = theme::parse_custom(
        r##"
[themes.hide.colors]
bad_soft = "#e6e8eb"
bad_ink = "#ff8a7d"
[themes.go.colors]
bad_soft = "#1c7a3c"
"##,
    );
    for id in ["hide", "go"] {
        let p = list
            .iter()
            .find(|p| p.id == id)
            .expect("kept, with the base's banner");
        assert!(theme::gates_ok(p), "{id}");
        assert!(theme::contrast(p.ink, p.bad_soft) >= 4.5, "{id}");
        assert!(theme::contrast(p.bad_ink, p.bad_fill) >= 4.5, "{id}");
        let (h, _) = theme::hue_saturation(p.bad_soft);
        assert!(
            !(25.0..345.0).contains(&h),
            "{id}: the gate banner is not red ({h})"
        );
    }
    assert!(
        notes
            .iter()
            .any(|n| n.contains("\"go\"") && n.contains("gate banner")),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.contains("\"hide\"") && n.contains("gate banner")),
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

/// N3-L5: in every built-in theme the gate's confirm (bad_fill) stands
/// apart from the primary button (accent) - by hue and by lightness in the
/// light themes - the gate banner is red, and the danger reads on a
/// hovered and a pressed button.
#[test]
fn built_in_gate_colours_stand_apart() {
    for p in theme::all_built_in() {
        assert_ne!(p.bad_fill, p.accent, "{}", p.id);
        assert!(
            theme::hue_apart(p.bad_fill, p.accent) >= 40.0,
            "{}: the danger button and the primary one look alike",
            p.id
        );
        assert!(theme::gates_ok(&p), "{}", p.id);
        let need = if p.high_contrast() { 7.0 } else { 4.5 };
        for s in ["raised_2", "raised"] {
            let c = theme::contrast(p.bad, p.get(s).unwrap());
            assert!(c >= need, "{}: danger on {s} {c:.2}", p.id);
        }
        let c = theme::contrast(p.bad_ink, p.bad_fill);
        assert!(c >= need, "{}: the danger button's label {c:.2}", p.id);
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

/// Review 012-ui I8: the borders of fields and buttons (`rule_strong`) and
/// the focus ring are at least 3:1 against the window's grounds in every
/// built-in theme (WCAG 1.4.11: a text field's boundary, the focus).
#[test]
fn widget_borders_meet_3_to_1() {
    for p in axross_android_buddy::theme::all_built_in() {
        for ground in ["bg", "raised", "sunken"] {
            for mark in ["rule_strong", "focus"] {
                let c = axross_android_buddy::theme::contrast(
                    p.get(mark).unwrap(),
                    p.get(ground).unwrap(),
                );
                assert!(c >= 3.0, "{}: {mark} on {ground}: {c:.2}", p.id);
            }
        }
    }
}
