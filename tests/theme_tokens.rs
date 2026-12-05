//! Colours are theme tokens (src/theme.rs): a colour written anywhere else
//! in the program fails here. Add a token to `Palette` instead.
//!
//! The scan reads the code as tokens - comments and string and character
//! literals left out first (review 3, N3-L3: a textual scan missed an
//! alias, `Rgba::RED`, `Visuals::light()`, `Hsva::from_srgb`, the theme's
//! own hex parser, and a colour after a "https://" in a string). Outside
//! the theme module these names are not written at all: egui's colour
//! types (`Color32`, `Rgba`, `Hsva`, `HsvaGamma`, the `ecolor` crate),
//! egui's stock `Visuals::…`, the hex parsers and macros; the program's
//! own colour type is `theme::Colour`, as a type only (never `Colour::…`
//! or renamed with `as`).

use std::path::Path;

/// Names that are never written outside the theme module.
const FORBIDDEN: &[&str] = &[
    "Color32",
    "Rgba",
    "Hsva",
    "HsvaGamma",
    "ecolor",
    "hex_color",
    "parse_hex",
    "from_hex",
    "from_rgb",
    "from_rgba_premultiplied",
    "from_rgba_unmultiplied",
    "from_gray",
    "from_black_alpha",
    "from_white_alpha",
];

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// egui's look - its visuals, style, theme and options - is written in the
/// theme module only: outside it none of these names is written at all
/// (an allow-list by place, not a list of bad values: review 5, N5-L7;
/// clippy.toml holds the same as disallowed methods and types).
const STYLE_WRITES: &[&str] = &[
    "set_visuals",
    "set_visuals_of",
    "set_style",
    "set_style_of",
    "set_theme",
    "ThemePreference",
    "Shadow",
    "visuals_mut",
    "style_mut",
    "style_mut_of",
    "set_global_style",
    "global_style_mut",
    "all_styles_mut",
    "options_mut",
    // (review 6, N6-L5: egui's memory holds the style options)
    "options",
    "dark_style",
    "light_style",
    "theme_preference",
    "memory_mut",
    "reset_style",
    // (review 7, N7-L4: a child Ui's style, through UiBuilder's field)
    "UiBuilder",
    "scope_builder",
    "default_visuals",
    "default_style",
    "fallback_theme",
    "system_theme",
    "Widgets",
    "WidgetVisuals",
    "Selection",
    "Visuals",
    "Theme",
];

/// A name a default value would be a colour or a look for.
fn colourish(w: &str) -> bool {
    let w = w.to_ascii_lowercase();
    [
        "color", "colour", "fill", "stroke", "visuals", "shadow", "style",
    ]
    .iter()
    .any(|x| w.contains(x))
}

/// The code's tokens that matter here: identifiers and `::`, each with its
/// line; comments, strings (also raw ones) and character literals left out.
fn tokens(text: &str) -> Vec<(usize, String)> {
    let b: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line) = (0usize, 1usize);
    let at = |i: usize| b.get(i).copied().unwrap_or('\0');
    while i < b.len() {
        let c = b[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c == '/' && at(i + 1) == '/' {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == '*' {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && at(i + 1) == '*' {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && at(i + 1) == '/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if b[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
        } else if c == 'r'
            && (at(i + 1) == '"' || (at(i + 1) == '#' && matches!(at(i + 2), '"' | '#')))
        {
            // r"..." / r#"..."#
            let mut j = i + 1;
            let mut hashes = 0;
            while at(j) == '#' {
                hashes += 1;
                j += 1;
            }
            j += 1; // the quote
            loop {
                if j >= b.len() {
                    break;
                }
                if b[j] == '\n' {
                    line += 1;
                }
                if b[j] == '"' && (1..=hashes).all(|k| at(j + k) == '#') {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            i = j;
        } else if c == '"' {
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' {
                    i += 1;
                }
                if at(i) == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 1;
        } else if c == '\'' {
            // a character literal ('x', '\n', '\u{..}'), else a lifetime
            if at(i + 1) == '\\' {
                i += 2;
                while i < b.len() && b[i] != '\'' {
                    i += 1;
                }
                i += 1;
            } else if at(i + 2) == '\'' {
                i += 3;
            } else {
                i += 1;
            }
        } else if c.is_alphabetic() || c == '_' {
            let s = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            out.push((line, b[s..i].iter().collect()));
        } else if c == ':' && at(i + 1) == ':' {
            out.push((line, "::".into()));
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// The colours a source writes: (line, what).
fn literals(text: &str) -> Vec<(usize, String)> {
    let t = tokens(text);
    let mut hits = Vec::new();
    for (k, (line, tok)) in t.iter().enumerate() {
        let prev = |n: usize| k.checked_sub(n).map(|j| t[j].1.as_str()).unwrap_or("");
        let next = |n: usize| t.get(k + n).map(|x| x.1.as_str()).unwrap_or("");
        // (buddy_media::Rgba and egui's ColorImage are pictures, not colours)
        if (tok == "Rgba" && prev(1) == "::" && prev(2) == "buddy_media")
            || (prev(1) == "::" && prev(2) == "ColorImage")
        {
            continue;
        }
        if FORBIDDEN.contains(&tok.as_str()) {
            hits.push((*line, tok.clone()));
        } else if tok == "Colour" && (next(1) == "::" || next(1) == "as") {
            hits.push((*line, format!("Colour {}", next(1))));
        } else if STYLE_WRITES.contains(&tok.as_str()) {
            // (review 4, N4-L6) egui's own visuals, style or theme put in
            // place of the theme's
            hits.push((*line, tok.clone()));
        } else if (tok == "Style" || tok == "style") && next(1) == "::" {
            // egui's Style and every type of its style module
            hits.push((*line, format!("{tok}::{}", next(2))));
        } else if tok == "Default" && next(1) == "::" && next(2) == "default" {
            // a default colour (transparent black) or default visuals:
            // anywhere a colour, a shadow, visuals or a style is meant
            let around: Vec<&str> = (1..=8)
                .filter_map(|n| k.checked_sub(n))
                .map(|j| t[j].1.as_str())
                .collect();
            if let Some(w) = around.into_iter().find(|w| colourish(w)) {
                hits.push((*line, format!("Default::default() for {w}")));
            }
        }
    }
    hits
}

#[test]
fn no_colour_is_written_outside_the_theme() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let theme = root.join("theme.rs");
    let mut hits = Vec::new();
    for f in files.iter().filter(|f| **f != theme) {
        // (src/ui/keys_lock.rs writes egui's memory for the focus lock -
        // nothing else of it)
        let keys_lock = *f == root.join("ui").join("keys_lock.rs");
        for (n, p) in literals(&std::fs::read_to_string(f).unwrap()) {
            if keys_lock && p == "memory_mut" {
                continue;
            }
            hits.push(format!("{}:{n}: {p}", f.display()));
        }
    }
    assert!(
        hits.is_empty(),
        "colours outside src/theme.rs (use a theme token):\n{}",
        hits.join("\n")
    );
    // (the theme module itself does write them)
    assert!(!literals(&std::fs::read_to_string(theme).unwrap()).is_empty());
}

#[test]
fn the_scan_finds_what_it_must() {
    let n = |s: &str| literals(s).len();
    assert_eq!(n("let c = Color32::from_rgb(1, 2, 3);"), 2);
    assert_eq!(n("    .color(egui::Color32::RED)"), 1);
    assert_eq!(n("// Color32::from_rgb(1, 2, 3) in a comment"), 0);
    assert_eq!(n("/* Color32::RED */ let x = 1;"), 0);
    assert_eq!(n("let s = \"Color32::RED in a string\";"), 0);
    assert_eq!(n("let s = r#\"Color32 \"# ;"), 0);
    assert_eq!(n("fn f<'a>(c: &'a str) -> char { 'x' }"), 0);
    // review 3's bypasses, each one found
    for bypass in [
        "use egui::Color32 as C; fn f() { C::RED; }",
        "ui.colored_label(crate::theme::parse_hex(\"#ff0000\").unwrap(), \"x\");",
        "ui.visuals_mut().override_text_color = Some(egui::Rgba::RED.into());",
        "let v = egui::Visuals::light(); ui.ctx().set_visuals(v);",
        "ui.hyperlink_to(\"docs\", \"https://example.org\"); ui.colored_label(egui::Color32::RED, \"x\");",
        "ui.colored_label(egui::ecolor::Hsva::from_srgb([255, 0, 0]), \"x\");",
        "let c = crate::theme::Colour::RED;",
        "use crate::theme::Colour as X;",
        // review 4's six
        "ui.ctx().set_visuals(Default::default());",
        "ui.visuals_mut().override_text_color = Some(Default::default());",
        "ui.ctx().set_style(egui::Style::default());",
        "let c = egui::epaint::Shadow { offset: [0, 0], blur: 0, spread: 0, color: Default::default() };",
        "let v = egui::Style::default().visuals.error_fg_color;",
        "ui.ctx().set_theme(egui::ThemePreference::Light);",
        // review 5's four
        "*ui.visuals_mut() = egui::Theme::Light.default_visuals();",
        "ui.ctx().options_mut(|o| o.fallback_theme = egui::Theme::Light);",
        "ui.visuals_mut().widgets = egui::style::Widgets::light();",
        "ui.visuals_mut().selection = egui::style::Selection::default();",
        // and their neighbours
        "ui.style_mut().spacing.item_spacing = Default::default();",
        "let w = egui::style::WidgetVisuals { ..w };",
        "use egui::style::Widgets as W; let w = W::dark();",
        "use egui::Visuals as V; let v = V::light();",
        "if ctx.system_theme() == Some(egui::Theme::Dark) {}",
        // review 6's three
        "ctx.memory_mut(|m| m.options.dark_style = m.options.light_style.clone());",
        "let light = ui.ctx().memory(|m| m.options.light_style.clone()); ui.set_style(light);",
        "ctx.memory(|m| { let mut d = (*m.options.dark_style).clone(); });",
        // review 7's
        "let st = Some(Default::default()); let mut b = egui::UiBuilder::new(); b.style = st; ui.scope_builder(b, |ui| ui.label(\"x\"));",
    ] {
        assert!(n(bypass) >= 1, "missed: {bypass}");
    }
    // allowed: the program's colour type as a type, a picture's Rgba
    assert_eq!(n("fn f(p: &Palette) -> crate::theme::Colour { p.text }"), 0);
    assert_eq!(n("let rgba = buddy_media::Rgba { width: 1 };"), 0);
    // a default that is no colour stays allowed
    assert_eq!(n("let s: Settings = Default::default();"), 0);
    assert_eq!(n("let raw = egui::RawInput { ..Default::default() };"), 0);
    assert_eq!(
        n("egui::ColorImage::from_rgba_unmultiplied([1, 1], &px)"),
        0
    );
}

/// Review 5, N5-L7: clippy holds the same line (clippy.toml), and only the
/// theme module may allow it - no other source of the program does.
#[test]
fn clippy_disallows_the_look_outside_the_theme() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cfg = std::fs::read_to_string(root.join("clippy.toml")).unwrap();
    for m in [
        "egui::Context::set_visuals",
        "egui::Context::set_global_style",
        "egui::Context::global_style_mut",
        "egui::Context::set_theme",
        "egui::Context::options_mut",
        "egui::Ui::visuals_mut",
        "egui::Ui::style_mut",
        "egui::Ui::set_style",
        "egui::Ui::reset_style",
        "egui::UiBuilder::style",
        "egui::Context::memory_mut",
        "egui::Theme::default_visuals",
        "egui::style::Widgets::light",
        "egui::Color32",
        "egui::style::Selection",
        "egui::style::Widgets",
    ] {
        assert!(cfg.contains(&format!("\"{m}\"")), "clippy.toml lacks {m}");
    }
    let src = root.join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    for f in files {
        let t = std::fs::read_to_string(&f).unwrap();
        let methods = t.contains("clippy::disallowed_methods");
        let types = t.contains("clippy::disallowed_types");
        // (the theme module; the focus lock, for egui's memory only)
        let keys_lock = f == src.join("ui").join("keys_lock.rs");
        assert_eq!(
            methods,
            f == src.join("theme.rs") || keys_lock,
            "{}",
            f.display()
        );
        assert_eq!(types, f == src.join("theme.rs"), "{}", f.display());
    }
}

/// Review 7, N7-L4: src/ui/keys_lock.rs writes egui's memory for the focus
/// lock and nothing else: the lint is allowed on that one call, not the
/// module, and every name in the file is one of the focus lock's own (no
/// `*m = Default::default()`, no options).
#[test]
fn the_focus_lock_writes_nothing_else() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui/keys_lock.rs");
    let text = std::fs::read_to_string(p).unwrap();
    assert!(!text.contains("#![allow"), "a module-wide allow");
    assert_eq!(
        text.matches("#[allow(clippy::disallowed_methods)]").count(),
        1
    );
    const ALLOWED: &[&str] = &[
        "pub",
        "fn",
        "keep_keys",
        "ui",
        "egui",
        "::",
        "Ui",
        "id",
        "Id",
        "allow",
        "clippy",
        "disallowed_methods",
        "memory_mut",
        "m",
        "set_focus_lock_filter",
        "EventFilter",
        "tab",
        "horizontal_arrows",
        "vertical_arrows",
        "escape",
        "true",
        // (a list's rows keep Up and Down - review 0.2.0 UI M4; still the
        // one write, the focus lock's filter)
        "keep_vertical_arrows",
        "lock",
        "f",
        "false",
    ];
    for (line, t) in tokens(&text) {
        assert!(ALLOWED.contains(&t.as_str()), "keys_lock.rs:{line}: {t}");
    }
    // (and the check sees what it must)
    let bad = "ui.memory_mut(|m| *m = Default::default());";
    assert!(
        tokens(bad)
            .iter()
            .any(|(_, t)| !ALLOWED.contains(&t.as_str()))
    );
}

/// The accent is a fill and a frame, never a text colour: it is below
/// 4.5:1 on the window's background in several themes (012-ui M4). Text
/// that stands out is `text_strong` (checked in `TEXT_PAIRS`); text on the
/// accent is `accent_text`.
#[test]
fn the_accent_is_never_a_text_colour() {
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut hits = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
            if compact.contains(".color(pal.accent)")
                || compact.contains(".color(p.accent)")
                || compact.contains("colored_label(pal.accent")
                || compact.contains("text_color=pal.accent")
            {
                hits.push(format!("{}:{}: {}", f.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "the accent as a text colour:\n{}",
        hits.join("\n")
    );
}
