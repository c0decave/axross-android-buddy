//! Themes and designs: the one place colours are written down.
//!
//! The design system (0.2.0, "Hallmark"): **amber is you, blue is the
//! phone**. A [`Palette`] holds every colour the window uses as named
//! tokens of that system: three lightness steps of a neutral ground
//! (`chrome`, `bg`, `raised`, `raised_2`, `sunken`) with hairlines
//! (`rule`, `rule_strong`), three text inks (`ink`, `ink_2`, `muted`),
//! the accent for what the user does and picks (`accent*`, `focus`), the
//! cool colour for what a phone reports (`cool*`), the status colours
//! (`ok`, `warn`, `bad` with their soft grounds; `bad_fill`/`bad_ink` for
//! a gate's confirm button), the initials avatars' eight hues and the QR
//! code's paper and ink. egui's own visuals (panels, widgets, selection,
//! links, warnings, errors) are made from them, and so is every colour of
//! our own. No other module writes a colour (tests/theme_tokens.rs fails
//! when one does).
//!
//! The built-in themes: Follow system (Graphite or Daylight, switched live
//! when the system switches), Graphite (dark), Daylight (light), High
//! contrast (WCAG AAA, 7:1 for every text), and the themes of 0.1 in the
//! new system: Dark, Light, Neon Dusk (violet night, pink and cyan as the
//! axross icons), Slate (calm grey-blue) and Paper (warm light) - each
//! keeps its grounds and its own pair of "you" and "phone" colours, told
//! apart by hue. Custom themes come from `themes.toml` in the config folder
//! ([`parse_custom`]), every value checked; the token names of 0.1 still
//! load (mapped, and said). A [`Design`] adds the scale, the density, the
//! corner rounding and reduce motion. Applying a theme only builds styles
//! in memory: no file, no wait (the GUI thread's rule).

// (egui's look is written here and nowhere else: clippy.toml disallows
// these methods and types everywhere but here - review 5, N5-L7)
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::sync::Arc;

use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Theme, ThemePreference};

/// Every colour of the window, by what it is for (DESIGN.md 2.1).
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub id: String,
    pub name: String,
    pub dark: bool,
    /// High contrast: every text at 7:1 (WCAG AAA) - the built-in one,
    /// and a custom theme on it.
    pub aaa: bool,
    // the frame and the grounds
    /// The sidebar, the status bar, the diagnostics strip.
    pub chrome: Color32,
    /// The page's ground.
    pub bg: Color32,
    /// Panels, dialogs, incoming bubbles, default buttons.
    pub raised: Color32,
    /// Hover on rows and buttons.
    pub raised_2: Color32,
    /// Inputs, logs, the shell, the live view's backdrop, progress tracks.
    pub sunken: Color32,
    /// Hairlines between rows and regions.
    pub rule: Color32,
    /// Field edges, checkbox and switch outlines, dialog edges (3:1).
    pub rule_strong: Color32,
    // text
    pub ink: Color32,
    pub ink_2: Color32,
    pub muted: Color32,
    // you
    /// The primary button's fill, a switch on.
    pub accent: Color32,
    pub accent_hover: Color32,
    /// Text on `accent`.
    pub accent_ink: Color32,
    /// The accent as text, icon or ring on a ground (4.5:1).
    pub accent_strong: Color32,
    /// The current page, the picked row, your bubbles, search hits.
    pub accent_soft: Color32,
    // the phone
    /// What a phone reports: readings, live state, unread counts, progress.
    pub cool: Color32,
    pub cool_soft: Color32,
    // status: never by colour alone (a word and a glyph beside it)
    pub ok: Color32,
    pub ok_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub bad: Color32,
    pub bad_soft: Color32,
    /// A dangerous gate's confirm button, and its label.
    pub bad_fill: Color32,
    pub bad_ink: Color32,
    /// The keyboard focus ring.
    pub focus: Color32,
    // initials avatars: eight hues, picked by a hash of the contact
    pub avatar_ink: Color32,
    pub avatar_0: Color32,
    pub avatar_1: Color32,
    pub avatar_2: Color32,
    pub avatar_3: Color32,
    pub avatar_4: Color32,
    pub avatar_5: Color32,
    pub avatar_6: Color32,
    pub avatar_7: Color32,
    /// The pairing QR code: dark on light in every theme.
    pub qr_paper: Color32,
    pub qr_ink: Color32,
    /// Behind a modal dialog (with its alpha).
    pub scrim: Color32,
}

/// The tokens by name (custom themes, the contrast test, the preview).
macro_rules! tokens {
    ($m:ident) => {
        $m! {
            chrome, bg, raised, raised_2, sunken, rule, rule_strong, ink, ink_2, muted, accent,
            accent_hover, accent_ink, accent_strong, accent_soft, cool, cool_soft, ok, ok_soft,
            warn, warn_soft, bad, bad_soft, bad_fill, bad_ink, focus, avatar_ink, avatar_0,
            avatar_1, avatar_2, avatar_3, avatar_4, avatar_5, avatar_6, avatar_7, qr_paper,
            qr_ink, scrim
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

/// The token names of 0.1 (a `themes.toml` of then still loads): each
/// becomes the token of the design system that took over its job
/// (DESIGN.md section 7). `row_stripe` has no successor (tables have no
/// stripes now): it is read and left, and said.
pub const LEGACY_TOKENS: &[(&str, &str)] = &[
    ("window", "raised"),
    ("extreme", "sunken"),
    ("faint", "raised"),
    ("code", "sunken"),
    ("text", "ink"),
    ("text_weak", "muted"),
    ("text_strong", "ink"),
    ("widget", "raised"),
    ("widget_hover", "raised_2"),
    ("widget_active", "raised"),
    ("widget_stroke", "rule_strong"),
    ("accent_text", "accent_ink"),
    ("hyperlink", "cool"),
    ("error", "bad"),
    ("info", "cool"),
    ("danger", "bad"),
    ("danger_bg", "bad_soft"),
    ("danger_text", "ink"),
    ("bubble_in", "raised"),
    ("bubble_out", "accent_soft"),
    ("bubble_text", "ink"),
    ("row_dir", "cool"),
    ("row_file", "ink"),
    ("shell_bg", "sunken"),
    ("shell_text", "ink"),
    ("shell_err", "bad"),
    ("shell_cmd", "ink"),
    ("notice_bg", "cool_soft"),
    ("notice_text", "ink"),
    ("alert_bg", "bad_soft"),
    ("alert_text", "ink"),
    ("log_verbose", "muted"),
    ("log_debug", "cool"),
    ("log_info", "ok"),
    ("log_warn", "warn"),
    ("log_error", "bad"),
    ("view_frame", "rule_strong"),
    ("overlay_bg", "scrim"),
    ("overlay_text", "accent"),
];

/// The new name of a token of 0.1 (None: not one).
pub fn legacy_token(old: &str) -> Option<&'static str> {
    LEGACY_TOKENS
        .iter()
        .find(|(o, _)| *o == old)
        .map(|(_, n)| *n)
}

/// What a pair of tokens must reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Text: 4.5:1 (WCAG AA); 7:1 in High contrast (AAA).
    Text,
    /// A graphic - a focus ring, a field's edge, an icon: 3:1 (WCAG 1.4.11).
    Graphic,
    /// The QR code: 7:1 in every theme (a scanner reads it).
    Qr,
}

impl Need {
    /// The ratio needed, in a theme that is High contrast or not.
    pub fn ratio(self, high_contrast: bool) -> f64 {
        match self {
            Need::Text if high_contrast => 7.0,
            Need::Text => 4.5,
            Need::Graphic => 3.0,
            Need::Qr => 7.0,
        }
    }
}

/// The pairs that are read, (mark, ground, what it needs): every text on
/// every surface it is drawn on, the accent as text, the phone's colour,
/// the status colours on their grounds and banners, the buttons' labels,
/// the focus ring, the field edges, the avatars' initials and the QR code
/// (the same list as the design's `build/tokens.mjs`, and the app's own
/// further pairs at the end).
pub const PAIRS: &[(&str, &str, Need)] = {
    use Need::{Graphic as G, Qr, Text as T};
    &[
        ("ink", "chrome", T),
        ("ink_2", "chrome", T),
        ("muted", "chrome", T),
        ("ink", "bg", T),
        ("ink_2", "bg", T),
        ("muted", "bg", T),
        ("ink", "raised", T),
        ("ink_2", "raised", T),
        ("muted", "raised", T),
        ("ink", "raised_2", T),
        ("ink_2", "raised_2", T),
        ("muted", "raised_2", T),
        ("ink", "sunken", T),
        ("ink_2", "sunken", T),
        ("muted", "sunken", T),
        ("ink", "accent_soft", T),
        ("ink_2", "accent_soft", T),
        ("muted", "accent_soft", T),
        ("accent_ink", "accent", T),
        ("accent_ink", "accent_hover", T),
        ("accent_strong", "bg", T),
        ("accent_strong", "raised", T),
        ("accent_strong", "chrome", T),
        ("cool", "bg", T),
        ("cool", "raised", T),
        ("cool", "chrome", T),
        ("cool", "sunken", T),
        ("cool", "cool_soft", T),
        ("ink", "cool_soft", T),
        ("ok", "bg", T),
        ("ok", "raised", T),
        ("ok", "sunken", T),
        ("ok", "ok_soft", T),
        ("ink", "ok_soft", T),
        ("warn", "bg", T),
        ("warn", "raised", T),
        ("warn", "sunken", T),
        ("warn", "warn_soft", T),
        ("ink", "warn_soft", T),
        ("bad", "bg", T),
        ("bad", "raised", T),
        ("bad", "sunken", T),
        ("bad", "bad_soft", T),
        ("ink", "bad_soft", T),
        ("bad_ink", "bad_fill", T),
        ("focus", "bg", G),
        ("focus", "raised", G),
        ("focus", "chrome", G),
        ("focus", "sunken", G),
        ("focus", "accent_soft", G),
        ("rule_strong", "bg", G),
        ("rule_strong", "raised", G),
        ("rule_strong", "sunken", G),
        ("qr_ink", "qr_paper", Qr),
        ("avatar_ink", "avatar_0", T),
        ("avatar_ink", "avatar_1", T),
        ("avatar_ink", "avatar_2", T),
        ("avatar_ink", "avatar_3", T),
        ("avatar_ink", "avatar_4", T),
        ("avatar_ink", "avatar_5", T),
        ("avatar_ink", "avatar_6", T),
        ("avatar_ink", "avatar_7", T),
        // (the app's own: a hovered row's text and status, the picked
        // sidebar row's icon)
        ("bad", "raised_2", T),
        ("ok", "raised_2", T),
        ("warn", "raised_2", T),
        ("cool", "raised_2", T),
        ("accent_strong", "accent_soft", G),
    ]
};

/// The text pairs (text on a ground), for the callers of 0.1.
pub fn text_pairs() -> impl Iterator<Item = (&'static str, &'static str)> {
    PAIRS
        .iter()
        .filter(|(_, _, n)| *n == Need::Text)
        .map(|(a, b, _)| (*a, *b))
}

/// The program's colour type: written as a type elsewhere, never made
/// there (tests/theme_tokens.rs).
pub type Colour = Color32;

/// The tint a picture is drawn with: as it is.
pub const IMAGE_TINT: Color32 = Color32::WHITE;

/// Nothing painted (a frame without a fill, a hidden stroke).
pub const CLEAR: Color32 = Color32::TRANSPARENT;

const fn rgb(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

/// The scrims: the dark themes' and the light ones' (DESIGN.md: 62 %, 38 %,
/// High contrast 80 %).
const fn scrim(dark: bool, hc: bool) -> Color32 {
    if hc {
        Color32::from_rgba_premultiplied(0, 0, 0, 204)
    } else if dark {
        Color32::from_rgba_premultiplied(4, 5, 7, 158)
    } else {
        Color32::from_rgba_premultiplied(7, 9, 11, 97)
    }
}

/// The built-in themes' ids, as the settings keep them (Follow system is
/// "system"), in the order the menus show them.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("system", "Follow system"),
    ("graphite", "Graphite"),
    ("daylight", "Daylight"),
    ("high-contrast", "High contrast"),
    ("dark", "Dark"),
    ("light", "Light"),
    ("neon-dusk", "Neon Dusk"),
    ("slate", "Slate"),
    ("paper", "Paper"),
];

macro_rules! palette {
    ($id:expr, $name:expr, $dark:expr, $hc:expr, { $($t:ident: $v:expr),* $(,)? }) => {
        Palette {
            id: $id.into(),
            name: $name.into(),
            dark: $dark,
            aaa: $hc,
            scrim: scrim($dark, $hc),
            $($t: rgb($v)),*
        }
    };
}

/// Graphite: the design's dark theme (the default on a dark system).
pub fn graphite() -> Palette {
    palette!("graphite", "Graphite", true, false, {
        chrome: 0x13161a, bg: 0x191c20, raised: 0x22262a, raised_2: 0x2a2e33, sunken: 0x101316,
        rule: 0x34383e, rule_strong: 0x7b8187, ink: 0xeceff2, ink_2: 0xc7cbd0, muted: 0xa9afb4,
        accent: 0xf7b83d, accent_hover: 0xfbc865, accent_ink: 0x201301, accent_strong: 0xf7b83d,
        accent_soft: 0x4a3716, cool: 0x78bff9, cool_soft: 0x1e384d, ok: 0x6ccd83,
        ok_soft: 0x213625, warn: 0xf7a062, warn_soft: 0x462c19, bad: 0xf87584, bad_soft: 0x482427,
        bad_fill: 0xf87584, bad_ink: 0x1d0c0d, focus: 0xf7b83d, avatar_ink: 0xeaeff5,
        avatar_0: 0x663936, avatar_1: 0x613f21, avatar_2: 0x53471a, avatar_3: 0x2c5235,
        avatar_4: 0x0c534f, avatar_5: 0x1b4e64, avatar_6: 0x3a466b, avatar_7: 0x573c5d,
        qr_paper: 0xf9fafc, qr_ink: 0x0a0e11,
    })
}

/// Daylight: the design's light theme (its neutral hue kept: one system).
pub fn daylight() -> Palette {
    palette!("daylight", "Daylight", false, false, {
        chrome: 0xeceff2, bg: 0xf5f7f9, raised: 0xfcfdfe, raised_2: 0xeaedf1, sunken: 0xeef0f3,
        rule: 0xd7dbdf, rule_strong: 0x6f757b, ink: 0x14191e, ink_2: 0x363b41, muted: 0x565b61,
        accent: 0xf0b135, accent_hover: 0xe5a323, accent_ink: 0x201301, accent_strong: 0x8f5300,
        accent_soft: 0xf7e8c8, cool: 0x0c60a3, cool_soft: 0xdeedfb, ok: 0x146d34,
        ok_soft: 0xdff3e2, warn: 0x964d09, warn_soft: 0xffe8d6, bad: 0xb21f41, bad_soft: 0xffe5e6,
        bad_fill: 0xb21f41, bad_ink: 0xfdf9f9, focus: 0x8f5300, avatar_ink: 0x182029,
        avatar_0: 0xfed2cd, avatar_1: 0xf8d7be, avatar_2: 0xe8deb9, avatar_3: 0xc8e8cd,
        avatar_4: 0xb9e9e5, avatar_5: 0xbde5f9, avatar_6: 0xd1ddff, avatar_7: 0xedd4f3,
        qr_paper: 0xf9fafc, qr_ink: 0x0a0e11,
    })
}

/// Near black and white, yellow for you: every text pair at least 7:1.
pub fn high_contrast() -> Palette {
    palette!("high-contrast", "High contrast", true, true, {
        chrome: 0x020203, bg: 0x020203, raised: 0x0c0d0f, raised_2: 0x191b1d, sunken: 0x010101,
        rule: 0x7e8084, rule_strong: 0xe3e5e7, ink: 0xfafcfe, ink_2: 0xe9ebee, muted: 0xd5d8db,
        accent: 0xfcee28, accent_hover: 0xfffb7a, accent_ink: 0x040300, accent_strong: 0xfcee28,
        accent_soft: 0x362e00, cool: 0x88deff, cool_soft: 0x002c47, ok: 0x82f59e,
        ok_soft: 0x092c13, warn: 0xffbd67, warn_soft: 0x3e2104, bad: 0xffa59d, bad_soft: 0x430f0f,
        bad_fill: 0xffa59d, bad_ink: 0x080202, focus: 0xfcee28, avatar_ink: 0xfafcfe,
        avatar_0: 0x4b1d1b, avatar_1: 0x472400, avatar_2: 0x392d00, avatar_3: 0x0d371a,
        avatar_4: 0x003836, avatar_5: 0x00334a, avatar_6: 0x202b51, avatar_7: 0x3d2143,
        qr_paper: 0xf9fafc, qr_ink: 0x020203,
    })
}

/// The Dark of 0.1 in the new system: its grey grounds, blue for you,
/// violet for the phone.
pub fn dark() -> Palette {
    palette!("dark", "Dark", true, false, {
        chrome: 0x16181c, bg: 0x1b1d21, raised: 0x23262b, raised_2: 0x2c3036, sunken: 0x121417,
        rule: 0x363a41, rule_strong: 0x7b818a, ink: 0xe6e8eb, ink_2: 0xc6cbd1, muted: 0xaab0b8,
        accent: 0x7ab8ff, accent_hover: 0x98c8ff, accent_ink: 0x0b1a2b, accent_strong: 0x7ab8ff,
        accent_soft: 0x1f3d5c, cool: 0xc6a2ff, cool_soft: 0x35295c, ok: 0x6fd08f,
        ok_soft: 0x1e3a28, warn: 0xf0b44c, warn_soft: 0x433315, bad: 0xff8a7d, bad_soft: 0x4e1d19,
        bad_fill: 0xff8a7d, bad_ink: 0x1d0c0b, focus: 0x7ab8ff, avatar_ink: 0xeaeff5,
        avatar_0: 0x663936, avatar_1: 0x613f21, avatar_2: 0x53471a, avatar_3: 0x2c5235,
        avatar_4: 0x0c534f, avatar_5: 0x1b4e64, avatar_6: 0x3a466b, avatar_7: 0x573c5d,
        qr_paper: 0xf9fafc, qr_ink: 0x0a0e11,
    })
}

/// The Light of 0.1 in the new system: blue for you, violet for the phone.
pub fn light() -> Palette {
    palette!("light", "Light", false, false, {
        chrome: 0xeceef1, bg: 0xf4f5f7, raised: 0xfbfbfc, raised_2: 0xe2e5e9, sunken: 0xffffff,
        rule: 0xd4d8de, rule_strong: 0x767c84, ink: 0x1d2024, ink_2: 0x383d44, muted: 0x545a63,
        accent: 0x1d5fa8, accent_hover: 0x174f8c, accent_ink: 0xffffff, accent_strong: 0x1d5fa8,
        accent_soft: 0xd6e6fa, cool: 0x6a35b8, cool_soft: 0xede4fa, ok: 0x176b34,
        ok_soft: 0xdcf1e2, warn: 0x8a5a00, warn_soft: 0xfbecd2, bad: 0xb3261e, bad_soft: 0xfbe0dd,
        bad_fill: 0xb3261e, bad_ink: 0xffffff, focus: 0x1d5fa8, avatar_ink: 0x182029,
        avatar_0: 0xfed2cd, avatar_1: 0xf8d7be, avatar_2: 0xe8deb9, avatar_3: 0xc8e8cd,
        avatar_4: 0xb9e9e5, avatar_5: 0xbde5f9, avatar_6: 0xd1ddff, avatar_7: 0xedd4f3,
        qr_paper: 0xf9fafc, qr_ink: 0x0a0e11,
    })
}

/// A violet night, as the axross icons: pink for you, cyan for the phone.
pub fn neon_dusk() -> Palette {
    palette!("neon-dusk", "Neon Dusk", true, false, {
        chrome: 0x140b26, bg: 0x1a1030, raised: 0x21143a, raised_2: 0x2e1d52, sunken: 0x120a22,
        rule: 0x35225a, rule_strong: 0x8a68c4, ink: 0xf3e9ff, ink_2: 0xdccdf3, muted: 0xc4b2e0,
        accent: 0xf07cd8, accent_hover: 0xf59ae2, accent_ink: 0x2a0620, accent_strong: 0xf07cd8,
        accent_soft: 0x4a1f5e, cool: 0x5ee7ff, cool_soft: 0x123e4d, ok: 0x5df2b0,
        ok_soft: 0x12382c, warn: 0xffb347, warn_soft: 0x42280f, bad: 0xff8a7a, bad_soft: 0x5e1018,
        bad_fill: 0xff8a7a, bad_ink: 0x240406, focus: 0xf07cd8, avatar_ink: 0xf8f0ff,
        avatar_0: 0x6a2f4f, avatar_1: 0x633a2a, avatar_2: 0x574422, avatar_3: 0x2a4e3a,
        avatar_4: 0x15494f, avatar_5: 0x27406a, avatar_6: 0x46327a, avatar_7: 0x5f2c66,
        qr_paper: 0xf9fafc, qr_ink: 0x0a0e11,
    })
}

/// Calm grey-blue: sky blue for you, lavender for the phone.
pub fn slate() -> Palette {
    palette!("slate", "Slate", true, false, {
        chrome: 0x212a31, bg: 0x263038, raised: 0x2b3640, raised_2: 0x34424d, sunken: 0x1c242b,
        rule: 0x3d4a56, rule_strong: 0x7f909d, ink: 0xe4eaef, ink_2: 0xc8d2da, muted: 0xaab7c2,
        accent: 0x8ec5f0, accent_hover: 0xa8d3f5, accent_ink: 0x0e2233, accent_strong: 0x8ec5f0,
        accent_soft: 0x284763, cool: 0xc9b6ff, cool_soft: 0x3a3460, ok: 0x7fd1a2,
        ok_soft: 0x22402f, warn: 0xe9bd6c, warn_soft: 0x4a3a1c, bad: 0xffa99d, bad_soft: 0x5c2420,
        bad_fill: 0xffa99d, bad_ink: 0x240a07, focus: 0x8ec5f0, avatar_ink: 0xeef3f7,
        avatar_0: 0x663936, avatar_1: 0x613f21, avatar_2: 0x53471a, avatar_3: 0x2c5235,
        avatar_4: 0x0c534f, avatar_5: 0x1b4e64, avatar_6: 0x3a466b, avatar_7: 0x573c5d,
        qr_paper: 0xf9fafc, qr_ink: 0x0a0e11,
    })
}

/// Warm light, ink colours: green for you, indigo for the phone.
pub fn paper() -> Palette {
    palette!("paper", "Paper", false, false, {
        chrome: 0xefe8da, bg: 0xf6f1e7, raised: 0xfbf8f1, raised_2: 0xe8dfcd, sunken: 0xfffdf8,
        rule: 0xddd2bc, rule_strong: 0x857862, ink: 0x2b2620, ink_2: 0x463e34, muted: 0x5c5347,
        accent: 0x2f6b5e, accent_hover: 0x265a4f, accent_ink: 0xffffff, accent_strong: 0x2f6b5e,
        accent_soft: 0xdbe8e2, cool: 0x2a4f9a, cool_soft: 0xe1e7f4, ok: 0x2f6b2f,
        ok_soft: 0xe1eedb, warn: 0x7a5000, warn_soft: 0xf5e7c9, bad: 0xa8231b, bad_soft: 0xf6dcd5,
        bad_fill: 0xa8231b, bad_ink: 0xffffff, focus: 0x2f6b5e, avatar_ink: 0x2b2620,
        avatar_0: 0xf3d3c9, avatar_1: 0xf1dbc0, avatar_2: 0xe7dfbb, avatar_3: 0xcfe4c8,
        avatar_4: 0xc3e3dd, avatar_5: 0xc7dcef, avatar_6: 0xd8d5f0, avatar_7: 0xecd3e6,
        qr_paper: 0xf9fafc, qr_ink: 0x0a0e11,
    })
}

/// A built-in palette by id (not "system").
pub fn built_in(id: &str) -> Option<Palette> {
    Some(match id {
        "graphite" => graphite(),
        "daylight" => daylight(),
        "high-contrast" => high_contrast(),
        "dark" => dark(),
        "light" => light(),
        "neon-dusk" => neon_dusk(),
        "slate" => slate(),
        "paper" => paper(),
        _ => return None,
    })
}

/// Every built-in palette (not "system", which is Graphite or Daylight).
pub fn all_built_in() -> Vec<Palette> {
    BUILT_IN.iter().filter_map(|(id, _)| built_in(id)).collect()
}

impl Palette {
    /// The avatar hue `i` (0..8).
    pub fn avatar(&self, i: usize) -> Color32 {
        match i % 8 {
            0 => self.avatar_0,
            1 => self.avatar_1,
            2 => self.avatar_2,
            3 => self.avatar_3,
            4 => self.avatar_4,
            5 => self.avatar_5,
            6 => self.avatar_6,
            _ => self.avatar_7,
        }
    }

    /// Whether this is the High contrast theme (7:1 for text), or a
    /// custom theme on its base.
    pub fn high_contrast(&self) -> bool {
        self.aaa
    }

    /// A disabled control's colour (55 % opacity on the ground).
    pub fn disabled(&self, c: Color32) -> Color32 {
        c.gamma_multiply(0.55)
    }
}

// --- contrast -----------------------------------------------------------------------------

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

/// WCAG relative luminance.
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

/// How far apart two hues are (degrees, 0..180).
pub fn hue_apart(a: Color32, b: Color32) -> f64 {
    let (ha, _) = hue_saturation(a);
    let (hb, _) = hue_saturation(b);
    let d = (ha - hb).abs();
    d.min(360.0 - d)
}

/// Whether a danger colour is unmistakable: red (hue within 345..25°),
/// saturated, and far from the accent's hue.
pub fn danger_ok(p: &Palette) -> bool {
    let (h, s) = hue_saturation(p.bad);
    (!(25.0..345.0).contains(&h)) && s >= 0.4 && hue_apart(p.bad, p.accent) >= 40.0
}

/// Whether "you" and "the phone" are told apart: the accent and the cool
/// colour at least 45° apart in hue (the design's two meanings).
pub fn meanings_apart(p: &Palette) -> bool {
    hue_apart(p.accent_strong, p.cool) >= 45.0
}

/// The pairs below what they need (name, ratio, needed), with the
/// thresholds of this theme (7:1 for text in High contrast).
pub fn weak_pairs_of(p: &Palette) -> Vec<(String, f64, f64)> {
    let hc = p.high_contrast();
    PAIRS
        .iter()
        .filter_map(|(t, b, n)| {
            let c = contrast(p.get(t)?, p.get(b)?);
            let need = n.ratio(hc);
            (c < need).then(|| (format!("{t} on {b}"), c, need))
        })
        .collect()
}

/// The text pairs below `need` (name, ratio); graphics below 3:1 too.
pub fn weak_pairs(p: &Palette, need: f64) -> Vec<(String, f64)> {
    PAIRS
        .iter()
        .filter_map(|(t, b, n)| {
            let c = contrast(p.get(t)?, p.get(b)?);
            let need = match n {
                Need::Text => need,
                Need::Graphic => 3.0,
                Need::Qr => 7.0,
            };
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
    /// Corner rounding of controls in points, 0 ..= 12 (panels and
    /// dialogs 4 more, chips 2 less).
    pub rounding: u8,
    /// No animation: switches and menus change at once, the skeleton does
    /// not pulse, the spinner is a still mark (DESIGN.md 2.5).
    pub reduce_motion: bool,
}

impl Default for Design {
    fn default() -> Self {
        Design {
            scale: 1.0,
            compact: false,
            rounding: DEFAULT_ROUNDING,
            reduce_motion: false,
        }
    }
}

pub const SCALE_MIN: f32 = 0.9;
pub const SCALE_MAX: f32 = 1.5;
pub const ROUNDING_MAX: u8 = 12;
/// The controls' radius (DESIGN.md 2.4).
pub const DEFAULT_ROUNDING: u8 = 6;

/// The text styles of the design (DESIGN.md 2.3): the bubble's, the
/// titles' and the readings' have names of their own.
pub const BUBBLE: &str = "bubble";
pub const TITLE: &str = "title";
pub const READING: &str = "reading";

/// The design's named text styles as fonts (bubble 16, title 16, reading
/// 32 mono): the same as [`style`] sets, so a Ui without the theme (a
/// test's) draws them too.
pub fn named_font(name: &str) -> FontId {
    match name {
        READING => FontId::new(32.0, FontFamily::Monospace),
        _ => FontId::new(16.0, FontFamily::Proportional),
    }
}

/// egui's visuals made from a palette and the rounding (DESIGN.md 5).
pub fn visuals(p: &Palette, rounding: u8) -> egui::Visuals {
    let mut v = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let r = CornerRadius::same(rounding);
    let panel = CornerRadius::same(rounding.saturating_add(4));
    v.dark_mode = p.dark;
    v.override_text_color = None;
    v.panel_fill = p.bg;
    v.window_fill = p.raised;
    v.extreme_bg_color = p.sunken;
    v.text_edit_bg_color = Some(p.sunken);
    // (a grid's stripes: none - tables have hairlines, no zebra)
    v.faint_bg_color = p.bg;
    v.code_bg_color = p.sunken;
    v.hyperlink_color = p.cool;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.bad;
    v.window_stroke = Stroke::new(1.0, p.rule_strong);
    v.window_corner_radius = panel;
    v.menu_corner_radius = panel;
    // (elevation is lightness, not shadow: no shadows in any theme)
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.ink);
    v.text_cursor.stroke = Stroke::new(2.0, p.accent_strong);
    v.weak_text_color = Some(p.muted);
    v.striped = false;
    v.slider_trailing_fill = true;
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.bg;
    w.noninteractive.weak_bg_fill = p.raised;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.rule);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.ink);
    w.noninteractive.corner_radius = r;
    w.noninteractive.expansion = 0.0;
    // (the fill of a checkbox's box and a slider's rail: sunken; a
    // button's: raised; hovered: raised 2)
    w.inactive.bg_fill = p.sunken;
    w.inactive.weak_bg_fill = p.raised;
    w.hovered.bg_fill = p.raised_2;
    w.hovered.weak_bg_fill = p.raised_2;
    w.active.bg_fill = p.raised;
    w.active.weak_bg_fill = p.raised;
    w.open.bg_fill = p.raised_2;
    w.open.weak_bg_fill = p.raised_2;
    for wv in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        wv.corner_radius = r;
        wv.fg_stroke = Stroke::new(1.0, p.ink);
        wv.bg_stroke = Stroke::new(1.0, p.rule_strong);
        wv.expansion = 0.0;
    }
    // (a pressed control: one step darker edge - the ink; the focus is
    // the kit's ring, drawn outside, never only a stroke colour)
    w.active.bg_stroke = Stroke::new(1.0, p.ink);
    v
}

/// The style for a palette and design.
pub fn style(p: &Palette, d: &Design) -> egui::Style {
    let mut s = egui::Style {
        visuals: visuals(p, d.rounding.min(ROUNDING_MAX)),
        ..Default::default()
    };
    if d.compact {
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(8.0, 3.0);
        s.spacing.interact_size.y = 26.0;
    } else {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 32.0;
    }
    s.spacing.menu_margin = egui::Margin::same(8);
    s.spacing.window_margin = egui::Margin::symmetric(24, 16);
    s.spacing.indent = 16.0;
    s.spacing.scroll = egui::style::ScrollStyle::thin();
    s.animation_time = if d.reduce_motion { 0.0 } else { 0.12 };
    use FontFamily::{Monospace, Proportional};
    s.text_styles = [
        (TextStyle::Small, FontId::new(12.0, Proportional)),
        (TextStyle::Body, FontId::new(14.0, Proportional)),
        (TextStyle::Button, FontId::new(14.0, Proportional)),
        (TextStyle::Monospace, FontId::new(13.0, Monospace)),
        (TextStyle::Heading, FontId::new(20.0, Proportional)),
        (
            TextStyle::Name(BUBBLE.into()),
            FontId::new(16.0, Proportional),
        ),
        (
            TextStyle::Name(TITLE.into()),
            FontId::new(16.0, Proportional),
        ),
        (
            TextStyle::Name(READING.into()),
            FontId::new(32.0, Monospace),
        ),
    ]
    .into();
    s
}

// --- what the window uses now -------------------------------------------------------------

fn palette_id(t: Theme) -> egui::Id {
    egui::Id::unique(("buddy-palette", t == Theme::Dark))
}

fn motion_id() -> egui::Id {
    egui::Id::unique("buddy-reduce-motion")
}

/// The palette Follow system shows now: Daylight when the system is light.
pub fn system_palette(ctx: &egui::Context) -> Palette {
    if ctx.system_theme() == Some(Theme::Light) {
        daylight()
    } else {
        graphite()
    }
}

/// egui's own zoom keys off: the scale is the settings' (saved), not a
/// second one (the one write of egui's options outside the look, kept
/// here with every other write of egui's style: review 5, N5-L7).
pub fn no_egui_zoom_keys(ctx: &egui::Context) {
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

/// egui's own Quit keys off: they closed the window on Ctrl+Q,
/// Ctrl+Shift+Q and Ctrl+Alt+Q (also "@" on a German keyboard under
/// Windows) past the question asked while a change is written. Quit's keys
/// are the window's: ui::take_quit_keys (the amp quit-menu review, L1).
pub fn no_egui_quit_keys(ctx: &egui::Context) {
    ctx.options_mut(|o| o.quit_shortcuts.clear());
}

/// The palette the window shows now (follows the system's switch when the
/// theme is Follow system).
pub fn palette(ctx: &egui::Context) -> Arc<Palette> {
    let t = ctx.theme();
    ctx.data(|d| d.get_temp::<Arc<Palette>>(palette_id(t)))
        .unwrap_or_else(|| {
            Arc::new(if t == Theme::Dark {
                graphite()
            } else {
                daylight()
            })
        })
}

/// Whether motion is reduced now (the design applied).
pub fn reduce_motion(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(motion_id()))
        .unwrap_or(false)
}

/// Puts a theme into the window: the styles for dark and light (both the
/// theme's own unless it follows the system), the palettes for our own
/// colours, the zoom. Only memory: never a file, never a wait.
pub fn apply(ctx: &egui::Context, choice: &Choice, design: &Design) {
    let (dark_p, light_p, pref) = match choice {
        Choice::System => (graphite(), daylight(), ThemePreference::System),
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
        d.insert_temp(motion_id(), design.reduce_motion);
    });
    ctx.set_theme(pref);
    let old = ctx.zoom_factor();
    let new = design.scale.clamp(SCALE_MIN, SCALE_MAX);
    ctx.set_zoom_factor(new);
    // (the window's least size is in the points the pages lay out in, so the
    // OS minimum grows with the scale: a window that was fine at 100 % is not
    // 480 points wide at 150 % - review net-8 R8-6)
    let monitor = ctx.input(|i| i.viewport().monitor_size);
    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_window(
        monitor.map(|m| m * old / new),
    )));
}

/// The least window the pages are laid out for, in points (the layout
/// needs this much: the sidebar's rail, the pages' wrapping toolbars).
pub const MIN_WINDOW: egui::Vec2 = egui::vec2(720.0, 480.0);

/// [`MIN_WINDOW`], held to the monitor's size in the same points (a window
/// larger than its screen cannot be moved or closed): on a smaller screen
/// the pages scroll, as they always could.
pub fn min_window(monitor: Option<egui::Vec2>) -> egui::Vec2 {
    match monitor.filter(|m| m.x > 100.0 && m.y > 100.0) {
        Some(m) => egui::vec2(MIN_WINDOW.x.min(m.x * 0.95), MIN_WINDOW.y.min(m.y * 0.9)),
        None => MIN_WINDOW,
    }
}

/// A child Ui whose widgets show selected in the accent's soft colour
/// with ink on it (the sidebar's current row, a picked list row): egui's
/// selectable labels take the selection colours (the one place a child's
/// style is set: here, review 7, N7-L4).
pub fn with_text_colour<R>(
    ui: &mut egui::Ui,
    colour: Color32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let mut st = (**ui.style()).clone();
    st.visuals.override_text_color = Some(colour);
    ui.scope_builder(egui::UiBuilder::new().style(st), add)
        .inner
}

/// A child Ui placed at a rect (a virtual list's rows, laid out where
/// their place says): no style set - the one place a UiBuilder is made.
pub fn place<R>(ui: &mut egui::Ui, rect: egui::Rect, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        add,
    )
    .inner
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
            "The rounding {rounding} is above {ROUNDING_MAX}: {DEFAULT_ROUNDING} is used"
        ));
    }
    (d, notes)
}

// --- the terminal's colours (src/ui/shell) -----------------------------------------------

/// A terminal's colours (docs/SHELL.md 3.8): its ground and ink, the
/// cursor, the selection and search marks, and the 16 ANSI colours.
#[derive(Clone, Debug, PartialEq)]
pub struct TermColours {
    pub bg: Color32,
    pub fg: Color32,
    pub cursor: Color32,
    /// Behind the selected cells.
    pub selection: Color32,
    /// Behind a search match, and the current one.
    pub found: Color32,
    pub found_now: Color32,
    pub ansi: [Color32; 16],
}

/// `a` towards `b` by `t` (0 ..= 1).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// The terminal's colours made from a theme: its sunken ground, its ink,
/// its status colours as the ANSI ones (bright: lighter on a dark theme,
/// darker on a light one).
pub fn term_colours(p: &Palette) -> TermColours {
    let bright = |c: Color32| {
        if p.dark {
            mix(c, Color32::WHITE, 0.25)
        } else {
            mix(c, Color32::BLACK, 0.2)
        }
    };
    let (black, white) = if p.dark {
        (mix(p.sunken, Color32::BLACK, 0.4), p.ink_2)
    } else {
        (p.ink, mix(p.sunken, Color32::WHITE, 0.5))
    };
    let base = [
        black,
        p.bad,
        p.ok,
        p.warn,
        p.accent_strong,
        p.avatar_5,
        p.cool,
        white,
    ];
    let mut ansi = [Color32::BLACK; 16];
    for (i, c) in base.iter().enumerate() {
        ansi[i] = *c;
        ansi[i + 8] = bright(*c);
    }
    ansi[8] = p.muted;
    ansi[15] = if p.dark { p.ink } else { p.ink_2 };
    TermColours {
        bg: p.sunken,
        fg: p.ink,
        cursor: p.accent_strong,
        selection: p.accent_soft,
        found: p.warn_soft,
        found_now: p.accent,
        ansi,
    }
}

/// xterm's own colours on black (its 16, as buddy_term::xterm_256 says).
pub fn term_xterm() -> TermColours {
    let mut ansi = [Color32::BLACK; 16];
    for (i, c) in ansi.iter_mut().enumerate() {
        let (r, g, b) = buddy_term::xterm_256(i as u8);
        *c = Color32::from_rgb(r, g, b);
    }
    TermColours {
        bg: Color32::BLACK,
        fg: rgb(0xE5E5E5),
        cursor: rgb(0xE5E5E5),
        selection: rgb(0x445588),
        found: rgb(0x6E5A14),
        found_now: rgb(0xC88C00),
        ansi,
    }
}

/// A colour a terminal program sent (xterm's 256 or truecolor): the
/// phone's content, drawn as it is - as a picture's pixels are.
pub fn term_rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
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
/// on (3:1 at least), the gate's banner red with its text readable (4.5:1)
/// and the gate's confirm button red with its label readable (4.5:1) -
/// what a custom theme must keep (review 3, N3-L4).
pub fn gates_ok(p: &Palette) -> bool {
    danger_ok(p)
        && [p.bg, p.raised, p.raised_2]
            .iter()
            .all(|s| contrast(p.bad, *s) >= 3.0)
        && red(p.bad_soft)
        && contrast(p.ink, p.bad_soft) >= 4.5
        && red(p.bad_fill)
        && contrast(p.bad_ink, p.bad_fill) >= 4.5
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

/// The bases a custom theme can start from (the built-ins).
const BASES: &str = "graphite, daylight, high-contrast, dark, light, neon-dusk, slate, paper";

/// The custom themes in a `themes.toml` text, and a note for every entry
/// that was left out or changed. Never fails as a whole: a bad file is no
/// themes and a note; a bad value is the base theme's and a note; a theme
/// whose text would be unreadable is left out; a danger colour that is not
/// unmistakable keeps the base theme's. The token names of 0.1 are taken
/// as the tokens that took over their jobs, and that is said.
///
/// ```toml
/// [themes.harbour]
/// name = "Harbour"      # shown in the menus, 1..40 characters
/// base = "graphite"     # graphite, daylight, high-contrast, dark, light, neon-dusk, slate, paper
/// [themes.harbour.colors]
/// bg = "#10202a"
/// ink = "#e8f0f4"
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
                    notes.push(format!(
                        "theme \"{shown}\": base must be one of {BASES}: dark is used"
                    ));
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
            let mut renamed: Vec<String> = Vec::new();
            // (the new names first, so one written beside an old name that
            // maps to it wins)
            let mut entries: Vec<(&String, &toml::Value)> = c.iter().collect();
            entries.sort_by_key(|(n, _)| TOKENS.contains(&n.as_str()));
            for (name, v) in entries {
                let n = buddy_adb::text::clean_line(name, 40);
                let token = if TOKENS.contains(&name.as_str()) {
                    name.as_str()
                } else if let Some(new) = legacy_token(name) {
                    renamed.push(format!("{n} → {new}"));
                    if c.contains_key(new) {
                        // (the new name is written too: it wins)
                        continue;
                    }
                    new
                } else if name == "row_stripe" {
                    renamed.push(format!("{n} (no stripes any more: not used)"));
                    continue;
                } else {
                    notes.push(format!("theme \"{shown}\": colour \"{n}\" is not known"));
                    continue;
                };
                match v.as_str().and_then(parse_hex) {
                    Some(col) => {
                        // (the scrim keeps its see-through)
                        let col = if token == "scrim" {
                            Color32::from_rgba_unmultiplied(
                                col.r(),
                                col.g(),
                                col.b(),
                                base.scrim.a(),
                            )
                        } else {
                            col
                        };
                        p.set(token, col);
                    }
                    None => notes.push(format!(
                        "theme \"{shown}\": colour \"{n}\" must be \"#rrggbb\": the base's is used"
                    )),
                }
            }
            if !renamed.is_empty() {
                notes.push(format!(
                    "theme \"{shown}\": colour names of 0.1 read as the new ones: {}",
                    renamed.join(", ")
                ));
            }
        }
        // never unreadable, never a danger colour that can be missed
        if contrast(p.ink, p.bg) < 3.0 || contrast(p.ink, p.raised) < 3.0 {
            notes.push(format!(
                "theme \"{shown}\": its text could not be read on its background: left out"
            ));
            continue;
        }
        // the danger colour, the gate's banner and its button: a clear red
        // that reads, or the base's - checked again after it is put back;
        // still not, the theme is left out (review 3, N3-L4)
        if !gates_ok(&p) {
            notes.push(format!(
                "theme \"{shown}\": the danger colour and the gate banner must be a clear red that reads on the background: the base's are used"
            ));
            p.bad = base.bad;
            p.bad_soft = base.bad_soft;
            p.bad_fill = base.bad_fill;
            p.bad_ink = base.bad_ink;
            if !danger_ok(&p) {
                p.accent = base.accent;
                p.accent_ink = base.accent_ink;
                p.accent_hover = base.accent_hover;
            }
            if contrast(p.ink, p.bad_soft) < 4.5 {
                // (the banner's text is the ink: the banner is the base's,
                // and it must read with this theme's ink)
                notes.push(format!(
                    "theme \"{shown}\": the danger colour can't be made to read on its background: left out"
                ));
                continue;
            }
            if !gates_ok(&p) {
                notes.push(format!(
                    "theme \"{shown}\": the danger colour can't be made to read on its background: left out"
                ));
                continue;
            }
        }
        // the primary button's label must read on it (4.5:1)
        if contrast(p.accent_ink, p.accent) < 4.5 {
            notes.push(format!(
                "theme \"{shown}\": the primary button's text must read on it (4.5:1): the base's is used"
            ));
            p.accent = base.accent;
            p.accent_ink = base.accent_ink;
            p.accent_hover = base.accent_hover;
        }
        let weak = weak_pairs_of(&p);
        if !weak.is_empty() {
            notes.push(format!(
                "theme \"{shown}\": below WCAG AA: {}",
                weak.iter()
                    .take(6)
                    .map(|(n, c, need)| format!("{n} {c:.1} (needs {need})"))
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
/// width and height: a phone on a graphite tile with an amber screen - the
/// design's two colours (012-ui L5). The same in every theme.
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
                [236, 239, 242, 255]
            } else if screen {
                [247, 184, 61, 255]
            } else {
                [25, 28, 32, 255]
            };
            rgba.extend_from_slice(&px);
        }
    }
    (rgba, N, N)
}

/// The same icon at `n` x `n` (RGBA), smoothed (4 x 4 samples a pixel):
/// the packages' icons - the desktop entry's PNG, the macOS bundle's
/// `.icns`, the Windows program's `.ico` (tests/app_icons.rs keeps the
/// files in packaging/ equal to it).
pub fn app_icon_sized(n: u32) -> Vec<u8> {
    // (the 64 x 64 design above, as shapes: a cell [k, k+1) per pixel)
    let tile = |u: f32, v: f32| {
        let r = 12.0;
        let cx = u.clamp(r, 64.0 - r);
        let cy = v.clamp(r, 64.0 - r);
        (u - cx) * (u - cx) + (v - cy) * (v - cy) <= r * r
    };
    let within = |u: f32, v: f32, x0: f32, x1: f32, y0: f32, y1: f32| {
        (x0..x1 + 1.0).contains(&u) && (y0..y1 + 1.0).contains(&v)
    };
    const S: u32 = 4;
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let mut acc = [0f32; 4];
            for sy in 0..S {
                for sx in 0..S {
                    let u = (x as f32 + (sx as f32 + 0.5) / S as f32) * 64.0 / n as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) / S as f32) * 64.0 / n as f32;
                    let body = within(u, v, 20.0, 43.0, 10.0, 53.0);
                    let screen = within(u, v, 24.0, 39.0, 15.0, 45.0);
                    let button = within(u, v, 29.0, 34.0, 48.0, 50.0);
                    let px: [f32; 4] = if !tile(u, v) {
                        [0.0, 0.0, 0.0, 0.0]
                    } else if button || (body && !screen) {
                        [236.0, 239.0, 242.0, 255.0]
                    } else if screen {
                        [247.0, 184.0, 61.0, 255.0]
                    } else {
                        [25.0, 28.0, 32.0, 255.0]
                    };
                    // (premultiplied while summed: the edges blend into
                    // transparency, not into black)
                    let a = px[3] / 255.0;
                    for k in 0..3 {
                        acc[k] += px[k] * a;
                    }
                    acc[3] += px[3];
                }
            }
            let n2 = (S * S) as f32;
            let a = acc[3] / n2;
            let un = |c: f32| {
                if a > 0.0 {
                    (c / n2 / (a / 255.0)).round().clamp(0.0, 255.0) as u8
                } else {
                    0
                }
            };
            rgba.extend_from_slice(&[un(acc[0]), un(acc[1]), un(acc[2]), a.round() as u8]);
        }
    }
    rgba
}

/// The OKLCH colour space to sRGB (the design's tokens are written in it:
/// the test that the hex values above are the design's, build/tokens.mjs).
pub fn oklch(l: f64, c: f64, h: f64) -> Color32 {
    let l = l / 100.0;
    let (a, b) = (
        c * (h * std::f64::consts::PI / 180.0).cos(),
        c * (h * std::f64::consts::PI / 180.0).sin(),
    );
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548 * b;
    let (l3, m3, s3) = (l_.powi(3), m_.powi(3), s_.powi(3));
    let lin = [
        4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3,
        -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701 * s3,
    ];
    let to8 = |x: f64| {
        let c = x.clamp(0.0, 1.0);
        let v = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (v * 255.0).round() as u8
    };
    Color32::from_rgb(to8(lin[0]), to8(lin[1]), to8(lin[2]))
}

#[cfg(test)]
mod tests {
    /// Review net-8 R8-6: applying a scale tells the OS the least window in
    /// the points the pages lay out in (egui turns them into pixels with the
    /// new zoom), held to a small monitor.
    #[test]
    fn the_os_minimum_follows_the_scale_and_the_monitor() {
        let min_of = |scale: f32| {
            let ctx = egui::Context::default();
            let (design, _) = design_of(scale, "comfortable", 8);
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                apply(ui.ctx(), &Choice::System, &design);
            });
            assert_eq!(ctx.zoom_factor(), scale);
            out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .find_map(|c| match c {
                    egui::ViewportCommand::MinInnerSize(s) => Some(*s),
                    _ => None,
                })
                .expect("a minimum size was sent")
        };
        for scale in [0.9, 1.0, 1.25, 1.5] {
            assert_eq!(min_of(scale), MIN_WINDOW, "scale {scale}");
        }
        let small = min_window(Some(egui::vec2(640.0, 400.0)));
        assert!(small.x < 640.0 && small.y < 400.0, "{small:?}");
        assert_eq!(min_window(Some(egui::vec2(3000.0, 2000.0))), MIN_WINDOW);
        assert_eq!(min_window(None), MIN_WINDOW);
    }

    use super::*;

    #[test]
    fn hex_and_tokens() {
        assert_eq!(parse_hex("#ff0080"), Some(rgb(0xff0080)));
        for bad in ["ff0080", "#ff008", "#gg0080", "#ff00800", ""] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
        let p = graphite();
        for t in TOKENS {
            assert!(p.get(t).is_some(), "{t}");
        }
        assert_eq!(TOKENS.len(), 38);
        // every old name maps to a token that exists
        for (old, new) in LEGACY_TOKENS {
            assert!(TOKENS.contains(new), "{old} -> {new}");
            assert!(!TOKENS.contains(old), "{old} is a token still");
        }
    }
}
