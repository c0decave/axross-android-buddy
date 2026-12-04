//! How the window looks: the View menu, the Settings window (with a live
//! preview of every theme) and keeping the theme the settings name in the
//! window (crate::theme). Choosing applies at once: only styles are built,
//! in memory; the custom themes' file is read before the window opens and,
//! on "Reload", by a worker.

use egui::{RichText, Ui};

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
    applied: Option<(String, u32, String, u8, u64)>,
    generation: u64,
    pub settings_open: bool,
    pub reloading: bool,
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

    /// The settings' theme into the window, when it is not there yet.
    /// Unknown or broken values: Follow system / the defaults, and said.
    pub fn ensure(&mut self, ctx: &egui::Context, st: &mut crate::settings::Settings) {
        let key = (
            st.theme.clone(),
            st.ui_scale.to_bits(),
            st.density.clone(),
            st.rounding,
            self.generation,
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
        let (design, notes) = theme::design_of(st.ui_scale, &st.density, st.rounding);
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
        theme::apply(ctx, &choice, &design);
        self.applied = Some((
            st.theme.clone(),
            st.ui_scale.to_bits(),
            st.density.clone(),
            st.rounding,
            self.generation,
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

/// The design controls (shared by the View menu and Settings).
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
        ui.label(format!("{pct:.0} %"));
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
        ui.radio_value(&mut compact, false, "Comfortable");
        ui.radio_value(&mut compact, true, "Compact");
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
        ui.label(format!("{r} pt"));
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
/// comfortable, the usual corners.
pub fn reset_appearance(st: &mut crate::settings::Settings) {
    let d = crate::settings::Settings::default();
    st.theme = d.theme;
    st.ui_scale = d.ui_scale;
    st.density = d.density;
    st.rounding = d.rounding;
}

/// The View menu (in the top bar). The design first and a reset, so the
/// scale stays in reach however many themes there are (N3-M2); the themes
/// in a list of their own that scrolls.
pub fn view_menu(ui: &mut Ui, app: &mut super::App) {
    ui.menu_button("View", |ui| {
        design_controls(ui, &mut app.settings);
        if ui
            .button("Reset appearance")
            .on_hover_text("Follow system, 100 %, comfortable (Ctrl+0: the scale only)")
            .clicked()
        {
            reset_appearance(&mut app.settings);
        }
        ui.separator();
        ui.label(RichText::new("Theme").strong());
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
        ui.separator();
        if ui.button("Settings…").clicked() {
            app.appearance.settings_open = true;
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
            .button("Connection log…")
            .on_hover_text("Why phones were lost or the ADB server went away (this run only)")
            .clicked()
        {
            app.conn_log_open = true;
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

/// One theme's preview card: its surfaces, text, a button, the danger
/// colour, a bubble and a shell line, painted in its own colours.
fn preview(ui: &mut Ui, p: &Palette, name: &str, chosen: bool) -> egui::Response {
    let size = egui::vec2(180.0, 96.0);
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    // (painted, so named for a screen reader: review 3, N3-L7)
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, name));
    let painter = ui.painter_at(rect);
    let f = |s: f32| egui::FontId::proportional(s);
    painter.rect_filled(rect, 6.0, p.bg);
    painter.rect_stroke(
        rect,
        6.0,
        egui::Stroke::new(
            if chosen { 3.0 } else { 1.0 },
            if chosen { p.accent } else { p.widget_stroke },
        ),
        egui::StrokeKind::Inside,
    );
    let x = rect.min.x + 8.0;
    painter.text(
        egui::pos2(x, rect.min.y + 6.0),
        egui::Align2::LEFT_TOP,
        name,
        f(13.0),
        p.text_strong,
    );
    painter.text(
        egui::pos2(x, rect.min.y + 24.0),
        egui::Align2::LEFT_TOP,
        "Text and weak text",
        f(11.0),
        p.text,
    );
    let b = egui::Rect::from_min_size(egui::pos2(x, rect.min.y + 42.0), egui::vec2(56.0, 18.0));
    painter.rect_filled(b, 3.0, p.widget);
    painter.text(
        b.center(),
        egui::Align2::CENTER_CENTER,
        "Button",
        f(11.0),
        p.text,
    );
    let d = egui::Rect::from_min_size(
        egui::pos2(x + 62.0, rect.min.y + 42.0),
        egui::vec2(50.0, 18.0),
    );
    painter.rect_filled(d, 3.0, p.danger_bg);
    painter.text(
        d.center(),
        egui::Align2::CENTER_CENTER,
        "Flash",
        f(11.0),
        p.danger_text,
    );
    let s = egui::Rect::from_min_size(
        egui::pos2(x + 118.0, rect.min.y + 42.0),
        egui::vec2(46.0, 18.0),
    );
    painter.rect_filled(s, 3.0, p.accent);
    painter.text(
        s.center(),
        egui::Align2::CENTER_CENTER,
        "Sel",
        f(11.0),
        p.accent_text,
    );
    let bub = egui::Rect::from_min_size(egui::pos2(x, rect.min.y + 66.0), egui::vec2(72.0, 20.0));
    painter.rect_filled(bub, 6.0, p.bubble_in);
    painter.text(
        bub.center(),
        egui::Align2::CENTER_CENTER,
        "Hi!",
        f(11.0),
        p.bubble_text,
    );
    let sh = egui::Rect::from_min_size(
        egui::pos2(x + 78.0, rect.min.y + 66.0),
        egui::vec2(86.0, 20.0),
    );
    painter.rect_filled(sh, 2.0, p.shell_bg);
    painter.text(
        sh.left_center() + egui::vec2(4.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "$ ls",
        egui::FontId::monospace(11.0),
        p.shell_text,
    );
    r
}

/// The Settings window: the themes as previews (a click applies), the
/// design, the custom themes' file.
pub fn settings_window(ctx: &egui::Context, app: &mut super::App) {
    let mut open = app.appearance.settings_open;
    egui::Window::new("Settings")
        .open(&mut open)
        .resizable(true)
        .vscroll(true)
        .default_width(620.0)
        .show(ctx, |ui| {
            // the design first: the scale in reach however many themes
            ui.heading("Design");
            design_controls(ui, &mut app.settings);
            if ui.button("Reset appearance").clicked() {
                reset_appearance(&mut app.settings);
            }
            ui.separator();
            ui.heading("Theme");
            ui.horizontal_wrapped(|ui| {
                for (id, name) in app.appearance.choices() {
                    let p = app.appearance.preview_palette(ctx, &id);
                    let chosen = app.settings.theme == id;
                    if preview(ui, &p, &name, chosen)
                        .on_hover_text(format!("{name}: click to use it"))
                        .clicked()
                    {
                        app.settings.theme = id;
                    }
                }
            });
            ui.separator();
            ui.label(format!(
                "Custom themes: {} (see the README for the format)",
                theme::custom_path().display()
            ));
            if ui
                .add_enabled(
                    !app.appearance.reloading,
                    egui::Button::new("Reload custom themes"),
                )
                .clicked()
            {
                reload(app);
            }
            ui.separator();
            ui.heading("File manager");
            ui.checkbox(&mut app.settings.show_up_row, "Show a .. row")
                .on_hover_text(
                    "A \"..\" row at the top of each pane's list: a double click or Enter goes \
                     up one folder (Home goes to it). Never at a root, which has no parent; it is \
                     never selected, copied or deleted.",
                );
            ui.label(
                RichText::new(
                    "Hidden files (names with a dot first) are shown with the \"Hidden files\" box above the panes.",
                )
                .weak()
                .small(),
            );
            ui.separator();
            // (fastboot: where it was found, or why not - and a path of its
            // own, as started from the Finder PATH has no Homebrew: 012-ui L8)
            ui.heading("fastboot");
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
            ui.label(
                RichText::new("Used from the next start (BUDDY_FASTBOOT also names it).")
                    .weak()
                    .small(),
            );
        });
    app.appearance.settings_open = open;
}

/// The appearance notice (themes that could not be used), as a bar.
pub fn notice_bar(ui: &mut Ui, app: &mut super::App) {
    let Some(t) = app.appearance.notice.clone() else {
        return;
    };
    let pal = theme::palette(ui.ctx());
    egui::Frame::new()
        .fill(pal.notice_bg)
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("Appearance: {t}")).color(pal.notice_text));
                if ui.small_button("OK").clicked() {
                    app.appearance.notice = None;
                }
            });
        });
}
