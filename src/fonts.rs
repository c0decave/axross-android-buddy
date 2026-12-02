//! The program's own fonts, the same on every system: egui's (Ubuntu-Light,
//! Hack, its few icons) with its symbol fonts - emoji-icon-font (MIT) and
//! Noto Emoji (OFL), egui's `monochrome_emoji_fonts` - and Hack behind the
//! proportional text too (its arrows). Every symbol the window draws - the
//! live view's ⏺ ⏹ ⏸, the folder and file icons, the arrows - is in them:
//! no tofu on a system without Noto Symbols. The system's fonts (eframe's
//! "system_fonts") stay a fallback after them, for what no font here has
//! (e.g. CJK file names).

/// The font families the program draws with.
pub fn definitions() -> egui::FontDefinitions {
    let mut d = egui::FontDefinitions::default();
    let p = d
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    if !p.iter().any(|f| f == "Hack") {
        p.push("Hack".to_owned());
    }
    d
}

/// The program's fonts for this window (its fallback providers are kept).
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions());
}

/// The fonts each family must have: the symbol fonts are not left out of a
/// build (a dependency feature dropped) without a test saying so.
pub const SYMBOL_FONTS: [&str; 2] = ["NotoEmoji-Regular", "emoji-icon-font"];
