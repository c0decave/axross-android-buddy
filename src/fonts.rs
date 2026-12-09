//! The program's own fonts, the same on every system.
//!
//! The design's two faces (DESIGN.md 2.3), bundled from `assets/fonts/`
//! with their licences:
//! - **Host Grotesk** (variable, `wght` 300..800; SIL OFL 1.1, Element
//!   Type): everything a person reads.
//! - **Atkinson Hyperlegible Mono** (variable, `wght` 200..800; SIL OFL
//!   1.1, Braille Institute): what was measured or is machine text - times,
//!   sizes, serials, ports, logs, the shell. Its slashed zero and tailed
//!   one keep `0`/`O` and `1`/`l` apart.
//!
//! Both cover Latin and Latin Extended only. Behind them: egui's
//! **Ubuntu-Light** (Ubuntu Font Licence 1.0, already in the build) for
//! Greek and Cyrillic - kept rather than replaced by Noto Sans (OFL, about
//! 550 KB more), as it covers the same scripts at no cost (the decision of
//! 0.2.0; tests/glyphs.rs holds it to Cyrillic and Greek) - then **Hack**
//! (its arrows and box glyphs), egui's symbol fonts emoji-icon-font (MIT)
//! and Noto Emoji (OFL, egui's `monochrome_emoji_fonts`). The system's
//! fonts (eframe's "system_fonts") stay a fallback after them, for what no
//! font here has (e.g. CJK file names).
//!
//! The files are pinned by SHA-256 (tests/glyphs.rs): a font cannot change
//! unnoticed; they came from google/fonts at the commits named in
//! THIRD_PARTY_LICENSES.md and went through the supply-chain review as any
//! dependency.

/// Host Grotesk, variable (google/fonts `ofl/hostgrotesk`, v1.003).
pub const HOST_GROTESK: &[u8] = include_bytes!("../assets/fonts/HostGrotesk[wght].ttf");
/// Atkinson Hyperlegible Mono, variable (google/fonts
/// `ofl/atkinsonhyperlegiblemono`, v2.001).
pub const ATKINSON_MONO: &[u8] =
    include_bytes!("../assets/fonts/AtkinsonHyperlegibleMono[wght].ttf");

/// The font names as the families list them.
pub const UI_FONT: &str = "HostGrotesk";
pub const MEASURED_FONT: &str = "AtkinsonHyperlegibleMono";

/// The pinned SHA-256 of the two files (hex).
pub const PINS: [(&str, &str); 2] = [
    (
        UI_FONT,
        "74c77b8e850d58dd3d8b22e39111a73bef3450de9fb57018ef99119f2d484f5d",
    ),
    (
        MEASURED_FONT,
        "5ce8b1698d1ded7dff2178c1a3ad159470085a58ea239e8b2cb88f4fb4a6f646",
    ),
];

/// The bytes of a bundled font by name.
pub fn bytes(name: &str) -> Option<&'static [u8]> {
    match name {
        UI_FONT => Some(HOST_GROTESK),
        MEASURED_FONT => Some(ATKINSON_MONO),
        _ => None,
    }
}

/// The font families the program draws with.
pub fn definitions() -> egui::FontDefinitions {
    let mut d = egui::FontDefinitions::default();
    d.font_data.insert(
        UI_FONT.to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(HOST_GROTESK)),
    );
    d.font_data.insert(
        MEASURED_FONT.to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(ATKINSON_MONO)),
    );
    let p = d
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    // Host Grotesk first; egui's Ubuntu-Light (Greek, Cyrillic) and its
    // symbol fonts after it; Hack behind them (its arrows)
    p.insert(0, UI_FONT.to_owned());
    if !p.iter().any(|f| f == "Hack") {
        p.push("Hack".to_owned());
    }
    let m = d.families.entry(egui::FontFamily::Monospace).or_default();
    m.insert(0, MEASURED_FONT.to_owned());
    // the terminal's second font (docs/SHELL.md 3.8): egui's Hack first,
    // the monospace family's fallbacks behind it
    let mut hack: Vec<String> = vec!["Hack".to_owned()];
    hack.extend(m.iter().filter(|f| *f != "Hack").cloned());
    d.families
        .insert(egui::FontFamily::Name(TERM_HACK.into()), hack);
    d
}

/// The terminal's Hack family (src/ui/shell).
pub const TERM_HACK: &str = "term-hack";

/// The program's fonts for this window (its fallback providers are kept).
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions());
}

/// The fonts each family must have: the symbol fonts are not left out of a
/// build (a dependency feature dropped) without a test saying so.
pub const SYMBOL_FONTS: [&str; 2] = ["NotoEmoji-Regular", "emoji-icon-font"];
