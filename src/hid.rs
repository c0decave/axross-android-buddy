//! A physical keyboard and a gamepad passed to the phone as real HID
//! devices (scrcpy's `--keyboard=uhid` / `--gamepad=uhid`): the fast mode's
//! helper makes them through the phone's `/dev/uhid` (crate::fastmode, wire
//! HID_OPEN / HID_INPUT / HID_CLOSE) with its own report descriptors; here
//! the computer's keys and pads become those devices' input reports.
//!
//! The keyboard sends key *positions* (USB HID usage IDs of the
//! Keyboard/Keypad page, from egui's physical key - the US position of the
//! key, whatever this computer's layout), so the phone types with its own
//! keyboard layout setting for "axross keyboard", modifiers and dead keys
//! included, and repeats a held key by itself. Nothing typed is logged.

/// The helper's device kinds (wire HID_OPEN).
pub const KEYBOARD: u8 = 1;
pub const GAMEPAD: u8 = 2;

/// The ids the views use for their devices (wire: 1..15).
pub const KEYBOARD_ID: u16 = 1;
pub const GAMEPAD_ID: u16 = 2;

/// The keyboard's input report (the boot keyboard's: modifiers, reserved,
/// six keys).
pub const KEYBOARD_REPORT: usize = 8;
/// The gamepad's input report (docs/ADB-MIRROR.md in the companion).
pub const GAMEPAD_REPORT: usize = 15;

/// The modifier bits of the report's first byte.
pub const LEFT_CTRL: u8 = 0x01;
pub const LEFT_SHIFT: u8 = 0x02;
pub const LEFT_ALT: u8 = 0x04;
pub const LEFT_GUI: u8 = 0x08;
pub const RIGHT_CTRL: u8 = 0x10;
pub const RIGHT_SHIFT: u8 = 0x20;
pub const RIGHT_ALT: u8 = 0x40;
pub const RIGHT_GUI: u8 = 0x80;

/// "Too many keys at once" (the report's keys, all of them, when more than
/// six are held).
pub const ERROR_ROLL_OVER: u8 = 0x01;

/// A modifier key's bit in the report, or None.
pub fn modifier_bit(key: egui::Key) -> Option<u8> {
    use egui::Key as K;
    Some(match key {
        K::ControlLeft => LEFT_CTRL,
        K::ShiftLeft => LEFT_SHIFT,
        K::AltLeft => LEFT_ALT,
        K::SuperLeft => LEFT_GUI,
        K::ControlRight => RIGHT_CTRL,
        K::ShiftRight => RIGHT_SHIFT,
        K::AltRight => RIGHT_ALT,
        K::SuperRight => RIGHT_GUI,
        _ => return None,
    })
}

/// The key's usage ID on the Keyboard/Keypad page (HID Usage Tables,
/// section 10), by its position on a US keyboard; None for a key the
/// keyboard does not send (a modifier: [`modifier_bit`]).
pub fn usage(key: egui::Key) -> Option<u8> {
    use egui::Key as K;
    let letter = |k: K| -> Option<u8> {
        const LETTERS: [egui::Key; 26] = [
            K::A,
            K::B,
            K::C,
            K::D,
            K::E,
            K::F,
            K::G,
            K::H,
            K::I,
            K::J,
            K::K,
            K::L,
            K::M,
            K::N,
            K::O,
            K::P,
            K::Q,
            K::R,
            K::S,
            K::T,
            K::U,
            K::V,
            K::W,
            K::X,
            K::Y,
            K::Z,
        ];
        LETTERS.iter().position(|l| *l == k).map(|i| 0x04 + i as u8)
    };
    if let Some(u) = letter(key) {
        return Some(u);
    }
    Some(match key {
        K::Num1 => 0x1E,
        K::Num2 => 0x1F,
        K::Num3 => 0x20,
        K::Num4 => 0x21,
        K::Num5 => 0x22,
        K::Num6 => 0x23,
        K::Num7 => 0x24,
        K::Num8 => 0x25,
        K::Num9 => 0x26,
        K::Num0 => 0x27,
        K::Enter => 0x28,
        K::Escape => 0x29,
        K::Backspace => 0x2A,
        K::Tab => 0x2B,
        K::Space => 0x2C,
        K::Minus => 0x2D,
        K::Equals | K::Plus => 0x2E,
        K::OpenBracket | K::OpenCurlyBracket => 0x2F,
        K::CloseBracket | K::CloseCurlyBracket => 0x30,
        K::Backslash | K::Pipe => 0x31,
        K::Semicolon | K::Colon => 0x33,
        K::Quote => 0x34,
        K::Backtick => 0x35,
        K::Comma => 0x36,
        K::Period => 0x37,
        K::Slash | K::Questionmark => 0x38,
        K::CapsLock => 0x39,
        K::F1 => 0x3A,
        K::F2 => 0x3B,
        K::F3 => 0x3C,
        K::F4 => 0x3D,
        K::F5 => 0x3E,
        K::F6 => 0x3F,
        K::F7 => 0x40,
        K::F8 => 0x41,
        K::F9 => 0x42,
        K::F10 => 0x43,
        K::F11 => 0x44,
        K::F12 => 0x45,
        K::PrintScreen => 0x46,
        K::ScrollLock => 0x47,
        K::Pause => 0x48,
        K::Insert => 0x49,
        K::Home => 0x4A,
        K::PageUp => 0x4B,
        K::Delete => 0x4C,
        K::End => 0x4D,
        K::PageDown => 0x4E,
        K::ArrowRight => 0x4F,
        K::ArrowLeft => 0x50,
        K::ArrowDown => 0x51,
        K::ArrowUp => 0x52,
        K::NumLock => 0x53,
        K::IntlBackslash => 0x64,
        K::Menu => 0x65,
        K::Power => 0x66,
        K::F13 => 0x68,
        K::F14 => 0x69,
        K::F15 => 0x6A,
        K::F16 => 0x6B,
        K::F17 => 0x6C,
        K::F18 => 0x6D,
        K::F19 => 0x6E,
        K::F20 => 0x6F,
        K::F21 => 0x70,
        K::F22 => 0x71,
        K::F23 => 0x72,
        K::F24 => 0x73,
        K::Help => 0x75,
        K::Cut => 0x7B,
        K::Copy => 0x7C,
        K::Paste => 0x7D,
        K::AudioVolumeMute => 0x7F,
        K::AudioVolumeUp => 0x80,
        K::AudioVolumeDown => 0x81,
        _ => return None,
    })
}

/// The keys held, as the keyboard's reports say them. Each change of what
/// is held is one report; a held key is in every report until it is let
/// go (the phone repeats it, as with a USB keyboard).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keyboard {
    /// Usages held, in the order pressed (at most [`MAX_HELD`] kept).
    held: Vec<u8>,
    mods: u8,
}

/// More keys than this are not tracked at all (a stuck key cannot pile up).
pub const MAX_HELD: usize = 16;

impl Keyboard {
    /// A key event (egui's physical key, else its logical one); the new
    /// report when what is held changed. Repeats are the phone's own.
    pub fn key(&mut self, key: egui::Key, pressed: bool) -> Option<[u8; KEYBOARD_REPORT]> {
        let before = self.report();
        if let Some(bit) = modifier_bit(key) {
            if pressed {
                self.mods |= bit;
            } else {
                self.mods &= !bit;
            }
        } else {
            let u = usage(key)?;
            if pressed {
                if !self.held.contains(&u) && self.held.len() < MAX_HELD {
                    self.held.push(u);
                }
            } else {
                self.held.retain(|h| *h != u);
            }
        }
        let after = self.report();
        (after != before).then_some(after)
    }

    /// egui's view of the modifiers, to correct a missed release (a key let
    /// go while another window had the focus): a side whose modifier egui
    /// says is up is let go. The new report when that changed something.
    pub fn sync_modifiers(&mut self, m: egui::Modifiers) -> Option<[u8; KEYBOARD_REPORT]> {
        let before = self.report();
        if !m.ctrl && !(m.command && !m.mac_cmd) {
            self.mods &= !(LEFT_CTRL | RIGHT_CTRL);
        }
        if !m.shift {
            self.mods &= !(LEFT_SHIFT | RIGHT_SHIFT);
        }
        if !m.alt {
            self.mods &= !(LEFT_ALT | RIGHT_ALT);
        }
        if !m.mac_cmd {
            // (egui has no "super" flag outside macOS: a Super key's own
            // release event is the only word on it there)
            if cfg!(target_os = "macos") {
                self.mods &= !(LEFT_GUI | RIGHT_GUI);
            }
        }
        let after = self.report();
        (after != before).then_some(after)
    }

    /// Everything let go (the view lost the focus, the device closes): the
    /// report that says so when anything was held.
    pub fn release_all(&mut self) -> Option<[u8; KEYBOARD_REPORT]> {
        let any = self.mods != 0 || !self.held.is_empty();
        self.mods = 0;
        self.held.clear();
        any.then(|| self.report())
    }

    pub fn is_idle(&self) -> bool {
        self.mods == 0 && self.held.is_empty()
    }

    /// The report for what is held now: modifiers, a reserved 0, the first
    /// six keys - or, with more than six, ErrorRollOver in all six (HID
    /// 1.11, appendix C).
    pub fn report(&self) -> [u8; KEYBOARD_REPORT] {
        let mut r = [0u8; KEYBOARD_REPORT];
        r[0] = self.mods;
        if self.held.len() > 6 {
            r[2..].fill(ERROR_ROLL_OVER);
        } else {
            for (i, u) in self.held.iter().enumerate() {
                r[2 + i] = *u;
            }
        }
        r
    }
}

/// A gamepad's state (the computer's pad, read by crate::gamepad), as the
/// helper's gamepad report carries it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    /// Sticks, -32768..32767 (right and down are positive).
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
    /// Triggers L2, R2: 0..32767.
    pub left_trigger: u16,
    pub right_trigger: u16,
    /// [`Button`] bits.
    pub buttons: u32,
}

/// The pad's buttons: bits of [`Pad::buttons`] - the report's 16 button
/// bits as the helper's descriptor numbers them (Android's generic
/// mapping: button 1 is A, 2 B, 4 X, 5 Y, 7 L1, 8 R1, 11 back, 12 start,
/// 13 guide, 14 L3, 15 R3), then the d-pad (the report's hat).
pub struct Button;

impl Button {
    pub const SOUTH: u32 = 1 << 0;
    pub const EAST: u32 = 1 << 1;
    pub const WEST: u32 = 1 << 3;
    pub const NORTH: u32 = 1 << 4;
    pub const LEFT_SHOULDER: u32 = 1 << 6;
    pub const RIGHT_SHOULDER: u32 = 1 << 7;
    pub const BACK: u32 = 1 << 10;
    pub const START: u32 = 1 << 11;
    pub const GUIDE: u32 = 1 << 12;
    pub const LEFT_STICK: u32 = 1 << 13;
    pub const RIGHT_STICK: u32 = 1 << 14;
    pub const DPAD_UP: u32 = 1 << 16;
    pub const DPAD_DOWN: u32 = 1 << 17;
    pub const DPAD_LEFT: u32 = 1 << 18;
    pub const DPAD_RIGHT: u32 = 1 << 19;
}

impl Pad {
    /// The hat switch: 0 centred, 1 up, 2 up-right, 3 right ... 8 up-left.
    pub fn hat(&self) -> u8 {
        let b = self.buttons;
        let (up, down) = (b & Button::DPAD_UP != 0, b & Button::DPAD_DOWN != 0);
        let (left, right) = (b & Button::DPAD_LEFT != 0, b & Button::DPAD_RIGHT != 0);
        // (both of a pair at once: neither)
        let v = match (up && !down, down && !up) {
            (true, _) => 1,
            (_, true) => 5,
            _ => 0,
        };
        let h = match (right && !left, left && !right) {
            (true, _) => 3,
            (_, true) => 7,
            _ => 0,
        };
        match (v, h) {
            (0, h) => h,
            (v, 0) => v,
            (1, 3) => 2,
            (1, 7) => 8,
            (5, 3) => 4,
            (5, 7) => 6,
            _ => 0,
        }
    }

    /// The report: u16 LE sticks (shifted to 0..65535), u16 LE triggers,
    /// u16 LE buttons, the hat.
    pub fn report(&self) -> [u8; GAMEPAD_REPORT] {
        let axis = |v: i16| ((v as i32 + 0x8000) as u16).to_le_bytes();
        let mut r = [0u8; GAMEPAD_REPORT];
        r[0..2].copy_from_slice(&axis(self.left_x));
        r[2..4].copy_from_slice(&axis(self.left_y));
        r[4..6].copy_from_slice(&axis(self.right_x));
        r[6..8].copy_from_slice(&axis(self.right_y));
        r[8..10].copy_from_slice(&self.left_trigger.min(0x7fff).to_le_bytes());
        r[10..12].copy_from_slice(&self.right_trigger.min(0x7fff).to_le_bytes());
        r[12..14].copy_from_slice(&((self.buttons & 0xffff) as u16).to_le_bytes());
        r[14] = self.hat();
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Key as K;

    #[test]
    fn usage_ids_are_the_hid_tables() {
        assert_eq!(usage(K::A), Some(0x04));
        assert_eq!(usage(K::Z), Some(0x1D));
        assert_eq!(usage(K::Num1), Some(0x1E));
        assert_eq!(usage(K::Num0), Some(0x27));
        assert_eq!(usage(K::Enter), Some(0x28));
        assert_eq!(usage(K::Escape), Some(0x29));
        assert_eq!(usage(K::Backspace), Some(0x2A));
        assert_eq!(usage(K::Tab), Some(0x2B));
        assert_eq!(usage(K::Space), Some(0x2C));
        assert_eq!(usage(K::Backtick), Some(0x35));
        assert_eq!(usage(K::CapsLock), Some(0x39));
        assert_eq!(usage(K::F1), Some(0x3A));
        assert_eq!(usage(K::F12), Some(0x45));
        assert_eq!(usage(K::F13), Some(0x68));
        assert_eq!(usage(K::ArrowRight), Some(0x4F));
        assert_eq!(usage(K::ArrowUp), Some(0x52));
        assert_eq!(usage(K::IntlBackslash), Some(0x64));
        assert_eq!(usage(K::Delete), Some(0x4C));
        assert_eq!(usage(K::ShiftLeft), None);
        assert_eq!(usage(K::BrowserBack), None);
        // every letter and digit has its own, in order
        let letters: Vec<u8> = [K::A, K::M, K::N, K::Z]
            .iter()
            .map(|k| usage(*k).unwrap())
            .collect();
        assert_eq!(letters, vec![0x04, 0x10, 0x11, 0x1D]);
    }

    #[test]
    fn modifiers_are_bits() {
        assert_eq!(modifier_bit(K::ControlLeft), Some(0x01));
        assert_eq!(modifier_bit(K::ShiftLeft), Some(0x02));
        assert_eq!(modifier_bit(K::AltLeft), Some(0x04));
        assert_eq!(modifier_bit(K::SuperLeft), Some(0x08));
        assert_eq!(modifier_bit(K::ControlRight), Some(0x10));
        assert_eq!(modifier_bit(K::ShiftRight), Some(0x20));
        assert_eq!(modifier_bit(K::AltRight), Some(0x40));
        assert_eq!(modifier_bit(K::SuperRight), Some(0x80));
        assert_eq!(modifier_bit(K::A), None);
    }

    #[test]
    fn keyboard_reports() {
        let mut k = Keyboard::default();
        // Shift down, a down: [02 00 04 ...]; a again (a repeat): nothing new
        assert_eq!(k.key(K::ShiftLeft, true), Some([0x02, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(k.key(K::A, true), Some([0x02, 0, 0x04, 0, 0, 0, 0, 0]));
        assert_eq!(k.key(K::A, true), None);
        assert_eq!(k.key(K::B, true), Some([0x02, 0, 0x04, 0x05, 0, 0, 0, 0]));
        assert_eq!(k.key(K::A, false), Some([0x02, 0, 0x05, 0, 0, 0, 0, 0]));
        assert_eq!(
            k.key(K::ShiftLeft, false),
            Some([0, 0, 0x05, 0, 0, 0, 0, 0])
        );
        // AltGr (right Alt) and a right Ctrl
        assert_eq!(
            k.key(K::AltRight, true),
            Some([0x40, 0, 0x05, 0, 0, 0, 0, 0])
        );
        assert_eq!(k.key(K::ControlRight, true).unwrap()[0], 0x50);
        // a key the keyboard does not have: nothing
        assert_eq!(k.key(K::BrowserBack, true), None);
        assert_eq!(k.release_all(), Some([0; 8]));
        assert_eq!(k.release_all(), None);
        assert!(k.is_idle());
    }

    #[test]
    fn more_than_six_keys_roll_over() {
        let mut k = Keyboard::default();
        for key in [K::A, K::B, K::C, K::D, K::E, K::F] {
            k.key(key, true);
        }
        assert_eq!(k.report(), [0, 0, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09]);
        let r = k.key(K::G, true).unwrap();
        assert_eq!(r, [0, 0, 1, 1, 1, 1, 1, 1]);
        // one let go: the six again
        let r = k.key(K::A, false).unwrap();
        assert_eq!(r, [0, 0, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A]);
        // nothing piles up past MAX_HELD
        for key in egui::Key::ALL {
            k.key(*key, true);
        }
        assert!(k.held.len() <= MAX_HELD);
    }

    #[test]
    fn a_missed_modifier_release_is_corrected() {
        let mut k = Keyboard::default();
        k.key(K::ShiftLeft, true);
        k.key(K::ControlLeft, true);
        assert_eq!(k.report()[0], 0x03);
        // egui says only Ctrl is down now
        let m = egui::Modifiers {
            ctrl: true,
            command: !cfg!(target_os = "macos"),
            ..Default::default()
        };
        assert_eq!(k.sync_modifiers(m).unwrap()[0], 0x01);
        assert_eq!(k.sync_modifiers(m), None);
    }

    #[test]
    fn gamepad_reports() {
        let p = Pad::default();
        // centred sticks are 0x8000, nothing pressed, hat centred
        assert_eq!(
            p.report(),
            [
                0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        let p = Pad {
            left_x: -32768,
            left_y: 32767,
            right_x: 0,
            right_y: -1,
            left_trigger: 0x7fff,
            right_trigger: 0xffff,
            buttons: Button::SOUTH | Button::START | Button::DPAD_UP | Button::DPAD_RIGHT,
        };
        assert_eq!(
            p.report(),
            [
                0x00, 0x00, // left x: 0
                0xff, 0xff, // left y: 65535
                0x00, 0x80, // right x: 32768
                0xff, 0x7f, // right y: 32767
                0xff, 0x7f, // L2
                0xff, 0x7f, // R2 (capped)
                0x01, 0x08, // A, start
                2,    // up-right
            ]
        );
    }

    #[test]
    fn the_hat() {
        let hat = |b: u32| {
            Pad {
                buttons: b,
                ..Default::default()
            }
            .hat()
        };
        assert_eq!(hat(0), 0);
        assert_eq!(hat(Button::DPAD_UP), 1);
        assert_eq!(hat(Button::DPAD_UP | Button::DPAD_RIGHT), 2);
        assert_eq!(hat(Button::DPAD_RIGHT), 3);
        assert_eq!(hat(Button::DPAD_DOWN | Button::DPAD_RIGHT), 4);
        assert_eq!(hat(Button::DPAD_DOWN), 5);
        assert_eq!(hat(Button::DPAD_DOWN | Button::DPAD_LEFT), 6);
        assert_eq!(hat(Button::DPAD_LEFT), 7);
        assert_eq!(hat(Button::DPAD_UP | Button::DPAD_LEFT), 8);
        // opposite directions cancel
        assert_eq!(hat(Button::DPAD_UP | Button::DPAD_DOWN), 0);
        assert_eq!(
            hat(Button::DPAD_UP | Button::DPAD_DOWN | Button::DPAD_LEFT),
            7
        );
    }
}
