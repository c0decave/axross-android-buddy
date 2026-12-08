//! macOS: ⌘Q is the window's key, not a menu's. winit's default app menu
//! held it for its Quit, which ended the program past the question asked
//! while a change is written (the amp quit-menu review, M2, holds here
//! too); the program starts its event loop without that menu. Run on the
//! CI's macOS runner (`cargo test --workspace`): the program, as built,
//! looks at its menu and says how many items have ⌘Q. Empty elsewhere.
#![cfg(target_os = "macos")]

use std::process::Command;

#[test]
fn no_menu_item_takes_cmd_q() {
    let out = Command::new(env!("CARGO_BIN_EXE_axross-android-buddy"))
        .env(axross_android_buddy::macos_menu::CHECK_ENV, "1")
        .output()
        .expect("the program starts");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && said.contains("menu items with cmd-Q: 0"),
        "{:?}: {said}",
        out.status
    );
}
