//! The live view keeps Tab, the arrows and Esc while it has the focus
//! (they go to the phone). egui keeps that in its memory, which also holds
//! its style options: this module is the one place besides src/theme.rs
//! that may write egui's memory (clippy.toml; review 6, N6-L5), and only
//! the focus lock.

/// While `id` has the focus, Tab, the arrows and Esc go to it.
pub fn keep_keys(ui: &egui::Ui, id: egui::Id) {
    lock(
        ui,
        id,
        egui::EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        },
    );
}

/// While `id` (a list's row) has the focus, Up and Down go to its list -
/// which moves the focus itself, row by row and scrolled along (review
/// 0.2.0 UI M4) - not to egui's move of the focus by position.
pub fn keep_vertical_arrows(ui: &egui::Ui, id: egui::Id) {
    lock(
        ui,
        id,
        egui::EventFilter {
            tab: false,
            horizontal_arrows: false,
            vertical_arrows: true,
            escape: false,
        },
    );
}

/// The one write to egui's memory: the focus lock's filter.
fn lock(ui: &egui::Ui, id: egui::Id, f: egui::EventFilter) {
    // (memory_mut is disallowed everywhere but the theme module and this
    // one call - allowed on it alone: review 7, N7-L4)
    #[allow(clippy::disallowed_methods)]
    ui.memory_mut(|m| m.set_focus_lock_filter(id, f));
}

/// `id` gives the keyboard up (the file editor's hex view on Esc with
/// nothing selected: no keyboard trap - review 2 of the editor, L1).
pub fn give_up_focus(ui: &egui::Ui, id: egui::Id) {
    // (a write to egui's memory: allowed here, beside the lock's)
    #[allow(clippy::disallowed_methods)]
    ui.memory_mut(|m| m.surrender_focus(id));
}
