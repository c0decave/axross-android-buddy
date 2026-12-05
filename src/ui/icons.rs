//! The program's own line icons (DESIGN.md 5, "icons"): a 16-unit stroke
//! set drawn with the painter - no icon font, no licence but the
//! program's, coloured by the theme. The geometry is the design's SVG
//! sprite (`build/lib.mjs`), kept here as its SVG elements and turned into
//! polylines once (a small path reader: M, L, H, V, C, S, A, Z, absolute
//! and relative).

use std::collections::HashMap;
use std::sync::OnceLock;

use egui::{Painter, Pos2, Rect, Stroke, pos2};

use crate::theme::Colour;

/// One element of an icon, in the 16-unit box.
#[derive(Clone, Copy, Debug)]
enum Shape {
    /// x, y, width, height, corner radius
    Rect(f32, f32, f32, f32, f32),
    /// centre x, y, radius
    Circle(f32, f32, f32),
    /// SVG path data, stroke width
    Path(&'static str, f32),
}

// (generated from the design's build/lib.mjs: the same geometry as the
// mockups' SVG sprite, a 16-unit box, strokes of 1.5)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Screen,
    Messages,
    Files,
    Apps,
    Info,
    Network,
    Cert,
    Logcat,
    Shell,
    Modem,
    Companion,
    Fastboot,
    Settings,
    Search,
    Plus,
    Send,
    Attach,
    Sim,
    Down,
    Right,
    Left,
    UpDown,
    Wifi,
    Usb,
    Battery,
    Lock,
    Unlock,
    Power,
    Wake,
    Back,
    Home,
    Recents,
    VolUp,
    VolDown,
    Camera,
    Record,
    Stop,
    Play,
    File,
    Image,
    Up,
    Refresh,
    Close,
    Check,
    Check2,
    Clock,
    Alert,
    Question,
    Pin,
    EyeOff,
    Eye,
    Phones,
    Download,
    Upload,
    Copy,
    Trash,
    Star,
    More,
    Keyboard,
    Swap,
    Quit,
    Call,
    Backup,
    Pulse,
    External,
    Filter,
    SortUp,
    User,
    Users,
    Edit,
    Qr,
    Key,
    Grant,
    Sms,
}

impl Icon {
    pub const ALL: &[Icon] = &[
        Icon::Screen,
        Icon::Messages,
        Icon::Files,
        Icon::Apps,
        Icon::Info,
        Icon::Network,
        Icon::Cert,
        Icon::Logcat,
        Icon::Shell,
        Icon::Modem,
        Icon::Companion,
        Icon::Fastboot,
        Icon::Settings,
        Icon::Search,
        Icon::Plus,
        Icon::Send,
        Icon::Attach,
        Icon::Sim,
        Icon::Down,
        Icon::Right,
        Icon::Left,
        Icon::UpDown,
        Icon::Wifi,
        Icon::Usb,
        Icon::Battery,
        Icon::Lock,
        Icon::Unlock,
        Icon::Power,
        Icon::Wake,
        Icon::Back,
        Icon::Home,
        Icon::Recents,
        Icon::VolUp,
        Icon::VolDown,
        Icon::Camera,
        Icon::Record,
        Icon::Stop,
        Icon::Play,
        Icon::File,
        Icon::Image,
        Icon::Up,
        Icon::Refresh,
        Icon::Close,
        Icon::Check,
        Icon::Check2,
        Icon::Clock,
        Icon::Alert,
        Icon::Question,
        Icon::Pin,
        Icon::EyeOff,
        Icon::Eye,
        Icon::Phones,
        Icon::Download,
        Icon::Upload,
        Icon::Copy,
        Icon::Trash,
        Icon::Star,
        Icon::More,
        Icon::Keyboard,
        Icon::Swap,
        Icon::Quit,
        Icon::Call,
        Icon::Backup,
        Icon::Pulse,
        Icon::External,
        Icon::Filter,
        Icon::SortUp,
        Icon::User,
        Icon::Users,
        Icon::Edit,
        Icon::Qr,
        Icon::Key,
        Icon::Grant,
        Icon::Sms,
    ];

    /// Its outline: the SVG elements of the design's sprite.
    fn shapes(self) -> &'static [Shape] {
        match self {
            Icon::Screen => &[
                Shape::Rect(4.5, 1.5, 7.0, 13.0, 1.5),
                Shape::Path("M7 12.5h2", 1.5),
            ],
            Icon::Messages => &[Shape::Path(
                "M2.5 4.5a2 2 0 0 1 2-2h7a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2H7l-3 2.5v-2.5a2 2 0 0 1-1.5-2z",
                1.5,
            )],
            Icon::Files => &[Shape::Path(
                "M1.5 4.5a1 1 0 0 1 1-1h3.5l1.5 1.5h6a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z",
                1.5,
            )],
            Icon::Apps => &[
                Shape::Rect(2.0, 2.0, 5.0, 5.0, 1.0),
                Shape::Rect(9.0, 2.0, 5.0, 5.0, 1.0),
                Shape::Rect(2.0, 9.0, 5.0, 5.0, 1.0),
                Shape::Rect(9.0, 9.0, 5.0, 5.0, 1.0),
            ],
            Icon::Info => &[
                Shape::Circle(8.0, 8.0, 6.5),
                Shape::Path("M8 7.5v4M8 5v.01", 1.5),
            ],
            Icon::Network => &[
                Shape::Circle(8.0, 8.0, 6.5),
                Shape::Path(
                    "M1.5 8h13M8 1.5c2 2 2.5 4 2.5 6.5S10 12.5 8 14.5M8 1.5C6 3.5 5.5 5.5 5.5 8S6 12.5 8 14.5",
                    1.5,
                ),
            ],
            Icon::Cert => &[
                Shape::Path(
                    "M8 1.5l5.5 2v4c0 3.5-2.5 6-5.5 7-3-1-5.5-3.5-5.5-7v-4z",
                    1.5,
                ),
                Shape::Path("M5.5 8l2 2 3-3.5", 1.5),
            ],
            Icon::Logcat => &[Shape::Path("M2 4h12M2 8h12M2 12h8", 1.5)],
            Icon::Shell => &[
                Shape::Rect(1.5, 2.5, 13.0, 11.0, 1.5),
                Shape::Path("M4.5 6l2 2-2 2M8.5 10.5h3", 1.5),
            ],
            Icon::Modem => &[
                Shape::Path(
                    "M8 14.5V8M5.5 5.5a3.5 3.5 0 0 1 5 0M3.5 3.5a6.4 6.4 0 0 1 9 0",
                    1.5,
                ),
                Shape::Circle(8.0, 8.0, 1.0),
            ],
            Icon::Companion => &[Shape::Path(
                "M6.5 9.5l3-3M5 7.5l-1.5 1.5a2.5 2.5 0 0 0 3.5 3.5L8.5 11M11 8.5l1.5-1.5A2.5 2.5 0 0 0 9 3.5L7.5 5",
                1.5,
            )],
            Icon::Fastboot => &[Shape::Path("M9 1.5L3.5 9h4L7 14.5 12.5 7h-4z", 1.5)],
            Icon::Settings => &[
                Shape::Path("M2 4.5h7M12 4.5h2M2 11.5h2M7 11.5h7", 1.5),
                Shape::Circle(10.5, 4.5, 1.5),
                Shape::Circle(5.5, 11.5, 1.5),
            ],
            Icon::Search => &[
                Shape::Circle(7.0, 7.0, 4.5),
                Shape::Path("M10.5 10.5l3.5 3.5", 1.5),
            ],
            Icon::Plus => &[Shape::Path("M8 3v10M3 8h10", 1.5)],
            Icon::Send => &[
                Shape::Path("M2.5 8L13.5 2.5 10 13.5 7.5 9z", 1.5),
                Shape::Path("M7.5 9l6-6.5", 1.5),
            ],
            Icon::Attach => &[Shape::Path(
                "M13 7.5l-5.2 5.2a3 3 0 0 1-4.3-4.2L9 3a2 2 0 0 1 2.8 2.8L6.5 11.2a1 1 0 0 1-1.4-1.4L10 5",
                1.5,
            )],
            Icon::Sim => &[
                Shape::Path("M4 1.5h5.5l2.5 2.5v10.5H4z", 1.5),
                Shape::Rect(6.0, 7.5, 4.0, 4.5, 0.5),
            ],
            Icon::Down => &[Shape::Path("M4 6l4 4 4-4", 1.5)],
            Icon::Right => &[Shape::Path("M6 4l4 4-4 4", 1.5)],
            Icon::Left => &[Shape::Path("M10 4L6 8l4 4", 1.5)],
            Icon::UpDown => &[Shape::Path("M5 6l3-3 3 3M5 10l3 3 3-3", 1.5)],
            Icon::Wifi => &[
                Shape::Path(
                    "M1.5 6a9.5 9.5 0 0 1 13 0M3.8 8.6a6.3 6.3 0 0 1 8.4 0M6 11.2a3 3 0 0 1 4 0",
                    1.5,
                ),
                Shape::Path("M8 13.3v.01", 1.5),
            ],
            Icon::Usb => &[
                Shape::Path("M8 2v10M5 6v2l3 2M11 5v2l-3 2", 1.5),
                Shape::Circle(8.0, 13.0, 1.2),
            ],
            Icon::Battery => &[
                Shape::Rect(1.5, 5.0, 11.5, 6.0, 1.2),
                Shape::Path("M14.5 7v2", 1.5),
            ],
            Icon::Lock => &[
                Shape::Rect(3.0, 7.0, 10.0, 7.0, 1.5),
                Shape::Path("M5.5 7V5a2.5 2.5 0 0 1 5 0v2", 1.5),
            ],
            Icon::Unlock => &[
                Shape::Rect(3.0, 7.0, 10.0, 7.0, 1.5),
                Shape::Path("M5.5 7V5a2.5 2.5 0 0 1 4.8-1", 1.5),
            ],
            Icon::Power => &[Shape::Path("M8 1.5v6M4.5 4a5.5 5.5 0 1 0 7 0", 1.5)],
            Icon::Wake => &[
                Shape::Circle(8.0, 8.0, 2.8),
                Shape::Path(
                    "M8 1.5v1.5M8 13v1.5M1.5 8H3M13 8h1.5M3.4 3.4l1 1M11.6 11.6l1 1M3.4 12.6l1-1M11.6 4.4l1-1",
                    1.5,
                ),
            ],
            Icon::Back => &[Shape::Path("M11 3L5 8l6 5z", 1.5)],
            Icon::Home => &[Shape::Circle(8.0, 8.0, 4.5)],
            Icon::Recents => &[Shape::Rect(4.0, 4.0, 8.0, 8.0, 1.0)],
            Icon::VolUp => &[
                Shape::Path("M2.5 6v4h2.5l3.5 3V3L5 6z", 1.5),
                Shape::Path("M11 5.5a3.5 3.5 0 0 1 0 5M13 3.5a6.3 6.3 0 0 1 0 9", 1.5),
            ],
            Icon::VolDown => &[
                Shape::Path("M2.5 6v4h2.5l3.5 3V3L5 6z", 1.5),
                Shape::Path("M11 6.5a2 2 0 0 1 0 3", 1.5),
            ],
            Icon::Camera => &[
                Shape::Path(
                    "M1.5 5a1 1 0 0 1 1-1h2l1.5-1.5h4L11.5 4h2a1 1 0 0 1 1 1v7.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z",
                    1.5,
                ),
                Shape::Circle(8.0, 8.5, 2.5),
            ],
            Icon::Record => &[Shape::Circle(8.0, 8.0, 6.0), Shape::Circle(8.0, 8.0, 2.5)],
            Icon::Stop => &[Shape::Rect(4.0, 4.0, 8.0, 8.0, 1.0)],
            Icon::Play => &[Shape::Path("M5 3l8 5-8 5z", 1.5)],
            Icon::File => &[
                Shape::Path("M4 1.5h5l3 3v10H4z", 1.5),
                Shape::Path("M9 1.5v3h3", 1.5),
            ],
            Icon::Image => &[
                Shape::Rect(2.0, 2.5, 12.0, 11.0, 1.5),
                Shape::Circle(6.0, 6.5, 1.2),
                Shape::Path("M14 11l-3.5-3.5L4 13.5", 1.5),
            ],
            Icon::Up => &[Shape::Path("M8 13V3M4 7l4-4 4 4", 1.5)],
            Icon::Refresh => &[Shape::Path(
                "M13.5 8a5.5 5.5 0 1 1-1.6-3.9M13.5 2.5v3h-3",
                1.5,
            )],
            Icon::Close => &[Shape::Path("M4 4l8 8M12 4l-8 8", 1.5)],
            Icon::Check => &[Shape::Path("M3 8.5l3 3 7-7", 1.5)],
            Icon::Check2 => &[Shape::Path("M1.5 8.5l3 3 7-7M7 11l.5.5 7-7", 1.5)],
            Icon::Clock => &[
                Shape::Circle(8.0, 8.0, 6.5),
                Shape::Path("M8 4.5V8l2.5 1.5", 1.5),
            ],
            Icon::Alert => &[
                Shape::Path("M8 2L1.5 13.5h13z", 1.5),
                Shape::Path("M8 6.5v3.5M8 12v.01", 1.5),
            ],
            Icon::Question => &[
                Shape::Circle(8.0, 8.0, 6.5),
                Shape::Path(
                    "M6.2 6.2a1.9 1.9 0 1 1 2.6 1.8c-.5.2-.8.6-.8 1.1V10M8 12v.01",
                    1.5,
                ),
            ],
            Icon::Pin => &[Shape::Path(
                "M6 1.5h4M7 1.5v4L4.5 8.5h7L9 5.5v-4M8 8.5v6",
                1.5,
            )],
            Icon::EyeOff => &[
                Shape::Path(
                    "M1.5 8s2.5-4.5 6.5-4.5S14.5 8 14.5 8s-2.5 4.5-6.5 4.5S1.5 8 1.5 8z",
                    1.5,
                ),
                Shape::Path("M2 2l12 12", 1.5),
            ],
            Icon::Eye => &[
                Shape::Path(
                    "M1.5 8s2.5-4.5 6.5-4.5S14.5 8 14.5 8s-2.5 4.5-6.5 4.5S1.5 8 1.5 8z",
                    1.5,
                ),
                Shape::Circle(8.0, 8.0, 2.0),
            ],
            Icon::Phones => &[
                Shape::Rect(1.5, 3.0, 5.0, 10.0, 1.0),
                Shape::Rect(9.5, 3.0, 5.0, 10.0, 1.0),
            ],
            Icon::Download => &[Shape::Path("M8 2v8M4.5 7L8 10.5 11.5 7M2.5 13.5h11", 1.5)],
            Icon::Upload => &[Shape::Path("M8 11V3M4.5 6L8 2.5 11.5 6M2.5 13.5h11", 1.5)],
            Icon::Copy => &[
                Shape::Rect(5.0, 5.0, 9.0, 9.0, 1.5),
                Shape::Path(
                    "M11 5V3a1 1 0 0 0-1-1H3a1 1 0 0 0-1 1v7a1 1 0 0 0 1 1h2",
                    1.5,
                ),
            ],
            Icon::Trash => &[Shape::Path(
                "M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4",
                1.5,
            )],
            Icon::Star => &[Shape::Path(
                "M8 1.8l1.9 3.9 4.3.6-3.1 3 .7 4.3L8 11.6l-3.8 2 .7-4.3-3.1-3 4.3-.6z",
                1.5,
            )],
            Icon::More => &[Shape::Path("M3.5 8h.01M8 8h.01M12.5 8h.01", 2.2)],
            Icon::Keyboard => &[
                Shape::Rect(1.5, 4.0, 13.0, 8.0, 1.5),
                Shape::Path("M4 6.5h.01M6.5 6.5h.01M9 6.5h.01M11.5 6.5h.01M5 9.5h6", 1.5),
            ],
            Icon::Swap => &[Shape::Path("M2 5.5h11l-2.5-2.5M14 10.5H3l2.5 2.5", 1.5)],
            Icon::Quit => &[Shape::Path(
                "M9.5 2.5h3a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-3M6.5 11L3.5 8l3-3M3.5 8h7",
                1.5,
            )],
            Icon::Call => &[Shape::Path(
                "M3 2.5h2.5l1.2 3-1.5 1a8 8 0 0 0 4.3 4.3l1-1.5 3 1.2V13a1 1 0 0 1-1 1A11.5 11.5 0 0 1 2 3.5a1 1 0 0 1 1-1z",
                1.5,
            )],
            Icon::Backup => &[
                Shape::Rect(1.5, 2.5, 13.0, 3.5, 1.0),
                Shape::Path("M2.5 6v7.5h11V6M6.5 9h3", 1.5),
            ],
            Icon::Pulse => &[Shape::Path("M1.5 8.5h3l1.5-4 3 8 1.5-4h4", 1.5)],
            Icon::External => &[Shape::Path(
                "M9 2.5h4.5V7M13.5 2.5L7.5 8.5M12 9.5v4H2.5V4h4",
                1.5,
            )],
            Icon::Filter => &[Shape::Path("M2 3h12l-4.5 5.5V13l-3-1.5v-3z", 1.5)],
            Icon::SortUp => &[Shape::Path("M8 12V4M5 7l3-3 3 3", 1.5)],
            Icon::User => &[
                Shape::Circle(8.0, 5.5, 3.0),
                Shape::Path("M2.5 14.5a5.5 5.5 0 0 1 11 0", 1.5),
            ],
            Icon::Users => &[
                Shape::Circle(6.0, 5.5, 2.5),
                Shape::Path(
                    "M1.5 13.5a4.5 4.5 0 0 1 9 0M10.5 3.2a2.5 2.5 0 0 1 0 4.6M12 9.3a4.5 4.5 0 0 1 2.5 4.2",
                    1.5,
                ),
            ],
            Icon::Edit => &[Shape::Path("M10.5 2.5l3 3-8 8h-3v-3z", 1.5)],
            Icon::Qr => &[
                Shape::Rect(2.0, 2.0, 4.5, 4.5, 0.0),
                Shape::Rect(9.5, 2.0, 4.5, 4.5, 0.0),
                Shape::Rect(2.0, 9.5, 4.5, 4.5, 0.0),
                Shape::Path("M9.5 9.5h2v2h-2zM12 12h2v2h-2z", 1.5),
            ],
            Icon::Key => &[
                Shape::Circle(5.0, 11.0, 3.0),
                Shape::Path("M7.2 8.8L14 2M11.5 4.5l2 2", 1.5),
            ],
            Icon::Grant => &[
                Shape::Path(
                    "M8 1.5l5.5 2v4c0 3.5-2.5 6-5.5 7-3-1-5.5-3.5-5.5-7v-4z",
                    1.5,
                ),
                Shape::Path("M8 5.5v5M5.5 8h5", 1.5),
            ],
            Icon::Sms => &[
                Shape::Path(
                    "M2.5 4.5a2 2 0 0 1 2-2h7a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2H7l-3 2.5v-2.5a2 2 0 0 1-1.5-2z",
                    1.5,
                ),
                Shape::Path("M5.5 6.5h5M5.5 8.5h3", 1.5),
            ],
        }
    }
}

/// A polyline of an icon (16-unit box), closed or open, with its width.
struct Line {
    points: Vec<Pos2>,
    closed: bool,
    width: f32,
}

fn arc_points(out: &mut Vec<Pos2>, c: Pos2, r: f32, a0: f32, sweep: f32) {
    let n = ((sweep.abs() / (std::f32::consts::PI / 12.0)).ceil() as usize).max(2);
    for i in 1..=n {
        let a = a0 + sweep * i as f32 / n as f32;
        out.push(pos2(c.x + r * a.cos(), c.y + r * a.sin()));
    }
}

/// The endpoint arc of SVG as points after `from` (rx = ry here, no
/// rotation needed by the set; both are handled anyway).
#[allow(clippy::too_many_arguments)]
fn svg_arc(
    out: &mut Vec<Pos2>,
    from: Pos2,
    rx: f32,
    ry: f32,
    rot: f32,
    large: bool,
    sweep: bool,
    to: Pos2,
) {
    if (from - to).length() < 1e-4 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx < 1e-4 || ry < 1e-4 {
        out.push(to);
        return;
    }
    let phi = rot.to_radians();
    let (cp, sp) = (phi.cos(), phi.sin());
    let dx = (from.x - to.x) / 2.0;
    let dy = (from.y - to.y) / 2.0;
    let x1 = cp * dx + sp * dy;
    let y1 = -sp * dx + cp * dy;
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut k = (num / den).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let cx1 = k * rx * y1 / ry;
    let cy1 = -k * ry * x1 / rx;
    let cx = cp * cx1 - sp * cy1 + (from.x + to.x) / 2.0;
    let cy = sp * cx1 + cp * cy1 + (from.y + to.y) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        a
    };
    let a0 = ang(1.0, 0.0, (x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut da = ang(
        (x1 - cx1) / rx,
        (y1 - cy1) / ry,
        (-x1 - cx1) / rx,
        (-y1 - cy1) / ry,
    );
    if !sweep && da > 0.0 {
        da -= std::f32::consts::TAU;
    } else if sweep && da < 0.0 {
        da += std::f32::consts::TAU;
    }
    let n = ((da.abs() / (std::f32::consts::PI / 12.0)).ceil() as usize).max(2);
    for i in 1..=n {
        let a = a0 + da * i as f32 / n as f32;
        let (x, y) = (rx * a.cos(), ry * a.sin());
        out.push(pos2(cp * x - sp * y + cx, sp * x + cp * y + cy));
    }
}

fn cubic(out: &mut Vec<Pos2>, p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2) {
    for i in 1..=8 {
        let t = i as f32 / 8.0;
        let u = 1.0 - t;
        let x =
            u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x;
        let y =
            u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y;
        out.push(pos2(x, y));
    }
}

/// The numbers and flags of SVG path data, in order.
struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn skip(&mut self) {
        while self.i < self.b.len() && (self.b[self.i] == b' ' || self.b[self.i] == b',') {
            self.i += 1;
        }
    }

    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.b.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }

    fn at_number(&mut self) -> bool {
        self.skip();
        self.b
            .get(self.i)
            .is_some_and(|c| c.is_ascii_digit() || *c == b'-' || *c == b'.' || *c == b'+')
    }

    fn number(&mut self) -> f32 {
        self.skip();
        let s = self.i;
        if self.i < self.b.len() && (self.b[self.i] == b'-' || self.b[self.i] == b'+') {
            self.i += 1;
        }
        let mut dot = false;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !dot {
                dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.b[s..self.i])
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or(0.0)
    }

    fn flag(&mut self) -> bool {
        self.skip();
        let c = self.b.get(self.i).copied().unwrap_or(b'0');
        self.i += 1;
        c == b'1'
    }
}

fn path(d: &str, width: f32, out: &mut Vec<Line>) {
    let mut r = Reader {
        b: d.as_bytes(),
        i: 0,
    };
    let mut cur = pos2(0.0, 0.0);
    let mut start = cur;
    let mut pts: Vec<Pos2> = Vec::new();
    let mut last_ctrl: Option<Pos2> = None;
    let mut cmd = b'M';
    let flush = |pts: &mut Vec<Pos2>, out: &mut Vec<Line>, closed: bool| {
        if pts.len() > 1 {
            out.push(Line {
                points: std::mem::take(pts),
                closed,
                width,
            });
        } else {
            pts.clear();
        }
    };
    loop {
        if let Some(c) = r.command() {
            cmd = c;
        } else if !r.at_number() {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { cur } else { pos2(0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                flush(&mut pts, out, false);
                let (x, y) = (r.number(), r.number());
                cur = pos2(base.x + x, base.y + y);
                start = cur;
                pts.push(cur);
                // (more pairs after a move are lines)
                cmd = if rel { b'l' } else { b'L' };
                last_ctrl = None;
            }
            b'L' => {
                let (x, y) = (r.number(), r.number());
                cur = pos2(base.x + x, base.y + y);
                pts.push(cur);
                last_ctrl = None;
            }
            b'H' => {
                let x = r.number();
                cur = pos2(if rel { cur.x + x } else { x }, cur.y);
                pts.push(cur);
                last_ctrl = None;
            }
            b'V' => {
                let y = r.number();
                cur = pos2(cur.x, if rel { cur.y + y } else { y });
                pts.push(cur);
                last_ctrl = None;
            }
            b'C' => {
                let p1 = pos2(base.x + r.number(), base.y + r.number());
                let p2 = pos2(base.x + r.number(), base.y + r.number());
                let p3 = pos2(base.x + r.number(), base.y + r.number());
                cubic(&mut pts, cur, p1, p2, p3);
                last_ctrl = Some(p2);
                cur = p3;
            }
            b'S' => {
                let p1 = match last_ctrl {
                    Some(c) => pos2(2.0 * cur.x - c.x, 2.0 * cur.y - c.y),
                    None => cur,
                };
                let p2 = pos2(base.x + r.number(), base.y + r.number());
                let p3 = pos2(base.x + r.number(), base.y + r.number());
                cubic(&mut pts, cur, p1, p2, p3);
                last_ctrl = Some(p2);
                cur = p3;
            }
            b'A' => {
                let (rx, ry, rot) = (r.number(), r.number(), r.number());
                let (large, sweep) = (r.flag(), r.flag());
                let to = pos2(base.x + r.number(), base.y + r.number());
                svg_arc(&mut pts, cur, rx, ry, rot, large, sweep, to);
                cur = to;
                last_ctrl = None;
            }
            b'Z' => {
                flush(&mut pts, out, true);
                cur = start;
                pts.push(cur);
                last_ctrl = None;
            }
            _ => {
                // (unknown: the rest is skipped)
                break;
            }
        }
    }
    flush(&mut pts, out, false);
}

fn lines_of(icon: Icon) -> Vec<Line> {
    let mut out = Vec::new();
    for s in icon.shapes() {
        match *s {
            Shape::Rect(x, y, w, h, rx) => {
                let rx = rx.min(w / 2.0).min(h / 2.0);
                let mut p = Vec::new();
                if rx <= 0.0 {
                    p.extend([
                        pos2(x, y),
                        pos2(x + w, y),
                        pos2(x + w, y + h),
                        pos2(x, y + h),
                    ]);
                } else {
                    use std::f32::consts::{FRAC_PI_2, PI};
                    p.push(pos2(x + rx, y));
                    p.push(pos2(x + w - rx, y));
                    arc_points(&mut p, pos2(x + w - rx, y + rx), rx, -FRAC_PI_2, FRAC_PI_2);
                    p.push(pos2(x + w, y + h - rx));
                    arc_points(&mut p, pos2(x + w - rx, y + h - rx), rx, 0.0, FRAC_PI_2);
                    p.push(pos2(x + rx, y + h));
                    arc_points(&mut p, pos2(x + rx, y + h - rx), rx, FRAC_PI_2, FRAC_PI_2);
                    p.push(pos2(x, y + rx));
                    arc_points(&mut p, pos2(x + rx, y + rx), rx, PI, FRAC_PI_2);
                }
                out.push(Line {
                    points: p,
                    closed: true,
                    width: 1.5,
                });
            }
            Shape::Circle(cx, cy, r) => {
                let mut p = vec![pos2(cx + r, cy)];
                arc_points(&mut p, pos2(cx, cy), r, 0.0, std::f32::consts::TAU);
                p.pop();
                out.push(Line {
                    points: p,
                    closed: true,
                    width: 1.5,
                });
            }
            Shape::Path(d, w) => path(d, w, &mut out),
        }
    }
    out
}

fn table() -> &'static HashMap<Icon, Vec<Line>> {
    static T: OnceLock<HashMap<Icon, Vec<Line>>> = OnceLock::new();
    T.get_or_init(|| Icon::ALL.iter().map(|i| (*i, lines_of(*i))).collect())
}

/// Paints an icon into `rect` (square; the 16-unit box scaled to it) in
/// `colour`, its strokes 1.5 units wide (thinner when large, as the
/// design's 28-unit empty-state glyphs).
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, colour: Colour) {
    let side = rect.width().min(rect.height());
    let k = side / 16.0;
    let o = rect.center() - egui::vec2(side / 2.0, side / 2.0);
    let thin = if side >= 24.0 { 1.25 / 1.5 } else { 1.0 };
    for l in &table()[&icon] {
        let w = (l.width * k * thin).max(1.0);
        let pts: Vec<Pos2> = l
            .points
            .iter()
            .map(|p| pos2(o.x + p.x * k, o.y + p.y * k))
            .collect();
        let tiny = pts.iter().all(|p| (*p - pts[0]).length() < 0.5 * k);
        if tiny {
            // (a dot: "v.01" in the sprite)
            painter.circle_filled(pts[0], w * 0.6, colour);
        } else if l.closed {
            painter.add(egui::Shape::closed_line(pts, Stroke::new(w, colour)));
        } else {
            painter.add(egui::Shape::line(pts, Stroke::new(w, colour)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_has_lines_inside_its_box() {
        for i in Icon::ALL {
            let lines = lines_of(*i);
            assert!(!lines.is_empty(), "{i:?}");
            for l in &lines {
                for p in &l.points {
                    assert!(
                        (-0.5..=16.5).contains(&p.x) && (-0.5..=16.5).contains(&p.y),
                        "{i:?}: {p:?}"
                    );
                }
            }
        }
    }
}
