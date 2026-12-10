//! The terminal widget: draws a tab's emulator - only the rows on screen,
//! each row's galleys kept until the row changes (its generation) - and
//! turns keys, text, pastes, the mouse and the wheel into what the phone's
//! program reads (docs/SHELL.md, sections 3.3 - 3.5 and 3.13).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use buddy_term::input::{self, Key as TKey, Mods, MouseAction, MouseButton};
use buddy_term::{CursorStyle, Match, MouseMode, Point, Row, SelKind, Term};
use egui::{Event, FontId, Galley, Pos2, Rect, Sense, Stroke, Ui, Vec2};

use crate::theme::Colour;

use super::scheme::Scheme;
use super::tab::{Display, TermTab, is_named, term_key};

/// The scrollbar's width.
const BAR: f32 = 9.0;
/// Clicks this close (seconds) count together (word, line).
const MULTI_CLICK: f64 = 0.4;

/// A row laid out: its grounds and its text pieces.
struct Laid {
    row_gen: u64,
    key: u64,
    /// (first col, end col, colour)
    grounds: Vec<(u16, u16, Colour)>,
    /// (x from the row's left, galley)
    texts: Vec<(f32, Arc<Galley>)>,
    seen: u64,
}

/// The galleys of the rows shown, by line id.
#[derive(Default)]
pub struct RowCache {
    rows: HashMap<u64, Laid>,
    /// Characters that fit one cell of the font (drawn with their row).
    narrow: HashMap<char, bool>,
    narrow_key: u64,
    frame: u64,
    /// Rows laid out again in the last frame (tests: only dirty ones).
    pub laid_last: usize,
}

/// The font's cell.
#[derive(Clone, Debug)]
pub struct Metrics {
    pub font: FontId,
    pub cell_w: f32,
    pub row_h: f32,
}

pub fn font_of(d: &Display) -> FontId {
    let family = if d.font == "hack" {
        egui::FontFamily::Name(crate::fonts::TERM_HACK.into())
    } else {
        egui::FontFamily::Monospace
    };
    FontId::new(d.size, family)
}

pub fn metrics(ui: &Ui, d: &Display) -> Metrics {
    let font = font_of(d);
    let (cell_w, row_h) = ui
        .ctx()
        .fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
    Metrics {
        font,
        cell_w: cell_w.max(1.0),
        row_h: row_h.max(1.0),
    }
}

/// The rows and columns that fit `size`.
pub fn grid_of(size: Vec2, m: &Metrics) -> (u16, u16) {
    let rows = ((size.y - 4.0) / m.row_h).floor().clamp(2.0, 500.0) as u16;
    let cols = ((size.x - BAR - 6.0) / m.cell_w)
        .floor()
        .clamp(10.0, 1000.0) as u16;
    (rows, cols)
}

/// What the view tells its pane.
#[derive(Default)]
pub struct ViewOut {
    /// A command line entered (Enter on the prompt's line): for the history.
    pub entered: Option<String>,
    pub focused: bool,
    /// A notice (a paste refused).
    pub notice: Option<String>,
    /// The view's rect (where files are dropped).
    pub rect: Option<Rect>,
}

fn style_key(d: &Display, s: &Scheme, cols: u16, reverse: bool) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    d.font.hash(&mut h);
    d.size.to_bits().hash(&mut h);
    cols.hash(&mut h);
    reverse.hash(&mut h);
    for c in s.ansi.iter().chain([&s.fg, &s.bg]) {
        c.to_array().hash(&mut h);
    }
    h.finish()
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Colour,
    italic: bool,
    underline: bool,
    strike: bool,
}

/// A run of cells drawn as one galley.
#[derive(Default)]
struct Run {
    start: u16,
    len: u16,
    text: String,
    style: Option<Style>,
}

impl Run {
    fn flush(&mut self, ui: &Ui, m: &Metrics, texts: &mut Vec<(f32, Arc<Galley>)>) {
        let t = self.text.trim_end();
        if let Some(st) = self.style
            && !t.trim_start().is_empty()
        {
            texts.push((self.start as f32 * m.cell_w, layout(ui, t, &m.font, st)));
        }
        self.text.clear();
        self.len = 0;
        self.style = None;
    }
}

type Grounds = Vec<(u16, u16, Colour)>;
type Texts = Vec<(f32, Arc<Galley>)>;

/// Lays one row out: runs of one style whose characters fit the cell grid
/// go as one galley; any other character on its own, centred on its cells.
fn lay_row(
    ui: &Ui,
    row: Option<&Row>,
    cols: u16,
    m: &Metrics,
    scheme: &Scheme,
    reverse: bool,
    narrow: &mut HashMap<char, bool>,
) -> (Grounds, Texts) {
    use buddy_term::Attrs;
    let mut grounds: Grounds = Vec::new();
    let mut texts: Texts = Vec::new();
    let screen_bg = if reverse { scheme.fg } else { scheme.bg };
    let mut run = Run::default();
    let mut one = String::new();
    let cells: &[buddy_term::Cell] = row.map(|r| r.cells()).unwrap_or(&[]);
    let mut col = 0u16;
    while col < cols {
        let cell = cells.get(col as usize).copied().unwrap_or_default();
        if cell.width == 0 {
            col += 1;
            continue;
        }
        let w = cell.width.max(1) as u16;
        let (fg, bg) = scheme.cell(&cell, reverse);
        if bg != screen_bg {
            match grounds.last_mut() {
                Some(g) if g.1 == col && g.2 == bg => g.1 = col + w,
                _ => grounds.push((col, col + w, bg)),
            }
        }
        let st = Style {
            fg,
            italic: cell.attrs.contains(Attrs::ITALIC),
            underline: cell.attrs.contains(Attrs::UNDERLINE)
                || cell.attrs.contains(Attrs::DOUBLE_UNDERLINE),
            strike: cell.attrs.contains(Attrs::STRIKE),
        };
        one.clear();
        if let Some(r) = row {
            r.push_cell_text(col as usize, &mut one);
        }
        if one.is_empty() {
            one.push(' ');
        }
        let mut chars = one.chars();
        let first = chars.next().unwrap_or(' ');
        let simple = chars.next().is_none()
            && w == 1
            && (first == ' '
                || first.is_ascii_graphic()
                || *narrow.entry(first).or_insert_with(|| {
                    let gw = ui.ctx().fonts_mut(|f| f.glyph_width(&m.font, first));
                    (gw - m.cell_w).abs() < 0.5
                }));
        // (a blank with no line drawn through or under it has no style)
        let blank = first == ' ' && !st.underline && !st.strike;
        if simple {
            let joins = run.len > 0
                && run.start + run.len == col
                && (blank || run.style.is_none() || run.style == Some(st));
            if !joins && run.len > 0 {
                run.flush(ui, m, &mut texts);
            }
            if run.len == 0 {
                run.start = col;
            }
            run.text.push(first);
            run.len += 1;
            if !blank && run.style.is_none() {
                run.style = Some(st);
            }
        } else {
            run.flush(ui, m, &mut texts);
            let g = layout(ui, &one, &m.font, st);
            let x = col as f32 * m.cell_w + ((w as f32 * m.cell_w) - g.size().x) / 2.0;
            texts.push((x, g));
        }
        col += w;
    }
    run.flush(ui, m, &mut texts);
    (grounds, texts)
}

fn layout(ui: &Ui, text: &str, font: &FontId, st: Style) -> Arc<Galley> {
    let mut fmt = egui::TextFormat::simple(font.clone(), st.fg);
    fmt.italics = st.italic;
    if st.underline {
        fmt.underline = Stroke::new(1.0, st.fg);
    }
    if st.strike {
        fmt.strikethrough = Stroke::new(1.0, st.fg);
    }
    let job = egui::text::LayoutJob::single_section(text.to_owned(), fmt);
    ui.ctx().fonts_mut(|f| f.layout_job(job))
}

/// The cell under `pos` (clamped to the grid): (line id, col).
fn cell_at(term: &Term, origin: Pos2, m: &Metrics, pos: Pos2) -> (u64, u16, u16) {
    let col = ((pos.x - origin.x) / m.cell_w)
        .floor()
        .clamp(0.0, term.cols().saturating_sub(1) as f32) as u16;
    let row = ((pos.y - origin.y) / m.row_h)
        .floor()
        .clamp(0.0, term.rows().saturating_sub(1) as f32) as u16;
    (term.view_top() + row as u64, row, col)
}

fn mods_of(m: egui::Modifiers) -> Mods {
    Mods {
        shift: m.shift,
        alt: m.alt,
        ctrl: m.ctrl,
    }
}

fn button_of(b: egui::PointerButton) -> Option<MouseButton> {
    match b {
        egui::PointerButton::Primary => Some(MouseButton::Left),
        egui::PointerButton::Middle => Some(MouseButton::Middle),
        egui::PointerButton::Secondary => Some(MouseButton::Right),
        _ => None,
    }
}

/// Shows `tab` in `rect`.
/// The settings the view's keys follow.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyOpts {
    /// Ctrl+V sends ^V (Ctrl+Shift+V and Shift+Insert paste).
    pub ctrl_v_literal: bool,
    /// macOS: Option is Meta.
    pub option_meta: bool,
}

/// The most lines of a selection copied at once; a larger one is copied
/// over several frames ([`step_copy`]).
pub const COPY_AT_ONCE: u64 = 2000;
/// The most text a copy takes (the rest is said, not copied).
pub const MAX_COPY: usize = 32 << 20;

/// Copies the selection: at once when small, else over the next frames.
pub fn copy_selection(ui: &Ui, tab: &mut TermTab) {
    let Some((s, _, _)) = tab.term.selection() else {
        return;
    };
    if tab.term.selection_lines() <= COPY_AT_ONCE {
        if let Some(t) = tab.term.selection_text() {
            ui.ctx().copy_text(t);
        }
    } else {
        tab.copy_job = Some(super::tab::CopyJob {
            next: s.line,
            text: String::new(),
        });
    }
}

/// A large copy's next part, until `deadline`: true when done (copied).
pub fn step_copy(ui: &Ui, tab: &mut TermTab, deadline: std::time::Instant) -> Option<String> {
    let cap = tab.copy_cap;
    let job = tab.copy_job.as_mut()?;
    loop {
        // (the selection went while it was copied - its first lines left
        // the scrollback: what was read is copied, and said - review N6)
        if tab.term.selection().is_none() {
            let job = tab.copy_job.take()?;
            ui.ctx().copy_text(job.text);
            return Some(
                "The selection went while it was copied (its first lines left the scrollback): what was read so far is copied."
                    .into(),
            );
        }
        let next = tab.term.selection_text_part(job.next, 200, &mut job.text);
        match next {
            Some(n) if job.text.len() < cap => {
                job.next = n;
                if std::time::Instant::now() >= deadline {
                    ui.ctx().request_repaint();
                    return None;
                }
            }
            _ => {
                let cut = next.is_some();
                let mut job = tab.copy_job.take()?;
                if cut {
                    let mut at = cap.min(job.text.len());
                    while !job.text.is_char_boundary(at) {
                        at -= 1;
                    }
                    job.text.truncate(at);
                }
                ui.ctx().copy_text(job.text);
                return Some(if cut {
                    format!(
                        "Copied the first {} KiB of the selection (the most a copy takes).",
                        cap >> 10
                    )
                } else {
                    String::new()
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    rect: Rect,
    tab: &mut TermTab,
    disp: &Display,
    scheme: &Scheme,
    label: &str,
    focus: bool,
    opts: KeyOpts,
) -> ViewOut {
    let mut out = ViewOut {
        rect: Some(rect),
        ..Default::default()
    };
    let m = metrics(ui, disp);
    let id = egui::Id::unique(("buddy-term", tab.id));
    let text_rect = Rect::from_min_max(
        rect.min + Vec2::new(3.0, 2.0),
        Pos2::new(rect.max.x - BAR - 3.0, rect.max.y - 2.0),
    );
    // the grid fits the view: a new size is the emulator's and the phone's
    let (rows, cols) = grid_of(rect.size(), &m);
    if (rows, cols) != (tab.term.rows(), tab.term.cols()) {
        tab.term.resize(rows, cols);
    }
    if tab.sent_size != (rows, cols)
        && let Some(h) = &tab.handle
    {
        h.resize(
            rows,
            cols,
            (cols as f32 * m.cell_w) as u16,
            (rows as f32 * m.row_h) as u16,
        );
        tab.sent_size = (rows, cols);
    }
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    if focus || resp.clicked() || resp.drag_started() {
        resp.request_focus();
    }
    let focused = resp.has_focus();
    out.focused = focused;
    if focused {
        // (Tab, the arrows and Esc are the phone's while it has the focus)
        crate::ui::keys_lock::keep_keys(ui, id);
    }
    if focused != tab.had_focus {
        // (a focus report does not move the view: not typing)
        if let (Some(b), Some(h)) = (input::encode_focus(focused, tab.term.modes()), &tab.handle) {
            h.input(b);
        }
        tab.had_focus = focused;
    }
    let origin = text_rect.min;
    tab.origin = origin;
    tab.cell = Vec2::new(m.cell_w, m.row_h);
    events(
        ui, tab, &resp, focused, origin, text_rect, &m, &mut out, opts,
    );
    // a large copy goes on (a few ms a frame)
    if tab.copy_job.is_some()
        && let Some(note) = step_copy(
            ui,
            tab,
            std::time::Instant::now() + std::time::Duration::from_millis(3),
        )
        && !note.is_empty()
    {
        out.notice = Some(note);
    }
    paint(ui, rect, text_rect, tab, disp, scheme, &m, focused);
    scrollbar(ui, rect, id, tab, &m);
    // the screen's text for screen readers (accesskit), once per change
    // (the rows shown only, made once per change - never the scrollback
    // or a selection of it: review H2)
    if tab.a11y.0 != tab.term.r#gen() {
        tab.a11y = (tab.term.r#gen(), tab.term.screen_text());
    }
    let text = tab.a11y.1.clone();
    let name = format!("Terminal: {label}");
    resp.widget_info(|| {
        let mut wi = egui::WidgetInfo::new(egui::Role::Terminal);
        wi.label = Some(name.clone());
        wi.current_text_value = Some(text.clone());
        wi
    });
    if focused {
        let (crow, ccol) = tab.term.cursor();
        let at = origin + Vec2::new(ccol as f32 * m.cell_w, crow as f32 * m.row_h);
        ui.ctx().output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Terminal,
                rect,
                cursor_rect: Rect::from_min_size(at, Vec2::new(m.cell_w, m.row_h)),
                should_interrupt_composition: false,
            })
        });
    }
    // the context menu (the mouse not taken by the program)
    if tab.term.modes().mouse == MouseMode::Off || ui.input(|i| i.modifiers.shift) {
        resp.context_menu(|ui| menu(ui, tab));
    }
    out
}

/// The right-click menu.
fn menu(ui: &mut Ui, tab: &mut TermTab) {
    if ui
        .add_enabled(tab.term.selection().is_some(), egui::Button::new("Copy"))
        .clicked()
    {
        copy_selection(ui, tab);
        ui.close();
    }
    if ui.button("Paste").clicked() {
        tab.paste_requested = true;
        tab.paste_asked_at = ui.ctx().cumulative_pass_nr();
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        ui.close();
    }
    // keys the window or the platform keep for themselves (review L2)
    ui.menu_button("Send key", |ui| {
        for (name, b) in [
            ("Ctrl+V (^V: literal next)", 0x16u8),
            ("Ctrl+C (^C)", 0x03),
            ("Ctrl+Z (^Z)", 0x1a),
            ("Ctrl+\\ (^\\: quit)", 0x1c),
            ("Ctrl+Q (^Q)", 0x11),
            ("Ctrl+S (^S)", 0x13),
            ("Esc", 0x1b),
        ] {
            if ui.button(name).clicked() {
                tab.send(vec![b]);
                ui.close();
            }
        }
    });
    if ui.button("Select all").clicked() {
        tab.term.select_all();
        ui.close();
    }
    if ui.button("Search…").clicked() {
        tab.search.open = true;
        tab.search.focus = true;
        ui.close();
    }
    ui.separator();
    if ui.button("Clear the scrollback").clicked() {
        tab.term.advance(b"\x1b[3J");
        ui.close();
    }
    if ui.button("Reset the terminal").clicked() {
        tab.term.reset();
        ui.close();
    }
}

#[allow(clippy::too_many_arguments)]
fn events(
    ui: &mut Ui,
    tab: &mut TermTab,
    resp: &egui::Response,
    focused: bool,
    origin: Pos2,
    text_rect: Rect,
    m: &Metrics,
    out: &mut ViewOut,
    opts: KeyOpts,
) {
    let mac = cfg!(target_os = "macos");
    // Alt is Meta off macOS, and on macOS with "Option as Meta"
    let meta = !mac || opts.option_meta;
    let events = ui.input(|i| i.events.clone());
    let now = ui.input(|i| i.time);
    let hovered = resp.hovered() || resp.contains_pointer();
    let frame = ui.ctx().cumulative_pass_nr();
    // (an Alt key's text is let go when it did not come within 2 frames)
    if tab.skip_text.as_ref().is_some_and(|(_, f)| frame > f + 2) {
        tab.skip_text = None;
    }
    // (a paste asked of egui that brought nothing - an empty clipboard -
    // leaves no flag behind: review N4)
    if (tab.paste_requested || tab.force_ask) && frame > tab.paste_asked_at + 6 {
        tab.paste_requested = false;
        tab.force_ask = false;
    }
    for ev in events {
        match ev {
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if focused => {
                let (ctrl, shift, alt) = (modifiers.ctrl, modifiers.shift, modifiers.alt);
                // the terminal's own keys
                if ctrl && shift && !alt {
                    match key {
                        egui::Key::C => {
                            copy_selection(ui, tab);
                            continue;
                        }
                        egui::Key::V => {
                            tab.paste_requested = true;
                            tab.paste_asked_at = ui.ctx().cumulative_pass_nr();
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                            continue;
                        }
                        egui::Key::F => {
                            tab.search.open = true;
                            tab.search.focus = true;
                            continue;
                        }
                        _ => {}
                    }
                }
                if shift && !ctrl && !alt && !tab.term.modes().alt_screen {
                    let page = tab.term.rows().saturating_sub(1).max(1) as isize;
                    match key {
                        egui::Key::PageUp => {
                            tab.term.scroll_view(page);
                            continue;
                        }
                        egui::Key::PageDown => {
                            tab.term.scroll_view(-page);
                            continue;
                        }
                        egui::Key::Home => {
                            tab.term.scroll_view_to_top();
                            continue;
                        }
                        egui::Key::End => {
                            tab.term.scroll_view_to_bottom();
                            continue;
                        }
                        _ => {}
                    }
                }
                // (⌘ on macOS is the window's: Copy and Paste come as
                // their events)
                if mac && modifiers.mac_cmd {
                    continue;
                }
                // Shift+Insert pastes everywhere (egui-winit makes it a
                // Paste on Windows only)
                if shift && !ctrl && !alt && key == egui::Key::Insert {
                    tab.paste_requested = true;
                    tab.paste_asked_at = ui.ctx().cumulative_pass_nr();
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                    continue;
                }
                let Some(tk) = term_key(key, shift) else {
                    continue;
                };
                // Ctrl+Alt: Meta+Ctrl, at once on every platform (a real
                // AltGr comes from winit without Ctrl and Alt, as text -
                // review N4)
                if ctrl && alt && meta && !is_named(&tk) {
                    tab.key(
                        tk,
                        Mods {
                            ctrl: true,
                            alt: true,
                            shift: false,
                        },
                    );
                    continue;
                }
                if is_named(&tk) {
                    if tk == TKey::Enter && !ctrl && !alt {
                        // (the history: only a line the user typed or recalled
                        // something on - review L4: never one the phone drew
                        // alone)
                        if tab.line_touched
                            && let Some(c) = tab.command_line()
                        {
                            out.entered = Some(c);
                        }
                        // (the root state: the line as the screen shows it)
                        tab.enter_line();
                    }
                    let mods = Mods {
                        alt: modifiers.alt && meta,
                        ..mods_of(modifiers)
                    };
                    tab.key(tk, mods);
                } else if ctrl {
                    tab.key(
                        tk,
                        Mods {
                            ctrl: true,
                            alt,
                            shift: false,
                        },
                    );
                } else if alt && meta {
                    // Alt as Meta: ESC and the character; its Text event
                    // is not typed again - on macOS whatever it is (the
                    // Option layer's character: review N3)
                    if let TKey::Char(c) = tk {
                        let what = if mac { None } else { Some(c.to_string()) };
                        tab.skip_text = Some((what, frame));
                    }
                    tab.key(
                        tk,
                        Mods {
                            alt: true,
                            ..Default::default()
                        },
                    );
                }
            }
            Event::Text(t) if focused => {
                if tab
                    .skip_text
                    .as_ref()
                    .is_some_and(|(s, _)| s.as_ref().is_none_or(|s| *s == t))
                {
                    tab.skip_text = None;
                    continue;
                }
                let clean: String = t.chars().filter(|c| !c.is_control()).collect();
                tab.type_text(&clean);
            }
            Event::Ime(egui::ImeEvent::Commit(t)) if focused => {
                let clean: String = t.chars().filter(|c| !c.is_control()).collect();
                tab.type_text(&clean);
            }
            Event::Paste(t) if focused => {
                let requested = std::mem::take(&mut tab.paste_requested);
                let ctrl_v = ui.input(|i| i.modifiers.ctrl && !i.modifiers.shift);
                if opts.ctrl_v_literal && !requested && ctrl_v && !mac {
                    // (the setting: Ctrl+V is ^V, quoted insert)
                    tab.send(vec![0x16]);
                    tab.ctrl_v_done = true;
                } else if let Err(e) = tab.paste(&t) {
                    out.notice = Some(e);
                }
            }
            // (an empty or picture clipboard: egui-winit gives no Paste for
            // Ctrl+V, only the V key's release - the setting's ^V is sent
            // then; review N4)
            // (only the plain Ctrl+V key: eframe answers every paste it was
            // asked for - Shift+Insert, Ctrl+Shift+V, the menu, the middle
            // click - with PasteImage when the clipboard holds a picture
            // only; those never send ^V - review L-3)
            Event::PasteImage(_) if focused => {
                let requested = std::mem::take(&mut tab.paste_requested);
                tab.force_ask = false;
                let ctrl_v = ui.input(|i| i.modifiers.ctrl && !i.modifiers.shift);
                if opts.ctrl_v_literal && !mac && !requested && ctrl_v {
                    tab.send(vec![0x16]);
                    tab.ctrl_v_done = true;
                }
            }
            Event::Key {
                key: egui::Key::V,
                pressed: false,
                modifiers,
                ..
            } if focused && opts.ctrl_v_literal && !mac => {
                if modifiers.ctrl && !modifiers.shift && !std::mem::take(&mut tab.ctrl_v_done) {
                    tab.send(vec![0x16]);
                }
                tab.ctrl_v_done = false;
            }
            Event::Copy if focused => {
                // (the platforms' own conventions - review L-6, SHELL.md
                // 3.3: macOS's Copy is Cmd+C; Windows follows Windows
                // Terminal - with a selection Ctrl+C, and Ctrl+Insert which
                // egui makes the same Copy, copies it; Linux follows its
                // terminals - Ctrl+C is always the interrupt, Ctrl+Shift+C
                // copies)
                if mac {
                    copy_selection(ui, tab);
                } else if cfg!(windows) && tab.term.selection().is_some() {
                    copy_selection(ui, tab);
                    tab.term.select_clear();
                } else {
                    // (Ctrl+C: the program's interrupt, as in every terminal)
                    tab.type_text_raw(&[0x03]);
                }
            }
            Event::Cut if focused && !mac => {
                // (Windows: Shift+Delete is a Cut too)
                if ui.input(|i| i.modifiers.shift) {
                    tab.key(
                        TKey::Delete,
                        Mods {
                            shift: true,
                            ..Default::default()
                        },
                    );
                } else {
                    tab.send(vec![0x18]);
                }
            }
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            } => {
                let inside = text_rect.contains(pos);
                if !inside && pressed {
                    continue;
                }
                let report = tab.term.modes().mouse != MouseMode::Off && !modifiers.shift;
                let (line, row, col) = cell_at(&tab.term, origin, m, pos);
                if report {
                    let Some(b) = button_of(button) else {
                        continue;
                    };
                    if !pressed && tab.mouse_held.is_none() {
                        continue;
                    }
                    let act = if pressed {
                        MouseAction::Press
                    } else {
                        MouseAction::Release
                    };
                    tab.mouse_held = pressed.then_some(b);
                    tab.mouse_cell = Some((row, col));
                    if let Some(bytes) =
                        input::encode_mouse(b, act, col, row, mods_of(modifiers), tab.term.modes())
                    {
                        tab.send(bytes);
                    }
                    continue;
                }
                match (button, pressed) {
                    (egui::PointerButton::Primary, true) => {
                        let count = match tab.clicks {
                            Some((t, at, n)) if now - t < MULTI_CLICK && at == (line, col) => {
                                (n % 3) + 1
                            }
                            _ => 1,
                        };
                        tab.clicks = Some((now, (line, col), count));
                        let kind = match count {
                            2 => SelKind::Word,
                            3 => SelKind::Line,
                            _ => SelKind::Simple,
                        };
                        if count == 1 && !modifiers.shift {
                            tab.term.select_clear();
                        }
                        tab.term.select_start(Point { line, col }, kind);
                        tab.selecting = true;
                    }
                    (egui::PointerButton::Primary, false) => {
                        if tab.selecting {
                            tab.selecting = false;
                            // (a plain click selects nothing)
                            if let Some((a, b, SelKind::Simple)) = tab.term.selection()
                                && a == b
                            {
                                tab.term.select_clear();
                            }
                        }
                    }
                    (egui::PointerButton::Middle, true) => {
                        // (a middle click's paste always asks: the button
                        // is Back elsewhere in the window - review L5)
                        tab.force_ask = true;
                        tab.paste_requested = true;
                        tab.paste_asked_at = ui.ctx().cumulative_pass_nr();
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                    }
                    _ => {}
                }
            }
            Event::PointerMoved(pos) => {
                let report = tab.term.modes().mouse;
                let shift = ui.input(|i| i.modifiers.shift);
                if report != MouseMode::Off && !shift {
                    if !text_rect.contains(pos) && tab.mouse_held.is_none() {
                        continue;
                    }
                    let (_, row, col) = cell_at(&tab.term, origin, m, pos);
                    if tab.mouse_cell == Some((row, col)) {
                        continue;
                    }
                    tab.mouse_cell = Some((row, col));
                    let b = tab.mouse_held.unwrap_or(MouseButton::None);
                    if let Some(bytes) = input::encode_mouse(
                        b,
                        MouseAction::Motion,
                        col,
                        row,
                        mods_of(ui.input(|i| i.modifiers)),
                        tab.term.modes(),
                    ) {
                        tab.send(bytes);
                    }
                } else if tab.selecting {
                    // (dragged above or below: the view scrolls along)
                    if pos.y < text_rect.top() {
                        tab.term.scroll_view(1);
                    } else if pos.y > text_rect.bottom() {
                        tab.term.scroll_view(-1);
                    }
                    let (line, _, col) = cell_at(&tab.term, origin, m, pos);
                    tab.term.select_update(Point { line, col });
                }
            }
            Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } if hovered => {
                let lines = match unit {
                    egui::MouseWheelUnit::Point => delta.y / m.row_h,
                    egui::MouseWheelUnit::Line => delta.y * 3.0,
                    egui::MouseWheelUnit::Page => delta.y * tab.term.rows() as f32,
                };
                tab.wheel += lines;
                let whole = tab.wheel.trunc();
                tab.wheel -= whole;
                let n = (whole as i32).clamp(-30, 30);
                if n == 0 {
                    continue;
                }
                let modes = tab.term.modes().clone();
                if modes.mouse != MouseMode::Off && !modifiers.shift {
                    let pos = ui.input(|i| i.pointer.hover_pos()).unwrap_or(origin);
                    let (_, row, col) = cell_at(&tab.term, origin, m, pos);
                    let b = if n > 0 {
                        MouseButton::WheelUp
                    } else {
                        MouseButton::WheelDown
                    };
                    for _ in 0..n.unsigned_abs().min(10) {
                        if let Some(bytes) = input::encode_mouse(
                            b,
                            MouseAction::Press,
                            col,
                            row,
                            mods_of(modifiers),
                            &modes,
                        ) {
                            tab.send(bytes);
                        }
                    }
                } else if let Some(bytes) = input::encode_alt_scroll(n, &modes) {
                    // (the alternate screen: the wheel is the arrows -
                    // less, vi, man scroll)
                    tab.send(bytes);
                } else {
                    tab.term.scroll_view(n as isize);
                }
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint(
    ui: &mut Ui,
    rect: Rect,
    text_rect: Rect,
    tab: &mut TermTab,
    disp: &Display,
    scheme: &Scheme,
    m: &Metrics,
    focused: bool,
) {
    let painter = ui.painter_at(rect);
    let reverse = tab.term.modes().reverse_video;
    let ground = if reverse { scheme.fg } else { scheme.bg };
    painter.rect_filled(rect, 0.0, ground);
    let origin = text_rect.min;
    let rows = tab.term.rows();
    let cols = tab.term.cols();
    let top = tab.term.view_top();
    let key = style_key(disp, scheme, cols, reverse);
    let cache = &mut tab.cache;
    if cache.narrow_key != key {
        cache.narrow.clear();
        cache.narrow_key = key;
    }
    cache.frame += 1;
    cache.laid_last = 0;
    let frame = cache.frame;
    // the search's matches on the rows shown
    // the search's matches on the rows shown: worked out once per query,
    // view and change of the screen (review H2)
    // (borrowed, never copied a frame - review N6)
    if tab.search.open && !tab.search.query.is_empty() {
        let k = (
            tab.search.query.clone(),
            tab.search.case,
            top,
            rows,
            tab.term.r#gen(),
        );
        if tab.search.shown.as_ref().is_none_or(|(kk, _)| *kk != k) {
            let ms =
                tab.term
                    .matches_in(&tab.search.query, tab.search.case, top..top + rows as u64);
            tab.search.shown = Some((k, ms));
        }
    } else {
        tab.search.shown = None;
    }
    let shown = tab.search.shown.take();
    let found: &[Match] = shown.as_ref().map_or(&[], |(_, v)| v.as_slice());
    let sel = tab.term.selection();
    for r in 0..rows {
        let line = top + r as u64;
        let row = tab.term.line(line);
        let row_gen = row.map(|x| x.r#gen()).unwrap_or(0);
        let fresh = cache
            .rows
            .get(&line)
            .is_some_and(|l| l.row_gen == row_gen && l.key == key);
        if !fresh {
            let (grounds, texts) = lay_row(ui, row, cols, m, scheme, reverse, &mut cache.narrow);
            cache.rows.insert(
                line,
                Laid {
                    row_gen,
                    key,
                    grounds,
                    texts,
                    seen: frame,
                },
            );
            cache.laid_last += 1;
        }
        let laid = cache.rows.get_mut(&line).expect("just laid");
        laid.seen = frame;
        let y = origin.y + r as f32 * m.row_h;
        let span = |a: u16, b: u16| {
            Rect::from_min_max(
                Pos2::new(origin.x + a as f32 * m.cell_w, y),
                Pos2::new(origin.x + b as f32 * m.cell_w, y + m.row_h),
            )
        };
        for &(a, b, c) in &laid.grounds {
            painter.rect_filled(span(a, b), 0.0, c);
        }
        for f in found {
            if f.start.line <= line && line <= f.end.line {
                let a = if f.start.line == line { f.start.col } else { 0 };
                let b = if f.end.line == line {
                    f.end.col + 1
                } else {
                    cols
                };
                let now = tab.search.current == Some(*f);
                painter.rect_filled(
                    span(a, b),
                    0.0,
                    if now { scheme.found_now } else { scheme.found },
                );
            }
        }
        if let Some((s, e, _)) = sel
            && s.line <= line
            && line <= e.line
        {
            let a = if s.line == line { s.col } else { 0 };
            let b = if e.line == line { e.col + 1 } else { cols };
            painter.rect_filled(span(a, b), 0.0, scheme.selection.gamma_multiply(0.85));
        }
        for (x, g) in &laid.texts {
            painter.galley(Pos2::new(origin.x + x, y), g.clone(), scheme.fg);
        }
    }
    // (rows no longer shown are let go)
    cache.rows.retain(|_, l| l.seen == frame);
    tab.search.shown = shown;
    // the cursor
    let modes = tab.term.modes();
    let (crow, ccol) = tab.term.cursor();
    let cursor_line = tab.term.screen_top() + crow as u64;
    if modes.cursor_visible && cursor_line >= top && cursor_line < top + rows as u64 {
        let r = (cursor_line - top) as f32;
        let at = Pos2::new(origin.x + ccol as f32 * m.cell_w, origin.y + r * m.row_h);
        let cell = Rect::from_min_size(at, Vec2::new(m.cell_w, m.row_h));
        let (style, blink) = if modes.cursor_style_set {
            (modes.cursor_style, modes.cursor_blink)
        } else {
            (
                match disp.cursor.as_str() {
                    "underline" => CursorStyle::Underline,
                    "bar" => CursorStyle::Bar,
                    _ => CursorStyle::Block,
                },
                disp.blink,
            )
        };
        let motion = !crate::theme::reduce_motion(ui.ctx());
        let t = ui.input(|i| i.time);
        let on = !(blink && focused && motion) || ((t * 1000.0) as u64 / 530).is_multiple_of(2);
        if blink && focused && motion {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(530));
        }
        if on || !focused {
            let c = scheme.cursor;
            if !focused {
                painter.rect_stroke(cell, 0.0, Stroke::new(1.0, c), egui::StrokeKind::Inside);
            } else {
                match style {
                    CursorStyle::Block => {
                        painter.rect_filled(cell, 0.0, c);
                        // the character under it, in the ground's colour
                        if let Some(row) = tab.term.line(cursor_line) {
                            let mut s = String::new();
                            row.push_cell_text(ccol as usize, &mut s);
                            if !s.trim().is_empty() {
                                let g = layout(
                                    ui,
                                    &s,
                                    &m.font,
                                    Style {
                                        fg: ground,
                                        italic: false,
                                        underline: false,
                                        strike: false,
                                    },
                                );
                                painter.galley(at, g, ground);
                            }
                        }
                    }
                    CursorStyle::Underline => {
                        painter.rect_filled(
                            Rect::from_min_max(
                                Pos2::new(cell.left(), cell.bottom() - 2.0),
                                cell.max,
                            ),
                            0.0,
                            c,
                        );
                    }
                    CursorStyle::Bar => {
                        painter.rect_filled(
                            Rect::from_min_max(
                                cell.min,
                                Pos2::new(cell.left() + 2.0, cell.bottom()),
                            ),
                            0.0,
                            c,
                        );
                    }
                }
            }
        }
    }
    let pal = crate::theme::palette(ui.ctx());
    // a recording: said on the terminal itself too (SHELL.md 11)
    if tab.recording.is_some() {
        painter.text(
            Pos2::new(rect.right() - BAR - 6.0, rect.top() + 4.0),
            egui::Align2::RIGHT_TOP,
            "● REC",
            FontId::proportional(12.0),
            pal.bad,
        );
    }
    // the bell: the edge flashes a moment (none with reduced motion)
    let t = ui.input(|i| i.time);
    if let Some(b) = tab.bell_at {
        let at = if b.is_nan() { t } else { b };
        tab.bell_at = Some(at);
        if t - at < 0.25 && !crate::theme::reduce_motion(ui.ctx()) {
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(3.0, pal.warn),
                egui::StrokeKind::Inside,
            );
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(80));
        } else if t - at >= 0.25 {
            tab.bell_at = None;
        }
    }
    // the keyboard focus, as everywhere in the window
    if focused {
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.5, crate::theme::palette(ui.ctx()).focus),
            egui::StrokeKind::Inside,
        );
    }
}

/// The scrollback's bar: where the view is; dragged, it scrolls.
fn scrollbar(ui: &mut Ui, rect: Rect, id: egui::Id, tab: &mut TermTab, m: &Metrics) {
    let back = tab.term.scrollback_len();
    if back == 0 || tab.term.modes().alt_screen {
        return;
    }
    let bar = Rect::from_min_max(Pos2::new(rect.max.x - BAR, rect.min.y), rect.max);
    let rows = tab.term.rows() as f32;
    let total = back as f32 + rows;
    let h = (bar.height() * rows / total).max(18.0).min(bar.height());
    let room = bar.height() - h;
    let off = tab.term.display_offset() as f32;
    let y = bar.top() + room * (1.0 - off / back as f32);
    let thumb = Rect::from_min_size(Pos2::new(bar.left() + 2.0, y), Vec2::new(BAR - 4.0, h));
    let pal = crate::theme::palette(ui.ctx());
    let r = ui.interact(bar, id.with("bar"), Sense::drag());
    if r.drag_started()
        && let Some(p) = r.interact_pointer_pos()
    {
        tab.bar_drag = Some((p.y, tab.term.display_offset()));
    }
    if r.dragged()
        && let (Some(p), Some((y0, off0))) = (r.interact_pointer_pos(), tab.bar_drag)
        && room > 0.0
    {
        let moved = (y0 - p.y) / room * back as f32;
        let want = (off0 as f32 + moved).round().clamp(0.0, back as f32) as isize;
        let now = tab.term.display_offset() as isize;
        tab.term.scroll_view(want - now);
    }
    if r.drag_stopped() {
        tab.bar_drag = None;
    }
    let _ = m;
    let painter = ui.painter_at(bar);
    painter.rect_filled(
        thumb,
        3.0,
        if r.hovered() || r.dragged() {
            pal.muted
        } else {
            pal.rule_strong
        },
    );
}
