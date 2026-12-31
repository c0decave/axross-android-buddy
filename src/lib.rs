//! axross-android-buddy: full control of Android phones from the desktop.
//! See SPEC.md for the architecture; the freeze rule (section 9) is the one
//! every change is measured against.

pub mod adapt;
pub mod adbstart;
pub mod apkeep;
pub mod apkinfo;
pub mod appbatch;
pub mod audio;
pub mod backoff;
pub mod backup;
pub mod bootroot;
pub mod bugreport;
pub mod cache;
pub mod calllog;
pub mod clipboard;
pub mod companion_get;
pub mod companion_key;
pub mod companion_status;
pub mod companion_update;
pub mod connlog;
pub mod detach;
/// crash.log, thread dumps on `kill -USR1` and the GUI-stall watchdog:
/// axross-shared's diag/diag.rs, copied (kit.lock); the log is logfile's.
// (the kit's copy, byte for byte - kit.lock: formatted upstream, not here)
#[rustfmt::skip]
pub mod diag;
pub mod display;
pub mod doctor;
pub mod editbuf;
pub mod export;
pub mod fastmode;
pub mod fb;
pub mod fetchapk;
pub mod fetchcli;
pub mod fileedit;
pub mod fileops;
pub mod fonts;
pub mod gamepad;
pub mod health;
pub mod helper_source;
pub mod hid;
pub mod hostnet;
pub mod hub;
pub mod install_check;
pub mod jobs;
pub mod link;
pub mod linkgate;
pub mod linksec;
pub mod localtime;
pub mod logfile;
pub mod logfilter;
pub mod macos_menu;
pub mod media;
pub mod messages;
pub mod messenger;
pub mod modem;
pub mod motion;
pub mod multi;
pub mod namepattern;
pub mod netlink;
pub mod nextstep;
pub mod openh264_get;
pub mod ops;
pub mod playacct;
pub mod rcs;
pub mod relaysup;
pub mod search;
pub mod secret;
pub mod settings;
pub mod switches;
pub mod term_session;
#[cfg(test)]
pub(crate) mod test_clock;
pub mod texture;
pub mod theme;
pub mod tlsplan;
pub mod tlsprobe;
pub mod unlock;
pub mod update;
pub mod views;
pub mod wifi;

// A release build never honours the tests' overrides (BUDDY_COMPANION_UNPINNED,
// BUDDY_HELPER_APK_TEST_PIN/_DENY, BUDDY_COMPANION_CERT_TEST_PIN,
// BUDDY_COMPANION_DEBUG, ...), which
// only a debug build reads: a release build with debug assertions on (a
// packager's profile) is refused (review 0.2.2 release, L-13).
#[cfg(all(feature = "release", debug_assertions))]
compile_error!(
    "--features release with debug assertions on: the tests' trust overrides would be read - build the release profile without debug-assertions"
);

// The release gate (review 2, N-M4): a release build (`--features release`)
// does not compile while the companion release the live view needs has no
// pinned digest.
#[cfg(feature = "release")]
const _: () = assert!(
    buddy_companion::setup::pinned(buddy_companion::setup::NEEDED_RELEASE),
    "the companion release the live view needs (setup::NEEDED_RELEASE) is not in setup::PINNED: pin its SHA-256 before a release"
);
// ... nor while the phone audio's helper has none (audio::helper::PINNED).
#[cfg(feature = "release")]
const _: () = assert!(
    audio::helper::pinned(audio::helper::AUDIO_RELEASE),
    "the phone audio's helper (audio::helper::AUDIO_RELEASE) is not in audio::helper::PINNED: pin its SHA-256 before a release"
);
// ... nor while the fast mode's helper has none (fastmode::PINNED), nor
// while Cisco's OpenH264 has none for the platform built for
// (buddy_media::openh264::PLATFORMS; scripts/pin_openh264.py).
#[cfg(feature = "release")]
const _: () = assert!(
    fastmode::pinned(fastmode::MIRROR_RELEASE),
    "the fast mode's helper (fastmode::MIRROR_RELEASE) is not in fastmode::PINNED: pin its SHA-256 before a release"
);
#[cfg(feature = "release")]
const _: () = assert!(
    buddy_media::openh264::pinned_for(buddy_media::openh264::TARGET),
    "OpenH264 is not pinned for this platform (buddy_media::openh264::PLATFORMS): run scripts/pin_openh264.py before a release"
);
// ... nor while the screen-off helper has none (display::PINNED).
#[cfg(feature = "release")]
const _: () = assert!(
    display::pinned(display::DISPLAY_RELEASE),
    "the screen-off helper (display::DISPLAY_RELEASE) is not in display::PINNED: pin its SHA-256 before a release"
);
// ... nor with pins for the clipboard's helper that lack the release it
// names (none at all: not shipped yet, the page uses the companion).
#[cfg(feature = "release")]
#[allow(clippy::const_is_empty)]
const _: () = assert!(
    clipboard::helper::PINNED.is_empty()
        || clipboard::helper::pinned(clipboard::helper::CLIPBOARD_RELEASE),
    "clipboard::helper::CLIPBOARD_RELEASE is not in clipboard::helper::PINNED"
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
