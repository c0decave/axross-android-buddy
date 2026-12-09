//! macOS: the window without winit's default app menu. That menu's "Quit
//! axross-android-buddy" holds ⌘Q as its key equivalent: AppKit took the key before
//! the window saw it and ended the program at once - past the question
//! asked while a change is written to a phone (a fastboot flash, a system
//! CA, an app's data restored, an installed app replaced: App::busy).
//! Without the menu ⌘Q comes to the window as a key, and the window's Quit
//! takes it as Ctrl+Q elsewhere (the amp quit-menu review, M2, holds here
//! too). (Lost with the menu: the whole app menu - About, Services, Hide,
//! Hide Others, Show All and its Quit item; the Dock's Quit and the
//! system's logout still end the program without the question.)
//!
//! `AXROSS_BUDDY_CHECK_MENU=1 axross-android-buddy` starts the event loop as the window
//! has it, looks for a menu item with ⌘Q and says how many there are (exit
//! status 0 for none) - tests/macos_menu.rs, on the CI's macOS runner.

/// The event loop's options for the window: on macOS no default menu.
pub fn event_loop_hook() -> Option<eframe::EventLoopBuilderHook> {
    #[cfg(target_os = "macos")]
    {
        Some(Box::new(
            |builder: &mut winit::event_loop::EventLoopBuilder<eframe::UserEvent>| {
                use winit::platform::macos::EventLoopBuilderExtMacOS;
                builder.with_default_menu(false);
            },
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The environment variable that makes the program look at its menu and end.
pub const CHECK_ENV: &str = "AXROSS_BUDDY_CHECK_MENU";

/// The menu items with ⌘Q once the event loop (built as the window's) has
/// started: 0 is what the window needs.
#[cfg(target_os = "macos")]
pub fn items_with_cmd_q() -> Result<usize, String> {
    use winit::application::ApplicationHandler;
    use winit::event_loop::{ActiveEventLoop, EventLoop};

    struct Look(Option<usize>);
    impl ApplicationHandler<eframe::UserEvent> for Look {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            // SAFETY: on the main thread, inside the running application
            self.0 = Some(unsafe { cmd_q_in(main_menu()) });
            event_loop.exit();
        }
        fn window_event(
            &mut self,
            _: &ActiveEventLoop,
            _: winit::window::WindowId,
            _: winit::event::WindowEvent,
        ) {
        }
    }

    let mut builder = EventLoop::<eframe::UserEvent>::with_user_event();
    if let Some(hook) = event_loop_hook() {
        hook(&mut builder);
    }
    let event_loop = builder.build().map_err(|e| e.to_string())?;
    let mut look = Look(None);
    event_loop.run_app(&mut look).map_err(|e| e.to_string())?;
    look.0
        .ok_or_else(|| "the application never started".to_owned())
}

/// NSApp's main menu (null for none).
#[cfg(target_os = "macos")]
unsafe fn main_menu() -> *mut objc2::runtime::AnyObject {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: NSApplication's class methods, on the main thread
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        msg_send![app, mainMenu]
    }
}

/// The items of `menu` and its submenus whose key equivalent is ⌘Q.
#[cfg(target_os = "macos")]
unsafe fn cmd_q_in(menu: *mut objc2::runtime::AnyObject) -> usize {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    if menu.is_null() {
        return 0;
    }
    // (NSEventModifierFlagCommand)
    const COMMAND: usize = 1 << 20;
    let mut found = 0;
    // SAFETY: NSMenu / NSMenuItem / NSString messages on objects AppKit
    // gave us, on the main thread
    unsafe {
        let n: isize = msg_send![menu, numberOfItems];
        for i in 0..n {
            let item: *mut AnyObject = msg_send![menu, itemAtIndex: i];
            if item.is_null() {
                continue;
            }
            let key: *mut AnyObject = msg_send![item, keyEquivalent];
            let mask: usize = msg_send![item, keyEquivalentModifierMask];
            if !key.is_null() {
                let len: usize = msg_send![key, length];
                if len == 1 {
                    let c: u16 = msg_send![key, characterAtIndex: 0usize];
                    if (c == u16::from(b'q') || c == u16::from(b'Q')) && mask & COMMAND != 0 {
                        found += 1;
                    }
                }
            }
            let sub: *mut AnyObject = msg_send![item, submenu];
            found += cmd_q_in(sub);
        }
    }
    found
}
