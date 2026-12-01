//! Colours are theme tokens (src/theme.rs): a colour written anywhere else
//! in the program fails here. Add a token to `Palette` instead.

use std::path::Path;

/// What writes a colour: egui's constructors and constants, and the
/// colour types' own.
const PATTERNS: &[&str] = &[
    "Color32::from_",
    "Color32::WHITE",
    "Color32::BLACK",
    "Color32::GRAY",
    "Color32::LIGHT",
    "Color32::DARK",
    "Color32::RED",
    "Color32::GREEN",
    "Color32::BLUE",
    "Color32::YELLOW",
    "Color32::GOLD",
    "Color32::BROWN",
    "Color32::KHAKI",
    "Color32::ORANGE",
    "Color32::MAGENTA",
    "Color32::PURPLE",
    "Color32::TRANSPARENT",
    "Color32::PLACEHOLDER",
    "Color32::DEBUG",
    "Color32([",
    "Rgba::from_",
    "Hsva::new",
    "HsvaGamma",
    "hex_color!",
    "from_hex(",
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

/// The hits in a source text: (line, pattern). Comments are skipped.
fn literals(text: &str) -> Vec<(usize, &'static str)> {
    let mut hits = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        for p in PATTERNS {
            if code.contains(p) {
                hits.push((n + 1, *p));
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
        for (n, p) in literals(&std::fs::read_to_string(f).unwrap()) {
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
    assert_eq!(literals("let c = Color32::from_rgb(1, 2, 3);").len(), 1);
    assert_eq!(literals("    .color(egui::Color32::RED)").len(), 1);
    assert!(literals("// Color32::from_rgb(1, 2, 3) in a comment").is_empty());
    assert!(literals("fn f(c: Color32) -> Color32 { c }").is_empty());
}
