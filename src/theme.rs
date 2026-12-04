//! Themes and designs: the one place colours are written down.
//!
//! A [`Palette`] holds every colour the window uses as named tokens: egui's
//! own visuals (panels, widgets, selection, links, warnings, errors) are
//! made from them, and so is every colour of our own - the live view's
//! frame and overlay, the danger and gate colours (fastboot, root, the CA
//! overlay), the SMS bubbles, the file rows, the shell, the notice bars,
//! Logcat's levels. No other module writes a colour (tests/theme_tokens.rs
//! fails when one does).
//!
//! The built-in themes: Follow system (Dark or Light, switched live when the
//! system switches), Dark, Light, High contrast (WCAG AAA for text), and
//! three designs of our own: Neon Dusk (violet night, sunset orange and
//! pink, as the axross icons), Slate (calm grey-blue) and Paper (warm light).
//! Custom themes come from `themes.toml` in the config folder
//! ([`parse_custom`]), every value checked. A [`Design`] adds the scale,
//! the density and the corner rounding. Applying a theme only builds
//! styles in memory: no file, no wait (the GUI thread's rule).

// (egui's look is written here and nowhere else: clippy.toml disallows
// these methods and types everywhere but here - review 5, N5-L7)
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::sync::Arc;

use egui::{Color32, CornerRadius, Stroke, Theme, ThemePreference};

/// Every colour of the window, by what it is for.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub id: String,
    pub name: String,
    pub dark: bool,
    // surfaces
    pub bg: Color32,
    pub window: Color32,
    pub extreme: Color32,
    pub faint: Color32,
    pub code: Color32,
    // text
    pub text: Color32,
    pub text_weak: Color32,
    pub text_strong: Color32,
    // widgets
    pub widget: Color32,
    pub widget_hover: Color32,
    pub widget_active: Color32,
    pub widget_stroke: Color32,
    // accents
    pub accent: Color32,
    pub accent_text: Color32,
    pub hyperlink: Color32,
    // states
    pub ok: Color32,
    pub warn: Color32,
    pub error: Color32,
    pub info: Color32,
    pub muted: Color32,
    // danger and gates (fastboot, root, the CA overlay): red in every theme
    pub danger: Color32,
    pub danger_bg: Color32,
    pub danger_text: Color32,
    // the live view
    pub view_frame: Color32,
    pub overlay_bg: Color32,
    pub overlay_text: Color32,
    // SMS
    pub bubble_in: Color32,
    pub bubble_out: Color32,
    pub bubble_text: Color32,
    // the file manager
    pub row_dir: Color32,
    pub row_file: Color32,
    pub row_stripe: Color32,
    // the shell
    pub shell_bg: Color32,
    pub shell_text: Color32,
    pub shell_err: Color32,
    pub shell_cmd: Color32,
    // status and notice bars
    pub notice_bg: Color32,
    pub notice_text: Color32,
    pub alert_bg: Color32,
    pub alert_text: Color32,
    // Logcat
    pub log_verbose: Color32,
    pub log_debug: Color32,
    pub log_info: Color32,
    pub log_warn: Color32,
    pub log_error: Color32,
}

/// The tokens by name (custom themes, the contrast test, the preview).
macro_rules! tokens {
    ($m:ident) => {
        $m! {
            bg, window, extreme, faint, code, text, text_weak, text_strong, widget, widget_hover,
            widget_active, widget_stroke, accent, accent_text, hyperlink, ok, warn, error, info,
            muted, danger, danger_bg, danger_text, view_frame, overlay_bg, overlay_text, bubble_in,
            bubble_out, bubble_text, row_dir, row_file, row_stripe, shell_bg, shell_text,
            shell_err, shell_cmd, notice_bg, notice_text, alert_bg, alert_text, log_verbose,
            log_debug, log_info, log_warn, log_error
        }
    };
}

macro_rules! token_names {
    ($($t:ident),*) => {
        /// Every token's name, as a custom theme writes it.
        pub const TOKENS: &[&str] = &[$(stringify!($t)),*];

        impl Palette {
            /// A token by name.
            pub fn get(&self, name: &str) -> Option<Color32> {
                match name {
                    $(stringify!($t) => Some(self.$t),)*
                    _ => None,
                }
            }

            fn set(&mut self, name: &str, c: Color32) -> bool {
                match name {
                    $(stringify!($t) => {
                        self.$t = c;
                        true
                    })*
                    _ => false,
                }
            }
        }
    };
}
tokens!(token_names);

/// The pairs that are read as text on a surface: (text token, surface
/// token). Each must reach WCAG AA (4.5:1); in High contrast AAA (7:1).
pub const TEXT_PAIRS: &[(&str, &str)] = &[
    ("text", "bg"),
    ("text", "window"),
    ("text", "extreme"),
    ("text", "faint"),
    ("text", "code"),
    ("text", "widget"),
    ("text", "widget_hover"),
    ("text", "widget_active"),
    ("text", "row_stripe"),
    ("text_weak", "bg"),
    ("text_weak", "window"),
    ("text_strong", "bg"),
    ("danger", "bg"),
    ("danger", "window"),
    ("danger", "widget"),
    // (a gate's button hovered and pressed: review 3, N3-L5)
    ("danger", "widget_hover"),
    ("danger", "widget_active"),
    ("danger_text", "danger_bg"),
    ("warn", "bg"),
    ("warn", "window"),
    ("error", "bg"),
    ("error", "window"),
    ("ok", "bg"),
    ("info", "bg"),
    ("muted", "bg"),
    ("hyperlink", "bg"),
    ("hyperlink", "window"),
    ("accent_text", "accent"),
    ("overlay_text", "overlay_bg"),
    ("bubble_text", "bubble_in"),
    ("bubble_text", "bubble_out"),
    ("row_dir", "bg"),
    ("row_file", "bg"),
    ("row_dir", "row_stripe"),
    ("row_file", "row_stripe"),
    ("shell_text", "shell_bg"),
    ("shell_err", "shell_bg"),
    ("shell_cmd", "shell_bg"),
    ("notice_text", "notice_bg"),
    ("alert_text", "alert_bg"),
    ("log_verbose", "bg"),
    ("log_debug", "bg"),
    ("log_info", "bg"),
    ("log_warn", "bg"),
    ("log_error", "bg"),
];

/// The program's colour type: written as a type elsewhere, never made
/// there (tests/theme_tokens.rs).
pub type Colour = Color32;

/// The tint a picture is drawn with: as it is.
pub const IMAGE_TINT: Color32 = Color32::WHITE;

/// A QR code's modules (ui::wifi): black on white in every theme - a
/// scanner needs that contrast, and an inverted code is not read by all.
pub const QR_DARK: Color32 = Color32::BLACK;
pub const QR_LIGHT: Color32 = Color32::WHITE;

const fn rgb(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

/// The built-in themes' ids, as the settings keep them (Follow system is
/// "system").
pub const BUILT_IN: &[(&str, &str)] = &[
    ("system", "Follow system"),
    ("dark", "Dark"),
    ("light", "Light"),
    ("high-contrast", "High contrast"),
    ("neon-dusk", "Neon Dusk"),
    ("slate", "Slate"),
    ("paper", "Paper"),
];

macro_rules! palette {
    ($id:expr, $name:expr, $dark:expr, { $($t:ident: $v:expr),* $(,)? }) => {
        Palette { id: $id.into(), name: $name.into(), dark: $dark, $($t: rgb($v)),* }
    };
}

pub fn dark() -> Palette {
    palette!("dark", "Dark", true, {
        bg: 0x1b1d21, window: 0x202328, extreme: 0x121417, faint: 0x24272c, code: 0x2a2e34,
        text: 0xe6e8eb, text_weak: 0xaab0b8, text_strong: 0xffffff,
        widget: 0x2c3036, widget_hover: 0x343940, widget_active: 0x3b4048, widget_stroke: 0x686d76,
        accent: 0x2b5a8a, accent_text: 0xffffff, hyperlink: 0x7ab8ff,
        ok: 0x6fd08f, warn: 0xf0b44c, error: 0xff8070, info: 0x7ab8ff, muted: 0x9aa0a8,
        danger: 0xff9285, danger_bg: 0x5a1a16, danger_text: 0xffe2de,
        view_frame: 0x4a505a, overlay_bg: 0x101214, overlay_text: 0xffd166,
        bubble_in: 0x2a2e34, bubble_out: 0x1f3d5c, bubble_text: 0xeef0f2,
        row_dir: 0x8cc4ff, row_file: 0xe6e8eb, row_stripe: 0x22252a,
        shell_bg: 0x0f1113, shell_text: 0xd8dde3, shell_err: 0xff8a7a, shell_cmd: 0xffffff,
        notice_bg: 0x22303f, notice_text: 0xe6eef7, alert_bg: 0x4a1714, alert_text: 0xffe2de,
        log_verbose: 0x9aa0a8, log_debug: 0x7ab8ff, log_info: 0x6fd08f, log_warn: 0xf0b44c,
        log_error: 0xff8070,
    })
}

pub fn light() -> Palette {
    palette!("light", "Light", false, {
        bg: 0xf4f5f7, window: 0xfbfbfc, extreme: 0xffffff, faint: 0xeceef1, code: 0xe8eaee,
        text: 0x1d2024, text_weak: 0x545a63, text_strong: 0x000000,
        widget: 0xe2e5e9, widget_hover: 0xd4d8de, widget_active: 0xcdd1d7, widget_stroke: 0x898e95,
        accent: 0x1d5fa8, accent_text: 0xffffff, hyperlink: 0x0b57b0,
        ok: 0x1c7a3c, warn: 0x8a5a00, error: 0xb3261e, info: 0x0b57b0, muted: 0x5f656e,
        danger: 0x9c0f12, danger_bg: 0xfbe0dd, danger_text: 0x7a120c,
        view_frame: 0xb3b9c1, overlay_bg: 0x1d2024, overlay_text: 0xffd166,
        bubble_in: 0xe2e5e9, bubble_out: 0xd6e6fa, bubble_text: 0x1d2024,
        row_dir: 0x0b57b0, row_file: 0x1d2024, row_stripe: 0xeceef1,
        shell_bg: 0xffffff, shell_text: 0x1d2024, shell_err: 0xa3201a, shell_cmd: 0x000000,
        notice_bg: 0xe3eefb, notice_text: 0x13324f, alert_bg: 0xfbe0dd, alert_text: 0x7a120c,
        log_verbose: 0x5f656e, log_debug: 0x0b57b0, log_info: 0x1c7a3c, log_warn: 0x8a5a00,
        log_error: 0xb3261e,
    })
}

/// Black and white, yellow for selection: every text pair at least 7:1.
pub fn high_contrast() -> Palette {
    palette!("high-contrast", "High contrast", true, {
        bg: 0x000000, window: 0x000000, extreme: 0x000000, faint: 0x141414, code: 0x141414,
        text: 0xffffff, text_weak: 0xe0e0e0, text_strong: 0xffffff,
        widget: 0x1a1a1a, widget_hover: 0x202020, widget_active: 0x262626, widget_stroke: 0xffffff,
        accent: 0xffff00, accent_text: 0x000000, hyperlink: 0x8fd3ff,
        ok: 0x7dff9a, warn: 0xffd000, error: 0xff9a8f, info: 0x8fd3ff, muted: 0xd0d0d0,
        danger: 0xffa49c, danger_bg: 0x5c0000, danger_text: 0xffffff,
        view_frame: 0xffffff, overlay_bg: 0x000000, overlay_text: 0xffff00,
        bubble_in: 0x1a1a1a, bubble_out: 0x002a4d, bubble_text: 0xffffff,
        row_dir: 0x8fd3ff, row_file: 0xffffff, row_stripe: 0x141414,
        shell_bg: 0x000000, shell_text: 0xffffff, shell_err: 0xff9a8f, shell_cmd: 0xffff00,
        notice_bg: 0x002a4d, notice_text: 0xffffff, alert_bg: 0x5c0000, alert_text: 0xffffff,
        log_verbose: 0xd0d0d0, log_debug: 0x8fd3ff, log_info: 0x7dff9a, log_warn: 0xffd000,
        log_error: 0xff9a8f,
    })
}

/// A violet night with a sunset's orange and pink.
pub fn neon_dusk() -> Palette {
    palette!("neon-dusk", "Neon Dusk", true, {
        bg: 0x1a1030, window: 0x21143a, extreme: 0x120a22, faint: 0x241640, code: 0x2a1a4a,
        text: 0xf3e9ff, text_weak: 0xc4b2e0, text_strong: 0xffffff,
        widget: 0x2e1d52, widget_hover: 0x3d2668, widget_active: 0x43296e, widget_stroke: 0x7854b1,
        accent: 0xc2349b, accent_text: 0xffffff, hyperlink: 0x5ee7ff,
        ok: 0x5df2b0, warn: 0xffb347, error: 0xff7a85, info: 0x5ee7ff, muted: 0xad9ccc,
        danger: 0xff8080, danger_bg: 0x5e1018, danger_text: 0xffe3ea,
        view_frame: 0xff7eb6, overlay_bg: 0x0e0819, overlay_text: 0xffb347,
        bubble_in: 0x2e1d52, bubble_out: 0x4a1f5e, bubble_text: 0xf8f0ff,
        row_dir: 0xffb347, row_file: 0xf3e9ff, row_stripe: 0x21143a,
        shell_bg: 0x0e0819, shell_text: 0xe8dcff, shell_err: 0xff8a94, shell_cmd: 0x5ee7ff,
        notice_bg: 0x2b1a4d, notice_text: 0xf3e9ff, alert_bg: 0x5a1030, alert_text: 0xffe3ea,
        log_verbose: 0xad9ccc, log_debug: 0x5ee7ff, log_info: 0x5df2b0, log_warn: 0xffb347,
        log_error: 0xff7a85,
    })
}

/// Calm grey-blue.
pub fn slate() -> Palette {
    palette!("slate", "Slate", true, {
        bg: 0x263038, window: 0x2b3640, extreme: 0x1c242b, faint: 0x2d3943, code: 0x314049,
        text: 0xe4eaef, text_weak: 0xa9b6c1, text_strong: 0xffffff,
        widget: 0x34424d, widget_hover: 0x394753, widget_active: 0x3f4e5a, widget_stroke: 0x6e808d,
        accent: 0x3d6f99, accent_text: 0xffffff, hyperlink: 0x8ec5f0,
        ok: 0x7fd1a2, warn: 0xe9bd6c, error: 0xff9488, info: 0x8ec5f0, muted: 0xa2afba,
        danger: 0xffa99d, danger_bg: 0x5c2420, danger_text: 0xffe4e0,
        view_frame: 0x566a79, overlay_bg: 0x151b20, overlay_text: 0xe9bd6c,
        bubble_in: 0x34424d, bubble_out: 0x2f5270, bubble_text: 0xf0f4f7,
        row_dir: 0x8ec5f0, row_file: 0xe4eaef, row_stripe: 0x2b3640,
        shell_bg: 0x1a2127, shell_text: 0xd7e0e7, shell_err: 0xff9a8e, shell_cmd: 0xffffff,
        notice_bg: 0x2f4659, notice_text: 0xeef4f9, alert_bg: 0x5c2420, alert_text: 0xffe4e0,
        log_verbose: 0xa2afba, log_debug: 0x8ec5f0, log_info: 0x7fd1a2, log_warn: 0xe9bd6c,
        log_error: 0xff9488,
    })
}

/// Warm light, ink colours.
pub fn paper() -> Palette {
    palette!("paper", "Paper", false, {
        bg: 0xf6f1e7, window: 0xfbf8f1, extreme: 0xfffdf8, faint: 0xefe8da, code: 0xebe3d2,
        text: 0x2b2620, text_weak: 0x5c5347, text_strong: 0x000000,
        widget: 0xe8dfcd, widget_hover: 0xddd2bc, widget_active: 0xd0c3a9, widget_stroke: 0x978a72,
        accent: 0x2f6b5e, accent_text: 0xffffff, hyperlink: 0x1f5e8c,
        ok: 0x2f6b2f, warn: 0x7a5000, error: 0xa8231b, info: 0x1f5e8c, muted: 0x665c4f,
        danger: 0x8f1410, danger_bg: 0xf6dcd5, danger_text: 0x6e140e,
        view_frame: 0xb9aa8c, overlay_bg: 0x2b2620, overlay_text: 0xffd98a,
        bubble_in: 0xe8dfcd, bubble_out: 0xdbe8e2, bubble_text: 0x2b2620,
        row_dir: 0x1f5e8c, row_file: 0x2b2620, row_stripe: 0xefe8da,
        shell_bg: 0xfffdf8, shell_text: 0x2b2620, shell_err: 0x9c1f18, shell_cmd: 0x000000,
        notice_bg: 0xe4ecef, notice_text: 0x1d3a4d, alert_bg: 0xf6dcd5, alert_text: 0x6e140e,
        log_verbose: 0x665c4f, log_debug: 0x1f5e8c, log_info: 0x2f6b2f, log_warn: 0x7a5000,
        log_error: 0xa8231b,
    })
}

/// A built-in palette by id (not "system").
pub fn built_in(id: &str) -> Option<Palette> {
    Some(match id {
        "dark" => dark(),
        "light" => light(),
        "high-contrast" => high_contrast(),
        "neon-dusk" => neon_dusk(),
        "slate" => slate(),
        "paper" => paper(),
        _ => return None,
    })
}

/// Every built-in palette (not "system", which is Dark or Light).
pub fn all_built_in() -> Vec<Palette> {
    BUILT_IN.iter().filter_map(|(id, _)| built_in(id)).collect()
}

// --- contrast -----------------------------------------------------------------------------

/// WCAG relative luminance.
/// The phones' colours when several are connected (src/ui/phones.rs): one
/// per phone, told apart on the light and the dark themes - a dot and a bar
/// beside its name, never its text.
pub const PHONE_COLOURS: [Color32; 8] = [
    Color32::from_rgb(0x2f, 0x7d, 0xe1),
    Color32::from_rgb(0xe0, 0x7b, 0x00),
    Color32::from_rgb(0x2e, 0x9d, 0x4f),
    Color32::from_rgb(0xc2, 0x40, 0x9a),
    Color32::from_rgb(0x1a, 0x9a, 0xa0),
    Color32::from_rgb(0x7b, 0x5c, 0xd6),
    Color32::from_rgb(0xa0, 0x66, 0x2a),
    Color32::from_rgb(0xd0, 0x45, 0x3b),
];

/// Phone colour `i` (they repeat after eight phones).
pub fn phone_colour(i: usize) -> Color32 {
    PHONE_COLOURS[i % PHONE_COLOURS.len()]
}

pub fn luminance(c: Color32) -> f64 {
    let f = |v: u8| {
        let c = v as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

/// WCAG contrast ratio (1..21).
pub fn contrast(a: Color32, b: Color32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Hue (degrees) and saturation (0..1) of a colour.
pub fn hue_saturation(c: Color32) -> (f64, f64) {
    let (r, g, b) = (
        c.r() as f64 / 255.0,
        c.g() as f64 / 255.0,
        c.b() as f64 / 255.0,
    );
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let l = (max + min) / 2.0;
    if d == 0.0 {
        return (0.0, 0.0);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    ((h + 360.0) % 360.0, s)
}

/// Whether a danger colour is unmistakable: red (hue within 345..25°),
/// saturated, and far from the accent's hue.
pub fn danger_ok(p: &Palette) -> bool {
    let (h, s) = hue_saturation(p.danger);
    let (ha, _) = hue_saturation(p.accent);
    let apart = (h - ha).abs().min(360.0 - (h - ha).abs());
    (!(25.0..345.0).contains(&h)) && s >= 0.4 && apart >= 40.0
}

/// The text pairs below `need` (name, ratio).
pub fn weak_pairs(p: &Palette, need: f64) -> Vec<(String, f64)> {
    TEXT_PAIRS
        .iter()
        .filter_map(|(t, b)| {
            let c = contrast(p.get(t)?, p.get(b)?);
            (c < need).then(|| (format!("{t} on {b}"), c))
        })
        .collect()
}

// --- the design ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Design {
    /// 0.9 ..= 1.5 (the UI's zoom).
    pub scale: f32,
    pub compact: bool,
    /// Corner rounding in points, 0 ..= 12.
    pub rounding: u8,
}

impl Default for Design {
    fn default() -> Self {
        Design {
            scale: 1.0,
            compact: false,
            rounding: 4,
        }
    }
}

pub const SCALE_MIN: f32 = 0.9;
pub const SCALE_MAX: f32 = 1.5;
pub const ROUNDING_MAX: u8 = 12;

/// egui's visuals made from a palette and the rounding.
pub fn visuals(p: &Palette, rounding: u8) -> egui::Visuals {
    let mut v = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let r = CornerRadius::same(rounding);
    v.dark_mode = p.dark;
    v.panel_fill = p.bg;
    v.window_fill = p.window;
    v.extreme_bg_color = p.extreme;
    v.text_edit_bg_color = Some(p.extreme);
    v.faint_bg_color = p.faint;
    v.code_bg_color = p.code;
    v.hyperlink_color = p.hyperlink;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.error;
    v.window_stroke = Stroke::new(1.0, p.widget_stroke);
    v.window_corner_radius = CornerRadius::same(rounding.saturating_add(2));
    v.menu_corner_radius = r;
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0, p.accent_text);
    v.text_cursor.stroke = Stroke::new(2.0, p.text_strong);
    v.weak_text_color = Some(p.text_weak);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.bg;
    w.noninteractive.weak_bg_fill = p.faint;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.widget_stroke);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = r;
    for (wv, fill) in [
        (&mut w.inactive, p.widget),
        (&mut w.hovered, p.widget_hover),
        (&mut w.active, p.widget_active),
        (&mut w.open, p.widget_hover),
    ] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.corner_radius = r;
        wv.fg_stroke = Stroke::new(1.0, p.text);
    }
    w.inactive.bg_stroke = Stroke::new(1.0, p.widget_stroke);
    w.hovered.bg_stroke = Stroke::new(1.0, p.text_weak);
    w.active.bg_stroke = Stroke::new(1.0, p.text);
    w.hovered.fg_stroke = Stroke::new(1.5, p.text_strong);
    w.active.fg_stroke = Stroke::new(2.0, p.text_strong);
    v
}

/// The style for a palette and design.
pub fn style(p: &Palette, d: &Design) -> egui::Style {
    let mut s = egui::Style {
        visuals: visuals(p, d.rounding.min(ROUNDING_MAX)),
        ..Default::default()
    };
    if d.compact {
        s.spacing.item_spacing = egui::vec2(6.0, 2.0);
        s.spacing.button_padding = egui::vec2(4.0, 1.0);
        s.spacing.interact_size.y = 16.0;
    } else {
        s.spacing.item_spacing = egui::vec2(8.0, 5.0);
        s.spacing.button_padding = egui::vec2(7.0, 3.0);
        s.spacing.interact_size.y = 22.0;
    }
    s
}

// --- what the window uses now -------------------------------------------------------------

fn palette_id(t: Theme) -> egui::Id {
    egui::Id::unique(("buddy-palette", t == Theme::Dark))
}

/// The palette Follow system shows now: light when the system is light.
pub fn system_palette(ctx: &egui::Context) -> Palette {
    if ctx.system_theme() == Some(Theme::Light) {
        light()
    } else {
        dark()
    }
}

/// egui's own zoom keys off: the scale is the settings' (saved), not a
/// second one (the one write of egui's options outside the look, kept
/// here with every other write of egui's style: review 5, N5-L7).
pub fn no_egui_zoom_keys(ctx: &egui::Context) {
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

/// The palette the window shows now (follows the system's switch when the
/// theme is Follow system).
pub fn palette(ctx: &egui::Context) -> Arc<Palette> {
    let t = ctx.theme();
    ctx.data(|d| d.get_temp::<Arc<Palette>>(palette_id(t)))
        .unwrap_or_else(|| Arc::new(if t == Theme::Dark { dark() } else { light() }))
}

/// Puts a theme into the window: the styles for dark and light (both the
/// theme's own unless it follows the system), the palettes for our own
/// colours, the zoom. Only memory: never a file, never a wait.
pub fn apply(ctx: &egui::Context, choice: &Choice, design: &Design) {
    let (dark_p, light_p, pref) = match choice {
        Choice::System => (dark(), light(), ThemePreference::System),
        Choice::Palette(p) => (
            (**p).clone(),
            (**p).clone(),
            if p.dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            },
        ),
    };
    ctx.set_style_of(Theme::Dark, style(&dark_p, design));
    ctx.set_style_of(Theme::Light, style(&light_p, design));
    ctx.data_mut(|d| {
        d.insert_temp(palette_id(Theme::Dark), Arc::new(dark_p));
        d.insert_temp(palette_id(Theme::Light), Arc::new(light_p));
    });
    ctx.set_theme(pref);
    ctx.set_zoom_factor(design.scale.clamp(SCALE_MIN, SCALE_MAX));
}

/// A theme chosen: the system's, or one palette.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    System,
    Palette(Arc<Palette>),
}

/// The theme for a settings id: a built-in one, `custom:<id>` from the
/// custom themes, else Follow system and why.
pub fn resolve(id: &str, custom: &[Palette]) -> (Choice, Option<String>) {
    if id == "system" {
        return (Choice::System, None);
    }
    if let Some(p) = built_in(id) {
        return (Choice::Palette(Arc::new(p)), None);
    }
    if let Some(c) = id.strip_prefix("custom:")
        && let Some(p) = custom.iter().find(|p| p.id == c)
    {
        return (Choice::Palette(Arc::new(p.clone())), None);
    }
    (
        Choice::System,
        Some(format!(
            "The theme \"{}\" is not known: Follow system is used",
            buddy_adb::text::clean_line(id, 40)
        )),
    )
}

/// Settings' design values checked: out of range or unknown is the default,
/// and said.
pub fn design_of(scale: f32, density: &str, rounding: u8) -> (Design, Vec<String>) {
    let mut notes = Vec::new();
    let mut d = Design::default();
    if scale.is_finite() && (SCALE_MIN..=SCALE_MAX).contains(&scale) {
        d.scale = scale;
    } else {
        notes.push(format!(
            "The UI scale {scale} is out of range (90..150 %): 100 % is used"
        ));
    }
    match density {
        "compact" => d.compact = true,
        "comfortable" => d.compact = false,
        other => notes.push(format!(
            "The density \"{}\" is not known: comfortable is used",
            buddy_adb::text::clean_line(other, 20)
        )),
    }
    if rounding <= ROUNDING_MAX {
        d.rounding = rounding;
    } else {
        notes.push(format!(
            "The rounding {rounding} is above {ROUNDING_MAX}: 4 is used"
        ));
    }
    (d, notes)
}

// --- custom themes ------------------------------------------------------------------------

/// The custom themes' file: `themes.toml` beside the settings.
pub fn custom_path() -> std::path::PathBuf {
    crate::settings::path().with_file_name("themes.toml")
}

/// The most custom themes, and the file's largest size.
pub const MAX_CUSTOM: usize = 32;
pub const MAX_FILE: usize = 256 * 1024;

/// A format character that changes how text shows without showing itself
/// (bidi overrides and isolates, zero widths): never in a theme's name
/// (review 3, N3-L4).
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// A colour that reads as red (hue 345..25°, saturated).
fn red(c: Color32) -> bool {
    let (h, s) = hue_saturation(c);
    !(25.0..345.0).contains(&h) && s >= 0.3
}

/// The danger colour unmistakable and readable on the surfaces it is drawn
/// on (3:1 at least), and the gate banner red with its text readable
/// (4.5:1) - what a custom theme must keep (review 3, N3-L4).
pub fn gates_ok(p: &Palette) -> bool {
    danger_ok(p)
        && [p.bg, p.window, p.widget]
            .iter()
            .all(|s| contrast(p.danger, *s) >= 3.0)
        && red(p.danger_bg)
        && contrast(p.danger_text, p.danger_bg) >= 4.5
}

/// `#rrggbb` (the custom themes' colours: only this module makes colours).
pub(crate) fn parse_hex(s: &str) -> Option<Color32> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(h, 16).ok().map(rgb)
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// The custom themes in a `themes.toml` text, and a note for every entry
/// that was left out or changed. Never fails as a whole: a bad file is no
/// themes and a note; a bad value is the base theme's and a note; a theme
/// whose text would be unreadable is left out; a danger colour that is not
/// unmistakable keeps the base theme's.
///
/// ```toml
/// [themes.harbour]
/// name = "Harbour"      # shown in the menus, 1..40 characters
/// base = "dark"         # dark, light, high-contrast, neon-dusk, slate, paper
/// [themes.harbour.colors]
/// bg = "#10202a"
/// text = "#e8f0f4"
/// ```
pub fn parse_custom(text: &str) -> (Vec<Palette>, Vec<String>) {
    let mut notes = Vec::new();
    let mut out: Vec<Palette> = Vec::new();
    if text.len() > MAX_FILE {
        notes.push(format!(
            "themes.toml is larger than {} KiB: not read",
            MAX_FILE / 1024
        ));
        return (out, notes);
    }
    let table: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => {
            notes.push(format!(
                "themes.toml is not valid TOML: {}",
                buddy_adb::text::clean_line(&e.to_string(), 200)
            ));
            return (out, notes);
        }
    };
    for k in table.keys().filter(|k| *k != "themes") {
        notes.push(format!(
            "themes.toml: \"{}\" is not known (only [themes.<id>])",
            buddy_adb::text::clean_line(k, 40)
        ));
    }
    let Some(themes) = table.get("themes") else {
        return (out, notes);
    };
    let Some(themes) = themes.as_table() else {
        notes.push("themes.toml: \"themes\" must be a table of themes".into());
        return (out, notes);
    };
    for (id, t) in themes {
        let shown = buddy_adb::text::clean_line(id, 40);
        if out.len() >= MAX_CUSTOM {
            notes.push(format!(
                "themes.toml: more than {MAX_CUSTOM} themes: the rest left out"
            ));
            break;
        }
        if !valid_id(id) {
            notes.push(format!(
                "theme \"{shown}\": an id is a-z, 0-9 and - (at most 32): left out"
            ));
            continue;
        }
        let Some(t) = t.as_table() else {
            notes.push(format!("theme \"{shown}\": not a table: left out"));
            continue;
        };
        let base_id = match t.get("base") {
            None => "dark",
            Some(b) => match b.as_str() {
                Some(b) if built_in(b).is_some() => b,
                _ => {
                    notes.push(format!("theme \"{shown}\": base must be one of dark, light, high-contrast, neon-dusk, slate, paper: dark is used"));
                    "dark"
                }
            },
        };
        let mut p = built_in(base_id).unwrap_or_else(dark);
        let base = p.clone();
        p.id = id.clone();
        p.name = match t.get("name").and_then(|n| n.as_str()) {
            Some(n)
                if !n.trim().is_empty()
                    && n.chars().count() <= 40
                    && !n.chars().any(|c| c.is_control() || invisible(c)) =>
            {
                n.trim().to_owned()
            }
            Some(_) => {
                notes.push(format!(
                    "theme \"{shown}\": name must be 1..40 characters: the id is used"
                ));
                id.clone()
            }
            None => id.clone(),
        };
        if let Some(d) = t.get("dark") {
            match d.as_bool() {
                Some(d) => p.dark = d,
                None => notes.push(format!("theme \"{shown}\": dark must be true or false")),
            }
        }
        for k in t.keys() {
            if !["name", "base", "dark", "colors"].contains(&k.as_str()) {
                notes.push(format!(
                    "theme \"{shown}\": \"{}\" is not known",
                    buddy_adb::text::clean_line(k, 40)
                ));
            }
        }
        if let Some(c) = t.get("colors") {
            let Some(c) = c.as_table() else {
                notes.push(format!("theme \"{shown}\": colors must be a table"));
                out.push(p);
                continue;
            };
            for (name, v) in c {
                let n = buddy_adb::text::clean_line(name, 40);
                if !TOKENS.contains(&name.as_str()) {
                    notes.push(format!("theme \"{shown}\": colour \"{n}\" is not known"));
                    continue;
                }
                match v.as_str().and_then(parse_hex) {
                    Some(col) => {
                        p.set(name, col);
                    }
                    None => notes.push(format!(
                        "theme \"{shown}\": colour \"{n}\" must be \"#rrggbb\": the base's is used"
                    )),
                }
            }
        }
        // never unreadable, never a danger colour that can be missed
        if contrast(p.text, p.bg) < 3.0 || contrast(p.text, p.widget) < 3.0 {
            notes.push(format!(
                "theme \"{shown}\": its text could not be read on its background: left out"
            ));
            continue;
        }
        // the danger colour and the gate banner: a clear red that reads, or
        // the base's - checked again after it is put back; still not, the
        // theme is left out (review 3, N3-L4)
        if !gates_ok(&p) {
            notes.push(format!(
                "theme \"{shown}\": the danger colour and the gate banner must be a clear red that reads on the background: the base's are used"
            ));
            p.danger = base.danger;
            p.danger_bg = base.danger_bg;
            p.danger_text = base.danger_text;
            if !danger_ok(&p) {
                p.accent = base.accent;
                p.accent_text = base.accent_text;
            }
            if !gates_ok(&p) {
                notes.push(format!(
                    "theme \"{shown}\": the danger colour can't be made to read on its background: left out"
                ));
                continue;
            }
        }
        if contrast(p.alert_text, p.alert_bg) < 4.5 {
            notes.push(format!(
                "theme \"{shown}\": the alert bar's text must read on it (4.5:1): the base's is used"
            ));
            p.alert_bg = base.alert_bg;
            p.alert_text = base.alert_text;
        }
        let weak = weak_pairs(&p, 4.5);
        if !weak.is_empty() {
            notes.push(format!(
                "theme \"{shown}\": below WCAG AA (4.5:1): {}",
                weak.iter()
                    .take(6)
                    .map(|(n, c)| format!("{n} {c:.1}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        out.push(p);
    }
    (out, notes)
}

/// Reads the custom themes' file (on a worker, or before the window
/// opens): none and no note when there is no file.
// gui-worker: main() before the window, and the "Reload" worker
pub fn load_custom() -> (Vec<Palette>, Vec<String>) {
    let p = custom_path();
    match crate::settings::read_regular(&p, MAX_FILE) {
        Ok(None) => (Vec::new(), Vec::new()),
        Ok(Some(b)) => match String::from_utf8(b) {
            Ok(t) => parse_custom(&t),
            Err(_) => (
                Vec::new(),
                vec!["themes.toml is not UTF-8: not read".into()],
            ),
        },
        Err(e) => (
            Vec::new(),
            vec![format!("{} could not be read: {e}", p.display())],
        ),
    }
}

/// The window's icon (the title bar, the task bar, the Dock) as RGBA, its
/// width and height: a phone on a dark tile - eframe's egui logo was shown
/// before (012-ui L5). Its colours are the program's mark, the same in
/// every theme.
pub fn app_icon() -> (Vec<u8>, u32, u32) {
    const N: u32 = 64;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32, y as f32);
            // the tile: rounded corners
            let r = 12.0;
            let cx = fx.clamp(r, N as f32 - 1.0 - r);
            let cy = fy.clamp(r, N as f32 - 1.0 - r);
            let inside = (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r;
            // the phone: a light outline, its screen inside
            let body = (20..=43).contains(&x) && (10..=53).contains(&y);
            let screen = (24..=39).contains(&x) && (15..=45).contains(&y);
            let button = (29..=34).contains(&x) && (48..=50).contains(&y);
            let px: [u8; 4] = if !inside {
                [0, 0, 0, 0]
            } else if button || (body && !screen) {
                [235, 240, 245, 255]
            } else if screen {
                [61, 152, 120, 255]
            } else {
                [32, 40, 52, 255]
            };
            rgba.extend_from_slice(&px);
        }
    }
    (rgba, N, N)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_tokens() {
        assert_eq!(parse_hex("#ff0080"), Some(rgb(0xff0080)));
        for bad in ["ff0080", "#ff008", "#gg0080", "#ff00800", ""] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
        let p = dark();
        for t in TOKENS {
            assert!(p.get(t).is_some(), "{t}");
        }
        assert_eq!(TOKENS.len(), 45);
    }
}
