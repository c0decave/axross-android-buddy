//! The live view keeps Tab, the arrows and Esc while it has the focus
//! (they go to the phone). egui keeps that in its memory, which also holds
//! its style options: this module is the one place besides src/theme.rs
//! that may write egui's memory (clippy.toml; review 6, N6-L5), and only
//! the focus lock.

// (memory_mut is disallowed everywhere but here and the theme module)
#![allow(clippy::disallowed_methods)]

/// While `id` has the focus, Tab, the arrows and Esc go to it.
pub fn keep_keys(ui: &egui::Ui, id: egui::Id) {
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            },
        )
    });
}
