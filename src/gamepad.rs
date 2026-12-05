//! This computer's gamepad, read for the phone's HID gamepad (crate::hid,
//! the fast mode's helper's `/dev/uhid`): no new crate - Linux's evdev
//! (`/dev/input/event*`, the first device with gamepad buttons; the
//! desktop's seat gives the logged-in user access to it) through libc, and
//! Windows' XInput (`xinput1_4.dll`, loaded when asked) through its four C
//! functions. macOS has no reader yet (its GameController framework is
//! Objective-C): the gamepad is not offered there.
//!
//! The mapping from each system's events to the report is plain code
//! (tested on every platform); only the reading is per system. A pump
//! thread reads the pad and sends a report whenever it changed, at most
//! every [`MIN_GAP`], and a neutral one when it stops.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::fastmode::{ControlSender, wire::Control};
use crate::hid::{Button, Pad};

/// Reports are sent at most this often (250 a second).
pub const MIN_GAP: Duration = Duration::from_millis(4);

/// Whether this build can read a gamepad here.
pub const SUPPORTED: bool = cfg!(any(target_os = "linux", windows));

/// A stick's raw range, for scaling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub min: i32,
    pub max: i32,
}

impl Range {
    pub const fn new(min: i32, max: i32) -> Range {
        Range { min, max }
    }

    /// A stick's value as -32768..32767.
    pub fn stick(&self, v: i32) -> i16 {
        if self.max <= self.min {
            return 0;
        }
        let v = v.clamp(self.min, self.max) as i64;
        let span = (self.max - self.min) as i64;
        ((v - self.min as i64) * 65535 / span - 32768) as i16
    }

    /// A trigger's value as 0..32767.
    pub fn trigger(&self, v: i32) -> u16 {
        if self.max <= self.min {
            return 0;
        }
        let v = v.clamp(self.min, self.max) as i64;
        ((v - self.min as i64) * 32767 / (self.max - self.min) as i64) as u16
    }
}

/// evdev's codes used (linux/input-event-codes.h).
pub mod ev {
    pub const SYN: u16 = 0x00;
    pub const KEY: u16 = 0x01;
    pub const ABS: u16 = 0x03;
    pub const SYN_REPORT: u16 = 0;
    pub const ABS_X: u16 = 0x00;
    pub const ABS_Y: u16 = 0x01;
    pub const ABS_Z: u16 = 0x02;
    pub const ABS_RX: u16 = 0x03;
    pub const ABS_RY: u16 = 0x04;
    pub const ABS_RZ: u16 = 0x05;
    pub const ABS_HAT0X: u16 = 0x10;
    pub const ABS_HAT0Y: u16 = 0x11;
    pub const BTN_SOUTH: u16 = 0x130;
    pub const BTN_EAST: u16 = 0x131;
    pub const BTN_NORTH: u16 = 0x133;
    pub const BTN_WEST: u16 = 0x134;
    pub const BTN_TL: u16 = 0x136;
    pub const BTN_TR: u16 = 0x137;
    pub const BTN_TL2: u16 = 0x138;
    pub const BTN_TR2: u16 = 0x139;
    pub const BTN_SELECT: u16 = 0x13a;
    pub const BTN_START: u16 = 0x13b;
    pub const BTN_MODE: u16 = 0x13c;
    pub const BTN_THUMBL: u16 = 0x13d;
    pub const BTN_THUMBR: u16 = 0x13e;
    pub const BTN_DPAD_UP: u16 = 0x220;
    pub const BTN_DPAD_DOWN: u16 = 0x221;
    pub const BTN_DPAD_LEFT: u16 = 0x222;
    pub const BTN_DPAD_RIGHT: u16 = 0x223;
}

/// The ranges of an evdev pad's axes (from EVIOCGABS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axes {
    pub left_x: Range,
    pub left_y: Range,
    pub right_x: Range,
    pub right_y: Range,
    pub left_trigger: Range,
    pub right_trigger: Range,
    /// The pad has analog triggers (ABS_Z, ABS_RZ); else BTN_TL2/TR2 are.
    pub analog_triggers: bool,
}

impl Default for Axes {
    fn default() -> Self {
        let s = Range::new(-32768, 32767);
        let t = Range::new(0, 255);
        Axes {
            left_x: s,
            left_y: s,
            right_x: s,
            right_y: s,
            left_trigger: t,
            right_trigger: t,
            analog_triggers: true,
        }
    }
}

/// One evdev event into the pad (Linux's gamepad layout,
/// Documentation/input/gamepad.rst). True at SYN_REPORT: the pad is whole.
pub fn apply_evdev(pad: &mut Pad, axes: &Axes, kind: u16, code: u16, value: i32) -> bool {
    let set = |pad: &mut Pad, bit: u32, on: bool| {
        if on {
            pad.buttons |= bit;
        } else {
            pad.buttons &= !bit;
        }
    };
    match kind {
        ev::SYN => return code == ev::SYN_REPORT,
        ev::KEY => {
            let on = value != 0;
            let bit = match code {
                ev::BTN_SOUTH => Button::SOUTH,
                ev::BTN_EAST => Button::EAST,
                ev::BTN_NORTH => Button::NORTH,
                ev::BTN_WEST => Button::WEST,
                ev::BTN_TL => Button::LEFT_SHOULDER,
                ev::BTN_TR => Button::RIGHT_SHOULDER,
                ev::BTN_SELECT => Button::BACK,
                ev::BTN_START => Button::START,
                ev::BTN_MODE => Button::GUIDE,
                ev::BTN_THUMBL => Button::LEFT_STICK,
                ev::BTN_THUMBR => Button::RIGHT_STICK,
                ev::BTN_DPAD_UP => Button::DPAD_UP,
                ev::BTN_DPAD_DOWN => Button::DPAD_DOWN,
                ev::BTN_DPAD_LEFT => Button::DPAD_LEFT,
                ev::BTN_DPAD_RIGHT => Button::DPAD_RIGHT,
                ev::BTN_TL2 if !axes.analog_triggers => {
                    pad.left_trigger = if on { 0x7fff } else { 0 };
                    return false;
                }
                ev::BTN_TR2 if !axes.analog_triggers => {
                    pad.right_trigger = if on { 0x7fff } else { 0 };
                    return false;
                }
                _ => return false,
            };
            set(pad, bit, on);
        }
        ev::ABS => match code {
            ev::ABS_X => pad.left_x = axes.left_x.stick(value),
            ev::ABS_Y => pad.left_y = axes.left_y.stick(value),
            ev::ABS_RX => pad.right_x = axes.right_x.stick(value),
            ev::ABS_RY => pad.right_y = axes.right_y.stick(value),
            ev::ABS_Z => pad.left_trigger = axes.left_trigger.trigger(value),
            ev::ABS_RZ => pad.right_trigger = axes.right_trigger.trigger(value),
            ev::ABS_HAT0X => {
                set(pad, Button::DPAD_LEFT, value < 0);
                set(pad, Button::DPAD_RIGHT, value > 0);
            }
            ev::ABS_HAT0Y => {
                set(pad, Button::DPAD_UP, value < 0);
                set(pad, Button::DPAD_DOWN, value > 0);
            }
            _ => {}
        },
        _ => {}
    }
    false
}

/// XInput's buttons (XINPUT_GAMEPAD_*).
pub mod xinput {
    pub const DPAD_UP: u16 = 0x0001;
    pub const DPAD_DOWN: u16 = 0x0002;
    pub const DPAD_LEFT: u16 = 0x0004;
    pub const DPAD_RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LEFT_SHOULDER: u16 = 0x0100;
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

/// An XINPUT_GAMEPAD as the pad: its sticks' Y points up (the report's
/// down), its triggers are 0..255.
pub fn from_xinput(buttons: u16, left_trigger: u8, right_trigger: u8, thumbs: [i16; 4]) -> Pad {
    let map = [
        (xinput::A, Button::SOUTH),
        (xinput::B, Button::EAST),
        (xinput::X, Button::WEST),
        (xinput::Y, Button::NORTH),
        (xinput::LEFT_SHOULDER, Button::LEFT_SHOULDER),
        (xinput::RIGHT_SHOULDER, Button::RIGHT_SHOULDER),
        (xinput::BACK, Button::BACK),
        (xinput::START, Button::START),
        (xinput::LEFT_THUMB, Button::LEFT_STICK),
        (xinput::RIGHT_THUMB, Button::RIGHT_STICK),
        (xinput::DPAD_UP, Button::DPAD_UP),
        (xinput::DPAD_DOWN, Button::DPAD_DOWN),
        (xinput::DPAD_LEFT, Button::DPAD_LEFT),
        (xinput::DPAD_RIGHT, Button::DPAD_RIGHT),
    ];
    let flip = |v: i16| (-(v as i32)).clamp(-32768, 32767) as i16;
    let trigger = |v: u8| (v as u32 * 32767 / 255) as u16;
    Pad {
        left_x: thumbs[0],
        left_y: flip(thumbs[1]),
        right_x: thumbs[2],
        right_y: flip(thumbs[3]),
        left_trigger: trigger(left_trigger),
        right_trigger: trigger(right_trigger),
        buttons: map
            .iter()
            .filter(|(x, _)| buttons & x != 0)
            .fold(0, |b, (_, bit)| b | bit),
    }
}

/// Reads this computer's first gamepad and sends its reports as HID device
/// `id` through `to`, until `stop` (then one neutral report). On a thread
/// of its own; an error when this system has no reader.
// gui-worker: called by the views' and the link's workers
pub fn pump(to: ControlSender, id: u16, stop: Arc<AtomicBool>) -> Result<(), String> {
    if !SUPPORTED {
        return Err("no gamepad reader on this system yet (Linux and Windows only)".into());
    }
    std::thread::Builder::new()
        .name("buddy-gamepad".into())
        .spawn(move || {
            let mut last: Option<Pad> = None;
            let mut sent_at = Instant::now()
                .checked_sub(MIN_GAP)
                .unwrap_or_else(Instant::now);
            let mut pending: Option<Pad> = None;
            let mut reader = sys::Reader::new();
            while !stop.load(Ordering::Acquire) {
                if let Some(p) = reader.next(Duration::from_millis(10)) {
                    pending = Some(p);
                }
                if let Some(p) = pending
                    && Some(p) != last
                    && sent_at.elapsed() >= MIN_GAP
                {
                    // (a full queue: tried again with the next change)
                    if to.send(&Control::HidInput {
                        id,
                        report: p.report().to_vec(),
                    }) {
                        last = Some(p);
                        sent_at = Instant::now();
                        pending = None;
                    }
                }
            }
            let _ = to.send(&Control::HidInput {
                id,
                report: Pad::default().report().to_vec(),
            });
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
mod sys {
    //! evdev through libc: the first /dev/input/event* with gamepad buttons.
    use super::{Axes, Range, apply_evdev, ev};
    use crate::hid::Pad;
    use std::time::{Duration, Instant};

    const EV_KEY_BITS: usize = 0x300 / 8;

    fn ioc_read(nr: u32, size: u32) -> u32 {
        (2 << 30) | (size << 16) | ((b'E' as u32) << 8) | nr
    }

    pub struct Reader {
        fd: i32,
        axes: Axes,
        pad: Pad,
        looked: Option<Instant>,
    }

    impl Reader {
        pub fn new() -> Reader {
            Reader {
                fd: -1,
                axes: Axes::default(),
                pad: Pad::default(),
                looked: None,
            }
        }

        fn close(&mut self) {
            if self.fd >= 0 {
                // SAFETY: our own open descriptor
                unsafe { libc::close(self.fd) };
                self.fd = -1;
            }
        }

        /// Opens the first gamepad (looked for at most once a second).
        // gui-worker: the gamepad's pump thread
        fn find(&mut self) {
            if self
                .looked
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            {
                return;
            }
            self.looked = Some(Instant::now());
            let Ok(dir) = std::fs::read_dir("/dev/input") else {
                return;
            };
            let mut names: Vec<String> = dir
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("event"))
                .collect();
            names.sort_by_key(|n| n[5..].parse::<u32>().unwrap_or(u32::MAX));
            for n in names {
                let path = std::ffi::CString::new(format!("/dev/input/{n}")).unwrap_or_default();
                // SAFETY: a NUL-terminated path; the descriptor is ours
                let fd = unsafe {
                    libc::open(
                        path.as_ptr(),
                        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                    )
                };
                if fd < 0 {
                    continue;
                }
                let mut keys = [0u8; EV_KEY_BITS];
                // SAFETY: EVIOCGBIT(EV_KEY) writes at most keys.len() bytes
                let r = unsafe {
                    libc::ioctl(
                        fd,
                        ioc_read(0x20 + ev::KEY as u32, keys.len() as u32) as _,
                        keys.as_mut_ptr(),
                    )
                };
                let has = |code: u16| {
                    keys.get(code as usize / 8)
                        .is_some_and(|b| b & (1 << (code % 8)) != 0)
                };
                if r < 0 || !has(ev::BTN_SOUTH) {
                    // SAFETY: our own open descriptor
                    unsafe { libc::close(fd) };
                    continue;
                }
                let range = |abs: u16| -> Option<Range> {
                    let mut info = [0i32; 6];
                    // SAFETY: EVIOCGABS writes one struct input_absinfo (6 x i32)
                    let r = unsafe {
                        libc::ioctl(fd, ioc_read(0x40 + abs as u32, 24) as _, info.as_mut_ptr())
                    };
                    (r >= 0 && info[2] > info[1]).then(|| Range::new(info[1], info[2]))
                };
                let d = Axes::default();
                let lt = range(ev::ABS_Z);
                let rt = range(ev::ABS_RZ);
                self.axes = Axes {
                    left_x: range(ev::ABS_X).unwrap_or(d.left_x),
                    left_y: range(ev::ABS_Y).unwrap_or(d.left_y),
                    right_x: range(ev::ABS_RX).unwrap_or(d.right_x),
                    right_y: range(ev::ABS_RY).unwrap_or(d.right_y),
                    left_trigger: lt.unwrap_or(d.left_trigger),
                    right_trigger: rt.unwrap_or(d.right_trigger),
                    analog_triggers: lt.is_some() && rt.is_some(),
                };
                self.fd = fd;
                self.pad = Pad::default();
                log::info!("gamepad: reading {n}");
                return;
            }
        }

        /// The pad once a whole report of it came (waits at most `wait`).
        // gui-worker: the gamepad's pump thread
        pub fn next(&mut self, wait: Duration) -> Option<Pad> {
            if self.fd < 0 {
                self.find();
                if self.fd < 0 {
                    std::thread::sleep(wait);
                    return None;
                }
            }
            let mut pfd = libc::pollfd {
                fd: self.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd
            let r = unsafe { libc::poll(&mut pfd, 1, wait.as_millis() as i32) };
            if r <= 0 {
                return None;
            }
            const N: usize = 64;
            let size = std::mem::size_of::<libc::input_event>();
            // SAFETY: input_event is plain data; zeroes are a valid value
            let mut buf: [libc::input_event; N] = unsafe { std::mem::zeroed() };
            // SAFETY: reads at most the buffer's bytes into it
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), N * size) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::WouldBlock {
                    // (unplugged: looked for again - and one neutral
                    // report, so nothing held stays pressed on the phone:
                    // review 0.2.0 UI L10)
                    log::info!("gamepad: gone ({e})");
                    self.close();
                    self.pad = Pad::default();
                    return Some(Pad::default());
                }
                return None;
            }
            let mut whole = None;
            for e in &buf[..n as usize / size] {
                if apply_evdev(&mut self.pad, &self.axes, e.type_, e.code, e.value) {
                    whole = Some(self.pad);
                }
            }
            whole
        }
    }

    impl Drop for Reader {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(windows)]
mod sys {
    //! XInput: xinput1_4.dll (Windows 8+; else xinput9_1_0.dll), loaded
    //! when a pad is first asked for; controller 0..3, the first connected.
    use super::from_xinput;
    use crate::hid::Pad;
    use std::ffi::c_void;
    use std::time::Duration;

    #[repr(C)]
    #[derive(Default)]
    struct XinputGamepad {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct XinputState {
        packet: u32,
        gamepad: XinputGamepad,
    }

    type GetState = unsafe extern "system" fn(u32, *mut XinputState) -> u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    pub struct Reader {
        get: Option<GetState>,
        last_packet: Option<(u32, u32)>,
    }

    impl Reader {
        pub fn new() -> Reader {
            let mut get = None;
            for dll in [c"xinput1_4.dll", c"xinput9_1_0.dll"] {
                // SAFETY: NUL-terminated names; a system DLL by its name
                let m = unsafe { LoadLibraryA(dll.as_ptr().cast()) };
                if m.is_null() {
                    continue;
                }
                // SAFETY: as above
                let f = unsafe { GetProcAddress(m, c"XInputGetState".as_ptr().cast()) };
                if !f.is_null() {
                    // SAFETY: XInputGetState has this signature
                    get = Some(unsafe { std::mem::transmute::<*mut c_void, GetState>(f) });
                    break;
                }
            }
            Reader {
                get,
                last_packet: None,
            }
        }

        // gui-worker: the gamepad's pump thread
        pub fn next(&mut self, wait: Duration) -> Option<Pad> {
            std::thread::sleep(wait);
            let get = self.get?;
            for user in 0..4u32 {
                let mut s = XinputState::default();
                // SAFETY: a valid XINPUT_STATE to write into
                if unsafe { get(user, &mut s) } != 0 {
                    continue;
                }
                if self.last_packet == Some((user, s.packet)) {
                    return None;
                }
                self.last_packet = Some((user, s.packet));
                let g = &s.gamepad;
                return Some(from_xinput(
                    g.buttons,
                    g.left_trigger,
                    g.right_trigger,
                    [g.thumb_lx, g.thumb_ly, g.thumb_rx, g.thumb_ry],
                ));
            }
            // (no pad any more: one neutral report, so nothing held stays
            // pressed on the phone - review 0.2.0 UI L10)
            if self.last_packet.take().is_some() {
                return Some(Pad::default());
            }
            None
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod sys {
    use crate::hid::Pad;
    use std::time::Duration;

    pub struct Reader;

    impl Reader {
        pub fn new() -> Reader {
            Reader
        }

        // gui-worker: the gamepad's pump thread
        pub fn next(&mut self, wait: Duration) -> Option<Pad> {
            std::thread::sleep(wait);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_scale() {
        let s = Range::new(-32768, 32767);
        assert_eq!(s.stick(-32768), -32768);
        assert_eq!(s.stick(32767), 32767);
        let u = Range::new(0, 255);
        assert_eq!(u.stick(0), -32768);
        assert_eq!(u.stick(255), 32767);
        assert_eq!(u.trigger(255), 32767);
        assert_eq!(u.trigger(0), 0);
        assert_eq!(u.trigger(1000), 32767);
        assert_eq!(Range::new(5, 5).stick(5), 0);
    }

    #[test]
    fn evdev_events_make_the_pad() {
        let axes = Axes::default();
        let mut p = Pad::default();
        assert!(!apply_evdev(&mut p, &axes, ev::KEY, ev::BTN_SOUTH, 1));
        apply_evdev(&mut p, &axes, ev::KEY, ev::BTN_WEST, 1);
        apply_evdev(&mut p, &axes, ev::ABS, ev::ABS_X, 32767);
        apply_evdev(&mut p, &axes, ev::ABS, ev::ABS_RZ, 255);
        apply_evdev(&mut p, &axes, ev::ABS, ev::ABS_HAT0Y, -1);
        assert!(apply_evdev(&mut p, &axes, ev::SYN, ev::SYN_REPORT, 0));
        assert_eq!(p.buttons, Button::SOUTH | Button::WEST | Button::DPAD_UP);
        assert_eq!(p.left_x, 32767);
        assert_eq!(p.right_trigger, 32767);
        assert_eq!(p.hat(), 1);
        apply_evdev(&mut p, &axes, ev::ABS, ev::ABS_HAT0Y, 0);
        apply_evdev(&mut p, &axes, ev::KEY, ev::BTN_SOUTH, 0);
        assert_eq!(p.buttons, Button::WEST);
        // a pad with digital triggers only
        let digital = Axes {
            analog_triggers: false,
            ..axes
        };
        apply_evdev(&mut p, &digital, ev::KEY, ev::BTN_TL2, 1);
        assert_eq!(p.left_trigger, 0x7fff);
        // (not a button of the pad: nothing)
        let before = p;
        apply_evdev(&mut p, &axes, ev::KEY, 0x2c0, 1);
        assert_eq!(p, before);
    }

    #[test]
    fn xinput_state_makes_the_pad() {
        let p = from_xinput(
            xinput::A | xinput::Y | xinput::START | xinput::DPAD_LEFT,
            255,
            0,
            [100, 32767, -32768, -32768],
        );
        assert_eq!(
            p.buttons,
            Button::SOUTH | Button::NORTH | Button::START | Button::DPAD_LEFT
        );
        assert_eq!(p.left_x, 100);
        // up on XInput is down's opposite in the report
        assert_eq!(p.left_y, -32767);
        assert_eq!(p.right_y, 32767);
        assert_eq!(p.left_trigger, 32767);
        assert_eq!(p.right_trigger, 0);
    }
}
