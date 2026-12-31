//! The window's spine (DESIGN.md 4): the sidebar with the phone switcher
//! (its picker: every phone with its connection and state, Alt+1…9), the
//! pages in sections (Phone, Inspect, Tools, Boot and root; a phone in
//! fastboot mode has its own), All phones and Settings; the status bar
//! (the last result, the jobs, the ADB server); the "go to or do" box
//! (Ctrl+K); the keyboard sheet (F1); and the start page - where the user
//! left off (the last phone and its page). Everything here only draws and
//! reads state: no file, no socket, no wait (the GUI thread's rule).

use egui::{
    Align, CornerRadius, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::kit::{self, Icon};
use super::{App, Tab};
use crate::jobs::DeviceKey;

/// The sidebar's width (DESIGN.md 2.4).
pub const SIDEBAR_W: f32 = 248.0;

/// The folded sidebar's width: icons only (review net-8 R8-6).
pub const RAIL_W: f32 = 56.0;

/// A window narrower than this many points folds the sidebar to the icon
/// rail by itself (unless the user unfolded it): the pages need room, and
/// at the largest scale the least window is only 720 points wide.
pub const NARROW_BELOW: f32 = 900.0;

/// How the sidebar is shown: by the window's width, or as the user chose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarMode {
    /// Folded when the window is narrower than [`NARROW_BELOW`].
    #[default]
    Auto,
    /// Full width, whatever the window.
    Full,
    /// Icons only, whatever the window.
    Rail,
}

impl SidebarMode {
    /// Whether the sidebar is the icon rail in a window `width` points wide.
    pub fn is_rail(self, width: f32) -> bool {
        match self {
            SidebarMode::Auto => width < NARROW_BELOW,
            SidebarMode::Full => false,
            SidebarMode::Rail => true,
        }
    }
}

/// The sidebar's width now (what the panel is given).
pub fn sidebar_width(app: &App, window_width: f32) -> f32 {
    if app.nav.sidebar.is_rail(window_width) {
        RAIL_W
    } else {
        SIDEBAR_W
    }
}

fn rail_id() -> egui::Id {
    egui::Id::unique("sidebar-rail")
}

/// Whether the sidebar being drawn is the rail (set by [`sidebar`]).
fn in_rail(ui: &Ui) -> bool {
    ui.ctx()
        .data(|d| d.get_temp::<bool>(rail_id()))
        .unwrap_or(false)
}

/// The navigation's own state.
#[derive(Default)]
pub struct Nav {
    /// The phone picker (Ctrl+P) is open.
    pub picker_open: bool,
    /// The "go to or do" box (Ctrl+K): its text and the highlighted row.
    pub palette: Option<(String, usize)>,
    /// The keyboard sheet (F1).
    pub keys_open: bool,
    /// The start page was restored (once, when the phones are listed).
    pub restored: bool,
    /// The search the Messages page should take the focus for (Ctrl+F).
    pub find: bool,
    /// A phone in fastboot mode: its "Bootloader info" page (else its
    /// "Fastboot" page).
    pub fb_info: bool,
    /// The jobs list (a click on the status bar's jobs).
    pub jobs_open: bool,
    /// The sidebar's width: by the window, or as the user folded or
    /// unfolded it (review net-8 R8-6).
    pub sidebar: SidebarMode,
    /// The picker just opened: the focus goes to its current phone.
    pub picker_focus: bool,
}

/// A page's section in the sidebar.
pub const SECTIONS: &[(&str, &[Tab])] = &[
    (
        "Phone",
        &[
            Tab::Screen,
            Tab::Messages,
            Tab::Clipboard,
            Tab::Files,
            Tab::Apps,
            Tab::Backup,
        ],
    ),
    (
        "Inspect",
        &[
            Tab::Info,
            Tab::Health,
            Tab::Network,
            Tab::Certs,
            Tab::Logcat,
        ],
    ),
    (
        "Tools",
        &[Tab::Shell, Tab::Modem, Tab::Companion, Tab::Tools],
    ),
    ("Boot and root", &[Tab::Boot]),
];

/// Ctrl+1 … Ctrl+9 (DESIGN.md 4.2).
pub const CTRL_DIGITS: [Tab; 9] = [
    Tab::Screen,
    Tab::Messages,
    Tab::Files,
    Tab::Apps,
    Tab::Info,
    Tab::Network,
    Tab::Certs,
    Tab::Logcat,
    Tab::Shell,
];

impl Tab {
    /// Its id in the settings (the start page).
    pub fn id(self) -> &'static str {
        match self {
            Tab::Screen => "screen",
            Tab::Messages => "messages",
            Tab::Companion => "companion",
            Tab::Files => "files",
            Tab::Network => "network",
            Tab::Modem => "modem",
            Tab::Certs => "certs",
            Tab::Apps => "apps",
            Tab::Logcat => "logcat",
            Tab::Shell => "shell",
            Tab::Health => "health",
            Tab::Info => "info",
            Tab::Tools => "tools",
            Tab::Clipboard => "clipboard",
            Tab::Boot => "boot",
            Tab::Backup => "backup",
        }
    }

    /// The page of an id (None: not one).
    pub fn of_id(id: &str) -> Option<Tab> {
        Tab::ALL.iter().copied().find(|t| t.id() == id)
    }

    /// Its icon in the sidebar.
    pub fn icon(self) -> Icon {
        match self {
            Tab::Screen => Icon::Screen,
            Tab::Messages => Icon::Messages,
            Tab::Companion => Icon::Companion,
            Tab::Files => Icon::Files,
            Tab::Network => Icon::Network,
            Tab::Modem => Icon::Modem,
            Tab::Certs => Icon::Cert,
            Tab::Apps => Icon::Apps,
            Tab::Logcat => Icon::Logcat,
            Tab::Shell => Icon::Shell,
            Tab::Health => Icon::Pulse,
            Tab::Info => Icon::Info,
            Tab::Tools => Icon::Edit,
            Tab::Clipboard => Icon::Copy,
            Tab::Boot => Icon::Fastboot,
            Tab::Backup => Icon::Backup,
        }
    }

    /// What the page is for (the "go to" box and the tooltips).
    pub fn what(self) -> &'static str {
        match self {
            Tab::Screen => "the live screen, input, notifications",
            Tab::Messages => "SMS and MMS conversations, contacts, the outbox",
            Tab::Companion => "the companion app: install, update, permissions",
            Tab::Files => "the phone's files and this computer's",
            Tab::Network => "connections, ports, DNS",
            Tab::Modem => "the radio, the SIMs, the AT terminal",
            Tab::Certs => "certificate authorities",
            Tab::Apps => "installed apps, APKs",
            Tab::Logcat => "the phone's log",
            Tab::Shell => "a shell on the phone",
            Tab::Health => "battery, storage, CPU, signal",
            Tab::Info => "the model, Android, storage, the companion",
            Tab::Tools => "quick switches and the bug report",
            Tab::Clipboard => "the phone's clipboard and this computer's, text and pictures",
            Tab::Boot => "bootloader, recovery, root",
            Tab::Backup => "media backup, messages and contacts export, call log",
        }
    }
}

/// The last page the window showed for a phone becomes the start page.
pub fn remember(app: &mut App) {
    if let Some(key) = &app.selected
        && let Some(s) = app.sessions.get(key)
        && s.present
    {
        let phone = crate::logfile::serial(&key.serial);
        if app.settings.last_phone.as_deref() != Some(phone.as_str()) {
            app.settings.last_phone = Some(phone);
        }
        let page = s.tab.id();
        if app.settings.last_page.as_deref() != Some(page) {
            app.settings.last_page = Some(page.to_owned());
        }
    }
}

/// The start page (once, when the phones are listed first): the phone the
/// user left off on, at its page - else, with several phones, All phones.
pub fn restore(app: &mut App) {
    if app.nav.restored || !app.have_list {
        return;
    }
    let tab = app.settings.last_page.as_deref().and_then(Tab::of_id);
    let usable: Vec<DeviceKey> = app
        .devices
        .iter()
        .filter(|e| e.state.usable())
        .map(DeviceKey::of)
        .collect();
    // (no phone yet: the start page waits for the first)
    if usable.is_empty() {
        return;
    }
    app.nav.restored = true;
    let last = app.settings.last_phone.clone();
    let found = last.and_then(|h| {
        usable
            .iter()
            .find(|k| crate::logfile::serial(&k.serial) == h)
            .cloned()
    });
    // (a phone already chosen - the only one, or by hand - is kept: the
    // start page never takes a choice back)
    match (app.selected.clone(), found) {
        (Some(sel), found) => {
            let same = found.as_ref() == Some(&sel) || (found.is_none() && usable.len() == 1);
            if same && let (Some(t), Some(s)) = (tab, app.sessions.get_mut(&sel)) {
                s.tab = t;
            }
        }
        (None, Some(k)) => {
            app.selected = Some(k.clone());
            app.multi.open = false;
            if let (Some(t), Some(s)) = (tab, app.sessions.get_mut(&k)) {
                s.tab = t;
            }
        }
        // (several phones, none to come back to: no phone chosen - the
        // page is All phones)
        (None, None) => {}
    }
}

// --- keys ---------------------------------------------------------------------------------

/// The window's keys (DESIGN.md 4.2), taken before the pages see them:
/// Ctrl+K, Ctrl+P, Alt+1…9, Ctrl+1…9, Ctrl+comma, F1, Ctrl+N, Ctrl+F. On
/// the live screen (its keyboard goes to the phone) Ctrl+digit, Ctrl+N and
/// Ctrl+F are the phone's; in a terminal with the focus every one of them
/// is (Ctrl+K and Ctrl+P are the shell's own - Ctrl+Shift+E leaves it).
pub fn keys(app: &mut App, ctx: &egui::Context) {
    use egui::{Key, Modifiers};
    let live = app
        .selected
        .as_ref()
        .and_then(|k| app.sessions.get(k))
        .is_some_and(|s| s.tab == Tab::Screen && s.screen.link.is_some());
    let modal = app.ask.is_some() || app.quit_ask;
    let term = app
        .selected
        .as_ref()
        .and_then(|k| app.sessions.get(k))
        .is_some_and(|s| s.tab == Tab::Shell && s.shell.has_focus())
        && page_is_phone(app);
    if term {
        return;
    }
    let (palette, picker, settings, sheet) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::COMMAND, Key::K),
            i.consume_key(Modifiers::COMMAND, Key::P),
            !live && i.consume_key(Modifiers::COMMAND, Key::Comma),
            i.consume_key(Modifiers::NONE, Key::F1),
        )
    });
    if modal {
        return;
    }
    if palette {
        app.nav.palette = match app.nav.palette {
            Some(_) => None,
            None => Some((String::new(), 0)),
        };
    }
    if picker {
        app.nav.picker_open = !app.nav.picker_open;
        app.nav.picker_focus = app.nav.picker_open;
    }
    if settings {
        app.appearance.settings_open = true;
    }
    if sheet {
        app.nav.keys_open = !app.nav.keys_open;
    }
    const DIGITS: [egui::Key; 9] = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    for (n, d) in DIGITS.iter().enumerate() {
        if ctx.input_mut(|i| i.consume_key(Modifiers::ALT, *d)) {
            pick_phone_n(app, n);
        }
        if !live && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, *d)) {
            go(app, CTRL_DIGITS[n]);
        }
    }
    if !live {
        // (Ctrl+F in Logcat: its Find field)
        let on_logcat = app
            .selected
            .as_ref()
            .and_then(|k| app.sessions.get(k))
            .is_some_and(|s| s.tab == Tab::Logcat)
            && page_is_phone(app);
        if on_logcat
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
            && let Some(s) = app.selected.clone().and_then(|k| app.sessions.get_mut(&k))
        {
            s.logcat.focus_find = true;
        }
        // (Ctrl+F in Files: the focused pane's filter; in Apps: the
        // "Install APK…" browser's filter while it is open, else the
        // list's search - 0.2.1)
        let tab = app
            .selected
            .as_ref()
            .and_then(|k| app.sessions.get(k))
            .map(|s| s.tab)
            .filter(|_| page_is_phone(app));
        if matches!(tab, Some(Tab::Files) | Some(Tab::Apps))
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
            && let Some(s) = app.selected.clone().and_then(|k| app.sessions.get_mut(&k))
        {
            if tab == Some(Tab::Files) {
                s.files.focus_filter();
            } else {
                s.apps.focus_filter();
            }
        }
        let on_messages = app
            .selected
            .as_ref()
            .and_then(|k| app.sessions.get(k))
            .is_some_and(|s| s.tab == Tab::Messages)
            && page_is_phone(app);
        if on_messages {
            let (n, f) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::COMMAND, Key::N),
                    i.consume_key(Modifiers::COMMAND, Key::F),
                )
            });
            if let Some(s) = app.selected.clone().and_then(|k| app.sessions.get_mut(&k)) {
                if n {
                    s.messages.new_message();
                }
                if f {
                    s.messages.focus_search = true;
                }
            }
        }
    }
}

/// Whether a phone's page is shown (not Settings, All phones, fastboot,
/// the serial modems).
pub fn page_is_phone(app: &App) -> bool {
    !app.appearance.settings_open
        && !app.multi.open
        && app.selected_fb.is_none()
        && !app.pc_modem_shown
        && !app.pc_fetch_shown
        && app.selected.is_some()
}

/// The phones in the picker's order (Alt+1 is the first).
pub fn phone_keys(app: &App) -> Vec<DeviceKey> {
    app.devices.iter().map(DeviceKey::of).collect()
}

fn pick_phone_n(app: &mut App, n: usize) {
    if let Some(k) = phone_keys(app).get(n).cloned() {
        pick_phone(app, k);
    }
}

/// A phone chosen (the picker, Alt+digit, the "go to" box): its pages.
pub fn pick_phone(app: &mut App, k: DeviceKey) {
    app.selected = Some(k);
    app.selected_fb = None;
    app.pc_modem_shown = false;
    app.pc_fetch_shown = false;
    app.multi.open = false;
    app.appearance.settings_open = false;
    app.nav.picker_open = false;
}

/// A page chosen for the phone shown.
pub fn go(app: &mut App, t: Tab) {
    app.appearance.settings_open = false;
    app.multi.open = false;
    app.pc_modem_shown = false;
    app.pc_fetch_shown = false;
    app.selected_fb = None;
    if app.selected.is_none() {
        // (no phone chosen: the first usable one)
        app.selected = app
            .devices
            .iter()
            .find(|e| e.state.usable())
            .map(DeviceKey::of);
    }
    if let Some(s) = app.selected.clone().and_then(|k| app.sessions.get_mut(&k)) {
        s.tab = t;
    }
}

// --- the sidebar --------------------------------------------------------------------------

/// The phone's name as the window shows it: its model, else its serial.
pub fn phone_name(model: &str, serial: &str) -> String {
    if model.is_empty() {
        serial.to_owned()
    } else {
        model.replace('_', " ")
    }
}

/// How a phone is connected, in a word.
pub fn via(serial: &str) -> &'static str {
    if crate::wifi::is_wireless(serial) {
        "Wi-Fi"
    } else if serial.starts_with("emulator-") {
        "Emulator"
    } else {
        "USB"
    }
}

/// The sidebar: the wordmark and the app menu, the switcher, All phones,
/// the sections, Settings at the foot.
pub fn sidebar(app: &mut App, ui: &mut Ui) {
    let p = kit::pal(ui);
    let rail = app.nav.sidebar.is_rail(ui.ctx().content_rect().width());
    ui.ctx().data_mut(|d| d.insert_temp(rail_id(), rail));
    ui.add_space(kit::SPACE[2]);
    let fold = |ui: &mut Ui, app: &mut App| {
        let (glyph, tip) = if rail {
            ("\u{00bb}", "Unfold the sidebar (labels beside the icons)")
        } else {
            ("\u{00ab}", "Fold the sidebar to icons")
        };
        let r = ui.add(egui::Button::new(glyph).small()).on_hover_text(tip);
        r.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                if rail {
                    "Unfold the sidebar"
                } else {
                    "Fold the sidebar"
                },
            )
        });
        if r.clicked() {
            app.nav.sidebar = if rail {
                SidebarMode::Full
            } else {
                SidebarMode::Rail
            };
        }
    };
    if rail {
        ui.vertical_centered(|ui| {
            kit::icon(ui, Icon::Phones, p.accent_strong);
            fold(ui, app);
            super::appearance::app_menu(ui, app);
        });
    } else {
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            kit::icon(ui, Icon::Phones, p.accent_strong);
            ui.label(kit::medium("axross buddy").color(p.ink));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                super::appearance::app_menu(ui, app);
                fold(ui, app);
            });
        });
    }
    ui.add_space(kit::SPACE[1]);
    switcher(app, ui);
    ui.add_space(kit::SPACE[1]);
    let phones = app.devices.len() + app.fb_devices.len();
    let all_on = app.multi.open && !app.appearance.settings_open;
    if nav_row(
        ui,
        Icon::Phones,
        "All phones",
        all_on,
        true,
        Some(phones as u64),
        None,
    )
    .on_hover_text(if in_rail(ui) {
        "All phones: every phone, its connection and state; actions on several at once"
    } else {
        "Every phone, its connection and state; actions on several at once"
    })
    .clicked()
    {
        app.multi.open = true;
        app.appearance.settings_open = false;
        app.selected_fb = None;
        app.pc_modem_shown = false;
        app.pc_fetch_shown = false;
    }
    let fastboot = app.selected_fb.is_some() && !app.appearance.settings_open;
    let session = app.selected.clone().and_then(|k| app.sessions.get(&k));
    let ready = session.is_some_and(|s| s.ready().is_some());
    let tab_now = session.map(|s| s.tab);
    let unread: u64 = session
        .map(|s| s.messages.threads.iter().map(|t| t.unread).sum())
        .unwrap_or(0);
    let phone_page = page_is_phone(app);
    let live = session.is_some_and(|s| s.clip.is_live());
    let mut chosen: Option<Tab> = None;
    egui::ScrollArea::vertical()
        .id_salt("sidebar")
        .auto_shrink([false, true])
        .max_height((ui.available_height() - 52.0).max(120.0))
        .show(ui, |ui| {
            if fastboot {
                // (a phone in fastboot mode: only what makes sense there -
                // DESIGN.md 4.1)
                section_label(ui, "Fastboot mode");
                let info = app.nav.fb_info;
                if nav_row(ui, Icon::Fastboot, "Fastboot", !info, true, None, None)
                    .on_hover_text("Flash, erase, unlock and lock - each asked first")
                    .clicked()
                {
                    app.nav.fb_info = false;
                }
                if nav_row(ui, Icon::Info, "Bootloader info", info, true, None, None)
                    .on_hover_text("Every variable the bootloader answers")
                    .clicked()
                {
                    app.nav.fb_info = true;
                }
                return;
            }
            if app.pc_modem_shown {
                section_label(ui, "This computer");
                nav_row(ui, Icon::Modem, "Serial modems", true, true, None, None);
            }
            if app.pc_fetch_shown {
                section_label(ui, "This computer");
                nav_row(ui, Icon::Apps, "Fetch APK", true, true, None, None);
            }
            for (name, tabs) in SECTIONS {
                section_label(ui, name);
                for t in *tabs {
                    let on = phone_page && tab_now == Some(*t);
                    let count = (*t == Tab::Messages && unread > 0).then_some(unread);
                    let key = CTRL_DIGITS
                        .iter()
                        .position(|c| c == t)
                        .map(|n| format!("Ctrl+{}", n + 1));
                    let r = nav_row(ui, t.icon(), t.label(), on, ready, count, key.as_deref());
                    if *t == Tab::Clipboard && live {
                        live_mark(ui, &r, on);
                    }
                    let r = if ready && in_rail(ui) {
                        r.on_hover_text(format!("{}: {}", t.label(), t.what()))
                    } else if ready {
                        r.on_hover_text(t.what())
                    } else {
                        r.on_hover_text(format!(
                            "{}: {} - a phone must be connected and ready",
                            t.label(),
                            t.what()
                        ))
                    };
                    if r.clicked() {
                        chosen = Some(*t);
                    }
                }
            }
        });
    if let Some(t) = chosen {
        go(app, t);
    }
    // the foot: Settings
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.add_space(kit::SPACE[2]);
        let on = app.appearance.settings_open;
        if nav_row(
            ui,
            Icon::Settings,
            "Settings",
            on,
            true,
            None,
            Some("Ctrl+,"),
        )
        .on_hover_text("Settings (Ctrl+,)")
        .clicked()
        {
            app.appearance.settings_open = true;
        }
        let y = ui.min_rect().top() - 4.0;
        ui.painter()
            .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.rule));
    });
}

/// The Clipboard row while its phone's clips move by themselves: a dot,
/// and said in its name.
fn live_mark(ui: &Ui, r: &egui::Response, current: bool) {
    let p = kit::pal(ui);
    r.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, current, "Clipboard, live")
    });
    ui.painter()
        .circle_filled(pos2(r.rect.right() - 8.0, r.rect.top() + 7.0), 3.5, p.warn);
}

/// A section's label in the sidebar (named "<name> pages" for a screen
/// reader: the visible word alone is a page's or a button's elsewhere).
fn section_label(ui: &mut Ui, name: &str) {
    let p = kit::pal(ui);
    ui.add_space(kit::SPACE[2]);
    if in_rail(ui) {
        // (the rail has no room for words: a rule between the sections; the
        // heading stays in the accessibility tree)
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
        let label = format!("{name} pages");
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, &label));
        ui.painter()
            .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.rule));
        return;
    }
    let galley = egui::WidgetText::from(kit::medium(name).small()).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        ui.available_width(),
        egui::TextStyle::Small,
    );
    let (rect, r) = ui.allocate_exact_size(
        vec2(ui.available_width(), galley.size().y + 4.0),
        Sense::hover(),
    );
    let label = format!("{name} pages");
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, &label));
    ui.painter()
        .galley(pos2(rect.left() + 8.0, rect.top()), galley, p.muted);
}

/// A row of the sidebar (32 pt): icon, label, a count or a key hint;
/// hover raised 2, current accent soft with its icon in the accent and
/// 500 weight; off (55 %) with its reason in the tooltip.
fn nav_row(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    current: bool,
    enabled: bool,
    count: Option<u64>,
    key: Option<&str>,
) -> egui::Response {
    let p = kit::pal(ui);
    // (26 pt: every page of 0.2.0 fits a 1280 x 800 window unscrolled)
    let h = (kit::control_h(ui) - 6.0).max(24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let rail = in_rail(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), h), sense);
    // (the count painted beside it is in its name too: "Messages, 5 unread",
    // "All phones, 2 connected" - review 0.2.0 UI L3)
    let name = match (count, icon) {
        (Some(n), Icon::Phones) => format!("{label}, {n} connected"),
        (Some(n), _) => format!("{label}, {n} unread"),
        (None, _) => label.to_owned(),
    };
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, current, &name));
    if !ui.is_rect_visible(rect) {
        return r;
    }
    let painter = ui.painter();
    let rr = CornerRadius::same(kit::radius(ui));
    if current {
        painter.rect_filled(rect, rr, p.accent_soft);
    } else if enabled && r.hovered() {
        painter.rect_filled(rect, rr, p.raised_2);
    }
    let dim = |c: Colour| if enabled { c } else { p.disabled(c) };
    let icon_c = if current { p.accent_strong } else { p.ink_2 };
    kit::paint_icon(
        painter,
        Rect::from_center_size(
            pos2(
                if rail {
                    rect.center().x
                } else {
                    rect.left() + 8.0 + 8.0
                },
                rect.center().y,
            ),
            vec2(16.0, 16.0),
        ),
        icon,
        dim(icon_c),
    );
    if rail {
        // (icons only: the label is the tooltip - the callers add it - and
        // the accessibility name; a count is in the name and a dot)
        if let Some(n) = count
            && n > 0
            && icon != Icon::Phones
        {
            painter.circle_filled(
                pos2(rect.right() - 8.0, rect.top() + 7.0),
                3.5,
                p.accent_strong,
            );
        }
        return r;
    }
    let text = if current {
        kit::medium(label).color(p.ink)
    } else if r.hovered() {
        RichText::new(label).color(p.ink)
    } else {
        RichText::new(label).color(p.ink_2)
    };
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        rect.width() - 80.0,
        egui::TextStyle::Body,
    );
    let tc = if current || r.hovered() {
        p.ink
    } else {
        p.ink_2
    };
    painter.galley(
        pos2(rect.left() + 36.0, rect.center().y - galley.size().y / 2.0),
        galley,
        dim(tc),
    );
    if let Some(n) = count {
        kit::paint_count(ui, painter, pos2(rect.right() - 8.0, rect.center().y), n);
    } else if let Some(k) = key
        && (r.hovered() || current)
    {
        let g = painter.layout_no_wrap(k.to_owned(), egui::FontId::monospace(10.0), p.muted);
        painter.galley(
            pos2(
                rect.right() - 8.0 - g.size().x,
                rect.center().y - g.size().y / 2.0,
            ),
            g,
            p.muted,
        );
    }
    if enabled {
        r.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        r
    }
}

/// The phone switcher: the phone shown, how it is connected, its battery;
/// a click (or Ctrl+P) opens the picker.
fn switcher(app: &mut App, ui: &mut Ui) {
    let p = kit::pal(ui);
    let sel = app.selected.clone();
    let s = sel.as_ref().and_then(|k| app.sessions.get(k));
    let (name, sub, battery) = match (&app.selected_fb, s) {
        (Some(fb), _) => {
            let n = app
                .fb_devices
                .iter()
                .find(|d| crate::fb::FbKey::of(d) == *fb)
                .map(|d| d.serial.clone())
                .unwrap_or_else(|| "Fastboot".into());
            (n, "In fastboot mode".to_owned(), None)
        }
        (None, Some(s)) => {
            let state = if !s.present {
                crate::nextstep::PhoneState::Gone {
                    wireless: crate::wifi::is_wireless(&s.entry.serial),
                }
                .short()
            } else if s.entry.state.usable() {
                super::netlink::label(app, &s.entry.serial)
            } else {
                s.entry.state.label().to_owned()
            };
            let bat = s
                .health
                .battery
                .as_ref()
                .and_then(|b| b.level)
                .map(|l| format!("{l} %"));
            (phone_name(&s.entry.model, &s.entry.serial), state, bat)
        }
        _ if app.devices.is_empty() => ("No phone".to_owned(), "Connect one".to_owned(), None),
        _ => (
            "Choose a phone".to_owned(),
            format!("{} listed", app.devices.len()),
            None,
        ),
    };
    let rail = in_rail(ui);
    let h = if rail { 40.0 } else { 48.0 };
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let label = format!("Phone: {name}. Switch phone (Ctrl+P)");
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let r = if rail {
        r.on_hover_text(format!("{name} ({sub}). Switch phone (Ctrl+P, Alt+1…9)"))
    } else {
        r.on_hover_text("Switch phone (Ctrl+P, Alt+1…9)")
    };
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(kit::panel_radius(ui)),
            if r.hovered() { p.raised_2 } else { p.raised },
            Stroke::new(1.0, p.rule),
            StrokeKind::Inside,
        );
        kit::paint_icon(
            painter,
            Rect::from_center_size(
                pos2(
                    if rail {
                        rect.center().x
                    } else {
                        rect.left() + 12.0 + 10.0
                    },
                    rect.center().y,
                ),
                vec2(20.0, 20.0),
            ),
            Icon::Screen,
            p.cool,
        );
        if !rail {
            let x = rect.left() + 44.0;
            let g = egui::WidgetText::from(kit::medium(&name).color(p.ink)).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                rect.width() - 44.0 - 28.0,
                egui::TextStyle::Body,
            );
            painter.galley(pos2(x, rect.top() + 6.0), g, p.ink);
            let sub_g = painter.layout_no_wrap(sub, egui::FontId::proportional(12.0), p.muted);
            let sub_w = sub_g.size().x;
            painter.galley(
                pos2(x, rect.bottom() - 6.0 - sub_g.size().y),
                sub_g,
                p.muted,
            );
            if let Some(b) = battery {
                let bg = painter.layout_no_wrap(b, egui::FontId::monospace(12.0), p.cool);
                painter.galley(
                    pos2(x + sub_w + 8.0, rect.bottom() - 6.0 - bg.size().y),
                    bg,
                    p.cool,
                );
            }
            kit::paint_icon(
                painter,
                Rect::from_center_size(
                    pos2(rect.right() - 16.0, rect.center().y),
                    vec2(16.0, 16.0),
                ),
                Icon::UpDown,
                p.muted,
            );
        }
    }
    if r.clicked() {
        app.nav.picker_open = !app.nav.picker_open;
        app.nav.picker_focus = app.nav.picker_open;
    }
    // the picker
    if app.nav.picker_open {
        let mut close = false;
        let area = egui::Area::new(egui::Id::unique("phone-picker"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_bottom() + vec2(0.0, 4.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.rule_strong))
                    .corner_radius(CornerRadius::same(kit::panel_radius(ui)))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(300.0);
                        picker(app, ui, &mut close);
                    })
            });
        let clicked_out = ui.input(|i| i.pointer.any_pressed())
            && !area
                .response
                .rect
                .contains(ui.input(|i| i.pointer.interact_pos().unwrap_or_default()))
            && !r.clicked()
            && !rect.contains(ui.input(|i| i.pointer.interact_pos().unwrap_or_default()));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if close || clicked_out || esc {
            app.nav.picker_open = false;
            if esc {
                // (the keyboard back where it opened the picker from)
                r.request_focus();
            }
        }
    }
}

/// The picker: every phone (its connection, state, Alt hint), the phones
/// in fastboot mode, Connect over Wi-Fi…, All phones, the serial modems.
fn picker(app: &mut App, ui: &mut Ui, close: &mut bool) {
    let p = kit::pal(ui);
    kit::group_label(ui, "Phones");
    let mut choose: Option<DeviceKey> = None;
    let mut choose_fb = None;
    // (the rows, for the keyboard: the focus to the current phone when the
    // picker opens (Ctrl+P), Up and Down between them - review 0.2.0 UI L2)
    let mut rows: Vec<(egui::Response, bool)> = Vec::new();
    if app.devices.is_empty() && app.fb_devices.is_empty() {
        ui.label(kit::secondary(ui, "No phone is connected."));
    }
    for (n, e) in app.devices.iter().enumerate() {
        let key = DeviceKey::of(e);
        let on = app.selected.as_ref() == Some(&key) && page_is_phone(app);
        let name = phone_name(&e.model, &e.serial);
        let live = app.sessions.get(&key).is_some_and(|s| s.clip.is_live());
        let live = if live { ", clipboard live" } else { "" };
        let (rect, r) = kit::list_row(
            ui,
            40.0,
            on,
            &format!(
                "{name}, {}, {}{live}",
                super::netlink::label(app, &e.serial),
                e.state.label()
            ),
        );
        let painter = ui.painter();
        kit::paint_icon(
            painter,
            Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(16.0, 16.0)),
            Icon::Screen,
            p.cool,
        );
        painter.text(
            pos2(rect.left() + 36.0, rect.top() + 4.0),
            egui::Align2::LEFT_TOP,
            &name,
            egui::FontId::proportional(14.0),
            p.ink,
        );
        let (st, colour) = if e.state.usable() {
            (
                format!("{}, ready{live}", super::netlink::label(app, &e.serial)),
                p.muted,
            )
        } else {
            (e.state.label().to_owned(), p.warn)
        };
        painter.text(
            pos2(rect.left() + 36.0, rect.bottom() - 4.0),
            egui::Align2::LEFT_BOTTOM,
            st,
            egui::FontId::proportional(12.0),
            colour,
        );
        if n < 9 {
            painter.text(
                pos2(rect.right() - 8.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("Alt+{}", n + 1),
                egui::FontId::monospace(10.0),
                p.muted,
            );
        }
        if r.clicked() {
            choose = Some(key);
        }
        rows.push((r, on));
    }
    for d in &app.fb_devices {
        let key = crate::fb::FbKey::of(d);
        let on = app.selected_fb.as_ref() == Some(&key);
        let (rect, r) = kit::list_row(ui, 40.0, on, &format!("{}, in fastboot mode", d.serial));
        let painter = ui.painter();
        kit::paint_icon(
            painter,
            Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(16.0, 16.0)),
            Icon::Fastboot,
            p.cool,
        );
        painter.text(
            pos2(rect.left() + 36.0, rect.top() + 4.0),
            egui::Align2::LEFT_TOP,
            &d.serial,
            egui::FontId::monospace(13.0),
            p.ink,
        );
        painter.text(
            pos2(rect.left() + 36.0, rect.bottom() - 4.0),
            egui::Align2::LEFT_BOTTOM,
            "In fastboot mode",
            egui::FontId::proportional(12.0),
            p.muted,
        );
        if r.clicked() {
            choose_fb = Some(key);
        }
        rows.push((r, on));
    }
    if std::mem::take(&mut app.nav.picker_focus) {
        let at = rows.iter().position(|(_, on)| *on).unwrap_or(0);
        if let Some((r, _)) = rows.get(at) {
            r.request_focus();
        }
    } else if let Some(at) = rows.iter().position(|(r, _)| r.has_focus()) {
        let n = rows.len();
        if let Some(to) = kit::list_keys(ui, Some(rows[at].0.id), at, n, n) {
            rows[to].0.request_focus();
        }
    }
    kit::hairline(ui);
    if kit::icon_text_button(ui, Icon::Wifi, "Connect over Wi-Fi")
        .on_hover_text("Pair a phone by QR code or pairing code (Android 11+), reconnect a known one, or switch an older one with adb tcpip")
        .clicked()
    {
        super::wifi::open(app);
        *close = true;
    }
    if kit::icon_text_button(ui, Icon::Phones, "Show all phones").clicked() {
        app.multi.open = true;
        app.appearance.settings_open = false;
        app.selected_fb = None;
        app.pc_modem_shown = false;
        app.pc_fetch_shown = false;
        *close = true;
    }
    if kit::icon_text_button(ui, Icon::Modem, "Serial modems (this computer)")
        .on_hover_text("An AT terminal to a USB modem or a phone in modem mode")
        .clicked()
    {
        app.pc_modem_shown = true;
        app.pc_fetch_shown = false;
        app.selected_fb = None;
        app.multi.open = false;
        app.appearance.settings_open = false;
        *close = true;
    }
    if let Some(k) = choose {
        pick_phone(app, k);
        *close = true;
    }
    if let Some(k) = choose_fb {
        app.selected_fb = Some(k);
        app.pc_modem_shown = false;
        app.pc_fetch_shown = false;
        app.multi.open = false;
        app.appearance.settings_open = false;
        *close = true;
    }
}

// --- the status bar -----------------------------------------------------------------------

/// Every phone whose clipboard is live, said on every page; a click goes to
/// it.
fn live_clipboards(app: &mut App, ui: &mut Ui) {
    let p = kit::pal(ui);
    let live: Vec<(DeviceKey, String)> = app
        .sessions
        .values()
        .filter(|s| s.clip.is_live())
        .map(|s| (s.key.clone(), phone_name(&s.entry.model, &s.entry.serial)))
        .collect();
    for (key, name) in live {
        let text = format!("Clipboard live: {name}");
        let r = ui
            .add(egui::Button::new(RichText::new(text).small().color(p.warn)).frame(false))
            .on_hover_text("This phone's clipboard moves by itself: open its page");
        if r.clicked() {
            app.selected = Some(key);
            go(app, Tab::Clipboard);
        }
    }
}

/// The status bar (chrome): the last result (an error with its mark), the
/// jobs, the phones and the ADB server.
pub fn status_bar(app: &mut App, ui: &mut Ui) {
    let p = kit::pal(ui);
    let notice = app
        .selected
        .as_ref()
        .and_then(|k| app.sessions.get(k))
        .and_then(|s| s.notice.clone());
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        match notice {
            Some((t, true)) => {
                kit::icon(ui, Icon::Alert, p.bad);
                ui.add(egui::Label::new(RichText::new(t).color(p.bad)).truncate());
            }
            Some((t, false)) => {
                ui.add(egui::Label::new(RichText::new(t).color(p.ink_2)).truncate());
            }
            None => {
                ui.label(" ");
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            match &app.server_down {
                Some(_) if app.adb_note == Some(crate::adbstart::Note::Starting) => {
                    ui.label(
                        RichText::new("Starting the ADB server…")
                            .small()
                            .color(p.muted),
                    );
                }
                Some(why) => {
                    ui.label(
                        RichText::new("ADB server not reachable")
                            .small()
                            .color(p.bad),
                    )
                    .on_hover_text(why);
                    kit::icon(ui, Icon::Alert, p.bad);
                }
                None if app.have_list => {
                    ui.label(
                        RichText::new(format!("{} device(s)", app.devices.len()))
                            .small()
                            .color(p.muted),
                    );
                }
                None => {
                    ui.label(
                        RichText::new("Looking for the ADB server…")
                            .small()
                            .color(p.muted),
                    );
                }
            }
            let running: usize = app
                .sessions
                .values()
                .map(|s| {
                    s.files
                        .transfers
                        .iter()
                        .filter(|t| t.result.is_none())
                        .count()
                })
                .sum();
            let all: usize = app.sessions.values().map(|s| s.files.transfers.len()).sum();
            // (the jobs: a click opens their list - every phone's)
            let word = if running > 0 {
                format!("{running} transfer{}", if running == 1 { "" } else { "s" })
            } else {
                "Jobs".to_owned()
            };
            if all > 0 || running > 0 {
                let r = ui
                    .add(egui::Button::new(RichText::new(word).small().color(p.cool)).frame(false))
                    .on_hover_text("The jobs list: every phone's copies and moves");
                if r.clicked() {
                    app.nav.jobs_open = !app.nav.jobs_open;
                }
            }
            live_clipboards(app, ui);
            if app.jobs.critical() > 0 {
                ui.label(
                    RichText::new("A change is written to the phone")
                        .small()
                        .color(p.warn),
                );
            }
        });
    });
}

// --- the "go to or do" box ----------------------------------------------------------------

/// What the box can do.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Page(Tab),
    Phone(DeviceKey),
    AllPhones,
    Settings,
    Wifi,
    NewMessage,
    Privacy,
    ConnLog,
    Keys,
    Quit,
    Modems,
    FetchApk,
}

/// Every entry: (what it says, a hint, what it does).
pub fn entries(app: &App) -> Vec<(String, String, Act)> {
    let mut v: Vec<(String, String, Act)> = Vec::new();
    for (n, e) in app.devices.iter().enumerate() {
        let name = phone_name(&e.model, &e.serial);
        let hint = if n < 9 {
            format!("Phone · Alt+{}", n + 1)
        } else {
            "Phone".into()
        };
        v.push((name, hint, Act::Phone(DeviceKey::of(e))));
    }
    for t in Tab::ALL {
        let hint = CTRL_DIGITS
            .iter()
            .position(|c| *c == t)
            .map(|n| format!("Page · Ctrl+{}", n + 1))
            .unwrap_or_else(|| "Page".into());
        v.push((t.label().to_owned(), hint, Act::Page(t)));
    }
    v.push(("All phones".into(), "Page".into(), Act::AllPhones));
    v.push(("Settings".into(), "Page · Ctrl+,".into(), Act::Settings));
    v.push((
        "New message".into(),
        "Messages · Ctrl+N".into(),
        Act::NewMessage,
    ));
    let privacy = app.settings.privacy;
    v.push((
        if privacy {
            "Privacy mode off (show names and texts)".into()
        } else {
            "Privacy mode on (hide names, numbers, texts)".into()
        },
        "Messages".into(),
        Act::Privacy,
    ));
    v.push(("Connect over Wi-Fi".into(), "Phones".into(), Act::Wifi));
    v.push((
        "Serial modems (this computer)".into(),
        "Tools".into(),
        Act::Modems,
    ));
    v.push((
        "Fetch APK from Google Play (this computer)".into(),
        "Tools".into(),
        Act::FetchApk,
    ));
    v.push(("Connection log".into(), "Window".into(), Act::ConnLog));
    v.push(("Keyboard shortcuts".into(), "Window · F1".into(), Act::Keys));
    v.push(("Quit".into(), "Window · Ctrl+Q".into(), Act::Quit));
    v
}

/// Whether `query` matches `text`: every word of the query found in it, in
/// any case (a few hundred entries at most: well inside a frame).
pub fn matches(text: &str, query: &str) -> bool {
    let t = text.to_lowercase();
    query
        .split_whitespace()
        .all(|w| t.contains(&w.to_lowercase()))
}

/// Runs an entry.
pub fn run(app: &mut App, ctx: &egui::Context, a: Act) {
    match a {
        Act::Page(t) => go(app, t),
        Act::Phone(k) => pick_phone(app, k),
        Act::AllPhones => {
            app.multi.open = true;
            app.appearance.settings_open = false;
        }
        Act::Settings => app.appearance.settings_open = true,
        Act::Wifi => super::wifi::open(app),
        Act::NewMessage => {
            go(app, Tab::Messages);
            if let Some(s) = app.selected.clone().and_then(|k| app.sessions.get_mut(&k)) {
                s.messages.new_message();
            }
        }
        Act::Privacy => {
            let on = !app.settings.privacy;
            app.set_privacy(on);
        }
        Act::ConnLog => app.conn_log_open = true,
        Act::Keys => app.nav.keys_open = true,
        Act::Quit => app.request_quit(ctx),
        Act::FetchApk => {
            app.pc_fetch_shown = true;
            app.pc_modem_shown = false;
            app.multi.open = false;
            app.selected_fb = None;
            app.appearance.settings_open = false;
        }
        Act::Modems => {
            app.pc_modem_shown = true;
            app.pc_fetch_shown = false;
            app.multi.open = false;
            app.selected_fb = None;
            app.appearance.settings_open = false;
        }
    }
}

/// The box (a modal at the top third): type to filter pages, phones and
/// actions; arrows pick, Enter runs, Esc closes.
pub fn palette_dialog(app: &mut App, ctx: &egui::Context) {
    let Some((mut query, mut sel)) = app.nav.palette.clone() else {
        return;
    };
    let p = theme_pal(ctx);
    let all = entries(app);
    let shown: Vec<&(String, String, Act)> = all
        .iter()
        .filter(|(t, h, _)| matches(&format!("{t} {h}"), &query))
        .take(12)
        .collect();
    let (up, down, enter, esc) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowUp),
            i.key_pressed(egui::Key::ArrowDown),
            i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if down && sel + 1 < shown.len() {
        sel += 1;
    }
    if up {
        sel = sel.saturating_sub(1);
    }
    sel = sel.min(shown.len().saturating_sub(1));
    let mut run_it: Option<Act> = None;
    let screen = ctx.content_rect();
    egui::Modal::new(egui::Id::unique("go-to-or-do"))
        .backdrop_color(p.scrim)
        .area(
            egui::Modal::default_area(egui::Id::unique("go-to-or-do-area"))
                .anchor(egui::Align2::CENTER_TOP, vec2(0.0, screen.height() / 6.0)),
        )
        .show(ctx, |ui| {
            ui.set_width(520.0);
            ui.horizontal(|ui| {
                kit::icon(ui, Icon::Search, p.muted);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut query)
                        .hint_text("Go to a page or a phone, or do…")
                        .desired_width(440.0),
                );
                r.request_focus();
                kit::kbd(ui, "Esc");
            });
            ui.add_space(kit::SPACE[1]);
            if shown.is_empty() {
                ui.label(kit::secondary(ui, "Nothing matches."));
            }
            for (k, (t, h, a)) in shown.iter().enumerate() {
                let (rect, r) = kit::list_row(ui, 32.0, k == sel, t);
                let painter = ui.painter();
                painter.text(
                    pos2(rect.left() + 12.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    t,
                    egui::FontId::proportional(14.0),
                    p.ink,
                );
                painter.text(
                    pos2(rect.right() - 12.0, rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    h,
                    egui::FontId::proportional(12.0),
                    p.muted,
                );
                if r.clicked() {
                    run_it = Some(a.clone());
                }
            }
        });
    if enter && run_it.is_none() {
        run_it = shown.get(sel).map(|(_, _, a)| a.clone());
    }
    if esc || run_it.is_some() {
        app.nav.palette = None;
    } else {
        app.nav.palette = Some((query, sel));
    }
    if let Some(a) = run_it {
        run(app, ctx, a);
    }
}

fn theme_pal(ctx: &egui::Context) -> std::sync::Arc<crate::theme::Palette> {
    crate::theme::palette(ctx)
}

/// The keyboard sheet (F1).
pub fn keys_dialog(app: &mut App, ctx: &egui::Context) {
    if !app.nav.keys_open {
        return;
    }
    let p = theme_pal(ctx);
    let mut close = false;
    let m = egui::Modal::new(egui::Id::unique("keyboard-sheet"))
        .backdrop_color(p.scrim)
        .show(ctx, |ui| {
            ui.set_max_width(640.0);
            ui.horizontal(|ui| {
                kit::icon(ui, Icon::Keyboard, p.ink_2);
                ui.label(kit::medium("Keyboard").text_style(egui::TextStyle::Heading));
            });
            ui.add_space(kit::SPACE[2]);
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() * 0.6)
                .show(ui, |ui| {
                    egui::Grid::new("window-keys")
                        .num_columns(2)
                        .show(ui, |ui| {
                            for (k, w) in WINDOW_KEYS {
                                ui.label(kit::measured(super::files::shortcut(k)));
                                ui.label(*w);
                                ui.end_row();
                            }
                        });
                    kit::hairline(ui);
                    super::shortcuts(ui);
                });
            ui.add_space(kit::SPACE[2]);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });
    if close || m.should_close() {
        app.nav.keys_open = false;
    }
}

/// The jobs list (the status bar's jobs): every phone's copies and moves,
/// running and done, with their progress and Cancel; newest first.
pub fn jobs_window(app: &mut App, ctx: &egui::Context) {
    if !app.nav.jobs_open {
        return;
    }
    let p = theme_pal(ctx);
    let mut open = true;
    egui::Window::new("Jobs")
        .open(&mut open)
        .default_size([560.0, 360.0])
        .show(ctx, |ui| {
            let mut any = false;
            egui::ScrollArea::vertical()
                .id_salt("jobs-list")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for s in app.sessions.values() {
                        let phone = phone_name(&s.entry.model, &s.entry.serial);
                        for t in s.files.transfers.iter().rev() {
                            any = true;
                            ui.horizontal(|ui| {
                                ui.label(kit::meta(ui, &phone));
                                ui.label(RichText::new(&t.label).color(p.ink));
                            });
                            match &t.result {
                                None => {
                                    let pr = &t.progress;
                                    let frac = if pr.bytes_total > 0 {
                                        Some(pr.bytes_done as f32 / pr.bytes_total as f32)
                                    } else if pr.files_total > 0 {
                                        Some(pr.files_done as f32 / pr.files_total as f32)
                                    } else {
                                        None
                                    };
                                    ui.horizontal(|ui| {
                                        kit::progress(
                                            ui,
                                            frac,
                                            &format!(
                                                "{} of {} files",
                                                pr.files_done, pr.files_total
                                            ),
                                        );
                                        if ui.small_button("Cancel").clicked() {
                                            t.cancel.cancel();
                                        }
                                    });
                                }
                                Some(Ok(r)) => {
                                    ui.label(
                                        RichText::new(format!(
                                            "Done: {} file(s){}",
                                            r.files,
                                            if r.errors.is_empty() {
                                                String::new()
                                            } else {
                                                format!(", {} failed", r.errors.len())
                                            }
                                        ))
                                        .small()
                                        .color(if r.errors.is_empty() { p.ok } else { p.warn }),
                                    );
                                }
                                Some(Err(e)) => {
                                    ui.label(RichText::new(e).small().color(p.bad));
                                }
                            }
                            kit::hairline(ui);
                        }
                    }
                    if !any {
                        ui.label(kit::secondary(ui, "No jobs this run."));
                    }
                });
        });
    app.nav.jobs_open = open;
}

/// The window's own keys (the keyboard sheet's first part).
pub const WINDOW_KEYS: &[(&str, &str)] = &[
    ("Ctrl+K", "Go to, or do: pages, phones and actions"),
    ("Ctrl+P", "Switch phone"),
    ("Alt+1 … Alt+9", "Phone 1 to 9"),
    (
        "Ctrl+1 … Ctrl+9",
        "Screen, Messages, Files, Apps, Device info, Network, Certificates, Logcat, Shell",
    ),
    ("Ctrl+,", "Settings"),
    ("F1", "This sheet"),
    ("Ctrl+N", "Messages: new message"),
    (
        "Ctrl+F",
        "Messages: search; Logcat: find; Files and the APK browser: the filter",
    ),
    ("Esc", "Close a dialog or a popover"),
    (
        "Shell",
        "In a terminal every key is the phone's (the window's keys too): Ctrl+Shift+T a new terminal, Ctrl+Shift+W close it, Ctrl+PgUp / Ctrl+PgDn the one before or after, Ctrl+Shift+E leaves the terminal",
    ),
    (
        "Shell: copy, paste, find",
        "Ctrl+Shift+C copy, Ctrl+Shift+V or Ctrl+V paste (Ctrl+C is the interrupt), Ctrl+Shift+F find, Shift+PgUp / Shift+PgDn the scrollback",
    ),
    (
        "F6",
        "Files: move to the other side (F6 does not cycle the window's regions: Files has F5 to F8; Tab and the sidebar's rows reach every region)",
    ),
];

// --- All phones ---------------------------------------------------------------------------

/// All phones (the start page with several): every phone in a table - its
/// connection, state, the twin and Wi-Fi notes and actions - with a box to
/// act on several at once; the actions on the checked ones below.
pub fn all_phones(app: &mut App, ui: &mut Ui) {
    let n = app.devices.len() + app.fb_devices.len();
    let mut wifi = false;
    kit::page_header(ui, "All phones", &format!("{n} connected"), |ui| {
        if kit::primary_icon_button(ui, true, Icon::Wifi, "Connect over Wi-Fi…")
                .on_hover_text("Pair a phone by QR code or pairing code (Android 11+), reconnect a known one, or switch an older one with adb tcpip")
                .clicked()
            {
                wifi = true;
            }
    });
    if wifi {
        super::wifi::open(app);
    }
    // (a phone that went with unsaved bytes in its editor: kept, and said -
    // review 1 H1, review 2 H2)
    let kept: Vec<(DeviceKey, String, usize)> = app
        .sessions
        .iter()
        .filter(|(_, s)| !s.present && !s.files.editors.is_empty())
        .map(|(k, s)| {
            (
                k.clone(),
                phone_name(&s.entry.model, &s.entry.serial),
                s.files.editors.len(),
            )
        })
        .collect();
    for (k, name, count) in kept {
        if kit::banner(
            ui,
            kit::Banner::Warn,
            &format!(
                "{name}: {count} file(s) in its editor are kept, with changes not saved, while the phone is away."
            ),
            &["Show them"],
            false,
        ) == Some(0)
            && let Some(s) = app.sessions.get_mut(&k)
        {
            s.tab = Tab::Files;
            app.selected = Some(k);
        }
    }
    if n == 0 {
        use crate::adbstart::Note;
        let auto = app.settings.adb_autostart && !crate::adbstart::off_for_run();
        let why = if app.server_down.is_none() {
            "No phone yet. Connect one with USB debugging on, or over Wi-Fi.".to_owned()
        } else {
            match &app.adb_note {
                Some(Note::Starting) => "Starting the ADB server…".to_owned(),
                Some(Note::NotFound) => crate::adbstart::not_found_text(),
                Some(Note::PortInUse) => "The ADB port is held by another program that is not an ADB server. Stop it, or use another port (ANDROID_ADB_SERVER_PORT).".to_owned(),
                Some(Note::Failed(why)) => format!(
                    "The ADB server could not be started: {why}. Start it yourself (adb start-server) and connect a phone with USB debugging on."
                ),
                _ if !auto => "Start the ADB server (adb start-server) and connect a phone with USB debugging on, or turn on \"Start the ADB server automatically\" in Settings.".to_owned(),
                _ => "Start the ADB server (adb start-server) and connect a phone with USB debugging on.".to_owned(),
            }
        };
        kit::empty_state(ui, Icon::Phones, "No phone connected", &why, None);
        if app.server_down.is_some() && app.adb_note == Some(Note::NotFound) {
            ui.vertical_centered(|ui| super::appearance::adb_path_row(ui, app));
        }
        super::journals(ui, &app.journals);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("all-phones")
        .auto_shrink([false, true])
        .max_height(if app.multi.checked.is_empty() {
            f32::INFINITY
        } else {
            (ui.available_height() * 0.4).max(160.0)
        })
        .show(ui, |ui| super::devices::list(app, ui));
    if !app.multi.checked.is_empty() {
        ui.add_space(kit::SPACE[3]);
        let tags = app.tags();
        let mut outs = Vec::new();
        let jobs = app.jobs.clone();
        app.multi.ui(ui, &jobs, &tags, &mut outs);
        for o in outs {
            match o {
                super::multi::MultiOut::Close => app.multi.checked.clear(),
                super::multi::MultiOut::Run(act) => app.multi_run(act),
                super::multi::MultiOut::Open(key) => {
                    // (its page: where the card that asks is)
                    app.multi.checked.clear();
                    pick_phone(app, key);
                }
            }
        }
    }
}

/// The colour type a row's dimming takes.
pub type Colour = crate::theme::Colour;
