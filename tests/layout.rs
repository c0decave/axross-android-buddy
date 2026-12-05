//! Review 3, N3-M2: every control can be reached at every scale. The
//! program's smallest window (720 x 480 px) and its default one (1200 x
//! 780 px), at 90 % and at 150 % (kittest lays out in points: the pixel
//! size divided by the scale), with no and with 32 custom themes: on every
//! tab, in the app menu and in the Settings window, each actionable
//! control is on the screen - or is brought there by scrolling to it (the
//! accessibility action "scroll into view", which egui's scroll areas
//! honour). And the scale is always reachable from the keyboard.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The PC pane's folder: as long as macOS's temporary ones
/// (/var/folders/…/T) on every system - its breadcrumb must stay in reach
/// (macOS CI found "/" and "var" scrolled out of a 720 px window).
fn long_home() -> std::path::PathBuf {
    let d = std::env::temp_dir().join("var/folders/k5/c9q8l1z54x92b7t0000gn/T/layout-home");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness(addr: std::net::SocketAddr, size: [f32; 2]) -> Harness<'static, State> {
    Harness::builder()
        .with_size(size)
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        long_home(),
                        Default::default(),
                    )
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn actionable(role: egui::accesskit::Role) -> bool {
    use egui::accesskit::Role::*;
    matches!(
        role,
        Button
            | CheckBox
            | RadioButton
            | TextInput
            | MultilineTextInput
            | Slider
            | SpinButton
            | ComboBox
            | Tab
            | MenuItem
            | Link
            | SearchInput
    )
}

/// The actionable controls outside `screen`: (id, description).
fn outside(h: &Harness<'_, State>, screen: egui::Rect) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for n in h.root().children_recursive() {
        let a = n.accesskit_node();
        if !actionable(a.role()) || a.is_hidden() || a.bounding_box().is_none() {
            continue;
        }
        let r = n.rect();
        if !screen.expand(0.5).contains_rect(r) {
            out.push((
                format!("{:?}", a.id()),
                format!(
                    "{:?} {:?} at {:.0},{:.0}..{:.0},{:.0}",
                    a.role(),
                    a.label().unwrap_or_default(),
                    r.min.x,
                    r.min.y,
                    r.max.x,
                    r.max.y
                ),
            ));
        }
    }
    out
}

/// On the screen enough to be used: all of its height, and its width or
/// (a field wider than the window) at least 40 points of it.
fn in_reach(r: egui::Rect, screen: egui::Rect) -> bool {
    let v = r.intersect(screen.expand(0.5));
    v.is_positive()
        && v.height() >= r.height().min(screen.height()) - 1.0
        && v.width() >= r.width().min(40.0) - 1.0
}

/// The controls outside `screen` that scrolling to them does not bring in.
fn unreachable(h: &mut Harness<'_, State>, screen: egui::Rect) -> Vec<String> {
    let mut bad = Vec::new();
    for (id, what) in outside(h, screen) {
        let found = h
            .root()
            .children_recursive()
            .find(|n| format!("{:?}", n.accesskit_node().id()) == id);
        let Some(n) = found else { continue };
        n.scroll_to_me();
        steps(h, 3);
        let inside = h
            .root()
            .children_recursive()
            .find(|n| format!("{:?}", n.accesskit_node().id()) == id)
            .is_none_or(|n| in_reach(n.rect(), screen));
        if !inside {
            bad.push(what);
        }
    }
    bad
}

fn check(px: [f32; 2], scale: f32, custom: usize) {
    let size = [px[0] / scale, px[1] / scale];
    let f = FakeServer::start();
    f.add_phone("LAY1", Phone::new("Pixel_9"));
    let mut h = harness(f.addr, size);
    let t = Instant::now();
    loop {
        h.step();
        if h.state().as_ref().is_some_and(|a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        }) {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the phone never opened"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    if custom > 0 {
        let text: String = (0..custom)
            .map(|i| format!("[themes.t{i}]\nname = \"Custom theme number {i}\"\n"))
            .collect();
        let (list, notes) = axross_android_buddy::theme::parse_custom(&text);
        h.state_mut()
            .as_mut()
            .unwrap()
            .appearance
            .set_custom(list, notes);
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
    let mut bad = Vec::new();
    for tab in Tab::ALL {
        {
            let app = h.state_mut().as_mut().unwrap();
            let key = app.selected.clone().unwrap();
            app.sessions.get_mut(&key).unwrap().tab = tab;
        }
        steps(&mut h, 6);
        for b in unreachable(&mut h, screen) {
            bad.push(format!("{tab:?}: {b}"));
        }
    }
    // the app menu: the scale in it, in reach
    h.get_by_label(axross_android_buddy::ui::appearance::MENU)
        .click();
    steps(&mut h, 4);
    let scale_slider = h
        .root()
        .children_recursive()
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::Slider)
        .map(|n| n.rect());
    assert!(
        scale_slider.is_some_and(|r| screen.expand(0.5).contains_rect(r)),
        "{px:?} at {scale}: the app menu's scale is out of reach ({scale_slider:?})"
    );
    assert!(h.query_by_label("Reset appearance").is_some());
    h.key_press(egui::Key::Escape);
    steps(&mut h, 3);
    // the Settings window
    h.state_mut().as_mut().unwrap().appearance.settings_open = true;
    steps(&mut h, 6);
    for b in unreachable(&mut h, screen) {
        bad.push(format!("Settings: {b}"));
    }
    drop(h);
    f.close_streams(None);
    assert!(
        bad.is_empty(),
        "{px:?} px at {:.0} % with {custom} custom themes: out of reach:\n{}",
        scale * 100.0,
        bad.join("\n")
    );
}

#[test]
fn smallest_window_at_150_percent() {
    check([720.0, 480.0], 1.5, 0);
}

#[test]
fn smallest_window_at_150_percent_with_many_themes() {
    check([720.0, 480.0], 1.5, 32);
}

#[test]
fn smallest_window_at_90_percent() {
    check([720.0, 480.0], 0.9, 0);
}

#[test]
fn default_window_at_150_percent_with_many_themes() {
    check([1200.0, 780.0], 1.5, 32);
}

#[test]
fn default_window_at_90_percent() {
    check([1200.0, 780.0], 0.9, 0);
}

/// The Messages page connected to a companion, a conversation open (review
/// 0.2.0 UI M2: the compose bar, the thread header and the page's tools
/// were cut off at 150 % and in the smallest window, which the tabs above -
/// a phone without a companion - never showed): every control in reach,
/// Send, New message and Details among them; the details too (beside the
/// conversation or over it).
fn check_messages(px: [f32; 2], scale: f32) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let base = std::env::temp_dir().join(format!("layout-msg-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&base);
        // SAFETY: set once, before any worker of this binary reads it
        unsafe { std::env::set_var("BUDDY_STATE_DIR", base) };
    });
    let size = [px[0] / scale, px[1] / scale];
    let f = FakeServer::start();
    f.add_phone(
        "LAYM",
        Phone::new("Pixel_9").with_companion(buddy_fake::FakeCompanion::new()),
    );
    let mut h = harness(f.addr, size);
    let until = |h: &mut Harness<'_, State>, what: &str, done: &dyn Fn(&App) -> bool| {
        let t = Instant::now();
        while !h.state().as_ref().is_some_and(done) {
            assert!(
                t.elapsed() < Duration::from_secs(30),
                "not within 30 s: {what}"
            );
            h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    until(&mut h, "opened", &|a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let jobs = app.jobs.clone();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Messages;
        s.messages.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.messages.start(&jobs, &key, &dev);
    }
    fn msgs(a: &App) -> &axross_android_buddy::ui::messages::MessagesPane {
        &a.sessions[a.selected.as_ref().unwrap()].messages
    }
    until(&mut h, "connected", &|a| {
        msgs(a).connected && !msgs(a).threads.is_empty()
    });
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let m = &mut app.sessions.get_mut(&key).unwrap().messages;
        let n = m
            .threads
            .iter()
            .find(|t| t.addresses.len() == 1)
            .expect("a one-to-one conversation")
            .addresses[0]
            .clone();
        m.open_number(&n);
    }
    until(&mut h, "its messages", &|a| !msgs(a).messages.is_empty());
    steps(&mut h, 6);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
    // the page's own: each there and on the screen as the page opens - not
    // only once scrolled to (where the window can hold the page)
    let shown = |h: &Harness<'_, State>, name: &str| {
        h.query_all_by_label(name)
            .any(|n| in_reach(n.rect(), screen))
    };
    let mut bad = Vec::new();
    if size[0] >= 720.0 {
        for name in ["New message", "Details", "Send…"] {
            if !shown(&h, name) {
                bad.push(format!("{name} not on the screen"));
            }
        }
    }
    bad.extend(unreachable(&mut h, screen));
    for name in ["New message", "Details", "Send…"] {
        if !shown(&h, name) {
            bad.push(format!("{name} not shown in reach"));
        }
    }
    // the details: beside the conversation or over it, closable
    h.query_all_by_label("Details")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button)
        .expect("the Details button")
        .click_accesskit();
    steps(&mut h, 6);
    for b in unreachable(&mut h, screen) {
        bad.push(format!("details: {b}"));
    }
    if !shown(&h, "Close the details") {
        bad.push("the details' Close not in reach".into());
    }
    drop(h);
    f.close_streams(None);
    assert!(
        bad.is_empty(),
        "{px:?} px at {:.0} %: Messages out of reach:\n{}",
        scale * 100.0,
        bad.join("\n")
    );
}

#[test]
fn messages_in_the_smallest_window() {
    check_messages([720.0, 480.0], 1.0);
}

#[test]
fn messages_at_1280x800_at_150_percent() {
    check_messages([1280.0, 800.0], 1.5);
}

#[test]
fn messages_at_1400x900() {
    check_messages([1400.0, 900.0], 1.0);
}

/// The Apps tab with an app chosen whose details are long (fourteen
/// runtime permissions) in a long list: its name, every action (Force stop,
/// Export APK, Clear data, Uninstall, Disable, Back up), its version and
/// every permission switch are on the screen or brought there by scrolling
/// to them - the details were cut off below the list before (a fixed 70
/// points were left for them).
fn check_apps(px: [f32; 2], scale: f32) {
    let size = [px[0] / scale, px[1] / scale];
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    for i in 0..60 {
        phone.packages.push(buddy_fake::FakePackage {
            name: format!("org.example.app{i:02}"),
            path: format!("/data/app/~~x==/org.example.app{i:02}-y==/base.apk"),
            version_code: 1 + i,
            uid: 10200 + i as u32,
            system: false,
            disabled: false,
            version_name: "1.0".into(),
            runtime: Vec::new(),
        });
    }
    let perms: Vec<String> = (0..14)
        .map(|i| format!("android.permission.TEST_PERMISSION_{i:02}"))
        .collect();
    phone
        .packages
        .iter_mut()
        .find(|p| p.name == "org.example.notes")
        .unwrap()
        .runtime = perms.iter().map(|p| (p.clone(), false)).collect();
    f.add_phone("LAY2", phone);
    let mut h = harness(f.addr, size);
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(|a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    }) {
        h.step();
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the phone never opened"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Apps;
        s.apps.select("org.example.notes");
    }
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(|a| {
        let s = &a.sessions[a.selected.as_ref().unwrap()];
        s.apps.list.len() > 60
            && s.apps
                .details
                .as_ref()
                .is_some_and(|(_, r)| r.as_ref().is_ok_and(|d| d.runtime.len() == 14))
    }) {
        h.step();
        assert!(t.elapsed() < Duration::from_secs(20), "no details");
        std::thread::sleep(Duration::from_millis(20));
    }
    steps(&mut h, 6);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
    let mut bad: Vec<String> = unreachable(&mut h, screen);
    let mut want: Vec<String> = [
        "org.example.notes",
        "Force stop",
        "Export APK",
        "Clear data…",
        "Uninstall…",
        "Enabled",
        "Back up",
        "Version 4.2 (42)",
    ]
    .map(String::from)
    .to_vec();
    want.extend(
        perms
            .iter()
            .map(|p| p.rsplit('.').next().unwrap().to_owned()),
    );
    for label in &want {
        let found = h
            .root()
            .children_recursive()
            .filter(|n| {
                // (a button's text is its label, a text's its value)
                let a = n.accesskit_node();
                a.label().as_deref() == Some(label.as_str())
                    || (a.role() == egui::accesskit::Role::Label
                        && a.value().as_deref() == Some(label.as_str()))
            })
            .map(|n| format!("{:?}", n.accesskit_node().id()))
            .last();
        let Some(id) = found else {
            bad.push(format!("{label}: not shown at all"));
            continue;
        };
        let node = |h: &Harness<'_, State>| {
            h.root()
                .children_recursive()
                .find(|n| format!("{:?}", n.accesskit_node().id()) == id)
                .map(|n| n.rect())
        };
        if let Some(n) = h
            .root()
            .children_recursive()
            .find(|n| format!("{:?}", n.accesskit_node().id()) == id)
        {
            n.scroll_to_me();
        }
        steps(&mut h, 3);
        match node(&h) {
            Some(r) if in_reach(r, screen) => {}
            r => bad.push(format!("{label}: out of reach at {r:?}")),
        }
    }
    drop(h);
    f.close_streams(None);
    assert!(
        bad.is_empty(),
        "{px:?} px at {:.0} %: the chosen app's part out of reach:\n{}",
        scale * 100.0,
        bad.join("\n")
    );
}

#[test]
fn apps_details_in_reach_at_1400x900_at_90_percent() {
    check_apps([1400.0, 900.0], 0.9);
}

#[test]
fn apps_details_in_reach_at_1400x900_at_150_percent() {
    check_apps([1400.0, 900.0], 1.5);
}

#[test]
fn apps_details_in_reach_in_the_smallest_window_at_90_percent() {
    check_apps([720.0, 480.0], 0.9);
}

#[test]
fn apps_details_in_reach_in_the_smallest_window_at_150_percent() {
    check_apps([720.0, 480.0], 1.5);
}

/// Ctrl+plus, Ctrl+minus and Ctrl+0 change the scale (and it is saved as
/// the settings' value, not egui's own zoom); Reset appearance puts all back.
#[test]
fn the_scale_keys_and_the_reset() {
    let f = FakeServer::start();
    let mut h = harness(f.addr, [800.0, 600.0]);
    steps(&mut h, 3);
    let scale = |h: &Harness<'_, State>| h.state().as_ref().unwrap().settings.ui_scale;
    assert_eq!(scale(&h), 1.0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Plus);
    steps(&mut h, 2);
    assert!((scale(&h) - 1.1).abs() < 1e-4, "{}", scale(&h));
    for _ in 0..10 {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Plus);
        steps(&mut h, 1);
    }
    assert!((scale(&h) - 1.5).abs() < 1e-4, "capped: {}", scale(&h));
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Minus);
    steps(&mut h, 2);
    assert!((scale(&h) - 1.4).abs() < 1e-4, "{}", scale(&h));
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num0);
    steps(&mut h, 2);
    assert_eq!(scale(&h), 1.0);
    // egui's own zoom stayed at the settings' value
    assert!((h.ctx.zoom_factor() - 1.0).abs() < 1e-4);
    {
        let st = &mut h.state_mut().as_mut().unwrap().settings;
        st.ui_scale = 1.5;
        st.theme = "dark".into();
        st.density = "compact".into();
    }
    steps(&mut h, 2);
    h.get_by_label(axross_android_buddy::ui::appearance::MENU)
        .click();
    steps(&mut h, 3);
    h.get_by_label("Reset appearance").click();
    steps(&mut h, 3);
    let st = h.state().as_ref().unwrap().settings.clone();
    assert_eq!(
        (st.ui_scale, st.theme.as_str(), st.density.as_str()),
        (1.0, "system", "comfortable")
    );
    drop(h);
    f.close_streams(None);
}

/// Review 3, N3-L9: the scale is applied when the slider is let go - not
/// at every step of the drag, which moved the pointer's place on it.
#[test]
fn the_scale_is_applied_when_the_slider_is_let_go() {
    let f = FakeServer::start();
    let mut h = harness(f.addr, [900.0, 700.0]);
    steps(&mut h, 3);
    h.state_mut().as_mut().unwrap().appearance.settings_open = true;
    steps(&mut h, 4);
    let slider = h
        .root()
        .children_recursive()
        .find(|n| {
            n.accesskit_node().role() == egui::accesskit::Role::Slider
                && n.accesskit_node().label().as_deref() == Some("Scale")
        })
        .map(|n| n.rect())
        .expect("the Scale slider, named");
    let scale = |h: &Harness<'_, State>| h.state().as_ref().unwrap().settings.ui_scale;
    let y = slider.center().y;
    h.hover_at(egui::pos2(slider.left() + 4.0, y));
    steps(&mut h, 1);
    h.drag_at(egui::pos2(slider.left() + 4.0, y));
    steps(&mut h, 1);
    for i in 1..=8 {
        h.hover_at(egui::pos2(
            slider.left() + 4.0 + (slider.width() - 8.0) * i as f32 / 8.0,
            y,
        ));
        steps(&mut h, 1);
        assert_eq!(scale(&h), 1.0, "applied during the drag (step {i})");
    }
    h.drop_at(egui::pos2(slider.right() - 4.0, y));
    steps(&mut h, 2);
    assert!(scale(&h) > 1.0, "not applied when let go: {}", scale(&h));
    drop(h);
    f.close_streams(None);
}

/// Review 3, N3-L7: every input on every tab, in the app menu and in the
/// Settings window has an accessible name, and so has every theme's
/// preview card (a screen reader says which theme it chooses).
#[test]
fn every_input_and_preview_card_is_named() {
    let f = FakeServer::start();
    f.add_phone("A11Y1", Phone::new("Pixel_9"));
    let mut h = harness(f.addr, [1300.0, 860.0]);
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(|a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    }) {
        h.step();
        assert!(t.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut unnamed = Vec::new();
    for tab in Tab::ALL {
        {
            let app = h.state_mut().as_mut().unwrap();
            let key = app.selected.clone().unwrap();
            app.sessions.get_mut(&key).unwrap().tab = tab;
        }
        steps(&mut h, 6);
        for u in h.unnamed_widgets() {
            unnamed.push(format!("{tab:?}: {u}"));
        }
    }
    h.get_by_label(axross_android_buddy::ui::appearance::MENU)
        .click();
    steps(&mut h, 3);
    for u in h.unnamed_widgets() {
        unnamed.push(format!("View menu: {u}"));
    }
    h.key_press(egui::Key::Escape);
    steps(&mut h, 2);
    h.state_mut().as_mut().unwrap().appearance.settings_open = true;
    steps(&mut h, 4);
    for u in h.unnamed_widgets() {
        unnamed.push(format!("Settings: {u}"));
    }
    // a card per theme, named after it
    for (_, name) in h.state().as_ref().unwrap().appearance.choices() {
        assert!(
            h.query_all_by_label(&name)
                .any(|n| n.accesskit_node().role() == egui::accesskit::Role::Button),
            "no named preview card for {name}"
        );
    }
    drop(h);
    f.close_streams(None);
    assert!(
        unnamed.is_empty(),
        "inputs without a name:\n{}",
        unnamed.join("\n")
    );
}

/// Review 012-ui M3: the window's size is kept without the UI scale in it.
/// At 150 % a 1200x780 window was saved as 800x520 and shrank at every
/// start. Saved, restored and saved again, it stays the same.
#[test]
fn the_window_size_round_trips_at_any_scale() {
    use axross_android_buddy::ui::window_to_save;
    for zoom in [1.0f32, 1.25, 1.5, 0.9] {
        // the window made with 1200x780 logical pixels: egui's rect is in
        // points, the zoom taken out
        let logical = [1200.0f32, 780.0];
        let mut size = logical;
        for _start in 0..5 {
            let inner = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size[0] / zoom, size[1] / zoom),
            );
            size = window_to_save(inner, zoom).unwrap();
        }
        assert_eq!(size, logical, "zoom {zoom}");
    }
    // a size too small to be a real one is not kept
    assert!(
        window_to_save(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 80.0)),
            1.0
        )
        .is_none()
    );
}
