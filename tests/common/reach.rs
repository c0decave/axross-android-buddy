//! Every actionable control on the screen, or brought on by scrolling to it.

use axross_android_buddy::App;
use egui_kittest::Harness;
use egui_kittest::kittest::NodeT;

type State = Option<App>;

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
pub fn in_reach(r: egui::Rect, screen: egui::Rect) -> bool {
    let v = r.intersect(screen.expand(0.5));
    v.is_positive()
        && v.height() >= r.height().min(screen.height()) - 1.0
        && v.width() >= r.width().min(40.0) - 1.0
}

/// The controls outside `screen` that scrolling to them does not bring in.
pub fn unreachable(h: &mut Harness<'_, State>, screen: egui::Rect) -> Vec<String> {
    let mut bad = Vec::new();
    for (id, what) in outside(h, screen) {
        let found = h
            .root()
            .children_recursive()
            .find(|n| format!("{:?}", n.accesskit_node().id()) == id);
        let Some(n) = found else { continue };
        n.scroll_to_me();
        for _ in 0..3 {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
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
