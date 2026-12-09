//! The terminal's tests: every sequence of docs/SHELL.md, section 2.

use crate::color::Color;
use crate::grid::Attrs;
use crate::selection::{Point, SelKind};
use crate::term::{CursorStyle, MouseEncoding, MouseMode, Term};

fn term(rows: u16, cols: u16) -> Term {
    Term::new(rows, cols, 1000)
}

/// Screen row `i` as text.
fn row(t: &Term, i: u64) -> String {
    t.line(t.screen_top() + i).unwrap().text()
}

fn rows(t: &Term) -> Vec<String> {
    (0..t.rows() as u64).map(|i| row(t, i)).collect()
}

fn cell(t: &Term, r: u64, c: usize) -> crate::grid::Cell {
    t.line(t.screen_top() + r).unwrap().cells()[c]
}

#[test]
fn print_and_the_deferred_wrap() {
    let mut t = term(3, 5);
    t.advance(b"abcde");
    assert_eq!(t.cursor(), (0, 4));
    assert_eq!(row(&t, 0), "abcde");
    assert!(!t.line(0).unwrap().wrapped());
    t.advance(b"f");
    assert_eq!(rows(&t), ["abcde", "f", ""]);
    assert!(t.line(0).unwrap().wrapped());
    assert_eq!(t.cursor(), (1, 1));
    // a CR at the pending wrap stays on the row
    let mut t = term(3, 5);
    t.advance(b"abcde\rX");
    assert_eq!(rows(&t), ["Xbcde", "", ""]);
}

#[test]
fn autowrap_off_overwrites_the_last_column() {
    let mut t = term(2, 5);
    t.advance(b"\x1b[?7labcdefg");
    assert_eq!(rows(&t), ["abcdg", ""]);
    assert!(!t.modes().autowrap);
}

#[test]
fn cursor_movement() {
    let mut t = term(10, 20);
    t.advance(b"\x1b[5;7H");
    assert_eq!(t.cursor(), (4, 6));
    t.advance(b"\x1b[2A");
    assert_eq!(t.cursor(), (2, 6));
    t.advance(b"\x1b[3B");
    assert_eq!(t.cursor(), (5, 6));
    t.advance(b"\x1b[4C");
    assert_eq!(t.cursor(), (5, 10));
    t.advance(b"\x1b[20D");
    assert_eq!(t.cursor(), (5, 0));
    t.advance(b"\x1b[99;99H");
    assert_eq!(t.cursor(), (9, 19));
    t.advance(b"\x1b[3G");
    assert_eq!(t.cursor(), (9, 2));
    t.advance(b"\x1b[2d");
    assert_eq!(t.cursor(), (1, 2));
    t.advance(b"\x1b[2E");
    assert_eq!(t.cursor(), (3, 0));
    t.advance(b"\x1b[5`\x1b[F");
    assert_eq!(t.cursor(), (2, 0));
    t.advance(b"\x1b[3a\x1b[2e");
    assert_eq!(t.cursor(), (4, 3));
    t.advance(b"\x1b[f");
    assert_eq!(t.cursor(), (0, 0));
    t.advance(b"\x1b[;4H");
    assert_eq!(t.cursor(), (0, 3));
    // backspace, CR
    t.advance(b"\x08\x08\r");
    assert_eq!(t.cursor(), (0, 0));
}

#[test]
fn erase_in_display_and_line() {
    let fill = |t: &mut Term| {
        t.advance(b"\x1b[H11111\r\n22222\r\n33333\x1b[2;3H");
    };
    let mut t = term(3, 5);
    fill(&mut t);
    t.advance(b"\x1b[J");
    assert_eq!(rows(&t), ["11111", "22", ""]);
    fill(&mut t);
    t.advance(b"\x1b[1J");
    assert_eq!(rows(&t), ["", "   22", "33333"]);
    fill(&mut t);
    t.advance(b"\x1b[2J");
    assert_eq!(rows(&t), ["", "", ""]);
    assert_eq!(t.cursor(), (1, 2));
    fill(&mut t);
    t.advance(b"\x1b[K");
    assert_eq!(row(&t, 1), "22");
    fill(&mut t);
    t.advance(b"\x1b[1K");
    assert_eq!(row(&t, 1), "   22");
    fill(&mut t);
    t.advance(b"\x1b[2K");
    assert_eq!(row(&t, 1), "");
    // the erase keeps the current background
    t.advance(b"\x1b[41m\x1b[2K");
    assert_eq!(cell(&t, 1, 0).bg, Color::Indexed(1));
}

#[test]
fn ed3_clears_the_scrollback_ids_go_on() {
    let mut t = term(2, 5);
    t.advance(b"a\r\nb\r\nc\r\nd");
    assert_eq!(t.scrollback_len(), 2);
    let top = t.screen_top();
    t.advance(b"\x1b[3J");
    assert_eq!(t.scrollback_len(), 0);
    assert_eq!(t.first_line(), top);
    assert_eq!(t.screen_top(), top);
    assert_eq!(rows(&t), ["c", "d"]);
}

#[test]
fn insert_delete_erase_repeat_characters() {
    let mut t = term(1, 8);
    t.advance(b"abcdef\x1b[1;3H\x1b[2@");
    assert_eq!(row(&t, 0), "ab  cdef");
    t.advance(b"\x1b[3P");
    assert_eq!(row(&t, 0), "abdef");
    t.advance(b"\x1b[2X");
    assert_eq!(row(&t, 0), "ab  f");
    t.advance(b"\x1b[1;1HZ\x1b[3b");
    assert_eq!(row(&t, 0), "ZZZZf");
    // insert mode
    t.advance(b"\x1b[4h\x1b[1;1Hxy\x1b[4l");
    assert_eq!(row(&t, 0), "xyZZZZf");
    assert!(!t.modes().insert);
}

#[test]
fn insert_and_delete_lines_in_a_region() {
    let mut t = term(5, 3);
    t.advance(b"1\r\n2\r\n3\r\n4\r\n5");
    t.advance(b"\x1b[2;4r\x1b[3;2H\x1b[L");
    assert_eq!(rows(&t), ["1", "2", "", "3", "5"]);
    assert_eq!(t.cursor(), (2, 0));
    t.advance(b"\x1b[2M");
    assert_eq!(rows(&t), ["1", "2", "", "", "5"]);
    // outside the region: nothing
    t.advance(b"\x1b[r\x1b[2;4r\x1b[5;1H\x1b[L");
    assert_eq!(rows(&t), ["1", "2", "", "", "5"]);
}

#[test]
fn scroll_region_lines_do_not_reach_the_scrollback() {
    let mut t = term(4, 3);
    t.advance(b"a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\nX\n");
    assert_eq!(rows(&t), ["a", "X", "", "d"]);
    assert_eq!(t.scrollback_len(), 0);
    // SU and SD inside the region
    t.advance(b"\x1b[1T");
    assert_eq!(rows(&t), ["a", "", "X", "d"]);
    t.advance(b"\x1b[2S");
    assert_eq!(rows(&t), ["a", "", "", "d"]);
    // a reverse index at the region's top scrolls it down
    t.advance(b"\x1b[2;1Hq\x1bM");
    assert_eq!(rows(&t), ["a", "", "q", "d"]);
    t.advance(b"\x1bM");
    assert_eq!(rows(&t), ["a", "", "", "d"]);
    assert_eq!(t.scrollback_len(), 0);
}

#[test]
fn origin_mode_and_the_region() {
    let mut t = term(6, 5);
    t.advance(b"\x1b[2;5r\x1b[?6h");
    assert_eq!(t.cursor(), (1, 0));
    t.advance(b"\x1b[10;1H");
    assert_eq!(t.cursor(), (4, 0));
    t.advance(b"\x1b[2;2H\x1b[6n");
    assert_eq!(t.take_responses(), b"\x1b[2;2R");
    t.advance(b"\x1b[?6l\x1b[6n");
    assert_eq!(t.take_responses(), b"\x1b[1;1R");
    // an invalid region is ignored
    t.advance(b"\x1b[4;2r\x1b[3;3H\x1b[6n");
    assert_eq!(t.take_responses(), b"\x1b[3;3R");
}

#[test]
fn scrollback_ids_and_limit() {
    let mut t = Term::new(2, 5, 3);
    for i in 0..10 {
        t.advance(format!("L{i}\r\n").as_bytes());
    }
    // 11 lines written (the last empty): 9 left the screen, 3 kept
    assert_eq!(t.scrollback_len(), 3);
    assert_eq!(t.first_line(), 6);
    assert_eq!(t.line(6).unwrap().text(), "L6");
    assert_eq!(t.line(8).unwrap().text(), "L8");
    assert_eq!(t.line(9).unwrap().text(), "L9");
    assert!(t.line(5).is_none());
    assert!(t.line(11).is_none());
    t.set_scrollback_limit(1);
    assert_eq!(t.first_line(), 8);
    // no scrollback: ids still move on
    let mut t = Term::new(2, 5, 0);
    t.advance(b"a\r\nb\r\nc");
    assert_eq!(t.scrollback_len(), 0);
    assert_eq!(t.screen_top(), 1);
    assert_eq!(t.line(2).unwrap().text(), "c");
    assert_eq!(
        Term::new(2, 2, usize::MAX).scrollback_limit(),
        Term::MAX_SCROLLBACK
    );
}

#[test]
fn scrollback_rows_are_trimmed() {
    let mut t = term(1, 80);
    t.advance(b"abc\r\n");
    assert_eq!(t.line(0).unwrap().cells().len(), 3);
}

#[test]
fn the_view_stays_put_while_scrolled_back() {
    let mut t = term(3, 5);
    for i in 0..10 {
        t.advance(format!("{i}\r\n").as_bytes());
    }
    t.scroll_view(2);
    assert_eq!(t.display_offset(), 2);
    let top = t.view_top();
    let text = t.screen_text();
    t.advance(b"x\r\ny\r\nz\r\n");
    assert_eq!(t.view_top(), top);
    assert_eq!(t.screen_text(), text);
    t.scroll_view(-100);
    assert_eq!(t.display_offset(), 0);
    t.scroll_view_to_top();
    assert_eq!(t.view_top(), t.first_line());
    t.scroll_view_to_bottom();
    assert_eq!(t.view_top(), t.screen_top());
    // at the top of a full scrollback the view moves with the trim
    let mut t = Term::new(2, 5, 3);
    for i in 0..5 {
        t.advance(format!("{i}\r\n").as_bytes());
    }
    t.scroll_view_to_top();
    t.advance(b"a\r\nb\r\n");
    assert_eq!(t.view_top(), t.first_line());
}

#[test]
fn tabs() {
    let mut t = term(1, 30);
    t.advance(b"\tx");
    assert_eq!(t.cursor(), (0, 9));
    t.advance(b"\x1b[1;3H\x1bH\x1b[1;1H\tA");
    assert_eq!(t.cursor(), (0, 3));
    t.advance(b"\x1b[2I");
    assert_eq!(t.cursor(), (0, 16));
    t.advance(b"\x1b[Z");
    assert_eq!(t.cursor(), (0, 8));
    t.advance(b"\x1b[3g\x1b[1;1H\t");
    assert_eq!(t.cursor(), (0, 29));
    t.advance(b"\x1b[1;9H\x1bH\x1b[g\x1b[1;1H\t");
    assert_eq!(t.cursor(), (0, 29));
}

#[test]
fn sgr_colours_and_attributes() {
    let mut t = term(1, 20);
    t.advance(b"\x1b[1;3;4;31;42ma\x1b[0mb");
    let a = cell(&t, 0, 0);
    assert!(a.attrs.contains(Attrs::BOLD) && a.attrs.contains(Attrs::ITALIC));
    assert!(a.attrs.contains(Attrs::UNDERLINE));
    assert_eq!((a.fg, a.bg), (Color::Indexed(1), Color::Indexed(2)));
    assert_eq!(
        cell(&t, 0, 1),
        crate::grid::Cell {
            ch: 'b',
            ..Default::default()
        }
    );
    t.advance(b"\x1b[38;5;196;48;2;1;2;3mc");
    let c = cell(&t, 0, 2);
    assert_eq!((c.fg, c.bg), (Color::Indexed(196), Color::Rgb(1, 2, 3)));
    t.advance(b"\x1b[38:2::10:20:30;48:5:17md");
    let d = cell(&t, 0, 3);
    assert_eq!((d.fg, d.bg), (Color::Rgb(10, 20, 30), Color::Indexed(17)));
    t.advance(b"\x1b[38:2:7:8:9me");
    assert_eq!(cell(&t, 0, 4).fg, Color::Rgb(7, 8, 9));
    t.advance(b"\x1b[0;95;103;2;5;7;8;9mf");
    let f = cell(&t, 0, 5);
    assert_eq!((f.fg, f.bg), (Color::Indexed(13), Color::Indexed(11)));
    for a in [
        Attrs::DIM,
        Attrs::BLINK,
        Attrs::INVERSE,
        Attrs::HIDDEN,
        Attrs::STRIKE,
    ] {
        assert!(f.attrs.contains(a));
    }
    t.advance(b"\x1b[22;25;27;28;29;39;49mg");
    assert_eq!(cell(&t, 0, 6).attrs, Attrs::default());
    assert_eq!(cell(&t, 0, 6).fg, Color::Default);
    t.advance(b"\x1b[4:2mh\x1b[24;21mi\x1b[4:0mj\x1b[4;23;24mk");
    assert!(cell(&t, 0, 7).attrs.contains(Attrs::DOUBLE_UNDERLINE));
    assert!(cell(&t, 0, 8).attrs.contains(Attrs::DOUBLE_UNDERLINE));
    assert_eq!(cell(&t, 0, 9).attrs, Attrs::default());
    assert_eq!(cell(&t, 0, 10).attrs, Attrs::default());
    // an incomplete extended colour changes nothing after it
    t.advance(b"\x1b[38;2;1m\x1b[38;5ml");
    assert_eq!(cell(&t, 0, 11).fg, Color::Default);
    // the underline colour is read, not drawn
    t.advance(b"\x1b[58;5;3;1mm");
    assert!(cell(&t, 0, 12).attrs.contains(Attrs::BOLD));
}

#[test]
fn alternate_screen_1049() {
    let mut t = term(3, 10);
    t.advance(b"shell$ ls\r\nfile\r\nshell$ ");
    let before = rows(&t);
    let cur = t.cursor();
    t.scroll_view(1);
    t.advance(b"\x1b[?1049h");
    assert!(t.modes().alt_screen);
    assert_eq!(rows(&t), ["", "", ""]);
    assert_eq!(t.display_offset(), 0);
    t.scroll_view(2);
    assert_eq!(t.display_offset(), 0);
    t.advance(b"\x1b[Hlots\r\nof\r\nlines\r\nmore\r\nand more");
    assert_eq!(t.scrollback_len(), 0, "the alt screen feeds no scrollback");
    t.advance(b"\x1b[?1049l");
    assert!(!t.modes().alt_screen);
    assert_eq!(rows(&t), before);
    assert_eq!(t.cursor(), cur);
    // again: the alt screen is clear on entry
    t.advance(b"\x1b[?1049h");
    assert_eq!(rows(&t), ["", "", ""]);
    t.advance(b"\x1b[?1049l");
}

#[test]
fn alternate_screen_47_and_1047() {
    let mut t = term(2, 5);
    t.advance(b"main");
    t.advance(b"\x1b[?47h\x1b[HALT");
    assert_eq!(row(&t, 0), "ALT");
    t.advance(b"\x1b[?47l");
    assert_eq!(row(&t, 0), "main");
    t.advance(b"\x1b[?47h");
    // 47 does not clear
    assert!(row(&t, 0).contains("ALT"));
    t.advance(b"\x1b[?47l\x1b[?1047h\x1b[?1047l\x1b[?1047h");
    // 1047 cleared the alt screen as it left
    assert_eq!(row(&t, 0), "");
    t.advance(b"\x1b[?1047l");
    assert_eq!(row(&t, 0), "main");
}

#[test]
fn wide_and_combining_characters() {
    let mut t = term(2, 6);
    t.advance("日本".as_bytes());
    assert_eq!(t.cursor(), (0, 4));
    assert_eq!(cell(&t, 0, 0).width, 2);
    assert_eq!(cell(&t, 0, 1).width, 0);
    assert_eq!(row(&t, 0), "日本");
    // a wide character at the last column wraps first
    t.advance("x👍".as_bytes());
    assert_eq!(row(&t, 0), "日本x");
    assert_eq!(row(&t, 1), "👍");
    assert!(t.line(0).unwrap().wrapped());
    // overwriting a half clears the other
    t.advance(b"\x1b[1;2Hz");
    assert_eq!(row(&t, 0), " z本x");
    t.advance(b"\x1b[1;3Hy");
    assert_eq!(row(&t, 0), " zy x");
    // combining marks join the cell before
    let mut t = term(1, 6);
    t.advance("e\u{301}x".as_bytes());
    assert_eq!(row(&t, 0), "e\u{301}x");
    assert_eq!(t.cursor(), (0, 2));
    let mut s = String::new();
    t.line(0).unwrap().push_cell_text(0, &mut s);
    assert_eq!(s, "e\u{301}");
    // a mark onto a wide character, and at the pending wrap
    let mut t = term(1, 4);
    t.advance("ab日\u{308}".as_bytes());
    assert_eq!(row(&t, 0), "ab日\u{308}");
    // without autowrap a wide character at the end goes to cols - 2
    let mut t = term(1, 4);
    t.advance("\x1b[?7labc日".as_bytes());
    assert_eq!(row(&t, 0), "ab日");
}

#[test]
fn dec_special_graphics() {
    let mut t = term(1, 10);
    t.advance(b"\x1b(0lqqk\x1b(Bq");
    assert_eq!(row(&t, 0), "┌──┐q");
    t.advance(b"\x1b)0\x0ex\x0fx");
    assert_eq!(row(&t, 0), "┌──┐q│x");
}

#[test]
fn answers() {
    let mut t = term(5, 10);
    t.advance(b"\x1b[c");
    assert_eq!(t.take_responses(), b"\x1b[?62;22c");
    t.advance(b"\x1b[0c\x1b[>c");
    assert_eq!(t.take_responses(), b"\x1b[?62;22c\x1b[>1;10;0c");
    t.advance(b"\x1b[5n");
    assert_eq!(t.take_responses(), b"\x1b[0n");
    t.advance(b"\x1b[3;4H\x1b[6n");
    assert_eq!(t.take_responses(), b"\x1b[3;4R");
    t.advance(b"\x1b[?2004h\x1b[?2004$p\x1b[?1$p\x1b[?777$p\x1b[4$p\x1b[20$p");
    assert_eq!(
        t.take_responses(),
        b"\x1b[?2004;1$y\x1b[?1;2$y\x1b[?777;0$y\x1b[4;2$y\x1b[20;2$y"
    );
    assert!(t.take_responses().is_empty());
}

#[test]
fn never_answered() {
    let mut t = term(5, 10);
    // OSC 52 (clipboard), colour queries, title reports, window ops
    t.advance(b"\x1b]52;c;?\x07\x1b]52;c;aGk=\x07\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]4;1;?\x07");
    t.advance(b"\x1b[21t\x1b[20t\x1b[14t\x1b[18t\x1b[8;100;100t");
    assert!(t.take_responses().is_empty());
    assert_eq!((t.rows(), t.cols()), (5, 10));
    assert_eq!(t.title(), "");
}

#[test]
fn the_title() {
    let mut t = term(1, 10);
    t.advance(b"\x1b]0;my\x01 title\x07");
    assert_eq!(t.title(), "my title");
    t.advance(b"\x1b]2;other\x1b\\");
    assert_eq!(t.title(), "other");
    t.advance(b"\x1b]1;icon\x07");
    assert_eq!(t.title(), "other");
    let long = format!("\x1b]2;{}\x07", "é".repeat(500));
    t.advance(long.as_bytes());
    assert_eq!(t.title().chars().count(), 80);
    t.advance("\x1b]2;a\u{9b}b\u{7}".as_bytes());
    assert_eq!(t.title(), "ab");
}

#[test]
fn modes_set_and_reset() {
    let mut t = term(2, 10);
    let on = |t: &mut Term, s: &str| t.advance(s.as_bytes());
    on(
        &mut t,
        "\x1b[?1h\x1b=\x1b[?2004h\x1b[?1004h\x1b[?12h\x1b[?25l\x1b[?5h",
    );
    let m = t.modes().clone();
    assert!(m.app_cursor && m.app_keypad && m.bracketed_paste && m.focus_events);
    assert!(m.cursor_blink && !m.cursor_visible && m.reverse_video);
    on(
        &mut t,
        "\x1b[?1l\x1b>\x1b[?2004l\x1b[?1004l\x1b[?25h\x1b[?5l",
    );
    let m = t.modes().clone();
    assert!(!m.app_cursor && !m.app_keypad && !m.bracketed_paste && !m.focus_events);
    assert!(m.cursor_visible && !m.reverse_video);
    for (n, mode) in [
        (9, MouseMode::X10),
        (1000, MouseMode::Click),
        (1002, MouseMode::Drag),
        (1003, MouseMode::Motion),
    ] {
        on(&mut t, &format!("\x1b[?{n}h"));
        assert_eq!(t.modes().mouse, mode);
    }
    // a reset of another mode leaves it
    on(&mut t, "\x1b[?1000l");
    assert_eq!(t.modes().mouse, MouseMode::Motion);
    on(&mut t, "\x1b[?1003l");
    assert_eq!(t.modes().mouse, MouseMode::Off);
    for (n, enc) in [
        (1005, MouseEncoding::Utf8),
        (1006, MouseEncoding::Sgr),
        (1015, MouseEncoding::Urxvt),
    ] {
        on(&mut t, &format!("\x1b[?{n}h"));
        assert_eq!(t.modes().mouse_encoding, enc);
    }
    on(&mut t, "\x1b[?1015l");
    assert_eq!(t.modes().mouse_encoding, MouseEncoding::Default);
    assert!(t.modes().alternate_scroll);
    on(&mut t, "\x1b[?1007l");
    assert!(!t.modes().alternate_scroll);
    // several in one
    on(&mut t, "\x1b[?1000;1006h");
    assert_eq!(t.modes().mouse, MouseMode::Click);
    assert_eq!(t.modes().mouse_encoding, MouseEncoding::Sgr);
    // newline mode
    on(&mut t, "\x1b[20ha\nb");
    assert_eq!(rows(&t), ["a", "b"]);
    on(&mut t, "\x1b[20l");
    assert!(!t.modes().newline);
}

#[test]
fn cursor_style() {
    let mut t = term(1, 5);
    assert!(!t.modes().cursor_style_set);
    for (n, style, blink) in [
        (1, CursorStyle::Block, true),
        (2, CursorStyle::Block, false),
        (3, CursorStyle::Underline, true),
        (4, CursorStyle::Underline, false),
        (5, CursorStyle::Bar, true),
        (6, CursorStyle::Bar, false),
    ] {
        t.advance(format!("\x1b[{n} q").as_bytes());
        let m = t.modes();
        assert_eq!(
            (m.cursor_style, m.cursor_blink, m.cursor_style_set),
            (style, blink, true)
        );
    }
    t.advance(b"\x1b[0 q");
    assert!(!t.modes().cursor_style_set);
}

#[test]
fn save_and_restore_the_cursor() {
    let mut t = term(5, 10);
    t.advance(b"\x1b[3;4H\x1b[31m\x1b7\x1b[H\x1b[0mx\x1b8y");
    assert_eq!(t.cursor(), (2, 4));
    assert_eq!(cell(&t, 2, 3).fg, Color::Indexed(1));
    t.advance(b"\x1b[5;5H\x1b[s\x1b[H\x1b[u");
    assert_eq!(t.cursor(), (4, 4));
    t.advance(b"\x1b[2;2H\x1b[?1048h\x1b[H\x1b[?1048l");
    assert_eq!(t.cursor(), (1, 1));
    // nothing saved: home
    let mut t = term(5, 10);
    t.advance(b"\x1b[3;3H\x1b8");
    assert_eq!(t.cursor(), (0, 0));
}

#[test]
fn soft_and_hard_reset() {
    let mut t = term(3, 10);
    t.advance(b"\x1b[?1h\x1b[4h\x1b[2;3r\x1b[?25l\x1b[31mtext\x1b]2;t\x07");
    t.advance(b"\x1b[!p");
    let m = t.modes();
    assert!(!m.app_cursor && !m.insert && m.cursor_visible);
    t.advance(b"\x1b[3;1Hx\n");
    // (the region was reset: the LF at the last row scrolls the screen)
    assert_eq!(t.scrollback_len(), 1);
    t.advance(b"\x1b[?1049h\x1bc");
    assert!(!t.modes().alt_screen);
    assert_eq!(t.title(), "");
    assert_eq!(rows(&t), ["", "", ""]);
    assert_eq!(t.cursor(), (0, 0));
    assert_eq!(t.scrollback_len(), 1, "the scrollback is kept");
    t.reset();
    assert_eq!(t.cursor(), (0, 0));
}

#[test]
fn decaln() {
    let mut t = term(2, 3);
    t.advance(b"\x1b#8");
    assert_eq!(rows(&t), ["EEE", "EEE"]);
}

#[test]
fn resize_pushes_and_pulls_the_scrollback() {
    let mut t = term(4, 10);
    t.advance(b"a\r\nb\r\nc\r\nd");
    assert_eq!(t.cursor(), (3, 1));
    t.resize(2, 10);
    assert_eq!(rows(&t), ["c", "d"]);
    assert_eq!(t.scrollback_len(), 2);
    assert_eq!(t.cursor(), (1, 1));
    // ids are kept
    assert_eq!(t.line(0).unwrap().text(), "a");
    assert_eq!(t.line(3).unwrap().text(), "d");
    t.resize(5, 10);
    assert_eq!(rows(&t), ["a", "b", "c", "d", ""]);
    assert_eq!(t.cursor(), (3, 1));
    assert_eq!(t.scrollback_len(), 0);
    assert_eq!(t.line(3).unwrap().text(), "d");
    // the rows below the cursor go first when it is high up
    let mut t = term(4, 10);
    t.advance(b"top\x1b[4;1Hbottom\x1b[1;1H");
    t.resize(2, 10);
    assert_eq!(rows(&t), ["top", ""]);
    assert_eq!(t.scrollback_len(), 0);
}

#[test]
fn resize_columns() {
    let mut t = term(2, 6);
    t.advance("ab日cd".as_bytes());
    t.resize(2, 3);
    assert_eq!(row(&t, 0), "ab");
    assert_eq!(t.cursor(), (0, 2));
    t.resize(2, 8);
    assert_eq!(t.cols(), 8);
    assert_eq!(t.line(t.screen_top()).unwrap().cells().len(), 8);
    t.advance(b"\x1b[1;1H\t");
    assert_eq!(t.cursor(), (0, 7));
    // a region is reset
    let mut t = term(5, 5);
    t.advance(b"\x1b[2;3r");
    t.resize(6, 5);
    t.advance(b"\x1b[6;1H\n");
    assert_eq!(t.scrollback_len(), 1);
    // clamps
    let mut t = Term::new(0, 0, 10);
    assert_eq!((t.rows(), t.cols()), (1, 1));
    t.resize(5000, 5000);
    assert_eq!((t.rows(), t.cols()), (1000, 1000));
}

#[test]
fn resize_in_the_alt_screen() {
    let mut t = term(4, 10);
    t.advance(b"1\r\n2\r\n3\r\n4\x1b[?1049h\x1b[4;1Halt");
    t.resize(2, 10);
    assert_eq!(rows(&t), ["", "alt"]);
    t.advance(b"\x1b[?1049l");
    assert_eq!(rows(&t), ["3", "4"]);
    assert_eq!(t.cursor(), (1, 1));
}

#[test]
fn generations() {
    let mut t = term(3, 10);
    let g0 = t.r#gen();
    let r0 = t.line(0).unwrap().r#gen();
    let r1 = t.line(1).unwrap().r#gen();
    t.advance(b"x");
    assert!(t.r#gen() > g0);
    assert_ne!(t.line(0).unwrap().r#gen(), r0);
    assert_eq!(t.line(1).unwrap().r#gen(), r1);
    let g = t.r#gen();
    t.advance(b"\x1b[2;2H");
    assert!(t.r#gen() > g, "a cursor move is a change");
    let g = t.r#gen();
    t.scroll_view(1);
    assert_eq!(t.r#gen(), g, "nothing to scroll back to");
    // every row's generation is its own
    let mut seen = std::collections::HashSet::new();
    for i in 0..3 {
        assert!(seen.insert(t.line(t.screen_top() + i).unwrap().r#gen()));
    }
}

#[test]
fn bell_and_texts() {
    let mut t = term(4, 10);
    t.advance(b"a\x07");
    assert!(t.take_bell());
    assert!(!t.take_bell());
    t.advance(b"\r\n  two  \r\n$ cmd");
    assert_eq!(t.screen_text(), "a\n  two\n$ cmd");
    assert_eq!(t.cursor_line_text(), "$ cmd");
}

#[test]
fn huge_parameters_do_not_panic() {
    let mut t = term(5, 5);
    for s in [
        "\x1b[99999999;99999999H",
        "\x1b[4294967296@",
        "\x1b[65535P",
        "\x1b[65535L\x1b[65535M",
        "\x1b[65535S\x1b[65535T",
        "\x1b[65535X\x1b[65535b",
        "\x1b[65535I\x1b[65535Z",
        "\x1b[65535;65535r",
        "\x1b[65535A\x1b[65535B\x1b[65535C\x1b[65535D",
        "\x1b[65535E\x1b[65535F\x1b[65535G\x1b[65535d",
        "\x1b[38;5;99999m\x1b[38;2;999;999;999mx",
        "\x1b[?99999h\x1b[?99999$p",
    ] {
        t.advance(s.as_bytes());
    }
    assert!(t.cursor().0 < 5 && t.cursor().1 < 5);
}

/// A small xorshift: no rand crate.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut t = Term::new(24, 80, 500);
    // (biased towards ESC, CSI bytes and digits: deeper into the parser)
    const ALPHABET: &[u8] =
        b"\x1b\x1b[[[;;0123456789?>$! \x07\x08\n\r\t]PX^_mHJKrhlLM@Pq\x9b\xe6\x97\xa5\xc3";
    let mut sent = 0;
    while sent < 2_000_000 {
        let n = (rng.next() % 4096) as usize + 1;
        let chunk: Vec<u8> = (0..n)
            .map(|_| {
                let r = rng.next();
                if r.is_multiple_of(3) {
                    (r >> 8) as u8
                } else {
                    ALPHABET[(r >> 8) as usize % ALPHABET.len()]
                }
            })
            .collect();
        t.advance(&chunk);
        sent += n;
        match rng.next() % 50 {
            0 => t.resize((rng.next() % 60) as u16, (rng.next() % 200) as u16),
            1 => t.scroll_view((rng.next() % 40) as isize - 20),
            2 => {
                let line = t.first_line() + rng.next() % (t.scrollback_len() as u64 + 30);
                t.select_start(
                    Point {
                        line,
                        col: (rng.next() % 300) as u16,
                    },
                    SelKind::Word,
                );
                let _ = t.selection_text();
            }
            3 => {
                let _ = t.search("a", false, None, rng.next().is_multiple_of(2));
            }
            _ => {}
        }
        let _ = t.take_responses();
        let (r, c) = t.cursor();
        assert!(r < t.rows() && c < t.cols());
    }
    let _ = t.screen_text();
}

#[test]
fn a_flood_of_text() {
    let mut text = Vec::new();
    let mut i = 0u32;
    while text.len() < 8 << 20 {
        text.extend_from_slice(
            format!("{i:08} the quick brown fox \x1b[32mjumps\x1b[0m over the lazy dog 日本\r\n")
                .as_bytes(),
        );
        i += 1;
    }
    let mut t = Term::new(50, 200, 10_000);
    let start = std::time::Instant::now();
    for chunk in text.chunks(64 * 1024) {
        t.advance(chunk);
    }
    let took = start.elapsed();
    println!(
        "{} MiB in {took:?}: {:.0} MiB/s",
        text.len() >> 20,
        text.len() as f64 / (1 << 20) as f64 / took.as_secs_f64()
    );
    assert_eq!(t.scrollback_len(), 10_000);
    assert!(t.line(t.first_line()).unwrap().text().contains("quick"));
}

/// A TUI as a full-screen program draws it, byte for byte.
#[test]
fn tui_replay() {
    let mut t = term(8, 20);
    t.advance(b"$ top\r\n");
    let before = rows(&t);
    let script: &[&[u8]] = &[
        b"\x1b[?1049h\x1b[22;0;0t\x1b[?1h\x1b=\x1b[H\x1b[2J",
        b"\x1b[1;8r",
        b"\x1b(0\x1b[1;1Hlqqqqqqqqqqqqqqqqqqk",
        b"\x1b[2;1Hx\x1b[2;20Hx",
        b"\x1b[3;1Hmqqqqqqqqqqqqqqqqqqj\x1b(B",
        b"\x1b[2;3H\x1b[7m PID  CPU \x1b[27m",
        b"\x1b[4;5r\x1b[4;1H1\r\n2\r\n3\x1b[r",
        b"\x1b[8;1H\x1b[1mq\x1b[0m:quit",
        b"\x1b[?1l\x1b>\x1b[?1049l\x1b[23;0;0t",
    ];
    let mut seen_box = false;
    for (i, s) in script.iter().enumerate() {
        t.advance(s);
        if i == 7 {
            let r = rows(&t);
            assert_eq!(r[0], "┌──────────────────┐");
            assert_eq!(r[1], "│  PID  CPU        │");
            assert_eq!(r[2], "└──────────────────┘");
            assert_eq!(r[3], "2");
            assert_eq!(r[4], "3");
            assert_eq!(r[7], "q:quit");
            assert!(cell(&t, 1, 3).attrs.contains(Attrs::INVERSE));
            assert!(t.modes().app_cursor && t.modes().app_keypad);
            seen_box = true;
        }
    }
    assert!(seen_box);
    assert_eq!(rows(&t), before);
    assert!(!t.modes().app_cursor && !t.modes().alt_screen);
    assert!(t.take_responses().is_empty());
}

#[test]
fn a_term_goes_to_another_thread() {
    fn send<T: Send + 'static>() {}
    send::<Term>();
}
