//! One terminal tab: its emulator, its session, what it shows about the
//! session, its own display settings, search, recording and the paste
//! question. Fed on the GUI thread within a time budget
//! ([`TermTab::pump`]); never waits.

use std::time::Instant;

use buddy_adb::pty::Proto;
use buddy_term::input::{self, Key as TKey, Mods};
use buddy_term::{Match, Term};

use crate::term_session::{EndReason, LogWriter, PtyHandle, PtyOut, ShellKind};

/// The most bytes of one paste (or a snippet, or a drop's path) sent.
pub const MAX_PASTE: usize = 1 << 20;
/// The lines a paste's question shows.
pub const PASTE_SHOWN: usize = 12;
/// Each piece of output is fed in slices of this size: the budget is
/// looked at between them.
const SLICE: usize = 16 * 1024;

/// Where a session is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabState {
    Starting,
    Live,
    Ended(EndReason),
}

/// A tab's display, resolved (its own, or the defaults).
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub font: String,
    pub size: f32,
    pub scheme: String,
    pub cursor: String,
    pub blink: bool,
}

impl Display {
    pub fn of_settings(s: &crate::settings::Settings) -> Display {
        Display {
            font: if s.shell_font == "hack" {
                "hack".into()
            } else {
                "atkinson".into()
            },
            size: if s.shell_font_size.is_finite() {
                s.shell_font_size.clamp(8.0, 32.0)
            } else {
                14.0
            },
            scheme: s.shell_scheme.clone(),
            cursor: s.shell_cursor.clone(),
            blink: s.shell_cursor_blink,
        }
    }
}

/// The scrollback's lines a setting gives (the default when 0).
pub fn scrollback_of(n: u32) -> usize {
    match n {
        0 => 10_000,
        n => (n as usize).min(Term::MAX_SCROLLBACK),
    }
}

/// A recording to a file (opt-in, per tab).
pub enum Recording {
    /// The file is being created.
    Opening(std::path::PathBuf, LogWriter),
    On(std::path::PathBuf, LogWriter),
}

impl Recording {
    pub fn path(&self) -> &std::path::Path {
        match self {
            Recording::Opening(p, _) | Recording::On(p, _) => p,
        }
    }

    fn writer(&self) -> &LogWriter {
        match self {
            Recording::Opening(_, w) | Recording::On(_, w) => w,
        }
    }
}

/// The search bar's state.
#[derive(Default)]
pub struct Search {
    pub open: bool,
    pub query: String,
    pub case: bool,
    pub current: Option<Match>,
    /// The query has no match.
    pub none: bool,
    /// Focus the field next frame.
    pub focus: bool,
}

pub struct TermTab {
    pub id: u64,
    pub kind: ShellKind,
    pub term: Term,
    pub handle: Option<PtyHandle>,
    pub state: TabState,
    pub proto: Option<Proto>,
    /// Why the legacy shell was taken.
    pub fallback: Option<String>,
    /// This tab's own display ("this tab only"); None: the defaults.
    pub own: Option<Display>,
    pub recording: Option<Recording>,
    pub search: Search,
    /// A paste waiting for its yes (several lines).
    pub paste_ask: Option<String>,
    /// The output not fed yet (the frame's budget ran out).
    pending: Vec<u8>,
    /// The prompt line ends in `#` (someone typed `su` here).
    pub root_prompt: bool,
    /// The tab was live when its phone went: it starts again when the
    /// same phone is back.
    pub reconnect: bool,
    /// The legacy service is used even where v2 is there.
    pub force_legacy: bool,
    /// The size last sent (rows, cols).
    pub sent_size: (u16, u16),
    /// The mouse wheel's fractions of a line.
    pub wheel: f32,
    /// The mouse button held while reporting (drag reports).
    pub mouse_held: Option<input::MouseButton>,
    /// The text of a key sent as Alt+key (Meta): its Text event, which
    /// may come a frame later, is not typed again. (text, frame)
    pub skip_text: Option<(String, u64)>,
    /// The last reported cell (motion is reported per cell).
    pub mouse_cell: Option<(u16, u16)>,
    /// Clicks for word and line selection: (when, cell, count).
    pub clicks: Option<(f64, (u64, u16), u8)>,
    /// A selection drag is going on.
    pub selecting: bool,
    /// Whether the terminal had the focus last frame (focus reports).
    pub had_focus: bool,
    /// The scrollbar's drag start: (pointer y, offset).
    pub bar_drag: Option<(f32, usize)>,
    /// The screen's text for screen readers, made once per change.
    pub a11y: (u64, String),
    /// Galleys per row (dirty rows only are laid out again).
    pub cache: super::view::RowCache,
    /// A bell rang (shown for a moment).
    pub bell_at: Option<f64>,
    /// Where the grid was drawn last: its first cell's corner and a cell's
    /// size (the tests point at cells with it).
    pub origin: egui::Pos2,
    pub cell: egui::Vec2,
}

impl TermTab {
    pub fn new(id: u64, kind: ShellKind, rows: u16, cols: u16, scrollback: usize) -> TermTab {
        TermTab {
            id,
            kind,
            term: Term::new(rows, cols, scrollback),
            handle: None,
            state: TabState::Starting,
            proto: None,
            fallback: None,
            own: None,
            recording: None,
            search: Search::default(),
            paste_ask: None,
            pending: Vec::new(),
            root_prompt: false,
            reconnect: false,
            force_legacy: false,
            sent_size: (rows, cols),
            wheel: 0.0,
            mouse_held: None,
            mouse_cell: None,
            skip_text: None,
            clicks: None,
            selecting: false,
            had_focus: false,
            bar_drag: None,
            a11y: (u64::MAX, String::new()),
            cache: Default::default(),
            bell_at: None,
            origin: egui::Pos2::ZERO,
            cell: egui::Vec2::ZERO,
        }
    }

    pub fn live(&self) -> bool {
        self.state == TabState::Live
    }

    /// The middle of the cell at (row, col) of the view, in the window.
    pub fn cell_pos(&self, row: u16, col: u16) -> egui::Pos2 {
        self.origin
            + egui::vec2(
                (col as f32 + 0.5) * self.cell.x,
                (row as f32 + 0.5) * self.cell.y,
            )
    }

    /// Takes in what the session sent, until `deadline`; true when more
    /// is waiting.
    pub fn pump(&mut self, deadline: Instant) -> bool {
        loop {
            // what is left of a piece first
            while !self.pending.is_empty() {
                if Instant::now() >= deadline {
                    return true;
                }
                let n = self.pending.len().min(SLICE);
                let piece: Vec<u8> = self.pending.drain(..n).collect();
                self.feed(&piece);
            }
            if Instant::now() >= deadline {
                return self.handle.as_ref().is_some_and(|h| !h.rx.is_empty());
            }
            let Some(h) = &self.handle else {
                return false;
            };
            let Some(out) = h.rx.try_recv() else {
                return false;
            };
            match out {
                PtyOut::Opened { proto, fallback } => {
                    self.proto = Some(proto);
                    self.fallback = fallback;
                    self.state = TabState::Live;
                }
                PtyOut::Data(d) => {
                    if let Some(r) = &self.recording {
                        r.writer().write(&d);
                    }
                    self.pending = d;
                }
                PtyOut::Ended(why) => {
                    self.ended(why);
                    return false;
                }
            }
        }
    }

    fn feed(&mut self, b: &[u8]) {
        self.term.advance(b);
        let answer = self.term.take_responses();
        if !answer.is_empty()
            && let Some(h) = &self.handle
        {
            h.input(answer);
        }
        if self.term.take_bell() {
            self.bell_at = Some(f64::NAN);
        }
        self.root_prompt =
            !self.term.modes().alt_screen && root_prompt(&self.term.cursor_line_text());
    }

    /// The session ended (its handle let go).
    pub fn ended(&mut self, why: EndReason) {
        self.handle = None;
        self.state = TabState::Ended(why);
        self.mouse_held = None;
    }

    /// Bytes typed (the view goes back to the bottom; nothing is sent to
    /// an ended session).
    pub fn send(&mut self, b: Vec<u8>) {
        if b.is_empty() {
            return;
        }
        if let Some(h) = &self.handle {
            self.term.scroll_view_to_bottom();
            h.input(b);
        }
    }

    pub fn key(&mut self, k: TKey, m: Mods) {
        if let Some(b) = input::encode_key(k, m, self.term.modes()) {
            self.send(b);
        }
    }

    /// A paste: several lines ask first (the question shows them); one
    /// line goes at once, bracketed when the program asked for it.
    pub fn paste(&mut self, text: &str) -> Result<(), String> {
        if text.len() > MAX_PASTE {
            return Err(format!(
                "The paste is too large ({} KiB; at most {} KiB) - nothing was sent.",
                text.len() / 1024,
                MAX_PASTE / 1024
            ));
        }
        if text.is_empty() {
            return Ok(());
        }
        if is_multiline(text) {
            self.paste_ask = Some(text.to_owned());
        } else {
            self.paste_now(text);
        }
        Ok(())
    }

    /// Sends a paste without asking.
    pub fn paste_now(&mut self, text: &str) {
        let b = input::encode_paste(text, self.term.modes().bracketed_paste);
        self.send(b);
    }

    /// The command on the prompt's line (for the history): what follows
    /// the prompt's `$ ` or `# `, or the whole line.
    pub fn command_line(&self) -> Option<String> {
        if self.term.modes().alt_screen {
            return None;
        }
        command_of(&self.term.cursor_line_text())
    }

    pub fn label(&self) -> String {
        let t = self.term.title();
        if t.is_empty() {
            self.kind.label()
        } else {
            format!("{} · {}", self.kind.label(), t)
        }
    }

    pub fn is_root(&self) -> bool {
        self.kind == ShellKind::Root || self.root_prompt
    }
}

/// Whether a paste is more than one line (a line break inside it, or
/// one at its end: it would run).
pub fn is_multiline(text: &str) -> bool {
    text.contains('\n') || text.contains('\r')
}

/// The lines a paste's question shows, and how many more there are.
pub fn paste_preview(text: &str) -> (Vec<String>, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let shown = lines
        .iter()
        .take(PASTE_SHOWN)
        .map(|l| buddy_adb::text::clean_line(l, 200))
        .collect();
    (shown, lines.len().saturating_sub(PASTE_SHOWN))
}

/// A prompt line of root: it ends in `#` (and a space), as mksh's and
/// bash's do for uid 0.
pub fn root_prompt(line: &str) -> bool {
    let t = line.trim_end();
    t.ends_with('#') && t.len() > 1
}

/// The command after the prompt on `line`.
pub fn command_of(line: &str) -> Option<String> {
    let at = [line.find("$ "), line.find("# ")]
        .into_iter()
        .flatten()
        .min()
        .map(|i| i + 2)
        .unwrap_or(0);
    let c = line.get(at..).unwrap_or("").trim();
    (!c.is_empty() && c.len() <= crate::term_session::MAX_COMMAND).then(|| c.to_owned())
}

/// A path typed into the shell: POSIX single quoting; None for a name
/// with a control character (a line break would run what follows).
pub fn quoted_path(p: &[u8]) -> Option<String> {
    if p.iter().any(|&b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let q = buddy_adb::shell::quote(p); // gui-ok: POSIX quoting of bytes, no I/O
    String::from_utf8(q).ok()
}

/// egui's key as the terminal's (the named keys; letters and signs with
/// Ctrl or Alt).
pub fn term_key(k: egui::Key, shift: bool) -> Option<TKey> {
    use egui::Key as E;
    Some(match k {
        E::Enter => TKey::Enter,
        E::Tab => TKey::Tab,
        E::Backspace => TKey::Backspace,
        E::Escape => TKey::Escape,
        E::ArrowUp => TKey::Up,
        E::ArrowDown => TKey::Down,
        E::ArrowLeft => TKey::Left,
        E::ArrowRight => TKey::Right,
        E::Home => TKey::Home,
        E::End => TKey::End,
        E::PageUp => TKey::PageUp,
        E::PageDown => TKey::PageDown,
        E::Insert => TKey::Insert,
        E::Delete => TKey::Delete,
        E::F1 => TKey::F(1),
        E::F2 => TKey::F(2),
        E::F3 => TKey::F(3),
        E::F4 => TKey::F(4),
        E::F5 => TKey::F(5),
        E::F6 => TKey::F(6),
        E::F7 => TKey::F(7),
        E::F8 => TKey::F(8),
        E::F9 => TKey::F(9),
        E::F10 => TKey::F(10),
        E::F11 => TKey::F(11),
        E::F12 => TKey::F(12),
        E::Space => TKey::Char(' '),
        E::OpenBracket => TKey::Char('['),
        E::CloseBracket => TKey::Char(']'),
        E::Backslash => TKey::Char('\\'),
        E::Slash => TKey::Char('/'),
        E::Minus => TKey::Char(if shift { '_' } else { '-' }),
        E::Questionmark => TKey::Char('?'),
        E::Period => TKey::Char('.'),
        E::Comma => TKey::Char(','),
        E::Semicolon => TKey::Char(';'),
        E::Quote => TKey::Char('\''),
        E::Backtick => TKey::Char('`'),
        E::Equals => TKey::Char('='),
        _ => {
            let name = k.name();
            let mut cs = name.chars();
            match (cs.next(), cs.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => TKey::Char(if shift {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }),
                (Some(c), None) if c.is_ascii_digit() => TKey::Char(c),
                _ => return None,
            }
        }
    })
}

/// Whether a key with these modifiers is a named key sent as it is (not
/// text: egui gives typed text as Text events).
pub fn is_named(k: &TKey) -> bool {
    !matches!(k, TKey::Char(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_and_commands() {
        assert!(root_prompt("fake:/ # "));
        assert!(root_prompt("root@phone:/ #"));
        assert!(!root_prompt("fake:/ $ "));
        assert!(!root_prompt("#"));
        assert!(!root_prompt(""));
        assert_eq!(command_of("fake:/ $ ls -l").as_deref(), Some("ls -l"));
        assert_eq!(command_of("fake:/ # id").as_deref(), Some("id"));
        assert_eq!(command_of("fake:/ $ "), None);
        assert_eq!(
            command_of("no prompt here").as_deref(),
            Some("no prompt here")
        );
    }

    #[test]
    fn paths_typed_quoted() {
        assert_eq!(
            quoted_path(b"/sdcard/Download/a b.txt").unwrap(),
            "'/sdcard/Download/a b.txt'"
        );
        assert_eq!(quoted_path(b"/x/it's").unwrap(), "'/x/it'\\''s'");
        assert_eq!(quoted_path(b"/x/a\nb"), None);
    }

    #[test]
    fn multiline_pastes() {
        assert!(!is_multiline("ls -l"));
        assert!(is_multiline("ls\n"));
        assert!(is_multiline("a\rb"));
        let text: String = (0..20).map(|i| format!("line {i}\n")).collect();
        let (shown, more) = paste_preview(&text);
        assert_eq!(shown.len(), PASTE_SHOWN);
        assert_eq!(more, 8);
    }

    #[test]
    fn egui_keys() {
        assert_eq!(term_key(egui::Key::C, false), Some(TKey::Char('c')));
        assert_eq!(term_key(egui::Key::C, true), Some(TKey::Char('C')));
        assert_eq!(term_key(egui::Key::F5, false), Some(TKey::F(5)));
        assert_eq!(term_key(egui::Key::Num4, false), Some(TKey::Char('4')));
        assert_eq!(term_key(egui::Key::ArrowUp, false), Some(TKey::Up));
    }
}
