//! Text from a phone, made safe to show: no control characters, no bidi
//! overrides or isolates, no invisible tag characters, capped in length. The
//! raw bytes stay where they are used (paths); this is for display only.

/// Whether a character must not reach the screen as it is.
pub fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}'
        // bidi embeddings, overrides, isolates and marks
        | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{61c}'
        // zero width space and non-joiner (the joiner stays: emoji need it)
        | '\u{200b}' | '\u{200c}' | '\u{feff}' | '\u{2060}'..='\u{2064}'
        // line and paragraph separators, interlinear annotation
        | '\u{2028}' | '\u{2029}' | '\u{fff9}'..='\u{fffb}'
        // tag characters
        | '\u{e0000}'..='\u{e007f}')
}

/// One line for display: hidden characters become U+FFFD (tab and newline a
/// space), at most `max` characters, "…" when cut.
pub fn clean_line(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    for (n, c) in s.chars().enumerate() {
        if n >= max {
            out.push('…');
            break;
        }
        match c {
            '\t' | '\n' | '\r' => out.push(' '),
            c if is_hidden(c) => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// Text that keeps its line breaks (shell output): as [`clean_line`] per line.
pub fn clean_text(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    for (count, c) in s.chars().enumerate() {
        if count >= max {
            out.push('…');
            break;
        }
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\r' => {}
            c if is_hidden(c) => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// Bytes (a path, a name) for display: lossy UTF-8, then cleaned.
pub fn show_bytes(b: &[u8], max: usize) -> String {
    clean_line(&String::from_utf8_lossy(b), max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bidi_and_controls_are_hidden() {
        let s = "a\u{202e}b\u{1b}[31mc\u{e0041}d\te";
        assert_eq!(clean_line(s, 100), "a\u{fffd}b\u{fffd}[31mc\u{fffd}d e");
    }

    #[test]
    fn cut_at_max_characters() {
        assert_eq!(clean_line("abcdef", 3), "abc…");
        assert_eq!(clean_line("äöü", 3), "äöü");
    }

    #[test]
    fn emoji_joiner_stays() {
        let family = "👨\u{200d}👩\u{200d}👧";
        assert_eq!(clean_line(family, 100), family);
    }
}
