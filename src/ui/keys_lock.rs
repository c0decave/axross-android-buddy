//! The live view keeps Tab, the arrows and Esc while it has the focus
//! (they go to the phone). egui keeps that in its memory, which also holds
//! its style options: this module is the one place besides src/theme.rs
//! that may write egui's memory (clippy.toml; review 6, N6-L5), and only
//! the focus lock.

/// While `id` has the focus, Tab, the arrows and Esc go to it.
pub fn keep_keys(ui: &egui::Ui, id: egui::Id) {
    // (memory_mut is disallowed everywhere but the theme module and this
    // one call - allowed on it alone: review 7, N7-L4)
    #[allow(clippy::disallowed_methods)]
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
