//! The design system's widgets (DESIGN.md 3): buttons (primary, danger,
//! quiet, ghost icon buttons), the segmented control, chips and counts,
//! banners, empty and loading states, progress, readings, the switch,
//! initials avatars, panels and page headers, the privacy hatch, and the
//! focus ring every focusable widget gets. They read the theme's palette
//! (src/theme.rs, the only module that writes a colour) and paint; none
//! waits for anything (the GUI thread's rule). Every painted widget names
//! itself for AccessKit (`widget_info`).

use std::sync::Arc;

use egui::{
    Align, Align2, CornerRadius, FontId, Layout, Margin, Pos2, Rect, Response, RichText, Sense,
    Stroke, StrokeKind, TextStyle, Ui, Vec2, WidgetInfo, WidgetText, pos2, vec2,
};

pub use super::icons::Icon;
use crate::theme::{self, Colour, Palette};

/// The palette the window shows now.
pub fn pal(ui: &Ui) -> Arc<Palette> {
    theme::palette(ui.ctx())
}

/// Radii (DESIGN.md 2.4): chips 4, controls 6, panels and dialogs 10,
/// bubbles 14 - the controls' from the settings' corners, the others kept
/// in step with it.
pub fn radius(ui: &Ui) -> u8 {
    ui.visuals().widgets.inactive.corner_radius.nw
}
pub fn panel_radius(ui: &Ui) -> u8 {
    radius(ui).saturating_add(4)
}
pub fn chip_radius(ui: &Ui) -> u8 {
    radius(ui).saturating_sub(2)
}
pub const BUBBLE_RADIUS: u8 = 14;
pub const BUBBLE_TAIL: u8 = 4;

/// The spacing scale (DESIGN.md 2.4).
pub const SPACE: [f32; 8] = [2.0, 4.0, 8.0, 12.0, 16.0, 24.0, 40.0, 64.0];

// --- text ---------------------------------------------------------------------------------

/// Medium weight (500) on the variable fonts.
pub fn medium(t: impl Into<String>) -> RichText {
    RichText::new(t).variation("wght", 500.0)
}

/// Measured text: times, sizes, serials, counts (the mono face).
pub fn measured(t: impl Into<String>) -> RichText {
    RichText::new(t).monospace()
}

/// A title of a panel or section (16, 500).
pub fn title(t: impl Into<String>) -> RichText {
    medium(t).font(theme::named_font(theme::TITLE))
}

/// A section's title inside a page (16, 500): the page's own title is
/// the header's.
pub fn section(ui: &mut Ui, t: impl Into<String>) -> Response {
    let p = pal(ui);
    ui.add_space(SPACE[1]);
    ui.label(title(t).color(p.ink))
}

/// A group of controls: a raised panel with a hairline edge (the
/// design's one-surface panel; DESIGN.md 3).
pub fn group_frame(ui: &Ui) -> egui::Frame {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1.0, p.rule))
        .corner_radius(CornerRadius::same(panel_radius(ui)))
        .inner_margin(Margin::same(12))
}

/// Secondary text (ink 2).
pub fn secondary(ui: &Ui, t: impl Into<String>) -> RichText {
    RichText::new(t).color(pal(ui).ink_2)
}

/// Meta text (muted, small).
pub fn meta(ui: &Ui, t: impl Into<String>) -> RichText {
    RichText::new(t).small().color(pal(ui).muted)
}

/// A group label (sidebar sections, form groups): small, 500, muted.
pub fn group_label(ui: &mut Ui, t: &str) -> Response {
    let p = pal(ui);
    ui.label(medium(t).small().color(p.muted))
}

/// A keyboard hint chip ("Ctrl+K").
pub fn kbd(ui: &mut Ui, keys: &str) -> Response {
    let p = pal(ui);
    let r = chip_radius(ui);
    egui::Frame::new()
        .stroke(Stroke::new(1.0, p.rule))
        .corner_radius(r)
        .inner_margin(Margin::symmetric(4, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(keys).monospace().size(11.0).color(p.muted))
        })
        .inner
}

// --- icons --------------------------------------------------------------------------------

/// An icon (16 pt) in a colour, as a widget of its own (no interaction).
pub fn icon(ui: &mut Ui, icon: Icon, colour: Colour) -> Response {
    icon_sized(ui, icon, 16.0, colour)
}

pub fn icon_sized(ui: &mut Ui, i: Icon, size: f32, colour: Colour) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    if ui.is_rect_visible(rect) {
        super::icons::paint(ui.painter(), rect, i, colour);
    }
    r
}

/// Paints an icon into a rect.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, i: Icon, colour: Colour) {
    super::icons::paint(painter, rect, i, colour);
}

// --- the focus ring -----------------------------------------------------------------------

/// The keyboard focus ring (DESIGN.md 3): 2 pt in the focus colour,
/// outside the widget that has the focus, drawn at once - every focusable
/// widget gets it, egui's own and the kit's, so the focus is never shown
/// by a colour of the widget alone. Called once a frame, at the end.
pub fn focus_ring(ctx: &egui::Context) {
    // (the keyboard in use: a Tab or an arrow since the last press of the
    // pointer - the icon buttons' names shown on focus then, not after a
    // click)
    let (keys, pointer) = ctx.input(|i| {
        let keys = i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: egui::Key::Tab
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                        | egui::Key::ArrowLeft
                        | egui::Key::ArrowRight,
                    pressed: true,
                    ..
                }
            )
        });
        (keys, i.pointer.any_pressed())
    });
    if keys || pointer {
        ctx.data_mut(|d| d.insert_temp(keyboard_id(), keys && !pointer));
    }
    let Some(id) = ctx.memory(|m| m.focused()) else {
        return;
    };
    // (not in a frame with a click: egui's read of the response gives the
    // focus up there when the click was elsewhere - a focus just given by
    // that click, as a view's button moving it into the view, would be
    // lost; the ring is drawn the next frame)
    if ctx.input(|i| i.pointer.any_click()) {
        return;
    }
    let Some(r) = ctx.read_response(id) else {
        return;
    };
    if !r.interact_rect.is_positive() {
        return;
    }
    let p = theme::palette(ctx);
    let rounding = ctx.global_style().visuals.widgets.inactive.corner_radius.nw;
    let painter = ctx.layer_painter(r.layer_id);
    painter.rect_stroke(
        r.interact_rect.expand(2.0),
        CornerRadius::same(rounding.saturating_add(2)),
        Stroke::new(2.0, p.focus),
        StrokeKind::Outside,
    );
}

fn keyboard_id() -> egui::Id {
    egui::Id::unique("kit-keyboard-in-use")
}

/// A tooltip on hover - and while the widget has the keyboard's focus
/// (DESIGN.md 3: "at once on focus"; egui's own are the pointer's only).
pub fn tip(r: Response, text: &str) -> Response {
    let keyboard = r
        .ctx
        .data(|d| d.get_temp::<bool>(keyboard_id()))
        .unwrap_or(false);
    if keyboard && r.has_focus() && !r.hovered() {
        r.show_tooltip_text(text);
    }
    r.on_hover_text(text)
}

// --- buttons ------------------------------------------------------------------------------

fn styled_button(
    ui: &mut Ui,
    label: WidgetText,
    fill: Colour,
    edge: Colour,
    small: bool,
) -> Response {
    let mut b = egui::Button::new(label)
        .fill(fill)
        .stroke(Stroke::new(1.0, edge));
    if small {
        b = b.small();
    }
    ui.add(b)
}

/// The one primary action of a page or dialog: the accent's fill, its ink.
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    primary_button_enabled(ui, true, label)
}

/// Whether the next widget was hovered last frame (its fill follows).
fn next_hovered(ui: &Ui) -> bool {
    let id = ui.next_auto_id();
    ui.ctx().read_response(id).is_some_and(|r| r.hovered())
}

pub fn primary_button_enabled(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let p = pal(ui);
    let fill = if enabled && next_hovered(ui) {
        p.accent_hover
    } else {
        p.accent
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(medium(label).color(p.accent_ink))
            .fill(fill)
            .stroke(Stroke::new(1.0, p.accent)),
    )
}

/// A primary button with an icon before its label.
pub fn primary_icon_button(ui: &mut Ui, enabled: bool, i: Icon, label: &str) -> Response {
    let p = pal(ui);
    let r = ui.add_enabled(
        enabled,
        egui::Button::new(medium(format!("      {label}")).color(p.accent_ink))
            .fill(if enabled { p.accent } else { p.raised })
            .stroke(Stroke::new(1.0, p.accent)),
    );
    // (the label's room for the icon is spaces: the name is the label)
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let ink = if enabled { p.accent_ink } else { p.muted };
    let ir = Rect::from_center_size(
        pos2(r.rect.left() + 12.0 + 8.0, r.rect.center().y),
        vec2(16.0, 16.0),
    );
    paint_icon(ui.painter(), ir, i, ink);
    r
}

/// The confirm of a dangerous gate only: the bad fill, its ink.
pub fn danger_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let p = pal(ui);
    ui.add_enabled(
        enabled,
        egui::Button::new(medium(label).color(p.bad_ink))
            .fill(p.bad_fill)
            .stroke(Stroke::new(1.0, p.bad_fill)),
    )
}

/// A quiet button: the page's colour with a hairline edge.
pub fn quiet_button(ui: &mut Ui, label: &str) -> Response {
    let p = pal(ui);
    styled_button(ui, medium(label).into(), p.bg, p.rule, false)
}

/// A default button with an icon before its label, on or off (one
/// widget: it wraps to the next row whole, never its label).
pub fn icon_text_button_enabled(ui: &mut Ui, enabled: bool, i: Icon, label: &str) -> Response {
    let p = pal(ui);
    let r = ui.add_enabled(
        enabled,
        egui::Button::new(medium(format!("      {label}"))).wrap_mode(egui::TextWrapMode::Extend),
    );
    // (the label's room for the icon is spaces: the name is the label)
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let colour = if enabled {
        p.ink_2
    } else {
        p.disabled(p.muted)
    };
    let ir = Rect::from_center_size(
        pos2(r.rect.left() + 12.0 + 8.0, r.rect.center().y),
        vec2(16.0, 16.0),
    );
    paint_icon(ui.painter(), ir, i, colour);
    r
}

/// An icon-only button with a tooltip of its own (a key's hint) beside its
/// accessible name.
pub fn icon_button_hint(ui: &mut Ui, enabled: bool, i: Icon, name: &str, hint: &str) -> Response {
    tip(icon_button_raw(ui, enabled, i, name), hint)
}

/// A default button with an icon before its label.
pub fn icon_text_button(ui: &mut Ui, i: Icon, label: &str) -> Response {
    let enabled = ui.is_enabled();
    icon_text_button_enabled(ui, enabled, i, label)
}

/// An icon-only button (32 x 32, ghost: no edge): its name is its tooltip
/// and its accessible name (shown at once on focus).
pub fn icon_button(ui: &mut Ui, i: Icon, name: &str) -> Response {
    icon_button_enabled(ui, true, i, name)
}

pub fn icon_button_enabled(ui: &mut Ui, enabled: bool, i: Icon, name: &str) -> Response {
    tip(icon_button_raw(ui, enabled, i, name), name)
}

/// The icon button without its tooltip (the caller gives one).
fn icon_button_raw(ui: &mut Ui, enabled: bool, i: Icon, name: &str) -> Response {
    let side = ui.spacing().interact_size.y.max(26.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, r) = ui.allocate_exact_size(vec2(side, side), sense);
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, name));
    if ui.is_rect_visible(rect) {
        let p = pal(ui);
        if enabled && (r.hovered() || r.has_focus()) {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(radius(ui)), p.raised_2);
        }
        let colour = if !enabled {
            p.disabled(p.muted)
        } else if r.hovered() {
            p.ink
        } else {
            p.ink_2
        };
        paint_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
            i,
            colour,
        );
    }
    r
}

// --- the segmented control ----------------------------------------------------------------

/// Two to five exclusive choices (DESIGN.md 3): a sunken track with raised
/// segments, the picked one edged. Each segment is a button named for
/// AccessKit as selected or not; arrow keys move between them. Returns
/// whether the value changed.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: &str,
    value: &mut T,
    choices: &[(T, &str)],
) -> bool {
    let p = pal(ui);
    let mut changed = false;
    let r = chip_radius(ui);
    egui::Frame::new()
        .fill(p.sunken)
        .stroke(Stroke::new(1.0, p.rule))
        .corner_radius(radius(ui))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let h = (ui.spacing().interact_size.y - 8.0).max(20.0);
                let mut focus_move: Option<i32> = None;
                let n = choices.len();
                let mut resps: Vec<Response> = Vec::with_capacity(n);
                for (k, (v, label)) in choices.iter().enumerate() {
                    let on = *value == *v;
                    let galley = WidgetText::from(medium(*label).small()).into_galley(
                        ui,
                        Some(egui::TextWrapMode::Extend),
                        f32::INFINITY,
                        TextStyle::Small,
                    );
                    let w = galley.size().x + 24.0;
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, on, *label));
                    resps.push(resp.clone());
                    if resp.has_focus() {
                        ui.input(|i| {
                            if i.key_pressed(egui::Key::ArrowRight) {
                                focus_move = Some(k as i32 + 1);
                            } else if i.key_pressed(egui::Key::ArrowLeft) {
                                focus_move = Some(k as i32 - 1);
                            }
                        });
                    }
                    if resp.clicked() && !on {
                        *value = *v;
                        changed = true;
                    }
                    if ui.is_rect_visible(rect) {
                        let painter = ui.painter();
                        if on {
                            painter.rect(
                                rect,
                                CornerRadius::same(r),
                                p.raised,
                                Stroke::new(1.0, p.rule_strong),
                                StrokeKind::Inside,
                            );
                        } else if resp.hovered() {
                            painter.rect_filled(rect, CornerRadius::same(r), p.raised_2);
                        }
                        let colour = if on || resp.hovered() { p.ink } else { p.ink_2 };
                        painter.galley(rect.center() - galley.size() / 2.0, galley, colour);
                    }
                }
                if let Some(to) = focus_move
                    && n > 0
                {
                    let to = to.rem_euclid(n as i32) as usize;
                    resps[to].request_focus();
                    if *value != choices[to].0 {
                        *value = choices[to].0;
                        changed = true;
                    }
                }
            });
        });
    let _ = id;
    changed
}

// --- tabs inside a page --------------------------------------------------------------------

/// Tabs inside a page (DESIGN.md 3): text on a hairline, the picked one in
/// ink with a 2 pt underline in the accent; arrow keys move between them.
/// Each is named and stated for AccessKit as a tab. Returns whether the
/// value changed.
pub fn tabs<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, choices: &[(T, &str)]) -> bool {
    let p = pal(ui);
    let mut changed = false;
    let h = 36.0;
    let mut resps: Vec<Response> = Vec::with_capacity(choices.len());
    let mut moved: Option<i32> = None;
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE[4];
        for (k, (v, label)) in choices.iter().enumerate() {
            let on = *value == *v;
            let text = if on {
                medium(*label).color(p.ink)
            } else {
                medium(*label).color(p.muted)
            };
            let galley = WidgetText::from(text).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                TextStyle::Body,
            );
            let (rect, r) = ui.allocate_exact_size(vec2(galley.size().x + 4.0, h), Sense::click());
            r.widget_info(|| WidgetInfo::selected(egui::Role::Tab, true, on, *label));
            if r.has_focus() {
                ui.input(|i| {
                    if i.key_pressed(egui::Key::ArrowRight) {
                        moved = Some(k as i32 + 1);
                    } else if i.key_pressed(egui::Key::ArrowLeft) {
                        moved = Some(k as i32 - 1);
                    }
                });
            }
            if ui.is_rect_visible(rect) {
                let c = if on || r.hovered() { p.ink } else { p.muted };
                ui.painter().galley(
                    pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
                    galley,
                    c,
                );
                if on {
                    ui.painter().hline(
                        rect.x_range(),
                        rect.bottom() - 1.0,
                        Stroke::new(2.0, p.accent_strong),
                    );
                }
            }
            if r.clicked() && !on {
                *value = *v;
                changed = true;
            }
            resps.push(r);
        }
    });
    let y = row.response.rect.bottom();
    ui.painter()
        .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.rule));
    if let Some(to) = moved
        && !choices.is_empty()
    {
        let to = to.rem_euclid(choices.len() as i32) as usize;
        resps[to].request_focus();
        if *value != choices[to].0 {
            *value = choices[to].0;
            changed = true;
        }
    }
    ui.add_space(SPACE[2]);
    changed
}

// --- chips and counts ---------------------------------------------------------------------

/// What a chip says (DESIGN.md 3): neutral (a transport: SMS, MMS, RCS,
/// Group), cool (a phone's state), status, or you (a pick of yours).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Neutral,
    Cool,
    Ok,
    Warn,
    Bad,
    You,
}

fn chip_colours(p: &Palette, k: Chip) -> (Colour, Colour, Colour) {
    // (fill, edge, text)
    match k {
        Chip::Neutral => (p.bg, p.rule, p.ink_2),
        Chip::Cool => (p.cool_soft, p.cool_soft, p.cool),
        Chip::Ok => (p.ok_soft, p.ok_soft, p.ok),
        Chip::Warn => (p.warn_soft, p.warn_soft, p.warn),
        Chip::Bad => (p.bad_soft, p.bad_soft, p.bad),
        Chip::You => (p.accent_soft, p.accent_soft, p.ink),
    }
}

/// A chip: 20 pt, a word (never a colour alone) and an optional glyph.
pub fn chip(ui: &mut Ui, k: Chip, text: &str) -> Response {
    chip_icon(ui, k, None, text)
}

pub fn chip_icon(ui: &mut Ui, k: Chip, i: Option<Icon>, text: &str) -> Response {
    let p = pal(ui);
    let (fill, edge, ink) = chip_colours(&p, k);
    let galley = WidgetText::from(medium(text).size(12.0)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    let icon_w = if i.is_some() { 12.0 + 4.0 } else { 0.0 };
    let size = vec2(galley.size().x + 16.0 + icon_w, 20.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::hover());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(chip_radius(ui)),
            fill,
            Stroke::new(1.0, edge),
            StrokeKind::Inside,
        );
        let mut x = rect.left() + 8.0;
        if let Some(i) = i {
            paint_icon(
                painter,
                Rect::from_min_size(pos2(x, rect.center().y - 6.0), vec2(12.0, 12.0)),
                i,
                ink,
            );
            x += icon_w;
        }
        painter.galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
    }
    r
}

/// A count in a cool pill (unread, phones): mono, 500.
pub fn count(ui: &mut Ui, n: u64, name: &str) -> Response {
    let p = pal(ui);
    let t = n.to_string();
    let galley = WidgetText::from(RichText::new(&t).monospace().size(11.0)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    let size = vec2((galley.size().x + 8.0).max(20.0), 18.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::hover());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, name));
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(9), p.cool_soft);
        ui.painter()
            .galley(rect.center() - galley.size() / 2.0, galley, p.cool);
    }
    r
}

/// Paints a count pill at a place (rows that paint themselves).
pub fn paint_count(ui: &Ui, painter: &egui::Painter, right_center: Pos2, n: u64) -> Rect {
    let p = pal(ui);
    let t = n.to_string();
    let galley = painter.layout_no_wrap(t, FontId::monospace(11.0), p.cool);
    let w = (galley.size().x + 8.0).max(20.0);
    let rect = Rect::from_min_size(
        pos2(right_center.x - w, right_center.y - 9.0),
        vec2(w, 18.0),
    );
    painter.rect_filled(rect, CornerRadius::same(9), p.cool_soft);
    painter.galley(rect.center() - galley.size() / 2.0, galley, p.cool);
    rect
}

// --- banners, empty and loading states ----------------------------------------------------

/// A banner's kind (DESIGN.md 3): what it is about decides its ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Banner {
    /// Privacy mode, a missing permission, an unknown send.
    Warn,
    /// An error that stays until the same request works.
    Bad,
    /// Information from the phone.
    Cool,
    /// Your pending choice.
    You,
    /// Done, worked.
    Ok,
}

fn banner_colours(p: &Palette, k: Banner) -> (Colour, Colour, Icon) {
    match k {
        Banner::Warn => (p.warn_soft, p.warn, Icon::Alert),
        Banner::Bad => (p.bad_soft, p.bad, Icon::Alert),
        Banner::Cool => (p.cool_soft, p.cool, Icon::Info),
        Banner::You => (p.accent_soft, p.accent_strong, Icon::Info),
        Banner::Ok => (p.ok_soft, p.ok, Icon::Check),
    }
}

/// An inline strip with an icon, a sentence or two and at most two
/// actions (their labels); an error banner can be hidden (`hide`). Returns
/// the action clicked (its index; `usize::MAX` for hide).
pub fn banner(ui: &mut Ui, k: Banner, text: &str, actions: &[&str], hide: bool) -> Option<usize> {
    let p = pal(ui);
    let (fill, mark, i) = banner_colours(&p, k);
    let mut out = None;
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(radius(ui)))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon(ui, i, mark);
                let room = (ui.available_width()
                    - actions.len() as f32 * 140.0
                    - if hide { 40.0 } else { 0.0 })
                .max(160.0);
                ui.allocate_ui_with_layout(
                    vec2(room, 0.0),
                    Layout::left_to_right(Align::Center).with_main_wrap(true),
                    |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(p.ink)).wrap());
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if hide && icon_button(ui, Icon::Close, "Hide this message").clicked() {
                        out = Some(usize::MAX);
                    }
                    for (n, a) in actions.iter().enumerate().rev() {
                        if ui.button(medium(*a)).clicked() {
                            out = Some(n);
                        }
                    }
                });
            });
        });
    out
}

/// A region's empty state (DESIGN.md 3): a 28 pt glyph, what is empty and
/// why, one action. Returns whether the action was clicked.
pub fn empty_state(ui: &mut Ui, i: Icon, heading: &str, body: &str, action: Option<&str>) -> bool {
    let p = pal(ui);
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space(SPACE[5]);
        icon_sized(ui, i, 28.0, p.muted);
        ui.add_space(SPACE[1]);
        ui.label(medium(heading).size(16.0).color(p.ink));
        ui.add(
            egui::Label::new(RichText::new(body).color(p.ink_2))
                .wrap()
                .halign(Align::Center),
        );
        if let Some(a) = action {
            ui.add_space(SPACE[2]);
            clicked = ui.button(medium(a)).clicked();
        }
        ui.add_space(SPACE[4]);
    });
    clicked
}

/// The skeleton's pulse now (still under reduce motion): 1 .. 0.45.
fn pulse(ui: &Ui) -> f32 {
    if theme::reduce_motion(ui.ctx()) {
        return 1.0;
    }
    let t = ui.input(|i| i.time) as f32;
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(50));
    let x = (t / 1.4 * std::f32::consts::PI).sin().abs();
    1.0 - 0.55 * x
}

/// Skeleton rows in the shape of what is coming: `n` rows of `row_h`,
/// with a round avatar first when `avatar`.
pub fn skeleton_rows(ui: &mut Ui, n: usize, row_h: f32, avatar: bool) {
    let p = pal(ui);
    let a = pulse(ui);
    let fill = p.raised_2.gamma_multiply(a);
    for k in 0..n {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let painter = ui.painter();
        let mut x = rect.left() + 12.0;
        if avatar {
            painter.circle_filled(pos2(x + 18.0, rect.center().y), 18.0, fill);
            x += 36.0 + 12.0;
        }
        let w = rect.right() - 12.0 - x;
        let widths = [0.6, 0.8, 0.4, 0.7];
        let w1 = w * widths[k % 4];
        painter.rect_filled(
            Rect::from_min_size(pos2(x, rect.center().y - 10.0), vec2(w1, 10.0)),
            CornerRadius::same(4),
            fill,
        );
        if row_h >= 48.0 {
            painter.rect_filled(
                Rect::from_min_size(pos2(x, rect.center().y + 4.0), vec2(w * 0.4, 10.0)),
                CornerRadius::same(4),
                fill,
            );
        }
    }
}

/// A spinner that starts after 300 ms (`since`: when the wait began); under
/// reduce motion a still mark. Always with its word beside it.
pub fn spinner(ui: &mut Ui, since: Option<std::time::Instant>, word: &str) {
    if let Some(t) = since
        && t.elapsed() < super::SPINNER_DELAY
    {
        ui.ctx()
            .request_repaint_after(super::SPINNER_DELAY - t.elapsed());
        return;
    }
    let p = pal(ui);
    ui.horizontal(|ui| {
        if theme::reduce_motion(ui.ctx()) {
            icon(ui, Icon::Clock, p.cool);
        } else {
            ui.add(egui::Spinner::new().size(14.0).color(p.cool));
        }
        ui.label(RichText::new(word).color(p.ink_2));
    });
}

/// Progress (DESIGN.md 3): a 4 pt sunken track, the fill in cool (the phone
/// working), the figures in mono beside it. `None`: indeterminate.
pub fn progress(ui: &mut Ui, fraction: Option<f32>, figures: &str) -> Response {
    let p = pal(ui);
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 120.0).clamp(80.0, 360.0);
        let (rect, r) = ui.allocate_exact_size(vec2(w, 12.0), Sense::hover());
        let name = match fraction {
            Some(f) => format!("{:.0} %", f.clamp(0.0, 1.0) * 100.0),
            None => "working".to_owned(),
        };
        r.widget_info(|| WidgetInfo::labeled(egui::Role::ProgressIndicator, true, &name));
        let track = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
        ui.painter()
            .rect_filled(track, CornerRadius::same(2), p.sunken);
        match fraction {
            Some(f) => {
                let fill = Rect::from_min_size(
                    track.min,
                    vec2(track.width() * f.clamp(0.0, 1.0), track.height()),
                );
                ui.painter()
                    .rect_filled(fill, CornerRadius::same(2), p.cool);
            }
            None => {
                let still = theme::reduce_motion(ui.ctx());
                let t = if still {
                    0.0
                } else {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(33));
                    (ui.input(|i| i.time) as f32 * 0.6).fract()
                };
                let seg = track.width() * 0.3;
                let x = track.left() + (track.width() + seg) * t - seg;
                let fill = Rect::from_min_max(
                    pos2(x.max(track.left()), track.top()),
                    pos2((x + seg).min(track.right()), track.bottom()),
                );
                ui.painter()
                    .rect_filled(fill, CornerRadius::same(2), p.cool);
            }
        }
        if !figures.is_empty() {
            ui.label(RichText::new(figures).monospace().color(p.ink_2));
        }
        r
    })
    .inner
}

/// A reading (Device info, Modem, Companion): 32 pt mono value in cool, a
/// 16 pt unit, a label above.
pub fn reading(ui: &mut Ui, label: &str, value: &str, unit: &str) -> Response {
    let p = pal(ui);
    ui.vertical(|ui| {
        ui.label(meta(ui, label));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(
                RichText::new(value)
                    .font(theme::named_font(theme::READING))
                    .color(p.cool),
            );
            if !unit.is_empty() {
                ui.label(RichText::new(unit).monospace().size(16.0).color(p.ink_2));
            }
        });
    })
    .response
}

// --- the switch ---------------------------------------------------------------------------

/// A switch for a setting that takes effect at once (DESIGN.md 3): amber
/// when on, its thumb moving in 220 ms (at once under reduce motion);
/// named and stated for AccessKit as a checkbox.
pub fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let p = pal(ui);
    let galley = WidgetText::from(label).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Body,
    );
    let h = ui.spacing().interact_size.y.max(22.0);
    let size = vec2(32.0 + 12.0 + galley.size().x, h);
    let (rect, mut r) = ui.allocate_exact_size(size, Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let value = *on;
    r.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), value, label));
    if ui.is_rect_visible(rect) {
        let t = if theme::reduce_motion(ui.ctx()) {
            if value { 1.0 } else { 0.0 }
        } else {
            ui.ctx().animate_bool_with_time(r.id, value, 0.22)
        };
        let track = Rect::from_min_size(pos2(rect.left(), rect.center().y - 9.0), vec2(32.0, 18.0));
        let painter = ui.painter();
        // (on: edged in accent strong - 3:1 and more on every ground in
        // every theme, where the accent fill alone is 1.8:1 in Daylight:
        // review 0.2.0 UI L4)
        let (fill, edge, thumb) = if value {
            (p.accent, p.accent_strong, p.accent_ink)
        } else {
            (p.sunken, p.rule_strong, p.rule_strong)
        };
        let enabled = ui.is_enabled();
        let dim = |c: Colour| if enabled { c } else { p.disabled(c) };
        painter.rect(
            track,
            CornerRadius::same(9),
            dim(fill),
            Stroke::new(1.0, dim(edge)),
            StrokeKind::Inside,
        );
        let x = track.left() + 9.0 + 14.0 * t;
        painter.circle_filled(pos2(x, track.center().y), 6.0, dim(thumb));
        painter.galley(
            pos2(
                track.right() + 12.0,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            dim(p.ink),
        );
    }
    r
}

// --- avatars and the privacy hatch --------------------------------------------------------

/// The avatar hue of a contact: a hash of its number as Android compares
/// numbers (the last 9 digits), so the same person keeps the same colour
/// on every phone; a name when there is no number.
pub fn avatar_hue(key: &str) -> usize {
    let digits: String = key.chars().filter(|c| c.is_ascii_digit()).collect();
    let k = if digits.len() >= 3 {
        digits[digits.len().saturating_sub(9)..].to_owned()
    } else {
        key.to_lowercase()
    };
    // FNV-1a
    let mut h: u32 = 0x811c_9dc5;
    for b in k.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    (h % 8) as usize
}

/// Two letters of a name ("Lena Fischer" -> "LF"); a number or nothing
/// gives none (the avatar shows a person).
pub fn initials(name: &str) -> Option<String> {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '-' || c == ',')
        .filter(|w| w.chars().next().is_some_and(|c| c.is_alphabetic()))
        .collect();
    let first = words.first()?.chars().next()?;
    let mut s: String = first.to_uppercase().collect();
    if let Some(last) = words.get(1).and_then(|w| w.chars().next()) {
        s.extend(last.to_uppercase());
    }
    Some(s)
}

/// Paints an initials avatar (a circle in the hue, two letters in the
/// avatar ink); `None` or privacy mode: a neutral circle with a person.
pub fn paint_avatar(
    painter: &egui::Painter,
    p: &Palette,
    center: Pos2,
    radius: f32,
    letters: Option<&str>,
    hue: usize,
    hidden: bool,
) {
    match letters {
        Some(l) if !hidden => {
            painter.circle_filled(center, radius, p.avatar(hue));
            painter.text(
                center,
                Align2::CENTER_CENTER,
                l,
                FontId::proportional(radius * 0.78),
                p.avatar_ink,
            );
        }
        _ => {
            painter.circle(center, radius, p.raised_2, Stroke::new(1.0, p.rule));
            let s = radius * 1.1;
            paint_icon(
                painter,
                Rect::from_center_size(center, vec2(s, s)),
                Icon::User,
                p.muted,
            );
        }
    }
}

/// A hatched bar of a fixed width (privacy mode): never the length of
/// what it hides.
pub fn paint_hatch(painter: &egui::Painter, p: &Palette, rect: Rect) {
    painter.rect_filled(rect, CornerRadius::same(3), p.raised_2);
    let clip = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let step = 6.0;
    let mut x = rect.left() - rect.height();
    while x < rect.right() {
        clip.line_segment(
            [pos2(x, rect.bottom()), pos2(x + rect.height(), rect.top())],
            Stroke::new(1.0, p.rule_strong.gamma_multiply(0.6)),
        );
        x += step;
    }
}

/// A hatched bar as a widget (privacy mode's names and texts), named
/// "Hidden by privacy mode".
pub fn hatch(ui: &mut Ui, width: f32) -> Response {
    let h = ui.text_style_height(&TextStyle::Body) * 0.8;
    let (rect, r) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, "Hidden by privacy mode"));
    if ui.is_rect_visible(rect) {
        paint_hatch(ui.painter(), &pal(ui), rect);
    }
    r.on_hover_text("Hidden by privacy mode")
}

// --- panels and the page's header ---------------------------------------------------------

/// A panel: raised, a hairline edge, a header with its title (and tools),
/// a body.
pub fn panel<R>(
    ui: &mut Ui,
    heading: &str,
    tools: impl FnOnce(&mut Ui),
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1.0, p.rule))
        .corner_radius(CornerRadius::same(panel_radius(ui)))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(medium(heading).color(p.ink));
                        ui.with_layout(Layout::right_to_left(Align::Center), tools);
                    });
                });
            let y = ui.cursor().top();
            ui.painter()
                .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.rule));
            egui::Frame::new()
                .inner_margin(Margin::same(16))
                .show(ui, body)
                .inner
        })
        .inner
}

/// A page's header (DESIGN.md 4.1): the title (20, 500), its context in
/// muted, the tools at the right (the page's one primary last); a hairline
/// under it.
pub fn page_header(ui: &mut Ui, heading: &str, context: &str, tools: impl FnOnce(&mut Ui)) {
    page_header_dot(ui, heading, context, None, tools);
}

/// [`page_header`] with the phone's colour (its index) as a dot right
/// before the phone's name: among several phones, never alone. The tools
/// are laid out first, from the right, so they always show; the phone's
/// name takes what is left, cut to fit (review 0.2.0 UI M2, L5).
pub fn page_header_dot(
    ui: &mut Ui,
    heading: &str,
    context: &str,
    dot: Option<usize>,
    tools: impl FnOnce(&mut Ui),
) {
    let p = pal(ui);
    egui::Frame::new()
        .inner_margin(Margin {
            left: 0,
            right: 0,
            top: 2,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // (the title painted and named "<title> page" for a screen
                // reader: its bare word is the sidebar's row)
                let galley = WidgetText::from(medium(heading).color(p.ink)).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    TextStyle::Heading,
                );
                let (rect, r) = ui.allocate_exact_size(galley.size(), Sense::hover());
                let name = format!("{heading} page");
                r.widget_info(|| WidgetInfo::labeled(egui::Role::Heading, true, &name));
                ui.painter().galley(rect.min, galley, p.ink);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    tools(ui);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if let Some(c) = dot {
                            let (rect, r) =
                                ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                            r.widget_info(|| {
                                WidgetInfo::labeled(egui::Role::Image, true, "This phone's colour")
                            });
                            ui.painter()
                                .circle_filled(rect.center(), 4.5, theme::phone_colour(c));
                            r.on_hover_text("This phone's colour among the phones connected");
                        }
                        if !context.is_empty() {
                            ui.add(
                                egui::Label::new(RichText::new(context).color(p.muted)).truncate(),
                            );
                        }
                    });
                });
            });
        });
    let y = ui.cursor().top() - 2.0;
    ui.painter()
        .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.rule));
    ui.add_space(SPACE[2]);
}

/// A hairline across the Ui (between regions; never a thick separator).
pub fn hairline(ui: &mut Ui) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.rule));
}

/// A row of a list that paints itself (32 pt or `h`): hover raised 2,
/// picked accent soft; returns its response (clicked, named).
pub fn list_row(ui: &mut Ui, h: f32, picked: bool, name: &str) -> (Rect, Response) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    r.widget_info(|| WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), picked, name));
    if ui.is_rect_visible(rect) {
        let p = pal(ui);
        let fill = if picked {
            Some(p.accent_soft)
        } else if r.hovered() {
            Some(p.raised_2)
        } else {
            None
        };
        if let Some(f) = fill {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(radius(ui)), f);
        }
    }
    (rect, r)
}

/// A [`list_row`] with an id of its own (it keeps its keyboard focus while
/// the list scrolls) that takes the focus only when `focusable`: a long
/// list is one stop of Tab, its rows walked with the arrows (the roving
/// focus of a list box).
pub fn list_row_in(
    ui: &mut Ui,
    id: egui::Id,
    h: f32,
    picked: bool,
    focusable: bool,
    name: &str,
) -> (Rect, Response) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let sense = if focusable {
        Sense::click()
    } else {
        Sense::CLICK
    };
    let r = ui.interact(rect, id, sense);
    r.widget_info(|| WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), picked, name));
    if ui.is_rect_visible(rect) {
        let p = pal(ui);
        let fill = if picked {
            Some(p.accent_soft)
        } else if r.hovered() {
            Some(p.raised_2)
        } else {
            None
        };
        if let Some(f) = fill {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(radius(ui)), f);
        }
    }
    (rect, r)
}

/// The keys that walk a list with a roving focus (Up, Down, Page Up, Page
/// Down, Home, End), taken from the input when the list's row `cursor` (of
/// `n`) has the focus (`focused`: its id): the row to move to - the caller
/// gives it the focus. egui's own move of the focus by the arrows is off
/// for the row (keys_lock).
pub fn list_keys(
    ui: &mut Ui,
    focused: Option<egui::Id>,
    cursor: usize,
    n: usize,
    page: usize,
) -> Option<usize> {
    let id = focused?;
    if n == 0 {
        return None;
    }
    super::keys_lock::keep_vertical_arrows(ui, id);
    use egui::{Key, Modifiers};
    let last = n - 1;
    ui.input_mut(|i| {
        let mut k = |key| i.consume_key(Modifiers::NONE, key);
        if k(Key::ArrowDown) {
            Some((cursor + 1).min(last))
        } else if k(Key::ArrowUp) {
            Some(cursor.saturating_sub(1))
        } else if k(Key::PageDown) {
            Some((cursor + page.max(1)).min(last))
        } else if k(Key::PageUp) {
            Some(cursor.saturating_sub(page.max(1)))
        } else if k(Key::Home) {
            Some(0)
        } else if k(Key::End) {
            Some(last)
        } else {
            None
        }
    })
}

/// A label with text that is cut to fit one line.
pub fn line(ui: &mut Ui, t: RichText) -> Response {
    ui.add(egui::Label::new(t).truncate())
}

/// A vector of points: the size of a 32 pt control in this density.
pub fn control_h(ui: &Ui) -> f32 {
    ui.spacing().interact_size.y
}

/// The default `Vec2` of an icon.
pub const ICON: Vec2 = vec2(16.0, 16.0);
