//! axross-android-buddy: full control of Android phones from the desktop.
//! See SPEC.md for the architecture; the freeze rule (section 9) is the one
//! every change is measured against.

pub mod fb;
pub mod hub;
pub mod jobs;
pub mod link;
pub mod logfilter;
pub mod messages;
pub mod ops;
pub mod settings;
pub mod texture;
pub mod theme;
pub mod ui;

pub use ui::{App, Window};
