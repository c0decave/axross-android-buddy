//! How the window looks, and the Settings page: the app menu (the `…`
//! beside the wordmark: the scale and theme in reach, Settings, updates,
//! the connection log, Quit), the Settings page (with a live preview of
//! every theme, Messages' send check, the files' options, fastboot) and
//! keeping the theme the settings name in the window (crate::theme).
//! Choosing applies at once: only styles are built, in memory; the custom
//! themes' file is read before the window opens and, on "Reload", by a
//! worker.

use egui::Ui;

use super::kit::{self, Banner, Icon};
use crate::theme::{self, BUILT_IN, Palette};

/// The custom themes, what was said about them, what the window shows.
#[derive(Default)]
pub struct Appearance {
    pub custom: Vec<Palette>,
    /// What is wrong with the settings' theme values or the custom themes'
    /// file (shown until dismissed).
    pub notice: Option<String>,
    /// The settings' values the window shows now, and the custom themes'
    /// generation (a reload applies again).
    applied: Option<(String, u32, String, u8, u64, bool)>,
    generation: u64,
    /// The Settings page is shown (instead of a phone's page).
    pub settings_open: bool,
    /// The Settings page's section.
    pub section: Section,
    pub reloading: bool,
    /// What the system says about animations (src/motion.rs; the setting
    /// overrides it).
    pub os_reduce_motion: bool,
}

/// The Settings page's sections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Appearance,
    Messages,
    Files,
    Advanced,
}

impl Appearance {
    /// Custom themes read (before the window, or by the reload worker).
    pub fn set_custom(&mut self, custom: Vec<Palette>, notes: Vec<String>) {
        self.custom = custom;
        self.generation += 1;
        self.reloading = false;
        if !notes.is_empty() {
            self.add_notice(notes.join("; "));
        }
    }

    fn add_notice(&mut self, t: String) {
        self.notice = Some(match self.notice.take() {
            Some(old) if !old.contains(&t) => format!("{old}; {t}"),
            _ => t,
        });
    }

    /// Whether motion is reduced now: the setting, else the system's word.
    pub fn reduce_motion(&self, st: &crate::settings::Settings) -> bool {
        st.reduce_motion.unwrap_or(self.os_reduce_motion)
    }

    /// The settings' theme into the window, when it is not there yet.
    /// Unknown or broken values: Follow system / the defaults, and said.
    pub fn ensure(&mut self, ctx: &egui::Context, st: &mut crate::settings::Settings) {
        let motion = self.reduce_motion(st);
        let key = (
            st.theme.clone(),
            st.ui_scale.to_bits(),
            st.density.clone(),
            st.rounding,
            self.generation,
            motion,
        );
        if self.applied.as_ref() == Some(&key) {
            return;
        }
        let (choice, note) = theme::resolve(&st.theme, &self.custom);
        // (shown as Follow system, said - but the user's choice is kept in
        // the settings: fixed in themes.toml and reloaded, it is back.
        // review 3, N3-L8. While the custom themes are still being read
        // at the start, nothing is said yet.)
        if let Some(n) = note
            && !self.reloading
        {
            self.add_notice(n);
        }
        let (mut design, notes) = theme::design_of(st.ui_scale, &st.density, st.rounding);
        if !notes.is_empty() {
            self.add_notice(notes.join("; "));
            st.ui_scale = design.scale;
            st.density = if design.compact {
                "compact"
            } else {
                "comfortable"
            }
            .into();
            st.rounding = design.rounding;
        }
        design.reduce_motion = motion;
        theme::apply(ctx, &choice, &design);
        self.applied = Some((
            st.theme.clone(),
            st.ui_scale.to_bits(),
            st.density.clone(),
            st.rounding,
            self.generation,
            motion,
        ));
    }

    /// Every theme that can be chosen: (settings id, shown name).
    pub fn choices(&self) -> Vec<(String, String)> {
        BUILT_IN
            .iter()
            .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
            .chain(
                self.custom
                    .iter()
                    .map(|p| (format!("custom:{}", p.id), format!("{} (custom)", p.name))),
            )
            .collect()
    }

    /// The palette a choice shows in a preview (Follow system: the one the
    /// system has now).
    fn preview_palette(&self, ctx: &egui::Context, id: &str) -> Palette {
        match theme::resolve(id, &self.custom).0 {
            theme::Choice::Palette(p) => (*p).clone(),
            theme::Choice::System => theme::system_palette(ctx),
        }
    }
}

/// The design controls (shared by the app menu and Settings).
fn design_controls(ui: &mut Ui, st: &mut crate::settings::Settings) {
    // (the scale is applied when the slider is let go, or set by a click
    // or a key: while it is dragged, every new scale would move the
    // pointer's place on it - review 3, N3-L9)
    let held = ui.scope_id().with("scale-held");
    let mut pct = ui
        .data(|d| d.get_temp::<f32>(held))
        .unwrap_or((st.ui_scale * 100.0).round());
    ui.horizontal(|ui| {
        let l = ui.label("Scale");
        let r = ui
            .add(
                egui::Slider::new(&mut pct, 90.0..=150.0)
                    .step_by(10.0)
                    .show_value(false),
            )
            .labelled_by(l.id);
        ui.label(kit::measured(format!("{pct:.0} %")));
        if r.dragged() {
            ui.data_mut(|d| d.insert_temp(held, pct));
        } else {
            if r.changed() || r.drag_stopped() {
                st.ui_scale = pct / 100.0;
            }
            ui.data_mut(|d| d.remove::<f32>(held));
        }
    });
    ui.horizontal(|ui| {
        ui.label("Density");
        let mut compact = st.density == "compact";
        kit::segmented(
            ui,
            "density",
            &mut compact,
            &[(false, "Comfortable"), (true, "Compact")],
        );
        st.density = if compact { "compact" } else { "comfortable" }.into();
    });
    ui.horizontal(|ui| {
        let l = ui.label("Corners");
        let mut r = st.rounding.min(theme::ROUNDING_MAX);
        if ui
            .add(egui::Slider::new(&mut r, 0..=theme::ROUNDING_MAX).show_value(false))
            .labelled_by(l.id)
            .changed()
        {
            st.rounding = r;
        }
        ui.label(kit::measured(format!("{r} pt")));
    });
}

/// The scales the keys step through.
const SCALES: [f32; 7] = [0.9, 1.0, 1.1, 1.2, 1.3, 1.4, 1.5];

/// Ctrl+0 (100 %), Ctrl+plus, Ctrl+minus: the scale from the keyboard, so
/// it can always be put back (review 3, N3-M2). egui's own zoom keys are
/// off: the scale is the settings' (saved), not a second one.
pub fn scale_keys(ctx: &egui::Context, st: &mut crate::settings::Settings) {
    theme::no_egui_zoom_keys(ctx);
    let (reset, up, down) = ctx.input_mut(|i| {
        let m = egui::Modifiers::COMMAND;
        (
            i.consume_key(m, egui::Key::Num0),
            i.consume_key(m, egui::Key::Plus)
                || i.consume_key(m, egui::Key::Equals)
                || i.consume_key(m | egui::Modifiers::SHIFT, egui::Key::Equals),
            i.consume_key(m, egui::Key::Minus),
        )
    });
    let now = st.ui_scale;
    if reset {
        st.ui_scale = 1.0;
    } else if up {
        st.ui_scale = SCALES
            .iter()
            .copied()
            .find(|s| *s > now + 0.001)
            .unwrap_or(1.5);
    } else if down {
        st.ui_scale = SCALES
            .iter()
            .rev()
            .copied()
            .find(|s| *s < now - 0.001)
            .unwrap_or(0.9);
    }
}

/// Everything about the look back to the start: Follow system, 100 %,
/// comfortable, the usual corners, motion as the system says.
pub fn reset_appearance(st: &mut crate::settings::Settings) {
    let d = crate::settings::Settings::default();
    st.theme = d.theme;
    st.ui_scale = d.ui_scale;
    st.density = d.density;
    st.rounding = d.rounding;
    st.reduce_motion = d.reduce_motion;
}

/// The app menu's accessible name (the `…` beside the wordmark).
pub const MENU: &str = "Menu";

/// The app menu: the scale and the themes first (in reach however many
/// themes there are: N3-M2), then Settings, the updates, the logs, Quit.
pub fn app_menu(ui: &mut Ui, app: &mut super::App) {
    let r = kit::icon_button(ui, Icon::More, MENU);
    let r = r.on_hover_text("Scale and theme, Settings, updates, the connection log, Quit");
    egui::Popup::menu(&r)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(260.0);
            design_controls(ui, &mut app.settings);
            if ui
                .button("Reset appearance")
                .on_hover_text("Follow system, 100 %, comfortable (Ctrl+0: the scale only)")
                .clicked()
            {
                reset_appearance(&mut app.settings);
            }
            kit::hairline(ui);
            kit::group_label(ui, "Theme");
            egui::ScrollArea::vertical()
                .id_salt("view-themes")
                .max_height(240.0)
                .show(ui, |ui| {
                    for (id, name) in app.appearance.choices() {
                        if ui.radio(app.settings.theme == id, name).clicked() {
                            app.settings.theme = id;
                        }
                    }
                });
            kit::hairline(ui);
            if ui
                .add(egui::Button::new("Settings").shortcut_text(super::files::shortcut("Ctrl+,")))
                .clicked()
            {
                app.appearance.settings_open = true;
                ui.close();
            }
            if ui
                .add(egui::Button::new("Keyboard").shortcut_text("F1"))
                .on_hover_text("Every shortcut of the window")
                .clicked()
            {
                app.nav.keys_open = true;
                ui.close();
            }
            if ui
                .button("Connection log…")
                .on_hover_text("Why phones were lost or the ADB server went away (this run only)")
                .clicked()
            {
                app.conn_log_open = true;
                ui.close();
            }
            let mut debug = crate::logfile::debug_on();
            if ui
                .checkbox(&mut debug, "Debug log")
                .on_hover_text("More detail in the log file (this run): connections, probes, reconnects - never texts, numbers or contents")
                .changed()
            {
                crate::logfile::set_debug(debug);
            }
            if ui
                .button("Open the log folder")
                .on_hover_text(
                    crate::logfile::active_dir()
                        .unwrap_or_else(crate::logfile::dir)
                        .display()
                        .to_string(),
                )
                .clicked()
            {
                crate::ops::open_folder(
                    &app.jobs,
                    crate::logfile::active_dir().unwrap_or_else(crate::logfile::dir),
                );
                ui.close();
            }
            if ui
                .add_enabled(
                    !app.appearance.reloading,
                    egui::Button::new("Reload custom themes"),
                )
                .on_hover_text(theme::custom_path().display().to_string())
                .clicked()
            {
                reload(app);
                ui.close();
            }
            kit::hairline(ui);
            super::update::help_items(ui, app);
            kit::hairline(ui);
            if ui
                .add(egui::Button::new("Quit").shortcut_text(super::files::shortcut("Ctrl+Q")))
                .on_hover_text("Closes the window - asked first while a change is written")
                .clicked()
            {
                ui.close();
                app.request_quit(&ui.ctx().clone());
            }
        });
}

/// The custom themes read again, on a worker.
pub fn reload(app: &mut super::App) {
    app.appearance.reloading = true;
    app.jobs.spawn("themes", |jobs| {
        let (list, notes) = theme::load_custom();
        jobs.send(crate::jobs::Event::Themes(list, notes), None);
    });
}

/// One theme's preview card, painted in its own colours: the frame and the
/// page, a line of text and of meta, the primary button, a phone's chip,
/// an incoming and an outgoing bubble.
fn preview(ui: &mut Ui, p: &Palette, name: &str, chosen: bool) -> egui::Response {
    let size = egui::vec2(196.0, 112.0);
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    // (painted, so named for a screen reader: review 3, N3-L7)
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, name));
    let now = kit::pal(ui);
    let painter = ui.painter_at(rect.expand(3.0));
    let f = |s: f32| egui::FontId::proportional(s);
    let rr = egui::CornerRadius::same(kit::panel_radius(ui));
    painter.rect_filled(rect, rr, p.bg);
    // the frame: the sidebar's strip
    let side = egui::Rect::from_min_size(rect.min, egui::vec2(34.0, rect.height()));
    painter.rect_filled(
        side,
        egui::CornerRadius {
            nw: rr.nw,
            sw: rr.sw,
            ne: 0,
            se: 0,
        },
        p.chrome,
    );
    let cur = egui::Rect::from_min_size(side.min + egui::vec2(5.0, 22.0), egui::vec2(24.0, 10.0));
    painter.rect_filled(cur, 3.0, p.accent_soft);
    for k in 0..3 {
        let y = side.min.y + 40.0 + k as f32 * 14.0;
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(side.min.x + 8.0, y), egui::vec2(18.0, 4.0)),
            2.0,
            p.rule_strong,
        );
    }
    let x = side.right() + 10.0;
    painter.text(
        egui::pos2(x, rect.min.y + 8.0),
        egui::Align2::LEFT_TOP,
        name,
        f(13.0),
        p.ink,
    );
    painter.text(
        egui::pos2(x, rect.min.y + 26.0),
        egui::Align2::LEFT_TOP,
        "Meta and times",
        f(11.0),
        p.muted,
    );
    let b = egui::Rect::from_min_size(egui::pos2(x, rect.min.y + 44.0), egui::vec2(52.0, 18.0));
    painter.rect_filled(b, 4.0, p.accent);
    painter.text(
        b.center(),
        egui::Align2::CENTER_CENTER,
        "Send",
        f(11.0),
        p.accent_ink,
    );
    let c = egui::Rect::from_min_size(
        egui::pos2(x + 58.0, rect.min.y + 44.0),
        egui::vec2(44.0, 18.0),
    );
    painter.rect_filled(c, 3.0, p.cool_soft);
    painter.text(
        c.center(),
        egui::Align2::CENTER_CENTER,
        "87 %",
        egui::FontId::monospace(10.0),
        p.cool,
    );
    let d = egui::Rect::from_min_size(
        egui::pos2(x + 108.0, rect.min.y + 44.0),
        egui::vec2(36.0, 18.0),
    );
    painter.rect_filled(d, 3.0, p.bad_soft);
    painter.text(
        d.center(),
        egui::Align2::CENTER_CENTER,
        "Flash",
        f(10.0),
        p.bad,
    );
    let bin = egui::Rect::from_min_size(egui::pos2(x, rect.min.y + 70.0), egui::vec2(70.0, 16.0));
    painter.rect_filled(bin, 7.0, p.raised);
    painter.text(
        bin.left_center() + egui::vec2(6.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "Hi there",
        f(10.0),
        p.ink,
    );
    let bout = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 76.0, rect.min.y + 90.0),
        egui::vec2(66.0, 16.0),
    );
    painter.rect_filled(bout, 7.0, p.accent_soft);
    painter.text(
        bout.left_center() + egui::vec2(6.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "On my way",
        f(10.0),
        p.ink,
    );
    painter.rect_stroke(
        rect,
        rr,
        egui::Stroke::new(1.0, p.rule),
        egui::StrokeKind::Inside,
    );
    if chosen {
        // (the picked card: a ring in the window's own focus colour, and a
        // check - never the colour alone)
        painter.rect_stroke(
            rect.expand(2.0),
            rr,
            egui::Stroke::new(2.0, now.accent_strong),
            egui::StrokeKind::Outside,
        );
        let cr = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 22.0, rect.min.y + 6.0),
            egui::vec2(16.0, 16.0),
        );
        painter.circle_filled(cr.center(), 9.0, now.accent);
        kit::paint_icon(&painter, cr.shrink(2.0), Icon::Check, now.accent_ink);
    } else if r.hovered() {
        painter.rect_stroke(
            rect,
            rr,
            egui::Stroke::new(1.0, p.rule_strong),
            egui::StrokeKind::Inside,
        );
    }
    r
}

/// The Settings page (the sidebar's foot, Ctrl+,): sections as tabs inside
/// the page - Appearance, Privacy and messages, Files, Advanced.
pub fn settings_page(ui: &mut Ui, app: &mut super::App) {
    kit::page_header(ui, "Settings", "kept between runs", |_| {});
    let mut s = app.appearance.section;
    kit::segmented(
        ui,
        "settings-section",
        &mut s,
        &[
            (Section::Appearance, "Appearance"),
            (Section::Messages, "Privacy and messages"),
            (Section::Files, "Files"),
            (Section::Advanced, "Advanced"),
        ],
    );
    app.appearance.section = s;
    ui.add_space(kit::SPACE[3]);
    egui::ScrollArea::vertical()
        .id_salt("settings-page")
        .auto_shrink([false, false])
        .show(ui, |ui| match s {
            Section::Appearance => appearance_section(ui, app),
            Section::Messages => messages_section(ui, app),
            Section::Files => files_section(ui, app),
            Section::Advanced => advanced_section(ui, app),
        });
}

fn appearance_section(ui: &mut Ui, app: &mut super::App) {
    let ctx = ui.ctx().clone();
    // (the size first: the scale in reach however many themes - N3-M2)
    let mut reset = false;
    kit::panel(
        ui,
        "Size and motion",
        |ui| {
            if ui.button("Reset appearance").clicked() {
                reset = true;
            }
        },
        |ui| {
            design_controls(ui, &mut app.settings);
            ui.label(kit::meta(ui, "Ctrl+plus, Ctrl+minus, Ctrl+0: the scale"));
            ui.add_space(kit::SPACE[2]);
            let mut reduce = app.appearance.reduce_motion(&app.settings);
            if kit::switch(ui, &mut reduce, "Reduce motion")
                .on_hover_text(
                    "No animations: switches and menus change at once, no pulsing or spinning \
                     (follows the system where it says, until set here)",
                )
                .changed()
            {
                app.settings.reduce_motion = Some(reduce);
            }
            if app.settings.reduce_motion.is_some()
                && ui
                    .small_button("Follow the system again")
                    .on_hover_text("Reduce motion as the system says")
                    .clicked()
            {
                app.settings.reduce_motion = None;
            }
        },
    );
    if reset {
        reset_appearance(&mut app.settings);
    }
    ui.add_space(kit::SPACE[4]);
    let reloading = app.appearance.reloading;
    let mut do_reload = false;
    kit::panel(
        ui,
        "Theme",
        |ui| {
            if ui
                .add_enabled(!reloading, egui::Button::new("Reload custom themes"))
                .on_hover_text(theme::custom_path().display().to_string())
                .clicked()
            {
                do_reload = true;
            }
        },
        |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
                for (id, name) in app.appearance.choices() {
                    let p = app.appearance.preview_palette(&ctx, &id);
                    let chosen = app.settings.theme == id;
                    if preview(ui, &p, &name, chosen)
                        .on_hover_text(format!("{name}: click to use it"))
                        .clicked()
                    {
                        app.settings.theme = id;
                    }
                }
            });
            ui.add_space(kit::SPACE[2]);
            ui.label(kit::meta(
                ui,
                format!(
                    "Follow system switches between Graphite and Daylight with the system. Custom themes: {} - each colour is checked for contrast; the colour names of 0.1 still work (see the README for the format).",
                    theme::custom_path().display()
                ),
            ));
        },
    );
    if do_reload {
        reload(app);
    }
}

fn messages_section(ui: &mut Ui, app: &mut super::App) {
    kit::panel(
        ui,
        "Privacy",
        |_| {},
        |ui| {
            let mut on = app.settings.privacy;
            if kit::switch(ui, &mut on, "Privacy mode: hide names, numbers and texts").changed() {
                // (the cache blocked here, before the list below is made)
                app.set_privacy(on);
            }
            ui.label(kit::meta(
                ui,
                "Also above the Screen page's notification mirror and in Modem/AT. Kept between runs.",
            ));
            if app.settings.privacy {
                ui.add_space(kit::SPACE[1]);
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::meta(
                        ui,
                        "The local cache is neither read nor written while privacy mode is on.",
                    ));
                    if ui.small_button("Clear every phone's cache…").clicked() {
                        app.cache_panel.confirm = Some(crate::cache::Clear::All);
                    }
                });
            }
        },
    );
    // (the open phone's Messages follow the switch: their pane holds it)
    let privacy = app.settings.privacy;
    for s in app.sessions.values_mut() {
        s.messages.privacy = privacy;
    }
    ui.add_space(kit::SPACE[4]);
    kit::panel(
        ui,
        "Messages",
        |_| {},
        |ui| {
            let mut always = app.settings.send_check_known;
            if kit::switch(ui, &mut always, "Ask once before every send")
                .on_hover_text(
                    "Off: a reply in a known one-to-one conversation goes on Enter without the \
                     question. Groups and new numbers always ask.",
                )
                .changed()
            {
                app.settings.send_check_known = always;
            }
            ui.label(kit::meta(
                ui,
                "Off is only for replies in a known one-to-one conversation: groups and new numbers always ask. A send is on disk before it goes and never goes twice, either way.",
            ));
            ui.add_space(kit::SPACE[2]);
            ui.horizontal(|ui| {
                ui.label("Enter in the message box");
                let mut enter = app.settings.enter_sends_sms;
                kit::segmented(
                    ui,
                    "enter-sends",
                    &mut enter,
                    &[
                        (true, "Enter sends, Shift+Enter new line"),
                        (false, "Ctrl+Enter sends"),
                    ],
                );
                app.settings.enter_sends_sms = enter;
            });
        },
    );
    ui.add_space(kit::SPACE[4]);
    cache_confirm(ui, app);
    cache_panel(ui, app);
}

/// Settings → Privacy and messages → Local cache (docs/CACHE.md): the
/// switch, the keyring, the phones with a cache, clear and re-check.
#[derive(Default)]
pub struct CachePanel {
    /// The phones with a cache (None: not listed yet).
    pub list: Option<Vec<buddy_cache::Cached>>,
    pub listing: bool,
    /// What the last clear said (error: true).
    pub note: Option<(String, bool)>,
    /// A clear asked and not confirmed yet.
    pub confirm: Option<crate::cache::Clear>,
    pub busy: bool,
    /// The switch as last seen (turned on again: forgotten phones allowed).
    pub was_on: bool,
    /// The block the list was made under (another: listed again).
    pub listed_under: Option<Option<buddy_cache::Block>>,
}

impl CachePanel {
    pub fn event(&mut self, ev: crate::cache::CacheEvent) {
        match ev {
            crate::cache::CacheEvent::List(l) => {
                self.list = Some(l);
                self.listing = false;
            }
            crate::cache::CacheEvent::Cleared(r) => {
                self.busy = false;
                self.note = Some(match r {
                    Ok(t) => (t, false),
                    Err(e) => (e, true),
                });
            }
        }
    }
}

fn size_text(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / (1u64 << 20) as f64)
    } else {
        format!("{} KB", b.div_ceil(1024))
    }
}

fn cache_panel(ui: &mut Ui, app: &mut super::App) {
    let mut relist = false;
    kit::panel(
        ui,
        "Local cache",
        |ui| {
            if ui
                .add_enabled(!app.cache_panel.listing, egui::Button::new("Refresh"))
                .clicked()
            {
                relist = true;
            }
        },
        |ui| {
            kit::switch(
                ui,
                &mut app.settings.cache,
                "Keep an encrypted local cache of messages, contacts and the call log",
            );
            let keyring = app.cache.keyring_name();
            ui.label(kit::meta(
                ui,
                format!(
                    "The Messages tab then shows a phone's conversations at once and reads only what is new. Each phone has a file of its own; every row in it is encrypted with that phone's key, which only the system's keyring holds ({}). No keyring, no cache - a key is never written to disk. Nothing is read or written in privacy mode.",
                    keyring.unwrap_or("none here: the cache is off")
                ),
            ));
            let blocked = crate::cache::block_of(app.settings.cache, app.settings.privacy);
            if let Some(n) = app.cache.keyring_note() {
                ui.label(kit::meta(ui, format!("Keyring: {n}.")));
            }
            if let Some(b) = blocked {
                ui.label(kit::meta(
                    ui,
                    format!(
                        "Not in use now: {}. The phones below are named by their files only (no keyring is asked, nothing is opened).",
                        b.text()
                    ),
                ));
            }
            ui.add_space(kit::SPACE[2]);
            match &app.cache_panel.list {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(kit::meta(ui, "Listing the phones with a cache…"));
                    });
                }
                Some(l) if l.is_empty() => {
                    ui.label(kit::meta(ui, "No phone has a cache on this computer."));
                }
                Some(l) => {
                    let mut ask = None;
                    for c in l {
                        ui.horizontal_wrapped(|ui| {
                            let name = match &c.label {
                                Some(lb) if blocked.is_none() => {
                                    format!("{} · {}", lb.model, lb.serialno)
                                }
                                _ if blocked.is_some() => format!(
                                    "A phone ({}…, name hidden while the cache is not in use)",
                                    &c.id[..8]
                                ),
                                _ => format!(
                                    "A phone ({}…) whose key the keyring does not give",
                                    &c.id[..8]
                                ),
                            };
                            ui.label(format!("{name} - {}", size_text(c.bytes)));
                            if ui
                                .add_enabled(!app.cache_panel.busy, egui::Button::new("Forget…"))
                                .on_hover_text("Delete this phone's cache and its key")
                                .clicked()
                            {
                                ask = Some(crate::cache::Clear::Forget(c.id.clone()));
                            }
                        });
                    }
                    if ask.is_some() {
                        app.cache_panel.confirm = ask;
                    }
                }
            }
            ui.add_space(kit::SPACE[2]);
            ui.horizontal_wrapped(|ui| {
                let on = app.settings.cache && !app.settings.privacy;
                if ui
                    .add_enabled(on, egui::Button::new("Full re-check"))
                    .on_hover_text(
                        "Every open phone's conversations, messages and contacts read again from the phone and the cache's copy replaced (deletes and edits the quick sync does not see)",
                    )
                    .clicked()
                {
                    for s in app.sessions.values() {
                        if let Some(h) = &s.messages.handle {
                            h.send(crate::messages::MsgCmd::FullCheck);
                        }
                    }
                }
                if ui
                    .add_enabled(!app.cache_panel.busy, egui::Button::new("Clear every phone's cache…"))
                    .on_hover_text("Filled again at the next sync while the cache is on")
                    .clicked()
                {
                    app.cache_panel.confirm = Some(crate::cache::Clear::All);
                }
                if ui
                    .add_enabled(
                        !app.cache_panel.busy && app.settings.cache,
                        egui::Button::new("Clear and turn the cache off…"),
                    )
                    .clicked()
                {
                    app.cache_panel.confirm = Some(crate::cache::Clear::AllAndOff);
                }
            });
            if let Some((t, err)) = &app.cache_panel.note {
                if *err {
                    ui.colored_label(ui.visuals().error_fg_color, t);
                } else {
                    ui.label(kit::meta(ui, t));
                }
            }
        },
    );
    // (listed again when privacy mode or the switch changed: labels only
    // while the cache is in use; those read before are not kept on screen)
    let under = Some(crate::cache::block_of(
        app.settings.cache,
        app.settings.privacy,
    ));
    if relist
        || app.cache_panel.listed_under != under
        || (app.cache_panel.list.is_none() && !app.cache_panel.listing)
    {
        app.cache_panel.listing = true;
        app.cache_panel.listed_under = under;
        if under != Some(None) {
            for c in app.cache_panel.list.iter_mut().flatten() {
                c.label = None;
            }
        }
        crate::cache::list(&app.jobs, &app.cache, under == Some(None));
    }
}

/// The question before a clear (one phone's cache, or every phone's).
fn cache_confirm(ui: &mut Ui, app: &mut super::App) {
    let Some(which) = app.cache_panel.confirm.clone() else {
        return;
    };
    let text = match &which {
        crate::cache::Clear::Forget(_) => {
            "Forget this phone's cache: delete it and its key? It is not kept again until the phone connects anew; its messages, contacts and call log are then read from the phone again."
        }
        crate::cache::Clear::All => {
            "Delete every phone's cache and their keys? While the cache stays on, it is filled again at the next sync (\"Clear and turn the cache off\" stops that)."
        }
        crate::cache::Clear::AllAndOff => {
            "Delete every phone's cache and their keys, and turn the cache off? Nothing is kept until you turn it on again."
        }
    };
    match kit::banner(ui, Banner::Warn, text, &["Delete", "Cancel"], false) {
        Some(0) => {
            app.cache_panel.confirm = None;
            app.cache_panel.busy = true;
            app.cache_panel.note = None;
            if which == crate::cache::Clear::AllAndOff {
                // (off first: nothing is filled again meanwhile)
                app.settings.cache = false;
                app.cache.block(Some(buddy_cache::Block::Off));
            }
            crate::cache::clear(&app.jobs, &app.cache, which);
        }
        Some(_) => app.cache_panel.confirm = None,
        None => {}
    }
    ui.add_space(kit::SPACE[2]);
}

fn files_section(ui: &mut Ui, app: &mut super::App) {
    kit::panel(
        ui,
        "File manager",
        |_| {},
        |ui| {
            ui.checkbox(&mut app.settings.show_up_row, "Show a .. row")
                .on_hover_text(
                    "A \"..\" row at the top of each pane's list: a double click or Enter goes \
                     up one folder (Home goes to it). Never at a root, which has no parent; it is \
                     never selected, copied or deleted.",
                );
            ui.label(kit::meta(
                ui,
                "Hidden files (names with a dot first) are shown with the \"Hidden files\" box above the panes.",
            ));
        },
    );
}

/// "Choose adb…": the path of the adb program, saved in the settings (as
/// fastboot's below; an absolute path only).
pub fn adb_path_row(ui: &mut Ui, app: &mut super::App) {
    ui.horizontal(|ui| {
        let l = ui.label("Choose adb…");
        // (a draft of its own: the path is taken on Enter or when the
        // field loses focus, never per keystroke - a half-typed path that
        // happens to be a file would be run at once)
        let id = ui.make_persistent_id("adb_path_draft");
        let mut text: String = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| {
            app.settings
                .adb
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        });
        let r = ui
            .add(
                egui::TextEdit::singleline(&mut text)
                    .hint_text("absolute path of adb (adb.exe); Enter to apply")
                    .desired_width(360.0),
            )
            .labelled_by(l.id);
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // (Escape: the draft is discarded, the saved path shows again)
            ui.data_mut(|d| d.remove::<String>(id));
        } else if r.lost_focus() {
            let t = text.trim();
            let new = (!t.is_empty()).then(|| std::path::PathBuf::from(t));
            if new != app.settings.adb {
                app.settings.adb = new;
            }
            ui.data_mut(|d| d.remove::<String>(id));
        } else if r.has_focus() || r.changed() {
            ui.data_mut(|d| d.insert_temp(id, text));
        } else {
            // (not being edited: a draft left from before is not kept)
            ui.data_mut(|d| d.remove::<String>(id));
        }
    });
    if let Some(p) = &app.settings.adb
        && !p.is_absolute()
    {
        ui.label(kit::meta(ui, "Not used: the path must be absolute."));
    }
}

fn advanced_section(ui: &mut Ui, app: &mut super::App) {
    // (the ADB server: started when none runs - src/adbstart.rs)
    kit::panel(
        ui,
        "ADB server",
        |_| {},
        |ui| {
            ui.checkbox(
                &mut app.settings.adb_autostart,
                "Start the ADB server automatically",
            );
            ui.label(kit::meta(
                ui,
                "Only when nothing answers on this computer's adb port; another tool's server is never stopped or restarted.",
            ));
            if crate::adbstart::off_for_run() {
                ui.label(kit::meta(ui, "Off for this run: --no-adb-autostart."));
            }
            // (no file lookup here: a frame never waits for a disk)
            match &app.adb_note {
                Some(crate::adbstart::Note::NotFound) => {
                    ui.label(crate::adbstart::not_found_text());
                }
                Some(crate::adbstart::Note::PortInUse) => {
                    ui.label("The port is held by another program that is not an ADB server.");
                }
                Some(crate::adbstart::Note::Failed(why)) => {
                    ui.label(format!("The last start did not work: {why}"));
                }
                _ => {}
            }
            adb_path_row(ui, app);
        },
    );
    // (fastboot: where it was found, or why not - and a path of its own, as
    // started from the Finder PATH has no Homebrew: 012-ui L8)
    kit::panel(
        ui,
        "fastboot",
        |_| {},
        |ui| {
            match &app.fastboot {
                Some(f) => ui.label(format!("Found: {}", f.path.display())),
                None => ui.label(
                    "Not found (not on PATH, not in the Android SDK's platform-tools, not in Homebrew's folders): bootloader phones are not shown. Give its path:",
                ),
            };
            ui.horizontal(|ui| {
                let l = ui.label("fastboot program:");
                let mut text = app
                    .settings
                    .fastboot
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text("found by itself")
                            .desired_width(360.0),
                    )
                    .labelled_by(l.id);
                if r.changed() {
                    let t = text.trim();
                    app.settings.fastboot = (!t.is_empty()).then(|| std::path::PathBuf::from(t));
                }
            });
            ui.label(kit::meta(
                ui,
                "Used from the next start (BUDDY_FASTBOOT also names it).",
            ));
        },
    );
}

/// The appearance notice (themes that could not be used), as a banner.
pub fn notice_bar(ui: &mut Ui, app: &mut super::App) {
    let Some(t) = app.appearance.notice.clone() else {
        return;
    };
    if kit::banner(
        ui,
        Banner::Cool,
        &format!("Appearance: {t}"),
        &["OK"],
        false,
    )
    .is_some()
    {
        app.appearance.notice = None;
    }
    ui.add_space(4.0);
}
