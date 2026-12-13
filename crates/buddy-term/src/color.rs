//! Colours as the program sends them: the default, one of xterm's 256, or
//! an RGB triple (truecolor). The GUI maps them to its scheme.

/// A cell's foreground or background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
    /// The scheme's own foreground or background.
    #[default]
    Default,
    /// One of the 256 colours (0..16 the scheme's ANSI colours).
    Indexed(u8),
    /// 24-bit colour.
    Rgb(u8, u8, u8),
}

/// xterm's own 16 colours.
const BASE16: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

/// The RGB of xterm's colour `i`: for 16..=255 the 6×6×6 cube and the 24
/// greys; for 0..16 xterm's own defaults (a scheme has its own).
pub fn xterm_256(i: u8) -> (u8, u8, u8) {
    match i {
        0..=15 => BASE16[i as usize],
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            (level(n / 36), level((n / 6) % 6), level(n % 6))
        }
        _ => {
            let g = 8 + 10 * (i - 232);
            (g, g, g)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette() {
        assert_eq!(xterm_256(1), (205, 0, 0));
        assert_eq!(xterm_256(16), (0, 0, 0));
        assert_eq!(xterm_256(21), (0, 0, 255));
        assert_eq!(xterm_256(196), (255, 0, 0));
        assert_eq!(xterm_256(231), (255, 255, 255));
        assert_eq!(xterm_256(232), (8, 8, 8));
        assert_eq!(xterm_256(255), (238, 238, 238));
    }
}
