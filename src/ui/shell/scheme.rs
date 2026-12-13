//! The terminal's colour schemes (docs/SHELL.md 3.8): the window's theme,
//! one per built-in theme - all made from that theme's palette (its sunken
//! ground, its ink, its status colours as the ANSI ones) - and xterm's.
//! The colours themselves are made in src/theme.rs (its tokens).

use buddy_term::Color;

use crate::theme::{self, Colour, Palette};

pub use crate::theme::TermColours as Scheme;

/// (id, name) of the schemes offered.
pub fn all() -> Vec<(String, String)> {
    let mut v = vec![("theme".to_owned(), "Follow the window's theme".to_owned())];
    for (id, name) in theme::BUILT_IN {
        if *id != "system" {
            v.push(((*id).to_owned(), (*name).to_owned()));
        }
    }
    v.push(("xterm".into(), "xterm".into()));
    v
}

/// The scheme `id` names, the window's palette for "theme" (and for one
/// not known).
pub fn scheme(id: &str, window: &Palette) -> Scheme {
    match id {
        "xterm" => theme::term_xterm(),
        "theme" => theme::term_colours(window),
        other => theme::built_in(other)
            .map(|p| theme::term_colours(&p))
            .unwrap_or_else(|| theme::term_colours(window)),
    }
}

impl Scheme {
    /// A cell's colour: `Default` is the scheme's ground or ink; bold makes
    /// the eight base colours their bright ones (as xterm does).
    pub fn color(&self, c: Color, fg: bool, bold: bool) -> Colour {
        match c {
            Color::Default => {
                if fg {
                    self.fg
                } else {
                    self.bg
                }
            }
            Color::Indexed(i) if i < 16 => {
                let i = if fg && bold && i < 8 { i + 8 } else { i };
                self.ansi[i as usize]
            }
            Color::Indexed(i) => {
                let (r, g, b) = buddy_term::xterm_256(i);
                theme::term_rgb(r, g, b)
            }
            Color::Rgb(r, g, b) => theme::term_rgb(r, g, b),
        }
    }

    /// A cell's ink and ground with its attributes applied (inverse, dim,
    /// hidden; the whole screen's reverse video).
    pub fn cell(&self, cell: &buddy_term::Cell, reverse: bool) -> (Colour, Colour) {
        use buddy_term::Attrs;
        let bold = cell.attrs.contains(Attrs::BOLD);
        let mut fg = self.color(cell.fg, true, bold);
        let mut bg = self.color(cell.bg, false, false);
        if cell.attrs.contains(Attrs::INVERSE) != reverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.attrs.contains(Attrs::DIM) {
            fg = theme::mix(fg, bg, 0.45);
        }
        if cell.attrs.contains(Attrs::HIDDEN) {
            fg = bg;
        }
        (fg, bg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scheme_has_its_colours_apart() {
        let window = theme::graphite();
        for (id, _) in all() {
            let s = scheme(&id, &window);
            assert_ne!(s.fg, s.bg, "{id}");
            // (the text is readable on its ground)
            assert!(theme::contrast(s.fg, s.bg) >= 4.5, "{id}");
        }
    }

    #[test]
    fn bold_is_bright_and_inverse_swaps() {
        let s = theme::term_xterm();
        assert_eq!(s.color(Color::Indexed(1), true, true), s.ansi[9]);
        assert_eq!(s.color(Color::Indexed(1), false, true), s.ansi[1]);
        let mut c = buddy_term::Cell::default();
        c.attrs.insert(buddy_term::Attrs::INVERSE);
        assert_eq!(s.cell(&c, false), (s.bg, s.fg));
        assert_eq!(s.cell(&c, true), (s.fg, s.bg));
    }
}
