//! The freeze guard (SPEC section 9): the GUI thread marks itself, and every
//! blocking entry point of this crate asserts - in debug builds and tests -
//! that it is not on it. A test that drives the GUI then fails at once if a
//! frame would touch a socket.

use std::cell::Cell;

thread_local! {
    static GUI: Cell<bool> = const { Cell::new(false) };
}

/// Called by the program on its GUI thread (and by the GUI tests on theirs).
pub fn mark_gui_thread() {
    GUI.with(|g| g.set(true));
}

pub fn is_gui_thread() -> bool {
    GUI.with(|g| g.get())
}

/// Panics in debug builds when called on the GUI thread.
#[track_caller]
pub fn assert_worker() {
    if cfg!(debug_assertions) && is_gui_thread() {
        panic!("blocking ADB call on the GUI thread (SPEC section 9)");
    }
}
