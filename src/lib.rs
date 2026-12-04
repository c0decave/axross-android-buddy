//! axross-android-buddy: full control of Android phones from the desktop.
//! See SPEC.md for the architecture; the freeze rule (section 9) is the one
//! every change is measured against.

pub mod backoff;
pub mod companion_get;
pub mod companion_update;
pub mod connlog;
pub mod detach;
pub mod fb;
pub mod fileops;
pub mod fonts;
pub mod hub;
pub mod jobs;
pub mod link;
pub mod logfile;
pub mod logfilter;
pub mod messages;
pub mod messenger;
pub mod ops;
pub mod settings;
pub mod texture;
pub mod theme;
pub mod update;

// The release gate (review 2, N-M4): a release build (`--features release`)
// does not compile while the companion release the live view needs has no
// pinned digest.
#[cfg(feature = "release")]
const _: () = assert!(
    buddy_companion::setup::pinned(buddy_companion::setup::NEEDED_RELEASE),
    "the companion release the live view needs (setup::NEEDED_RELEASE) is not in setup::PINNED: pin its SHA-256 before a release"
);
// ... nor while no companion release key is pinned (security/
// companion-keys.txt): a newer companion could never be verified.
#[cfg(feature = "release")]
const _: () = assert!(
    companion_update::key_pinned(),
    "no companion release key in security/companion-keys.txt: pin the companion release key's public half before a release"
);
pub mod ui;

pub use ui::{App, Window};
