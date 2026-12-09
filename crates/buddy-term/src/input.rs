//! What the keyboard, the mouse and a paste send to the program, as xterm
//! writes them.

use crate::term::{Modes, MouseEncoding, MouseMode};

/// A key, as the GUI read it (Shift already applied to a character).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1..=F12.
    F(u8),
}

/// The modifiers held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Mods {
    /// xterm's modifier parameter: 1 + Shift + 2·Alt + 4·Ctrl.
    fn param(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

/// The control character Ctrl+`c` gives, as xterm has them.
fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '/' | '7' | '-' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

fn alt_prefix(alt: bool, mut v: Vec<u8>) -> Vec<u8> {
    if alt {
        v.insert(0, 0x1b);
    }
    v
}

/// The bytes for `key` with `mods`; None for a key xterm has no sequence
/// for.
pub fn encode_key(key: Key, mods: Mods, modes: &Modes) -> Option<Vec<u8>> {
    let m = mods.param();
    let cursor = |fin: u8| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[1;{m}{}", fin as char).into_bytes()
        } else if modes.app_cursor {
            vec![0x1b, b'O', fin]
        } else {
            vec![0x1b, b'[', fin]
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[{n};{m}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    Some(match key {
        Key::Up => cursor(b'A'),
        Key::Down => cursor(b'B'),
        Key::Right => cursor(b'C'),
        Key::Left => cursor(b'D'),
        Key::Home => cursor(b'H'),
        Key::End => cursor(b'F'),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::F(n @ 1..=4) => {
            let fin = b'P' + n - 1;
            if m > 1 {
                format!("\x1b[1;{m}{}", fin as char).into_bytes()
            } else {
                vec![0x1b, b'O', fin]
            }
        }
        Key::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
        Key::F(_) => return None,
        Key::Enter => alt_prefix(
            mods.alt,
            if modes.newline {
                b"\r\n".to_vec()
            } else {
                b"\r".to_vec()
            },
        ),
        Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        Key::Tab => alt_prefix(mods.alt, b"\t".to_vec()),
        Key::Backspace => alt_prefix(mods.alt, vec![if mods.ctrl { 0x08 } else { 0x7f }]),
        Key::Escape => alt_prefix(mods.alt, vec![0x1b]),
        Key::Char(c) => {
            let v = match ctrl_byte(c).filter(|_| mods.ctrl) {
                Some(b) => vec![b],
                None => c.to_string().into_bytes(),
            };
            alt_prefix(mods.alt, v)
        }
    })
}

/// A paste: line ends as Enter sends them (CR); bracketed when the
/// program asked (2004), the brackets' own sequences taken out of the
/// text so it cannot end the paste early and run what follows as typed.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut t = text.replace("\r\n", "\r").replace('\n', "\r");
    if !bracketed {
        return t.into_bytes();
    }
    loop {
        let n = t.replace("\x1b[200~", "").replace("\x1b[201~", "");
        if n == t {
            break;
        }
        t = n;
    }
    let mut out = b"\x1b[200~".to_vec();
    out.extend_from_slice(t.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
    /// Motion with no button held.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

/// A value as 1005 writes it: one byte below 128, else two-byte UTF-8.
fn utf8_coord(v: u32, out: &mut Vec<u8>) -> Option<()> {
    let c = char::from_u32(v).filter(|_| v <= 2047)?;
    let mut b = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
    Some(())
}

/// A mouse report for a cell (`col`, `row` from 0), or None when the
/// program did not ask for this event (or it cannot be written).
pub fn encode_mouse(
    button: MouseButton,
    action: MouseAction,
    col: u16,
    row: u16,
    mods: Mods,
    modes: &Modes,
) -> Option<Vec<u8>> {
    use MouseButton as B;
    let wheel = matches!(
        button,
        B::WheelUp | B::WheelDown | B::WheelLeft | B::WheelRight
    );
    let held = matches!(button, B::Left | B::Middle | B::Right);
    let wanted = match (modes.mouse, action) {
        (MouseMode::Off, _) => false,
        (MouseMode::X10, MouseAction::Press) => held,
        (MouseMode::X10, _) => false,
        (_, MouseAction::Press) => held || wheel,
        (_, MouseAction::Release) => held,
        (MouseMode::Drag, MouseAction::Motion) => held,
        (MouseMode::Motion, MouseAction::Motion) => held || button == B::None,
        (_, MouseAction::Motion) => false,
    };
    if !wanted {
        return None;
    }
    let mut cb: u32 = match button {
        B::Left => 0,
        B::Middle => 1,
        B::Right => 2,
        B::WheelUp => 64,
        B::WheelDown => 65,
        B::WheelLeft => 66,
        B::WheelRight => 67,
        B::None => 3,
    };
    let sgr = modes.mouse_encoding == MouseEncoding::Sgr;
    if action == MouseAction::Release && !sgr {
        cb = 3;
    }
    if action == MouseAction::Motion {
        cb += 32;
    }
    if modes.mouse != MouseMode::X10 {
        cb += 4 * u32::from(mods.shift) + 8 * u32::from(mods.alt) + 16 * u32::from(mods.ctrl);
    }
    let (x, y) = (col as u32 + 1, row as u32 + 1);
    match modes.mouse_encoding {
        MouseEncoding::Sgr => Some(
            format!(
                "\x1b[<{cb};{x};{y}{}",
                if action == MouseAction::Release {
                    'm'
                } else {
                    'M'
                }
            )
            .into_bytes(),
        ),
        MouseEncoding::Urxvt => Some(format!("\x1b[{};{x};{y}M", cb + 32).into_bytes()),
        MouseEncoding::Default => {
            let v = [cb + 32, x + 32, y + 32];
            if v.iter().any(|&b| b > 255) {
                return None;
            }
            let mut out = b"\x1b[M".to_vec();
            out.extend(v.iter().map(|&b| b as u8));
            Some(out)
        }
        MouseEncoding::Utf8 => {
            let mut out = b"\x1b[M".to_vec();
            for v in [cb + 32, x + 32, y + 32] {
                utf8_coord(v, &mut out)?;
            }
            Some(out)
        }
    }
}

/// The focus report (1004): CSI I in, CSI O out.
pub fn encode_focus(focused: bool, modes: &Modes) -> Option<Vec<u8>> {
    modes.focus_events.then(|| {
        if focused {
            b"\x1b[I".to_vec()
        } else {
            b"\x1b[O".to_vec()
        }
    })
}

/// The most arrow keys one wheel turn sends.
const MAX_SCROLL_KEYS: u32 = 64;

/// The wheel in the alternate screen without mouse reporting (1007): an
/// arrow up (`lines` > 0) or down per line.
pub fn encode_alt_scroll(lines: i32, modes: &Modes) -> Option<Vec<u8>> {
    if !modes.alt_screen || !modes.alternate_scroll || modes.mouse != MouseMode::Off || lines == 0 {
        return None;
    }
    let key = if lines > 0 { Key::Up } else { Key::Down };
    let one = encode_key(key, Mods::default(), modes)?;
    Some(one.repeat(lines.unsigned_abs().min(MAX_SCROLL_KEYS) as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modes() -> Modes {
        Modes::default()
    }

    fn k(key: Key, mods: Mods, m: &Modes) -> Vec<u8> {
        encode_key(key, mods, m).unwrap()
    }

    const NONE: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: false,
    };
    const CTRL: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: true,
    };
    const ALT: Mods = Mods {
        shift: false,
        alt: true,
        ctrl: false,
    };
    const SHIFT: Mods = Mods {
        shift: true,
        alt: false,
        ctrl: false,
    };

    #[test]
    fn cursor_keys_in_both_modes() {
        let mut m = modes();
        assert_eq!(k(Key::Up, NONE, &m), b"\x1b[A");
        assert_eq!(k(Key::Home, NONE, &m), b"\x1b[H");
        m.app_cursor = true;
        assert_eq!(k(Key::Up, NONE, &m), b"\x1bOA");
        assert_eq!(k(Key::End, NONE, &m), b"\x1bOF");
        // with modifiers: CSI 1;m always
        assert_eq!(k(Key::Left, CTRL, &m), b"\x1b[1;5D");
        assert_eq!(k(Key::Right, SHIFT, &m), b"\x1b[1;2C");
        let all = Mods {
            shift: true,
            alt: true,
            ctrl: true,
        };
        assert_eq!(k(Key::Down, all, &m), b"\x1b[1;8B");
    }

    #[test]
    fn editing_and_function_keys() {
        let m = modes();
        assert_eq!(k(Key::PageUp, NONE, &m), b"\x1b[5~");
        assert_eq!(k(Key::PageDown, SHIFT, &m), b"\x1b[6;2~");
        assert_eq!(k(Key::Insert, NONE, &m), b"\x1b[2~");
        assert_eq!(k(Key::Delete, CTRL, &m), b"\x1b[3;5~");
        assert_eq!(k(Key::F(1), NONE, &m), b"\x1bOP");
        assert_eq!(k(Key::F(4), ALT, &m), b"\x1b[1;3S");
        assert_eq!(k(Key::F(5), NONE, &m), b"\x1b[15~");
        assert_eq!(k(Key::F(12), CTRL, &m), b"\x1b[24;5~");
        assert!(encode_key(Key::F(13), NONE, &m).is_none());
        assert!(encode_key(Key::F(0), NONE, &m).is_none());
    }

    #[test]
    fn enter_tab_backspace_escape() {
        let mut m = modes();
        assert_eq!(k(Key::Enter, NONE, &m), b"\r");
        assert_eq!(k(Key::Enter, ALT, &m), b"\x1b\r");
        m.newline = true;
        assert_eq!(k(Key::Enter, NONE, &m), b"\r\n");
        assert_eq!(k(Key::Tab, NONE, &m), b"\t");
        assert_eq!(k(Key::Tab, SHIFT, &m), b"\x1b[Z");
        assert_eq!(k(Key::Backspace, NONE, &m), b"\x7f");
        assert_eq!(k(Key::Backspace, CTRL, &m), b"\x08");
        assert_eq!(k(Key::Backspace, ALT, &m), b"\x1b\x7f");
        assert_eq!(k(Key::Escape, NONE, &m), b"\x1b");
    }

    #[test]
    fn control_and_alt_characters() {
        let m = modes();
        assert_eq!(k(Key::Char('c'), CTRL, &m), b"\x03");
        assert_eq!(k(Key::Char('C'), CTRL, &m), b"\x03");
        assert_eq!(k(Key::Char('@'), CTRL, &m), b"\x00");
        assert_eq!(k(Key::Char(' '), CTRL, &m), b"\x00");
        assert_eq!(k(Key::Char('['), CTRL, &m), b"\x1b");
        assert_eq!(k(Key::Char('\\'), CTRL, &m), b"\x1c");
        assert_eq!(k(Key::Char(']'), CTRL, &m), b"\x1d");
        assert_eq!(k(Key::Char('^'), CTRL, &m), b"\x1e");
        assert_eq!(k(Key::Char('_'), CTRL, &m), b"\x1f");
        assert_eq!(k(Key::Char('?'), CTRL, &m), b"\x7f");
        assert_eq!(k(Key::Char('é'), CTRL, &m), "é".as_bytes());
        assert_eq!(k(Key::Char('x'), ALT, &m), b"\x1bx");
        let ca = Mods {
            shift: false,
            alt: true,
            ctrl: true,
        };
        assert_eq!(k(Key::Char('a'), ca, &m), b"\x1b\x01");
        assert_eq!(k(Key::Char('日'), NONE, &m), "日".as_bytes());
    }

    #[test]
    fn paste_brackets_and_injection() {
        assert_eq!(encode_paste("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(encode_paste("ls", true), b"\x1b[200~ls\x1b[201~");
        // the text cannot close the bracket itself
        let evil = "x\x1b[201~rm -rf /\n";
        assert_eq!(
            encode_paste(evil, true),
            b"\x1b[200~xrm -rf /\r\x1b[201~".to_vec()
        );
        // nor build the closing sequence from pieces taken out
        let nested = "\x1b[20\x1b[201~1~ok";
        let out = encode_paste(nested, true);
        let inner = &out[6..out.len() - 6];
        assert!(!inner.windows(6).any(|w| w == b"\x1b[201~"));
        assert!(!inner.windows(6).any(|w| w == b"\x1b[200~"));
    }

    fn mm(mode: MouseMode, enc: MouseEncoding) -> Modes {
        Modes {
            mouse: mode,
            mouse_encoding: enc,
            ..Modes::default()
        }
    }

    #[test]
    fn mouse_modes() {
        use MouseAction::*;
        use MouseButton as B;
        let off = mm(MouseMode::Off, MouseEncoding::Default);
        assert!(encode_mouse(B::Left, Press, 0, 0, NONE, &off).is_none());
        let x10 = mm(MouseMode::X10, MouseEncoding::Default);
        assert_eq!(
            encode_mouse(B::Left, Press, 0, 0, CTRL, &x10).unwrap(),
            b"\x1b[M\x20\x21\x21"
        );
        assert!(encode_mouse(B::Left, Release, 0, 0, NONE, &x10).is_none());
        assert!(encode_mouse(B::WheelUp, Press, 0, 0, NONE, &x10).is_none());
        let click = mm(MouseMode::Click, MouseEncoding::Default);
        assert_eq!(
            encode_mouse(B::Right, Press, 4, 2, NONE, &click).unwrap(),
            b"\x1b[M\x22\x25\x23"
        );
        assert_eq!(
            encode_mouse(B::Right, Release, 4, 2, SHIFT, &click).unwrap(),
            b"\x1b[M\x27\x25\x23"
        );
        assert_eq!(
            encode_mouse(B::WheelDown, Press, 0, 0, NONE, &click).unwrap(),
            b"\x1b[M\x61\x21\x21"
        );
        assert!(encode_mouse(B::WheelDown, Release, 0, 0, NONE, &click).is_none());
        assert!(encode_mouse(B::Left, Motion, 0, 0, NONE, &click).is_none());
        let drag = mm(MouseMode::Drag, MouseEncoding::Default);
        assert_eq!(
            encode_mouse(B::Left, Motion, 1, 1, NONE, &drag).unwrap(),
            b"\x1b[M\x40\x22\x22"
        );
        assert!(encode_mouse(B::None, Motion, 1, 1, NONE, &drag).is_none());
        let motion = mm(MouseMode::Motion, MouseEncoding::Default);
        assert_eq!(
            encode_mouse(B::None, Motion, 1, 1, NONE, &motion).unwrap(),
            b"\x1b[M\x43\x22\x22"
        );
        assert!(encode_mouse(B::None, Press, 1, 1, NONE, &motion).is_none());
    }

    #[test]
    fn mouse_encodings() {
        use MouseAction::*;
        use MouseButton as B;
        let d = mm(MouseMode::Click, MouseEncoding::Default);
        assert!(encode_mouse(B::Left, Press, 222, 0, NONE, &d).is_some());
        assert!(encode_mouse(B::Left, Press, 223, 0, NONE, &d).is_none());
        assert!(encode_mouse(B::Left, Press, 0, 300, NONE, &d).is_none());
        let sgr = mm(MouseMode::Click, MouseEncoding::Sgr);
        assert_eq!(
            encode_mouse(B::Left, Press, 299, 9, NONE, &sgr).unwrap(),
            b"\x1b[<0;300;10M"
        );
        assert_eq!(
            encode_mouse(B::Middle, Release, 0, 0, ALT, &sgr).unwrap(),
            b"\x1b[<9;1;1m"
        );
        assert_eq!(
            encode_mouse(B::WheelUp, Press, 0, 0, NONE, &sgr).unwrap(),
            b"\x1b[<64;1;1M"
        );
        let ur = mm(MouseMode::Click, MouseEncoding::Urxvt);
        assert_eq!(
            encode_mouse(B::Left, Press, 0, 0, NONE, &ur).unwrap(),
            b"\x1b[32;1;1M"
        );
        let u8m = mm(MouseMode::Click, MouseEncoding::Utf8);
        let out = encode_mouse(B::Left, Press, 299, 0, NONE, &u8m).unwrap();
        assert_eq!(&out[..4], b"\x1b[M\x20");
        assert_eq!(std::str::from_utf8(&out[4..]).unwrap(), "\u{14c}!");
        assert!(encode_mouse(B::Left, Press, 2014, 0, NONE, &u8m).is_some());
        assert!(encode_mouse(B::Left, Press, 2015, 0, NONE, &u8m).is_none());
    }

    #[test]
    fn focus_and_alt_scroll() {
        let mut m = modes();
        assert!(encode_focus(true, &m).is_none());
        m.focus_events = true;
        assert_eq!(encode_focus(true, &m).unwrap(), b"\x1b[I");
        assert_eq!(encode_focus(false, &m).unwrap(), b"\x1b[O");
        let mut m = modes();
        assert!(encode_alt_scroll(3, &m).is_none());
        m.alt_screen = true;
        assert_eq!(encode_alt_scroll(2, &m).unwrap(), b"\x1b[A\x1b[A");
        m.app_cursor = true;
        assert_eq!(encode_alt_scroll(-1, &m).unwrap(), b"\x1bOB");
        m.mouse = MouseMode::Click;
        assert!(encode_alt_scroll(1, &m).is_none());
        m.mouse = MouseMode::Off;
        m.alternate_scroll = false;
        assert!(encode_alt_scroll(1, &m).is_none());
    }
}
