//! Review net-8 R8-6: every page lays out without sideways scrolling and its
//! last control can be reached with a real pointer click inside the visible
//! area - at the window's least size (the OS minimum follows the scale) at
//! 100 %, 125 % and 150 %, and at the default window at those scales.
#![cfg(unix)]
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::settings::Settings;
use axross_android_buddy::theme::MIN_WINDOW;
use axross_android_buddy::ui::{Tab, nav};
use buddy_adb::{Adb, Server};
use buddy_fake::apk::base;
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Phone};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

const DEFAULT_WINDOW: [f32; 2] = [1200.0, 780.0];

fn is_control(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::CheckBox
            | Role::TextInput
            | Role::MultilineTextInput
            | Role::ComboBox
            | Role::Link
            | Role::RadioButton
            | Role::Switch
            | Role::Slider
            | Role::Tab
    )
}

/// Steps until no control has moved, come or gone for 400 ms: a page fills
/// as its answers arrive (over the relay: late, and one after another), and
/// what is measured while it still moves is not where the pointer then goes.
/// A page that never rests is measured after 10 s as it is.
fn settle(h: &mut Harness<'static, State>) {
    let shot = |h: &Harness<'static, State>| -> Vec<egui::Rect> {
        h.root()
            .children_recursive()
            .filter(|n| is_control(n.accesskit_node().role()))
            .map(|n| n.rect())
            .collect()
    };
    let (start, mut since) = (Instant::now(), Instant::now());
    let mut last = shot(h);
    while since.elapsed() < Duration::from_millis(400) && start.elapsed() < Duration::from_secs(10)
    {
        h.step();
        std::thread::sleep(Duration::from_millis(8));
        let now = shot(h);
        if now != last {
            (last, since) = (now, Instant::now());
        }
    }
}

/// The window at `window` OS points and `scale`: what every tab needs.
fn check(window: [f32; 2], scale: f32, tag: &str) {
    let a = TestSigner::new("a");
    let mut phone = Phone::new("Pixel_9");
    for i in 0..30 {
        phone = phone.with_app(&[base(&format!("org.example.p{i:02}"), 1, &a)], &[0]);
    }
    let f = FakeServer::start();
    f.add_phone("MLAYOUT", phone);
    let home: PathBuf = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("layout-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let addr = f.addr;
    let h2 = home.clone();
    let mut h: Harness<'static, State> = Harness::builder()
        .with_size(window)
        .with_step_dt(1.0 / 60.0)
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let settings = Settings {
                        ui_scale: scale,
                        ..Default::default()
                    };
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        h2.clone(),
                        settings,
                    );
                    a.settings_file = h2.join(".s.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    let t = Instant::now();
    while !h
        .state()
        .as_ref()
        .is_some_and(|a| a.sessions.values().any(|s| s.device.is_some()))
    {
        assert!(t.elapsed() < Duration::from_secs(30), "the phone opened");
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..10 {
        h.step();
    }
    assert_eq!(h.ctx.zoom_factor(), scale, "the scale is the app's");
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    let screen = h.ctx.content_rect();
    let side = nav::sidebar_width(h.state().as_ref().unwrap(), screen.width());
    // (the visible part of the central panel: right of the sidebar and its
    // rule, inside its margins, above the status bar)
    let (cl, cr, ct, cb) = (
        side + 1.0,
        screen.right() - 24.0,
        12.0f32,
        screen.bottom() - 28.0,
    );
    let mut bad: Vec<String> = Vec::new();
    for tab in Tab::ALL {
        h.state_mut()
            .as_mut()
            .unwrap()
            .sessions
            .get_mut(&key)
            .unwrap()
            .tab = tab;
        // (a page that moved under the check is checked again: what is
        // reported is what a user finds on the page at rest)
        let mut tries = 0;
        'page: loop {
            tries += 1;
            settle(&mut h);
            let mut sideways = Vec::new();
            let mut last: Option<(String, egui::Rect)> = None;
            for n in h.root().children_recursive() {
                let role = n.accesskit_node().role();
                if !is_control(role) {
                    continue;
                }
                let r = n.rect();
                if r.right() <= cl || r.width() <= 1.0 || r.height() <= 1.0 {
                    continue; // the sidebar, or nothing drawn
                }
                if r.right() > cr + 1.0 {
                    sideways.push(format!(
                        "{:?} {:?} right edge {:.0} > {:.0}",
                        role,
                        n.accesskit_node().label().unwrap_or_default(),
                        r.right(),
                        cr
                    ));
                }
                let enabled = !n.accesskit_node().is_disabled();
                if enabled
                    && last
                        .as_ref()
                        .is_none_or(|(_, l)| (r.bottom(), r.right()) > (l.bottom(), l.right()))
                {
                    last = Some((n.accesskit_node().label().unwrap_or_default(), r));
                }
            }
            if tries == 1 && !sideways.is_empty() {
                bad.push(format!(
                    "{tag} {}: {} control(s) need sideways scrolling, e.g. {}",
                    tab.label(),
                    sideways.len(),
                    sideways[0]
                ));
            }
            // the last control: scrolled to, then a real pointer click at its
            // centre, which must lie in the visible area, and must reach it
            if let Some((label, _)) = last {
                let node = h
                    .query_all_by_role_and_label(Role::Button, &label)
                    .next()
                    .or_else(|| h.query_all_by_label(&label).next());
                let Some(node) = node else {
                    break 'page;
                };
                node.scroll_to_me();
                // (the scroll is animated)
                for _ in 0..40 {
                    h.step();
                }
                // (a user scrolls with the wheel over the page's header row, where
                // no list takes the wheel - when the jump to the control was not
                // enough, as it is with a scroll area inside another)
                for _ in 0..30 {
                    let Some(r) = h
                        .query_all_by_label(&label)
                        .find(|n| is_control(n.accesskit_node().role()))
                        .map(|n| n.rect())
                    else {
                        break;
                    };
                    if r.center().y <= cb && r.center().y >= ct {
                        break;
                    }
                    let pos = egui::pos2((cl + cr) / 2.0 + 150.0, ct + 24.0);
                    h.event(egui::Event::PointerMoved(pos));
                    h.event(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, if r.center().y > cb { -120.0 } else { 120.0 }),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: Default::default(),
                    });
                    for _ in 0..3 {
                        h.step();
                    }
                }
                settle(&mut h);
                let found = |h: &Harness<'static, State>| {
                    h.query_all_by_label(&label)
                        .find(|n| is_control(n.accesskit_node().role()))
                        .map(|n| {
                            let nid = n.accesskit_node().locate().0;
                            // SAFETY: the id of a node egui made from an Id
                            (n.rect(), unsafe { egui::Id::from_high_entropy_bits(nid.0) })
                        })
                };
                let Some((rect, id)) = found(&h) else {
                    assert!(tries < 8, "{tag} {}: {label:?} comes and goes", tab.label());
                    continue 'page;
                };
                let c = rect.center();
                // (a real pointer there: egui's own hit test says it is over
                // this control - not clipped away, not covered)
                h.event(egui::Event::PointerMoved(c));
                for _ in 0..3 {
                    h.step();
                }
                if found(&h) != Some((rect, id)) && tries < 8 {
                    continue 'page;
                }
                if !(c.x >= cl && c.x <= cr && c.y >= ct && c.y <= cb) {
                    bad.push(format!(
                    "{tag} {}: the last control {label:?} centre {c:?} is outside the visible area ({cl:.0}..{cr:.0} x {ct:.0}..{cb:.0})",
                    tab.label()
                ));
                    break 'page;
                }
                if !h.ctx.read_response(id).is_some_and(|r| r.hovered()) {
                    bad.push(format!(
                    "{tag} {}: a pointer at the last control {label:?} ({c:?}) does not reach it (clipped or covered)",
                    tab.label()
                ));
                }
            }
            break;
        }
    }
    let _ = std::fs::remove_dir_all(&home);
    assert!(bad.is_empty(), "layout problems:\n{}", bad.join("\n"));
}

fn at_min(scale: f32) -> [f32; 2] {
    [MIN_WINDOW.x * scale, MIN_WINDOW.y * scale]
}

#[test]
fn every_page_fits_the_least_window_at_100_percent() {
    check(at_min(1.0), 1.0, "min-1.0");
}
#[test]
fn every_page_fits_the_least_window_at_125_percent() {
    check(at_min(1.25), 1.25, "min-1.25");
}
#[test]
fn every_page_fits_the_least_window_at_150_percent() {
    check(at_min(1.5), 1.5, "min-1.5");
}
#[test]
fn every_page_fits_the_default_window_at_100_percent() {
    check(DEFAULT_WINDOW, 1.0, "def-1.0");
}
#[test]
fn every_page_fits_the_default_window_at_125_percent() {
    check(DEFAULT_WINDOW, 1.25, "def-1.25");
}
#[test]
fn every_page_fits_the_default_window_at_150_percent() {
    check(DEFAULT_WINDOW, 1.5, "def-1.5");
}

/// The sidebar scales with the window and folds by a button.
#[test]
fn the_sidebar_folds_by_itself_when_narrow_and_by_a_button() {
    use nav::SidebarMode;
    assert!(SidebarMode::Auto.is_rail(nav::NARROW_BELOW - 1.0));
    assert!(!SidebarMode::Auto.is_rail(nav::NARROW_BELOW));
    assert!(SidebarMode::Rail.is_rail(5000.0));
    assert!(!SidebarMode::Full.is_rail(100.0));
    let f = FakeServer::start();
    f.add_phone("MFOLD", Phone::new("Pixel_9"));
    let home = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("layout-fold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let (addr, h2) = (f.addr, home.clone());
    let mut h: Harness<'static, State> = Harness::builder()
        .with_size(DEFAULT_WINDOW)
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        h2.clone(),
                        Default::default(),
                    );
                    a.settings_file = h2.join(".s.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    for _ in 0..10 {
        h.step();
    }
    let mode = |h: &Harness<'static, State>| h.state().as_ref().unwrap().nav.sidebar;
    let width = |h: &Harness<'static, State>| {
        nav::sidebar_width(h.state().as_ref().unwrap(), h.ctx.content_rect().width())
    };
    assert_eq!(width(&h), nav::SIDEBAR_W, "wide window: the full sidebar");
    h.get_by_label("Fold the sidebar").click();
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(mode(&h), nav::SidebarMode::Rail);
    assert_eq!(width(&h), nav::RAIL_W);
    // (the rail's rows keep their names for the screen reader and the tests)
    assert!(h.query_all_by_label("Files").next().is_some());
    h.get_by_label("Unfold the sidebar").click();
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(mode(&h), nav::SidebarMode::Full);
    assert_eq!(width(&h), nav::SIDEBAR_W);
    let _ = std::fs::remove_dir_all(&home);
}
