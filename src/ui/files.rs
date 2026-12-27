//! The file manager: this computer on the left, the phone on the right -
//! or, picked in the left pane's header, another connected phone on the
//! left (0.2.0): then a copy or a move between the panes goes from phone
//! to phone, streamed through this computer (buddy_device::between), with
//! the same drops, menus, conflicts, checks and job rows.
//!
//! - Copy and move inside each side and across (F5 copy, F6 move to the
//!   other pane; Ctrl+C / Ctrl+X / Ctrl+V; drag and drop between the panes
//!   and onto folders - Ctrl: copy, Shift: move, else a move inside a pane
//!   and a copy across; files from the desktop onto a pane); every job on
//!   the job runtime with its progress, a cancel and its errors per file.
//! - A right click: open, copy, cut, paste, rename, delete, new folder,
//!   properties, copy the path - and "Install on Android" for APKs.
//! - Columns that sort, hidden files, a breadcrumb, back/forward/up,
//!   refresh, a filter, the keyboard (arrows, Enter, Backspace, Alt+arrows,
//!   Ctrl+A, F2, F7, Del/F8).
//! - 0.2.1 (ui::quickfind): typing a name's first letters jumps to it;
//!   Ctrl+F the filter (wildcards); "Search subfolders" on a worker, its
//!   results in the pane - Enter or a double click opens a result's folder
//!   with it selected, and every action works on them as on a folder's
//!   rows; Tab completes a folder's name in the path field.
//!
//! Listings come from workers and replace the old one only when they are
//! there (no blank flash). Dragging out of the window to the desktop is
//! not possible (winit 0.30 has no drag source): the PC pane is the way
//! out ("Save to PC").

use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_adb::Cancel;
use buddy_adb::text::show_bytes;
use buddy_device::Device;
use buddy_device::fileops::Size;
use buddy_device::files::{self, Conflict, Progress, RemoteEntry, Report};
use buddy_device::foldersync::{Direction as SyncDirection, SyncPlan};
use buddy_device::info::human_bytes;
use egui::{Key, Modifiers, RichText, Ui};

use super::editor::Editor;
use super::filelist::{self, Entry, Listing, TableOut};
use super::phones::{self, PhoneTag};
use super::quickfind::{self, Finder};
use super::{AskAction, AskOut, delayed_spinner, error_label};
use crate::fileops::{Dest, FileJob, OtherPhone, Srcs};
use crate::jobs::{DeviceKey, Jobs, ListTo, Pane};
use crate::ops::{self, ApkSource, LocalEntry};

/// The ended job rows kept (the oldest go first).
pub const MAX_ENDED_ROWS: usize = 50;

/// Rows dragged from a pane: the side they came from and their paths
/// (`peer`: the other phone, dragged from the left pane showing it).
#[derive(Clone, Debug)]
pub struct DragFiles {
    pub from: Side,
    pub pc: Vec<PathBuf>,
    pub phone: Vec<Vec<u8>>,
    pub peer: Option<Box<OtherPhone>>,
}

pub struct TransferRow {
    pub id: u64,
    pub label: String,
    pub progress: Progress,
    pub cancel: Cancel,
    pub result: Option<Result<Report, String>>,
    /// The errors' list is open.
    pub open: bool,
    /// It touches the phone (a change of the phone's connection cancels it).
    pub phone: bool,
    /// The other phones it touches (a change of theirs cancels it too).
    pub others: Vec<DeviceKey>,
    /// The phones it acts on, as the row marks them: (colour, name).
    pub marks: Vec<(usize, String)>,
    /// When it started (its speed and the time left: SPEC 4.2).
    pub started: Instant,
}

/// A pane: this computer (left), the phone (right), or another phone shown
/// in the left pane ([`FilesPane::peer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Pc,
    Phone,
    Other,
}

/// Files copied or cut (Ctrl+C / Ctrl+X), for a paste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    pub srcs: Srcs,
    pub cut: bool,
}

/// What the pane asks the window to do (another phone may be the target).
#[derive(Clone, Debug)]
pub enum FilesOut {
    /// Install APKs on the phone `target`.
    Install { target: DeviceKey, src: ApkSource },
}

/// A copy or move held because the phone is on a slow link and the job is
/// large (or of folders): started on "Start anyway".
struct SlowHold {
    job: FileJob,
    key: DeviceKey,
    dev: Option<Device>,
    identity: Option<buddy_device::identity::Identity>,
    msg: String,
}

/// The connected phones as the window names them (this one among them).
pub type Phones = [PhoneTag];

/// The left pane showing another phone (0.2.0: phone to phone). Its
/// device comes from the window each frame (None while that phone is not
/// ready: gone, or opening).
pub struct PeerView {
    pub key: DeviceKey,
    pub name: String,
    pub colour: usize,
    pub dev: Option<Device>,
    /// Where the phone stands (None-device: why, and what to do).
    pub state: crate::nextstep::PhoneState,
    pub path: Vec<u8>,
    edit: String,
    pub listing: Listing<RemoteEntry>,
    hist: History<Vec<u8>>,
    fresh: bool,
    /// Which listing is the wanted one (an earlier phone's never lands).
    pub seq: u64,
    /// Its first listing was asked for.
    started: bool,
    /// Its quick search (0.2.1).
    pub finder: Finder,
}

impl PeerView {
    fn new(t: &PhoneTag, path: Vec<u8>) -> PeerView {
        PeerView {
            key: t.key.clone(),
            name: t.name(),
            colour: t.colour,
            dev: t.dev.clone(),
            state: t.state.clone(),
            edit: String::from_utf8_lossy(&path).into_owned(),
            path,
            listing: Listing::default(),
            hist: History::default(),
            fresh: true,
            seq: row_id(),
            started: false,
            finder: Finder::default(),
        }
    }

    /// The phone as a job's end (None while it is not ready).
    pub fn phone(&self) -> Option<Box<OtherPhone>> {
        Some(Box::new(OtherPhone {
            key: self.key.clone(),
            name: self.name.clone(),
            dev: self.dev.clone()?,
            identity: None,
        }))
    }
}

/// Back and forward through the folders seen.
pub(super) struct History<T> {
    pub(super) back: Vec<T>,
    pub(super) fwd: Vec<T>,
}

impl<T: PartialEq> History<T> {
    /// From `from` to a folder (`to`): `from` is the one Back goes to, and
    /// Forward is forgotten - as a browser's. The same folder again: none.
    pub(super) fn went(&mut self, from: T, to: &T) {
        if from != *to {
            self.back.push(from);
            self.fwd.clear();
        }
    }
}

/// The mouse's history buttons, clicked this frame over `rect` of `layer`
/// (nothing over it: another window, a question, a menu): Back - the
/// middle (third) button, or the side "back" button (`Extra1`) - and
/// Forward - the side "forward" button (`Extra2`). As a browser has them:
/// on the click, the button let go where it was pressed.
pub(super) fn mouse_history(
    ctx: &egui::Context,
    layer: egui::LayerId,
    rect: egui::Rect,
) -> (bool, bool) {
    let (pos, back, fwd) = ctx.input(|i| {
        (
            i.pointer.interact_pos(),
            i.pointer.button_clicked(egui::PointerButton::Middle)
                || i.pointer.button_clicked(egui::PointerButton::Extra1),
            i.pointer.button_clicked(egui::PointerButton::Extra2),
        )
    });
    if !(back || fwd) {
        return (false, false);
    }
    let Some(pos) = pos.filter(|p| rect.contains(*p)) else {
        return (false, false);
    };
    if ctx.layer_id_at(pos) != Some(layer) {
        return (false, false);
    }
    (back, fwd)
}

impl<T> Default for History<T> {
    fn default() -> Self {
        History {
            back: Vec::new(),
            fwd: Vec::new(),
        }
    }
}

/// Properties of a file or folder.
pub struct Props {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub kind: String,
    pub dir: bool,
    pub size: u64,
    pub mode: Option<u32>,
    pub mtime: i64,
    pub link: bool,
    pub since: Option<Instant>,
    pub total: Option<Result<Size, String>>,
    cancel: Cancel,
}

pub struct FilesPane {
    pub local_path: PathBuf,
    local_edit: String,
    pub local: Listing<LocalEntry>,
    pub remote_path: Vec<u8>,
    remote_edit: String,
    pub remote: Listing<RemoteEntry>,
    hist_local: History<PathBuf>,
    hist_remote: History<Vec<u8>>,
    pub transfers: Vec<TransferRow>,
    pub conflict: Conflict,
    new_folder: Option<(Side, String)>,
    rename: Option<(Side, Target, String)>,
    started: bool,
    pub focus: Side,
    pub preview_on: bool,
    pub preview: Option<Shown>,
    preview_seq: u64,
    /// The file a preview was asked for (or is waiting to be).
    preview_target: Option<Target>,
    preview_due: Option<Instant>,
    preview_since: Option<Instant>,
    preview_cancel: Option<Cancel>,
    pub sync: Option<SyncDialog>,
    /// Files copied or cut, for a paste.
    pub clip: Option<Clip>,
    pub props: Option<Props>,
    /// Files on this computer to delete, asked first.
    pub ask_local_delete: Option<Vec<PathBuf>>,
    /// Hidden files (a dot first) shown.
    pub show_hidden: bool,
    /// A ".." row at the top of each pane's list (Settings → File
    /// manager; on by default): never at a root, which has no parent.
    pub up_row: bool,
    /// The panes' areas and their folder rows, the last frame (a drop
    /// from the desktop lands where it was let go).
    pc_area: egui::Rect,
    phone_area: egui::Rect,
    /// Last frame's note for the status line (a drop held over a pane).
    hint: Option<String>,
    /// A short note in the pane (a refused drop, a paste with nothing).
    pub note: Option<String>,
    /// Another folder was asked for (its listing starts a new selection;
    /// the same folder listed again keeps it).
    local_fresh: bool,
    remote_fresh: bool,
    /// Files from the desktop, waiting for where they go (012-ui M2).
    pub drop_choice: Option<Vec<PathBuf>>,
    /// The phone's link (set every frame by ui::netlink): a big transfer
    /// on a slow one is asked about first.
    pub net: Option<crate::netlink::LinkNote>,
    /// A job held for that question.
    slow_hold: Option<SlowHold>,
    /// The question was answered "start anyway" for the next job started.
    slow_ok: bool,
    /// This computer's drives (Windows), for the breadcrumb (012-ui L4).
    pub drives: Vec<PathBuf>,
    /// When the drives were last asked for.
    drives_at: Option<Instant>,
    /// A local listing asked for while one of that folder runs.
    local_again: bool,
    /// What a listing again needs (kept from the last frame).
    again_with: Option<(Jobs, DeviceKey)>,
    /// Under Wayland winit takes no drop from the desktop: said in the pane.
    wayland: bool,
    /// Another phone in the left pane, instead of this computer (0.2.0).
    pub peer: Option<PeerView>,
    /// The connected phones, as the window gave them this frame.
    tags: Vec<PhoneTag>,
    /// The quick searches of this computer's pane and the phone's (0.2.1;
    /// the other phone's is its [`PeerView::finder`]).
    pub finder_pc: Finder,
    pub finder_phone: Finder,
    /// A text field had the keys at the end of the last frame: an Esc or
    /// an Enter in it (egui takes the field's focus away before the frame
    /// sees the key) is the field's, never the list's.
    field_keys: bool,
    /// The phone's files open in the editor (0.3.0), and the one shown
    /// (None: the file lists).
    pub editors: Vec<Editor>,
    pub shown_editor: Option<u64>,
    /// "New file…" on the phone (0.3.0).
    pub new_file: Option<NewFile>,
    /// A phone that is gone: the editor whose unsaved bytes the user is
    /// asked to drop.
    drop_ask: Option<u64>,
}

/// The "New file…" question: a name, an optional text, and - where the
/// shell user may not write - root mode, asked for.
pub struct NewFile {
    pub dir: Vec<u8>,
    pub name: String,
    pub text: String,
    pub busy: bool,
    pub error: Option<String>,
    /// The shell user may not write there: whether the phone has su.
    pub denied: Option<bool>,
    /// Root mode: the user's explicit choice for this file.
    pub root: bool,
    ask_root: bool,
    /// The make's own cancel (Cancel stops it: review 2 L4).
    cancel: Cancel,
    /// "Make and edit" was asked (kept for "Make it as root").
    then_edit: bool,
}

/// The file the preview shows (or a rename's).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Phone(Vec<u8>, u64),
    Pc(PathBuf),
    /// A file of the other phone (the left pane's).
    Other(Vec<u8>, u64),
}

/// A preview as shown: a texture, or lines (laid out only when visible).
pub struct Shown {
    pub title: String,
    pub texture: Option<egui::TextureHandle>,
    pub lines: Vec<String>,
    pub cut: bool,
}

pub struct SyncDialog {
    pub dir: SyncDirection,
    pub planning: Option<Instant>,
    pub plan: Option<SyncPlan>,
    pub error: Option<String>,
    cancel: Cancel,
}

/// A button whose face is a glyph, with a name for screen readers (the
/// glyph alone was its accessible name: 012-ui L1).
pub(crate) fn icon_button(
    ui: &mut Ui,
    enabled: bool,
    glyph: &str,
    name: &str,
    hint: &str,
) -> egui::Response {
    // (0.2.0: the design's own line icons, drawn by the program; the
    // glyphs name which)
    let icon = match glyph {
        "⏴" => super::kit::Icon::Left,
        "⏵" => super::kit::Icon::Right,
        "⬆" => super::kit::Icon::Up,
        "⟳" => super::kit::Icon::Refresh,
        _ => super::kit::Icon::More,
    };
    super::kit::icon_button_hint(ui, enabled, icon, name, hint)
}

/// A path for a question: the middle elided, never the end - the name
/// acted on is always shown (a long folder name could hide it, or make two
/// targets look alike: 012-security I1).
pub fn shown_path(p: &[u8], max: usize) -> String {
    let full = show_bytes(p, 4096);
    let n = full.chars().count();
    if n <= max {
        return full;
    }
    let base = show_bytes(files::base_name(p), max.saturating_sub(4).max(8));
    let room = max.saturating_sub(base.chars().count() + 2);
    let head: String = full.chars().take(room).collect();
    format!("{head}…/{base}")
}

/// A key as this platform says it: on macOS Ctrl is ⌘ and Alt is Option (egui's
/// "command" is ⌘ there: 012-ui I3).
pub fn shortcut(keys: &str) -> String {
    if cfg!(target_os = "macos") {
        keys.replace("Ctrl+", "⌘").replace("Alt+", "Option+")
    } else {
        keys.to_owned()
    }
}

/// The small "×" that dismisses, named for screen readers.
pub(super) fn dismiss(ui: &mut Ui) -> egui::Response {
    dismiss_button(ui)
}

fn dismiss_button(ui: &mut Ui) -> egui::Response {
    let r = ui.small_button("×");
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Dismiss"));
    r.on_hover_text("Dismiss")
}

/// What is wrong with a name a user typed for a new folder or a rename
/// (one name, not a path; on Windows also no character, end or device
/// name Windows refuses); None when it is fine (012-ui L2: said, never
/// dropped without a word).
fn name_problem(n: &str, side: Side) -> Option<String> {
    if n.is_empty() {
        return Some("a name is needed".into());
    }
    if n == "." || n == ".." {
        return Some(format!("\"{n}\" is not a name"));
    }
    if n.contains('/') || n.contains('\0') {
        return Some("a name can't hold \"/\" (it is one name, not a path)".into());
    }
    if side == Side::Pc && cfg!(windows) && files::windows_name(n.as_bytes()).1 {
        return Some(
            "Windows takes no name with < > : \" / \\ | ? *, a dot or space at its end, or a device name (CON, NUL, COM1...)".into(),
        );
    }
    None
}

/// A job row's id: one counter for the whole window, so the rows of a
/// phone's old and new session (carried over after a replug) and of two
/// phones with one serial never share one (012-confirmation N-I1).
fn row_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl FilesPane {
    pub fn new(home: &Path) -> FilesPane {
        FilesPane {
            local_path: home.to_path_buf(),
            local_edit: home.display().to_string(),
            local: Listing::default(),
            remote_path: b"/sdcard".to_vec(),
            remote_edit: "/sdcard".into(),
            remote: Listing::default(),
            hist_local: History::default(),
            hist_remote: History::default(),
            transfers: Vec::new(),
            conflict: Conflict::Skip,
            new_folder: None,
            rename: None,
            started: false,
            focus: Side::Phone,
            preview_on: true,
            preview: None,
            preview_seq: 0,
            preview_target: None,
            preview_due: None,
            preview_since: None,
            preview_cancel: None,
            sync: None,
            clip: None,
            props: None,
            ask_local_delete: None,
            show_hidden: false,
            up_row: true,
            pc_area: egui::Rect::NOTHING,
            phone_area: egui::Rect::NOTHING,
            hint: None,
            note: None,
            local_fresh: true,
            remote_fresh: true,
            drop_choice: None,
            net: None,
            slow_hold: None,
            slow_ok: false,
            drives: Vec::new(),
            drives_at: None,
            local_again: false,
            again_with: None,
            // (winit 0.30 has no drag and drop on Wayland; eframe uses
            // Wayland where WAYLAND_DISPLAY is set)
            wayland: cfg!(all(unix, not(target_os = "macos")))
                && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
            peer: None,
            tags: Vec::new(),
            finder_pc: Finder::default(),
            finder_phone: Finder::default(),
            field_keys: false,
            editors: Vec::new(),
            shown_editor: None,
            new_file: None,
            drop_ask: None,
        }
    }

    /// Whether the editor `id` is one of this pane's.
    pub fn has_editor(&self, id: u64) -> bool {
        self.editors.iter().any(|e| e.id == id)
    }

    /// An editor's job's result.
    pub fn edit_event(&mut self, id: u64, ev: crate::fileedit::EditEv) {
        let opened = matches!(ev, crate::fileedit::EditEv::Opened { .. });
        let Some(e) = self.editors.iter_mut().find(|e| e.id == id) else {
            return;
        };
        e.event(ev);
        // (closed while its save ran, and the save failed: back, with the
        // bytes and why - review 1 M1)
        if e.take_reopened() {
            self.shown_editor = Some(id);
            self.note = Some(format!(
                "The save of {} did not end well: its editor is open again, your changes in it.",
                e.name
            ));
        }
        // (opened through a link to a file open here already: that one is
        // shown - one editor a file, review 2 L8)
        if opened && e.ready() && !e.dirty() {
            let path = e.path.clone();
            if let Some(other) = self
                .editors
                .iter()
                .find(|o| o.id != id && !o.closed && o.shows(&path))
                .map(|o| o.id)
            {
                if let Some(e) = self.editors.iter_mut().find(|e| e.id == id) {
                    e.drop_changes();
                }
                self.shown_editor = Some(other);
            }
        }
    }

    /// The editors whose bytes are not saved, and the saves running
    /// (quitting asks first).
    pub fn unsaved(&self) -> (usize, usize) {
        (
            self.editors.iter().filter(|e| e.dirty()).count(),
            self.editors.iter().filter(|e| e.saving()).count(),
        )
    }

    /// The editors of a phone that came back (the same phone): their
    /// bytes, unsaved changes included, go along.
    pub fn carry_editors(&mut self, old: &mut FilesPane) {
        self.editors.append(&mut old.editors);
        if self.shown_editor.is_none() {
            self.shown_editor = old.shown_editor.take();
        }
    }

    /// A phone that is gone: its editors with unsaved bytes, each to save
    /// on this computer (in the left pane's folder) or to drop - asked
    /// (review 1 H1, review 2 H2). They come back with the same phone.
    pub fn kept_editors_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey) {
        if self.editors.is_empty() {
            return;
        }
        ui.add_space(super::kit::SPACE[3]);
        ui.label(super::kit::medium(
            "Files in the editor, kept for when the phone is back",
        ));
        ui.label(
            RichText::new(format!(
                "When the same phone comes back, they are in its Files tab again. Or save the bytes on this computer (in {}), or drop them.",
                self.local_path.display()
            ))
            .small(),
        );
        let mut save_here = None;
        let mut drop = None;
        for e in &mut self.editors {
            ui.horizontal_wrapped(|ui| {
                ui.label(e.label());
                if e.saving() {
                    ui.label(RichText::new("(being saved)").small());
                }
                if ui.button("Save on this computer").clicked() {
                    save_here = Some(e.id);
                }
                if self.drop_ask == Some(e.id) {
                    ui.label("Drop the changes?");
                    if ui.button("Keep them").clicked() {
                        self.drop_ask = None;
                    }
                    if super::kit::danger_button(ui, true, "Drop them").clicked() {
                        drop = Some(e.id);
                    }
                } else if ui.button("Drop…").clicked() {
                    self.drop_ask = Some(e.id);
                }
            });
            if let Some((t, bad)) = &e.note {
                let c = if *bad {
                    crate::theme::palette(ui.ctx()).bad
                } else {
                    crate::theme::palette(ui.ctx()).ink_2
                };
                ui.label(RichText::new(t).small().color(c));
            }
        }
        if let Some(id) = save_here
            && let Some(e) = self.editors.iter_mut().find(|e| e.id == id)
        {
            crate::fileedit::save_here(
                jobs,
                key.clone(),
                id,
                self.local_path.clone(),
                files::base_name(&e.path).to_vec(),
                e.bytes_snapshot(),
            );
        }
        if let Some(id) = drop {
            self.drop_ask = None;
            if let Some(e) = self.editors.iter_mut().find(|e| e.id == id) {
                e.drop_changes();
            }
            self.editors.retain(|e| !e.closed);
            if self.shown_editor == Some(id) {
                self.shown_editor = None;
            }
        }
    }

    /// The first editor whose bytes are not saved (the quit question's
    /// "Back to the editor").
    pub fn show_first_unsaved(&mut self) -> bool {
        match self.editors.iter_mut().find(|e| e.dirty() || e.saving()) {
            Some(e) => {
                e.closing = false;
                self.shown_editor = Some(e.id);
                true
            }
            None => false,
        }
    }

    /// Opens the phone's file in the editor (shown; one editor a file).
    pub fn open_editor(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: Vec<u8>) {
        // (one closed while its save runs is this file's editor still:
        // shown again - a second one's open would take the save's
        // temporary file for one left behind and remove it)
        if let Some(e) = self
            .editors
            .iter_mut()
            .find(|e| !e.closed && e.shows(&path))
        {
            e.closing = false;
            self.shown_editor = Some(e.id);
            return;
        }
        let e = Editor::open(jobs, key, dev, path);
        self.shown_editor = Some(e.id);
        self.editors.push(e);
    }

    /// "New file…" in the phone's folder shown.
    pub fn ask_new_file(&mut self) {
        self.new_file = Some(NewFile {
            dir: self.remote_path.clone(),
            name: String::new(),
            text: String::new(),
            busy: false,
            error: None,
            denied: None,
            root: false,
            ask_root: false,
            cancel: Cancel::new(),
            then_edit: false,
        });
    }

    /// A new file's result.
    pub fn file_made(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
        result: Result<buddy_device::edit::Saved, buddy_device::edit::EditError>,
        then_edit: bool,
    ) {
        use buddy_device::edit::EditError;
        // (the question closed meanwhile: a file made is still listed -
        // never opened: review 2 L4)
        let asked = self.new_file.is_some();
        if !asked && result.is_err() {
            return;
        }
        if let Some(nf) = &mut self.new_file {
            nf.busy = false;
        }
        match result {
            Ok(saved) => {
                let dir = files::parent(&saved.path);
                self.new_file = None;
                self.note = Some(format!(
                    "Made {} on the phone.",
                    show_bytes(files::base_name(&saved.path), 200)
                ));
                if let Some(dev) = dev {
                    if buddy_device::fileops::normalize(&dir)
                        == buddy_device::fileops::normalize(&self.remote_path)
                    {
                        self.refresh(jobs, key, dev, Side::Phone);
                    }
                    if then_edit && asked {
                        self.open_editor(jobs, key, dev, saved.path);
                    }
                }
            }
            Err(EditError::Denied { why, su }) => {
                if let Some(nf) = &mut self.new_file {
                    nf.denied = Some(su);
                    nf.error = Some(format!("Not made: {why}."));
                }
            }
            Err(e) => {
                if let Some(nf) = &mut self.new_file {
                    nf.error = Some(format!("Not made: {e}."));
                }
            }
        }
    }

    /// A pane's quick search (None: no other phone shown).
    pub fn finder(&mut self, side: Side) -> Option<&mut Finder> {
        match side {
            Side::Pc => Some(&mut self.finder_pc),
            Side::Phone => Some(&mut self.finder_phone),
            Side::Other => self.peer.as_mut().map(|p| &mut p.finder),
        }
    }

    /// Ctrl+F: the focused pane's filter field takes the keyboard.
    pub fn focus_filter(&mut self) {
        // (an editor shown: its Find - 0.3.0)
        if let Some(id) = self.shown_editor
            && let Some(e) = self.editors.iter_mut().find(|e| e.id == id)
        {
            e.open_find();
            return;
        }
        let side = self.focus;
        if let Some(f) = self.finder(side) {
            f.focus_filter = true;
        }
    }

    /// Whether a pane shows a search's results.
    pub fn found_shown(&self, side: Side) -> bool {
        match side {
            Side::Pc => self.local.is_found(),
            Side::Phone => self.remote.is_found(),
            Side::Other => self.peer.as_ref().is_some_and(|p| p.listing.is_found()),
        }
    }

    /// "Search subfolders" (or Enter in the filter): the pane's filter
    /// searched for below its folder, on a worker.
    pub fn start_search(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        let hidden = self.show_hidden;
        let (pattern, at) = match side {
            Side::Pc => (
                self.local.filter.clone(),
                ops::SearchIn::Pc(self.local_path.clone()),
            ),
            Side::Phone => (
                self.remote.filter.clone(),
                ops::SearchIn::Phone(dev.clone(), self.remote_path.clone()),
            ),
            Side::Other => {
                let Some(p) = &self.peer else { return };
                let Some(d) = p.dev.clone() else {
                    self.note = Some(format!("{} Not searched.", self.peer_words()));
                    return;
                };
                (
                    p.listing.filter.clone(),
                    ops::SearchIn::Phone(d, p.path.clone()),
                )
            }
        };
        let q = crate::search::Query::new(&pattern, hidden, false);
        if q.is_empty() {
            self.note = Some("Type a name or a pattern (*.jpg) in the filter first.".into());
            return;
        }
        self.focus = side;
        let root = search_root(&at);
        let Some(f) = self.finder(side) else { return };
        let (seq, cancel) = f.begin(&pattern, &root);
        ops::search(jobs, key.clone(), seq, at, q, cancel);
    }

    /// The search's results closed: the folder again (with what was
    /// selected in it).
    pub fn close_search(&mut self, side: Side) {
        if let Some(f) = self.finder(side) {
            f.reset();
        }
        match side {
            Side::Pc => {
                self.local.end_found();
            }
            Side::Phone => {
                self.remote.end_found();
            }
            Side::Other => {
                if let Some(p) = &mut self.peer {
                    p.listing.end_found();
                }
            }
        }
    }

    /// The searches whose results are shown, made again (after a copy, a
    /// move, a delete, a rename: what they show may have changed). The
    /// selection stays on the same entries.
    fn search_again(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>) {
        for side in [Side::Pc, Side::Phone, Side::Other] {
            self.search_again_on(jobs, key, dev, side);
        }
    }

    /// [`FilesPane::search_again`] of one pane (its results shown).
    fn search_again_on(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>, side: Side) {
        if !self.found_shown(side) {
            return;
        }
        let Some(pattern) = self.finder(side).and_then(|f| f.pattern.clone()) else {
            return;
        };
        let at = match side {
            Side::Pc => ops::SearchIn::Pc(self.local_path.clone()),
            Side::Phone => match dev {
                Some(d) => ops::SearchIn::Phone(d.clone(), self.remote_path.clone()),
                None => return,
            },
            Side::Other => match self.peer.as_ref().and_then(|p| Some((p.dev.clone()?, p))) {
                Some((d, p)) => ops::SearchIn::Phone(d, p.path.clone()),
                None => return,
            },
        };
        let q = crate::search::Query::new(&pattern, self.show_hidden, false);
        let root = search_root(&at);
        if let Some(f) = self.finder(side) {
            let (seq, cancel) = f.begin(&pattern, &root);
            ops::search(jobs, key.clone(), seq, at, q, cancel);
        }
    }

    /// A search's progress (false: not one of these panes').
    pub fn search_progress(&mut self, seq: u64, found: usize, looked: usize) -> bool {
        self.finder_pc.progress(seq, found, looked)
            || self.finder_phone.progress(seq, found, looked)
            || self
                .peer
                .as_mut()
                .is_some_and(|p| p.finder.progress(seq, found, looked))
    }

    /// A search's results: into the pane that asked (a re-run keeps the
    /// selection by name). The result back when it is none of these
    /// panes' (the APK browser's).
    pub fn search_done(
        &mut self,
        seq: u64,
        result: Result<crate::search::SearchHits, String>,
    ) -> Option<Result<crate::search::SearchHits, String>> {
        let side = if self.finder_pc.finished(seq, &result) {
            Side::Pc
        } else if self.finder_phone.finished(seq, &result) {
            Side::Phone
        } else if self
            .peer
            .as_mut()
            .is_some_and(|p| p.finder.finished(seq, &result))
        {
            Side::Other
        } else {
            return Some(result);
        };
        let Ok(hits) = result else { return None };
        // (only on a listing of the folder searched: one asked for just
        // before the search may not be there yet - review 0.2.1 M2)
        let landed = match side {
            Side::Pc => self.finder_pc.arrive(&self.local.dir, hits.items),
            Side::Phone => self.finder_phone.arrive(&self.remote.dir, hits.items),
            Side::Other => match &mut self.peer {
                Some(v) => v.finder.arrive(&v.listing.dir, hits.items),
                None => None,
            },
        };
        if let Some(items) = landed {
            self.land(side, items);
        }
        None
    }

    /// A search's results into its pane's list (a re-run keeps the
    /// selection by name).
    fn land(&mut self, side: Side, items: crate::search::FoundItems) {
        use crate::search::FoundItems;
        match (side, items) {
            (Side::Pc, FoundItems::Pc(p)) => self.local.refresh_prepared(p),
            (Side::Phone, FoundItems::Phone(p)) => self.remote.refresh_prepared(p),
            (Side::Other, FoundItems::Phone(p)) => {
                if let Some(v) = &mut self.peer {
                    v.listing.refresh_prepared(p);
                }
            }
            _ => {}
        }
    }

    /// A result opened (Enter, a double click): its folder, with it
    /// selected once listed.
    fn reveal(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side, i: usize) {
        match side {
            Side::Pc => {
                let Some(e) = self.local.items.get(i) else {
                    return;
                };
                let (Some(dir), Some(name)) = (e.path.parent(), e.path.file_name()) else {
                    return;
                };
                let (dir, name) = (
                    dir.to_path_buf(),
                    name.to_string_lossy().into_owned().into_bytes(),
                );
                self.close_search(side);
                self.go_local(jobs, key, dir);
                self.finder_pc.select = Some(name);
            }
            Side::Phone => {
                let Some(e) = self.remote.items.get(i) else {
                    return;
                };
                let full = files::join(&self.remote.dir, &e.name);
                self.close_search(side);
                self.go_remote(jobs, key, dev, files::parent(&full));
                self.finder_phone.select = Some(files::base_name(&full).to_vec());
            }
            Side::Other => {
                let Some(v) = &self.peer else { return };
                let Some(e) = v.listing.items.get(i) else {
                    return;
                };
                let full = files::join(&v.listing.dir, &e.name);
                self.close_search(side);
                self.go_peer(jobs, key, files::parent(&full));
                if let Some(v) = &mut self.peer {
                    v.finder.select = Some(files::base_name(&full).to_vec());
                }
            }
        }
        self.focus = side;
    }

    /// The left pane: this computer, or the other phone it shows.
    pub fn left(&self) -> Side {
        if self.peer.is_some() {
            Side::Other
        } else {
            Side::Pc
        }
    }

    /// The pane across from `s`.
    fn opposite(&self, s: Side) -> Side {
        match s {
            Side::Phone => self.left(),
            Side::Pc | Side::Other => Side::Phone,
        }
    }

    /// The left pane shows another phone (`Some`) or this computer (`None`);
    /// the other phone's folder is its storage at first.
    pub fn show_left(&mut self, t: Option<&PhoneTag>) {
        // (the pane that goes: its search stopped)
        if let Some(p) = &mut self.peer
            && t.is_none_or(|t| t.key != p.key)
        {
            p.finder.stop();
        }
        match t {
            Some(t) if self.peer.as_ref().is_some_and(|p| p.key == t.key) => {}
            Some(t) => {
                self.peer = Some(PeerView::new(t, b"/sdcard".to_vec()));
                self.focus = Side::Other;
            }
            None => {
                self.peer = None;
                if self.focus == Side::Other {
                    self.focus = Side::Pc;
                }
            }
        }
        // (a preview of the pane that went is no longer asked for)
        self.preview_target = None;
    }

    /// The phones of this frame: the other phone's device (ready or not)
    /// and its name taken from them; its first listing asked for once it
    /// is ready.
    /// The other phone's state in words with its first step (never a bare
    /// "not ready").
    fn peer_words(&self) -> String {
        match self
            .peer
            .as_ref()
            .map_or(Some(crate::nextstep::Msg::PhoneOpening), |p| p.state.msg())
        {
            Some(m) => format!(
                "The other phone: {} {}",
                m.text(),
                m.steps()
                    .into_iter()
                    .find_map(|s| match s {
                        crate::nextstep::Step::Say(t) => Some(t),
                        crate::nextstep::Step::Do(_) => None,
                    })
                    .unwrap_or_default()
            ),
            None => "The other phone can be used.".into(),
        }
    }

    fn sync_peer(&mut self, jobs: &Jobs, key: &DeviceKey, tags: &Phones) {
        self.tags = tags.to_vec();
        if self.focus == Side::Pc && self.peer.is_some() {
            self.focus = Side::Other;
        }
        if self.focus == Side::Other && self.peer.is_none() {
            self.focus = Side::Pc;
        }
        let Some(p) = &mut self.peer else { return };
        match tags.iter().find(|t| t.key == p.key) {
            Some(t) => {
                p.dev = t.dev.clone();
                p.state = t.state.clone();
                p.name = t.name();
                p.colour = t.colour;
            }
            None => {
                p.dev = None;
                p.state = crate::nextstep::PhoneState::Gone {
                    wireless: crate::wifi::is_wireless(&p.key.serial),
                };
            }
        }
        if !p.started && p.dev.is_some() {
            p.started = true;
            let path = p.path.clone();
            self.list_peer(jobs, key, path);
        }
    }

    /// How this pane's own phone is named (its tag), for rows and questions.
    fn own_name(&self, key: &DeviceKey) -> String {
        self.tags
            .iter()
            .find(|t| &t.key == key)
            .map(PhoneTag::name)
            .unwrap_or_else(|| "the phone".into())
    }

    /// A phone's (colour, name) for a job row's marks.
    fn mark_of(&self, key: &DeviceKey) -> Option<(usize, String)> {
        self.tags
            .iter()
            .find(|t| &t.key == key)
            .map(|t| (t.colour, t.name()))
    }

    /// Where the view of a phone that came back stood (chaos BUG-10): the
    /// folders and choices, never its transfers or a preview in flight.
    pub fn carry_view(&mut self, old: &FilesPane) {
        self.local_path = old.local_path.clone();
        self.remote_path = old.remote_path.clone();
        self.conflict = old.conflict;
        self.preview_on = old.preview_on;
        self.show_hidden = old.show_hidden;
    }

    /// The first listings, once the phone is open.
    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if !self.started {
            self.started = true;
            self.list_local(jobs, key, self.local_path.clone());
            self.list_remote(jobs, key, dev, self.remote_path.clone());
        }
    }

    fn list_local(&mut self, jobs: &Jobs, key: &DeviceKey, path: PathBuf) {
        if path != self.local_path {
            // (until the new folder's listing comes, nothing is selected:
            // 012-robustness M1; a search's results are the old folder's)
            self.local.going();
            self.finder_pc.reset();
            self.finder_pc.select = None;
        }
        // (one listing of a folder in flight: a refresh while it runs is
        // done once it is back - a folder that does not answer no longer
        // takes a worker per refresh: 012-robustness L5)
        if path == self.local_path && self.local.loading_since.is_some() {
            self.local_again = true;
            return;
        }
        // (Windows: the drives read again with a listing, at most every
        // 10 s - a USB stick plugged in later is offered: 012-confirmation
        // N-I4)
        if cfg!(windows)
            && self
                .drives_at
                .is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(10))
        {
            self.drives_at = Some(Instant::now());
            ops::drives(jobs, key.clone());
        }
        self.local_fresh |= path != self.local_path;
        self.local_edit = path.display().to_string();
        self.local_path = path.clone();
        self.local.loading_since = Some(Instant::now());
        ops::list_local(jobs, key.clone(), path, ListTo::Files);
    }

    /// A local listing that takes longer than its deadline: said, and the
    /// pane takes another folder (the worker is written off).
    fn local_silent(&mut self) {
        if self
            .local
            .loading_since
            .is_some_and(|t| t.elapsed() > crate::jobs::LOCAL_LIST_DEADLINE)
        {
            self.local.loading_since = None;
            self.local_again = false;
            let dir = self
                .local_path
                .as_os_str()
                .to_string_lossy()
                .into_owned()
                .into_bytes();
            self.local.failed(
                dir,
                "this folder does not answer (a network share that is gone?) - choose another, or Refresh".into(),
            );
        }
    }

    /// Lists a folder of the other phone (the left pane's).
    fn list_peer(&mut self, jobs: &Jobs, key: &DeviceKey, path: Vec<u8>) {
        let Some(p) = &mut self.peer else { return };
        if path != p.path {
            p.listing.going();
            p.finder.reset();
            p.finder.select = None;
        }
        p.fresh |= path != p.path;
        p.edit = String::from_utf8_lossy(&path).into_owned();
        p.path = path.clone();
        let Some(dev) = p.dev.clone() else {
            // (listed once it is ready again)
            p.started = false;
            return;
        };
        p.seq = row_id();
        p.listing.loading_since = Some(Instant::now());
        ops::list_remote(jobs, key.clone(), dev, path, ListTo::Peer(p.seq));
    }

    /// Goes to a folder of the other phone (kept in its history).
    fn go_peer(&mut self, jobs: &Jobs, key: &DeviceKey, path: Vec<u8>) {
        if let Some(p) = &mut self.peer {
            p.hist.went(p.path.clone(), &path);
        }
        self.list_peer(jobs, key, path);
    }

    /// The other phone's listing (`seq`: the one asked for last).
    pub fn peer_listed(
        &mut self,
        seq: u64,
        path: Vec<u8>,
        result: Result<filelist::Prepared<RemoteEntry>, String>,
    ) {
        let Some(p) = &mut self.peer else { return };
        if seq != p.seq || path != p.path {
            return;
        }
        p.listing.loading_since = None;
        match result {
            Ok(items) => {
                if p.listing.items.is_empty() || p.fresh {
                    p.listing.set_prepared(items);
                } else {
                    p.listing.refresh_prepared(items);
                }
                p.listing.dir = path;
                p.fresh = false;
                p.listing.error = None;
                select_named(&mut p.listing, &mut p.finder);
                if let Some(items) = p.finder.take_pending(&p.listing.dir) {
                    self.land(Side::Other, items);
                }
            }
            Err(e) => p.listing.failed(path, e),
        }
    }

    fn list_remote(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: Vec<u8>) {
        if path != self.remote_path {
            // (until the new folder's listing comes, nothing is selected -
            // no action names an old row under the new path: 012-robustness M1)
            self.remote.going();
            self.finder_phone.reset();
            self.finder_phone.select = None;
        }
        self.remote_fresh |= path != self.remote_path;
        self.remote_edit = String::from_utf8_lossy(&path).into_owned();
        self.remote_path = path.clone();
        self.remote.loading_since = Some(Instant::now());
        ops::list_remote(jobs, key.clone(), dev.clone(), path, ListTo::Files);
    }

    /// Goes to a folder of this computer (kept in the history).
    fn go_local(&mut self, jobs: &Jobs, key: &DeviceKey, path: PathBuf) {
        self.hist_local.went(self.local_path.clone(), &path);
        self.list_local(jobs, key, path);
    }

    /// Goes to a folder of the phone (kept in the history).
    fn go_remote(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: Vec<u8>) {
        self.hist_remote.went(self.remote_path.clone(), &path);
        self.list_remote(jobs, key, dev, path);
    }

    fn back(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        match side {
            Side::Pc => {
                if let Some(p) = self.hist_local.back.pop() {
                    self.hist_local.fwd.push(self.local_path.clone());
                    self.list_local(jobs, key, p);
                }
            }
            Side::Phone => {
                if let Some(p) = self.hist_remote.back.pop() {
                    self.hist_remote.fwd.push(self.remote_path.clone());
                    self.list_remote(jobs, key, dev, p);
                }
            }
            Side::Other => {
                if let Some(v) = &mut self.peer
                    && let Some(p) = v.hist.back.pop()
                {
                    v.hist.fwd.push(v.path.clone());
                    self.list_peer(jobs, key, p);
                }
            }
        }
    }

    fn forward(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        match side {
            Side::Pc => {
                if let Some(p) = self.hist_local.fwd.pop() {
                    self.hist_local.back.push(self.local_path.clone());
                    self.list_local(jobs, key, p);
                }
            }
            Side::Phone => {
                if let Some(p) = self.hist_remote.fwd.pop() {
                    self.hist_remote.back.push(self.remote_path.clone());
                    self.list_remote(jobs, key, dev, p);
                }
            }
            Side::Other => {
                if let Some(v) = &mut self.peer
                    && let Some(p) = v.hist.fwd.pop()
                {
                    v.hist.back.push(v.path.clone());
                    self.list_peer(jobs, key, p);
                }
            }
        }
    }

    fn up(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        match side {
            Side::Pc => {
                if let Some(p) = self.local_path.parent() {
                    self.go_local(jobs, key, p.to_path_buf());
                }
            }
            Side::Phone => {
                let up = files::parent(&self.remote_path);
                self.go_remote(jobs, key, dev, up);
            }
            Side::Other => {
                if let Some(v) = &self.peer {
                    let up = files::parent(&v.path);
                    self.go_peer(jobs, key, up);
                }
            }
        }
    }

    fn refresh(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        if self.found_shown(side) {
            self.search_again_on(jobs, key, Some(dev), side);
        }
        match side {
            Side::Pc => self.list_local(jobs, key, self.local_path.clone()),
            Side::Phone => self.list_remote(jobs, key, dev, self.remote_path.clone()),
            Side::Other => {
                if let Some(p) = self.peer.as_ref().map(|v| v.path.clone()) {
                    self.list_peer(jobs, key, p);
                }
            }
        }
    }

    pub fn refresh_both(&mut self, jobs: &Jobs, key: &DeviceKey, dev: Option<&Device>) {
        if !self.started {
            return;
        }
        self.list_local(jobs, key, self.local_path.clone());
        if let Some(d) = dev {
            self.list_remote(jobs, key, d, self.remote_path.clone());
        }
        if let Some(p) = self.peer.as_ref().map(|v| v.path.clone()) {
            self.list_peer(jobs, key, p);
        }
        self.search_again(jobs, key, dev);
    }

    pub fn local_listed(
        &mut self,
        path: PathBuf,
        result: Result<filelist::Prepared<LocalEntry>, String>,
    ) {
        if path != self.local_path {
            return; // an older request
        }
        self.local.loading_since = None;
        if std::mem::take(&mut self.local_again) {
            // (a refresh asked for while it ran: once more, now)
            self.local.loading_since = Some(Instant::now());
            if let Some((jobs, key)) = self.again_with.clone() {
                ops::list_local(&jobs, key, path.clone(), ListTo::Files);
            }
        }
        let dir = path.as_os_str().to_string_lossy().into_owned().into_bytes();
        match result {
            Ok(items) => {
                // (the same folder again: what was selected stays so)
                if self.local.items.is_empty() || self.local_fresh {
                    self.local.set_prepared(items);
                } else {
                    self.local.refresh_prepared(items);
                }
                self.local.dir = dir;
                self.local_fresh = false;
                self.local.error = None;
                select_named(&mut self.local, &mut self.finder_pc);
                if let Some(items) = self.finder_pc.take_pending(&self.local.dir) {
                    self.land(Side::Pc, items);
                }
            }
            // (no rows of another folder stay under this path)
            Err(e) => self.local.failed(dir, e),
        }
    }

    pub fn remote_listed(
        &mut self,
        path: Vec<u8>,
        result: Result<filelist::Prepared<RemoteEntry>, String>,
    ) {
        if path != self.remote_path {
            return;
        }
        self.remote.loading_since = None;
        match result {
            Ok(items) => {
                // (the same folder again: what was selected stays so)
                if self.remote.items.is_empty() || self.remote_fresh {
                    self.remote.set_prepared(items);
                } else {
                    self.remote.refresh_prepared(items);
                }
                self.remote.dir = path;
                self.remote_fresh = false;
                self.remote.error = None;
                select_named(&mut self.remote, &mut self.finder_phone);
                if let Some(items) = self.finder_phone.take_pending(&self.remote.dir) {
                    self.land(Side::Phone, items);
                }
            }
            // (no rows of another folder stay under this path:
            // 012-robustness M1)
            Err(e) => self.remote.failed(path, e),
        }
    }

    pub fn progress(&mut self, id: u64, p: Progress) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            t.progress = p;
        }
    }

    pub fn transfer_done(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
        id: u64,
        result: Result<Report, String>,
    ) {
        match self.transfers.iter_mut().find(|t| t.id == id) {
            Some(t) => {
                // (errors per file: the list is open at once)
                t.open = matches!(&result, Ok(r) if r.failed() > 0);
                t.result = Some(result);
            }
            None => return,
        }
        self.refresh_both(jobs, key, dev);
    }

    /// The job rows of a session that was followed (its phone came back
    /// under another transport): kept, their numbers too.
    pub fn carry_rows(&mut self, old: FilesPane) {
        let mut rows = old.transfers;
        rows.append(&mut self.transfers);
        self.transfers = rows;
    }

    /// The jobs that touch the phone cancelled (its connection changed);
    /// the ones on this computer alone go on.
    pub fn cancel_phone_jobs(&mut self) {
        for t in &self.transfers {
            if t.result.is_none() && t.phone {
                t.cancel.cancel();
            }
        }
        self.finder_phone.stop();
        if let Some(p) = &self.props {
            p.cancel.cancel();
        }
    }

    /// The jobs that touch the phone `other` (not this pane's own: a
    /// phone-to-phone job's other end) cancelled - its connection changed.
    pub fn cancel_jobs_on(&mut self, other: &DeviceKey) {
        for t in &self.transfers {
            if t.result.is_none() && t.others.contains(other) {
                t.cancel.cancel();
            }
        }
        if let Some(p) = &mut self.peer
            && &p.key == other
        {
            p.finder.stop();
        }
    }

    pub fn cancel_all(&mut self) {
        for t in &self.transfers {
            if t.result.is_none() {
                t.cancel.cancel();
            }
        }
        self.finder_pc.stop();
        self.finder_phone.stop();
        if let Some(p) = &mut self.peer {
            p.finder.stop();
        }
        if let Some(p) = &self.props {
            p.cancel.cancel();
        }
    }

    fn new_row(&mut self, label: String) -> (u64, Cancel) {
        self.new_row_for(label, true)
    }

    fn new_row_for(&mut self, label: String, phone: bool) -> (u64, Cancel) {
        self.new_row_with(label, phone, Vec::new(), Vec::new())
    }

    fn new_row_with(
        &mut self,
        label: String,
        phone: bool,
        others: Vec<DeviceKey>,
        marks: Vec<(usize, String)>,
    ) -> (u64, Cancel) {
        // (at most 50 ended rows kept: a day of drops is no longer laid out
        // every frame - 012-robustness L7)
        let ended = self.transfers.iter().filter(|t| t.result.is_some()).count();
        if ended >= MAX_ENDED_ROWS {
            let mut drop = ended + 1 - MAX_ENDED_ROWS;
            self.transfers.retain(|t| {
                if drop > 0 && t.result.is_some() {
                    drop -= 1;
                    false
                } else {
                    true
                }
            });
        }
        let id = row_id();
        let cancel = Cancel::new();
        self.transfers.push(TransferRow {
            id,
            label,
            progress: Progress::default(),
            cancel: cancel.clone(),
            result: None,
            open: false,
            phone,
            others,
            marks,
            started: Instant::now(),
        });
        (id, cancel)
    }

    /// A delete (asked already) as a row of the job list, with its Cancel.
    pub fn start_delete(&mut self, jobs: &Jobs, key: &DeviceKey, what: ops::DeleteWhat) {
        self.start_delete_on(jobs, key, what, None);
    }

    /// As [`FilesPane::start_delete`]; `on`: the phone it deletes on when
    /// that is not this pane's own (the left pane's other phone).
    pub fn start_delete_on(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        what: ops::DeleteWhat,
        on: Option<&DeviceKey>,
    ) {
        let label = match (&what, on) {
            (ops::DeleteWhat::Pc(v), _) => {
                format!("Delete {} item(s) on this computer", v.len())
            }
            (ops::DeleteWhat::Phone { paths, .. }, None) => {
                format!("Delete {} item(s) on {}", paths.len(), self.own_name(key))
            }
            (ops::DeleteWhat::Phone { paths, .. }, Some(o)) => format!(
                "Delete {} item(s) on {}",
                paths.len(),
                self.mark_of(o)
                    .map(|m| m.1)
                    .unwrap_or_else(|| "the other phone".into())
            ),
        };
        let phone = matches!(what, ops::DeleteWhat::Phone { .. }) && on.is_none();
        let others: Vec<DeviceKey> = on.into_iter().cloned().collect();
        let marks = match (&what, on) {
            (ops::DeleteWhat::Pc(_), _) => Vec::new(),
            (_, Some(o)) => self.mark_of(o).into_iter().collect(),
            (_, None) => self.mark_of(key).into_iter().collect(),
        };
        let (id, cancel) = self.new_row_with(label, phone, others, marks);
        ops::delete_job(jobs, key.clone(), id, what, cancel);
    }

    /// Starts a copy or move as a job of its own (a move across the cable
    /// comes here only after its question: `identity` the phone asked
    /// about).
    pub fn start_job(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
        job: FileJob,
        identity: Option<buddy_device::identity::Identity>,
    ) {
        let job = job.normalized(key);
        let phone = matches!(job.srcs, Srcs::Phone(_)) || matches!(job.dest, Dest::Phone(_));
        // (a big transfer over a slow link is asked about first - the
        // sizes are those of the listings shown)
        if !std::mem::take(&mut self.slow_ok)
            && let Some(msg) = self.slow_warning(&job)
        {
            self.slow_hold = Some(SlowHold {
                job,
                key: key.clone(),
                dev: dev.cloned(),
                identity,
                msg,
            });
            return;
        }
        let others = job.others();
        // (the row marks each phone it acts on, by its colour and name)
        let mut marks: Vec<(usize, String)> = Vec::new();
        if phone {
            marks.extend(self.mark_of(key));
        }
        for o in &others {
            marks.extend(self.mark_of(o));
        }
        let label = job.label_as(&self.own_name(key));
        let (id, cancel) = self.new_row_with(label, phone, others, marks);
        ops::file_job(jobs, key.clone(), dev.cloned(), id, job, identity, cancel);
    }

    /// The question for a job over a slow link: what it is (the sizes of
    /// the entries in the listings shown; what is not in them counts as a
    /// folder: its size is not known).
    fn slow_warning(&self, job: &FileJob) -> Option<String> {
        let note = self.net?;
        let phone = matches!(job.srcs, Srcs::Phone(_)) || matches!(job.dest, Dest::Phone(_));
        if !phone || !note.slow() {
            return None;
        }
        let (mut bytes, mut folders) = (0u64, false);
        match &job.srcs {
            Srcs::Pc(v) => {
                for p in v {
                    match self.local.items.iter().find(|e| &e.path == p) {
                        Some(e) if !e.is_dir => bytes += e.size,
                        _ => folders = true,
                    }
                }
            }
            Srcs::Phone(v) => {
                for p in v {
                    match self
                        .remote
                        .items
                        .iter()
                        .find(|e| files::join(&self.remote.dir, &e.name) == *p)
                    {
                        Some(e) if !e.is_dir() => bytes += e.stat.size,
                        _ => folders = true,
                    }
                }
            }
            Srcs::Other(..) => {}
        }
        crate::netlink::transfer_warning(bytes, folders, &note)
    }

    /// Whether a job is held for the slow-link question.
    pub fn slow_held(&self) -> Option<&str> {
        self.slow_hold.as_ref().map(|h| h.msg.as_str())
    }

    /// "Start anyway" on the held job (the tests; the button does the same).
    pub fn confirm_slow(&mut self, jobs: &Jobs) {
        if let Some(h) = self.slow_hold.take() {
            self.slow_ok = true;
            self.start_job(jobs, &h.key, h.dev.as_ref(), h.job, h.identity);
        }
    }

    /// The question, while a job is held.
    fn slow_hold_ui(&mut self, ui: &mut Ui, jobs: &Jobs) {
        let Some(h) = &self.slow_hold else { return };
        let msg = h.msg.clone();
        let (mut go, mut stop) = (false, false);
        crate::ui::kit::group_frame(ui).show(ui, |ui| {
            ui.label(msg);
            ui.horizontal(|ui| {
                if ui.button("Start anyway").clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    stop = true;
                }
            });
        });
        if go {
            self.confirm_slow(jobs);
        } else if stop {
            self.slow_hold = None;
        }
    }

    /// A copy or move asked for: started, or (a move across the cable)
    /// asked first.
    fn run_job(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        job: FileJob,
        ask: &mut AskOut,
    ) {
        if job.count() == 0 {
            return;
        }
        let job = job.normalized(key);
        // (the other phone not ready - gone, or opening: nothing starts)
        if self.peer.as_ref().is_some_and(|p| p.dev.is_none())
            && (matches!(job.srcs, Srcs::Other(..)) || matches!(job.dest, Dest::Other(..)))
        {
            self.note = Some(format!("{} Nothing was done.", self.peer_words()));
            return;
        }
        if job.moving && job.crosses() {
            let names = match &job.srcs {
                Srcs::Pc(v) => v
                    .iter()
                    .take(5)
                    .map(|p| shown_path(p.as_os_str().to_string_lossy().as_bytes(), 100))
                    .collect(),
                Srcs::Phone(v) | Srcs::Other(_, v) => v
                    .iter()
                    .take(5)
                    .map(|p| shown_path(p, 100))
                    .collect::<Vec<_>>(),
            };
            let mut list = names.join("\n");
            if job.count() > 5 {
                list.push_str(&format!("\n… and {} more", job.count() - 5));
            }
            // (each phone by its name: two phones are never both "the phone")
            let own = self.own_name(key);
            let from = match &job.srcs {
                Srcs::Pc(_) => "this computer".to_owned(),
                Srcs::Phone(_) => own.clone(),
                Srcs::Other(o, _) => o.name.clone(),
            };
            let to = match &job.dest {
                Dest::Pc(_) => "this computer".to_owned(),
                Dest::Phone(_) => own.clone(),
                Dest::Other(o, _) => o.name.clone(),
            };
            *ask = Some((
                "Move".into(),
                format!(
                    "Move {} item(s) from {from} to {to}? Each file is copied and checked first (size, and SHA-256 when cheap); only then is it removed from {from}. If anything fails, everything is kept on {from}.\n\n{list}",
                    job.count()
                ),
                "Move".into(),
                AskAction::Move(job),
            ));
            return;
        }
        let phone = (matches!(job.srcs, Srcs::Phone(_)) || matches!(job.dest, Dest::Phone(_)))
            .then_some(dev);
        self.start_job(jobs, key, phone, job, None);
    }

    /// Files from the desktop (dropped on the window): to the phone's folder.
    pub fn push_paths(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, paths: Vec<PathBuf>) {
        let job = FileJob {
            srcs: Srcs::Pc(paths),
            dest: Dest::Phone(self.remote_path.clone()),
            moving: false,
            conflict: self.conflict,
        };
        self.start_job(jobs, key, Some(dev), job, None);
    }

    /// Files from the desktop let go on the Files tab. winit gives no
    /// position for a drag from the desktop (X11, Windows and macOS send
    /// none; the pointer seen last is stale), so the pane asks where they
    /// go: the phone's folder or this computer's (012-ui M2). `_pos` is
    /// not used.
    pub fn os_drop(
        &mut self,
        _jobs: &Jobs,
        _key: &DeviceKey,
        _dev: &Device,
        paths: Vec<PathBuf>,
        _pos: Option<egui::Pos2>,
    ) {
        if !paths.is_empty() {
            self.drop_choice = Some(paths);
        }
    }

    /// The question after a drop from the desktop: copied to the phone's
    /// folder (or the other phone's, when the left pane shows one), or this
    /// computer's, or not at all.
    fn drop_choice_ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let Some(paths) = &self.drop_choice else {
            return;
        };
        let n = paths.len();
        let mut go: Option<Option<Side>> = None;
        let own = self.own_name(key);
        crate::ui::kit::group_frame(ui).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Copy {n} file(s) from the desktop to:"));
                if let Some(p) = &self.peer
                    && p.dev.is_some()
                    && ui
                        .button(format!("{}: {}", p.name, shown_path(&p.path, 60)))
                        .clicked()
                {
                    go = Some(Some(Side::Other));
                }
                // (one phone: "the phone"; with another in the left pane,
                // each by its name)
                let phone = if self.peer.is_some() {
                    format!("{own}: {}", shown_path(&self.remote_path, 60))
                } else {
                    format!("the phone: {}", shown_path(&self.remote_path, 60))
                };
                let pc = format!(
                    "this computer: {}",
                    shown_path(self.local_path.as_os_str().to_string_lossy().as_bytes(), 60)
                );
                if ui.button(phone).clicked() {
                    go = Some(Some(Side::Phone));
                }
                if ui.button(pc).clicked() {
                    go = Some(Some(Side::Pc));
                }
                if ui.button("Cancel").clicked() {
                    go = Some(None);
                }
            });
        });
        if let Some(to) = go
            && let Some(paths) = self.drop_choice.take()
        {
            match to {
                Some(Side::Phone) => self.push_paths(jobs, key, dev, paths),
                Some(Side::Other) => {
                    if let Some((o, p)) = self
                        .peer
                        .as_ref()
                        .and_then(|v| Some((v.phone()?, v.path.clone())))
                    {
                        let job = FileJob {
                            srcs: Srcs::Pc(paths),
                            dest: Dest::Other(o, p),
                            moving: false,
                            conflict: self.conflict,
                        };
                        self.start_job(jobs, key, None, job, None);
                    }
                }
                Some(Side::Pc) => {
                    let job = FileJob {
                        srcs: Srcs::Pc(paths),
                        dest: Dest::Pc(self.local_path.clone()),
                        moving: false,
                        conflict: self.conflict,
                    };
                    self.start_job(jobs, key, None, job, None);
                }
                None => {}
            }
        }
    }

    /// The desktop drop's question answered (as its buttons; the tests):
    /// to the phone (true) or this computer (false).
    pub fn drop_to(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, phone: bool) {
        let Some(paths) = self.drop_choice.take() else {
            return;
        };
        if phone {
            self.push_paths(jobs, key, dev, paths);
        } else {
            let job = FileJob {
                srcs: Srcs::Pc(paths),
                dest: Dest::Pc(self.local_path.clone()),
                moving: false,
                conflict: self.conflict,
            };
            self.start_job(jobs, key, None, job, None);
        }
    }

    /// The selection of a side as a job's sources.
    fn srcs(&mut self, side: Side) -> Srcs {
        match side {
            Side::Pc => {
                let sel = self.local.selection();
                Srcs::Pc(
                    sel.iter()
                        .filter_map(|&i| self.local.items.get(i))
                        .map(|e| e.path.clone())
                        .collect(),
                )
            }
            Side::Phone => {
                let sel = self.remote.selection();
                Srcs::Phone(
                    sel.iter()
                        .filter_map(|&i| self.remote.items.get(i))
                        .map(|e| files::join(&self.remote.dir, &e.name))
                        .collect(),
                )
            }
            Side::Other => {
                let Some(v) = &mut self.peer else {
                    return Srcs::Pc(Vec::new());
                };
                let Some(o) = v.phone() else {
                    return Srcs::Pc(Vec::new());
                };
                let sel = v.listing.selection();
                let paths = sel
                    .iter()
                    .filter_map(|&i| v.listing.items.get(i))
                    .map(|e| files::join(&v.listing.dir, &e.name))
                    .collect();
                Srcs::Other(o, paths)
            }
        }
    }

    fn here(&self, side: Side) -> Dest {
        match side {
            Side::Pc => Dest::Pc(self.local_path.clone()),
            Side::Phone => Dest::Phone(self.remote_path.clone()),
            Side::Other => match self.peer.as_ref().and_then(|v| Some((v.phone()?, v))) {
                Some((o, v)) => Dest::Other(o, v.path.clone()),
                // (not ready: nowhere - the job refuses)
                None => Dest::Pc(PathBuf::new()),
            },
        }
    }

    /// F5 / F6: the focused side's selection to the other pane's folder.
    fn send_other(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        moving: bool,
        ask: &mut AskOut,
    ) {
        let srcs = self.srcs(self.focus);
        let job = FileJob {
            srcs,
            dest: self.here(self.opposite(self.focus)),
            moving,
            conflict: self.conflict,
        };
        self.run_job(jobs, key, dev, job, ask);
    }

    /// Ctrl+C / Ctrl+X: the focused side's selection kept for a paste (its
    /// paths also go to the system's clipboard as text).
    fn clip_selection(&mut self, ctx: &egui::Context, side: Side, cut: bool) {
        let srcs = self.srcs(side);
        let text = match &srcs {
            Srcs::Pc(v) if !v.is_empty() => v
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            Srcs::Phone(v) | Srcs::Other(_, v) if !v.is_empty() => v
                .iter()
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return,
        };
        ctx.copy_text(text);
        self.clip = Some(Clip { srcs, cut });
    }

    /// Ctrl+V: what was copied or cut into `side`'s folder (or `into`).
    fn paste(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        side: Side,
        into: Option<Dest>,
        ask: &mut AskOut,
    ) {
        let Some(clip) = self.clip.clone() else {
            self.note = Some("Nothing to paste: copy or cut files first (Ctrl+C, Ctrl+X).".into());
            return;
        };
        let job = FileJob {
            srcs: clip.srcs,
            dest: into.unwrap_or_else(|| self.here(side)),
            moving: clip.cut,
            conflict: self.conflict,
        };
        if clip.cut {
            // (a cut is pasted once)
            self.clip = None;
        }
        self.run_job(jobs, key, dev, job, ask);
    }

    fn delete(&mut self, side: Side, ask: &mut AskOut) {
        match side {
            Side::Phone => {
                if !self.remote.selected.is_empty() {
                    self.ask_delete(ask);
                }
            }
            Side::Pc => {
                if let Srcs::Pc(v) = self.srcs(Side::Pc)
                    && !v.is_empty()
                {
                    self.ask_local_delete = Some(v);
                }
            }
            Side::Other => {
                if let Srcs::Other(o, paths) = self.srcs(Side::Other)
                    && !paths.is_empty()
                {
                    let mut names: Vec<String> =
                        paths.iter().take(5).map(|p| shown_path(p, 100)).collect();
                    if paths.len() > 5 {
                        names.push(format!("… and {} more", paths.len() - 5));
                    }
                    *ask = Some((
                        format!("Delete on {}", o.name),
                        format!(
                            "Delete {} item(s) on {}, folders with everything in them? This cannot be undone.\n\n{}",
                            paths.len(),
                            o.name,
                            names.join("\n")
                        ),
                        "Delete".into(),
                        AskAction::DeleteOther(o, paths),
                    ));
                }
            }
        }
    }

    fn start_rename(&mut self, side: Side) {
        match side {
            Side::Phone => {
                if self.remote.selected.len() == 1
                    && let Some(e) = self
                        .remote
                        .selected
                        .first()
                        .and_then(|&i| self.remote.items.get(i))
                {
                    // (a search's entry: its own name, not its path below)
                    self.rename = Some((
                        side,
                        Target::Phone(files::join(&self.remote.dir, &e.name), 0),
                        String::from_utf8_lossy(filelist::base_of(&e.name)).into_owned(),
                    ));
                }
            }
            Side::Pc => {
                if self.local.selected.len() == 1
                    && let Some(e) = self
                        .local
                        .selected
                        .first()
                        .and_then(|&i| self.local.items.get(i))
                {
                    self.rename = Some((
                        side,
                        Target::Pc(e.path.clone()),
                        String::from_utf8_lossy(filelist::base_of(e.name.as_bytes())).into_owned(),
                    ));
                }
            }
            Side::Other => {
                if let Some(v) = &self.peer
                    && v.listing.selected.len() == 1
                    && let Some(e) = v
                        .listing
                        .selected
                        .first()
                        .and_then(|&i| v.listing.items.get(i))
                {
                    self.rename = Some((
                        side,
                        Target::Other(files::join(&v.listing.dir, &e.name), 0),
                        String::from_utf8_lossy(filelist::base_of(&e.name)).into_owned(),
                    ));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        ask: &mut AskOut,
        phones: &Phones,
        out: &mut Vec<FilesOut>,
    ) {
        self.again_with = Some((jobs.clone(), key.clone()));
        self.sync_peer(jobs, key, phones);
        self.local_silent();
        if self.editor_strip(ui, jobs, key, dev) {
            self.new_file_dialog(ui.ctx(), jobs, key, dev);
            return;
        }
        self.keys(ui, jobs, key, dev, ask, out);
        ui.horizontal_wrapped(|ui| {
            // (with another phone on the left, the buttons name both phones)
            let (to_right, to_left) = match &self.peer {
                Some(p) => (
                    format!("Copy to {} →", self.own_name(key)),
                    format!("← Copy to {}", p.name),
                ),
                None => ("Copy to phone →".to_owned(), "← Save to PC".to_owned()),
            };
            if super::kit::icon_text_button(ui, super::kit::Icon::Upload, &to_right)
                .on_hover_text("F5 with the left pane focused")
                .clicked()
            {
                self.focus = self.left();
                self.send_other(jobs, key, dev, false, ask);
            }
            if super::kit::icon_text_button(ui, super::kit::Icon::Download, &to_left)
                .on_hover_text("F5 with the right pane focused")
                .clicked()
            {
                self.focus = Side::Phone;
                self.send_other(jobs, key, dev, false, ask);
            }
            if super::kit::icon_text_button(ui, super::kit::Icon::Swap, "Move to other side")
                .on_hover_text("F6: the focused side's selection, copied, checked, then removed")
                .clicked()
            {
                self.send_other(jobs, key, dev, true, ask);
            }
            ui.separator();
            if super::kit::icon_text_button(ui, super::kit::Icon::Plus, "New folder")
                .on_hover_text("F7")
                .clicked()
            {
                self.new_folder = Some((self.focus, String::new()));
            }
            if super::kit::icon_text_button(ui, super::kit::Icon::File, "New file…")
                .on_hover_text(format!(
                    "{}: a file in the phone's folder on the right, empty or with a text",
                    shortcut("Shift+F4")
                ))
                .clicked()
            {
                self.ask_new_file();
            }
            let one = match self.focus {
                Side::Pc => self.local.selected.len() == 1,
                Side::Phone => self.remote.selected.len() == 1,
                Side::Other => self
                    .peer
                    .as_ref()
                    .is_some_and(|p| p.listing.selected.len() == 1),
            };
            if super::kit::icon_text_button_enabled(ui, one, super::kit::Icon::Edit, "Rename")
                .on_hover_text("F2")
                .clicked()
            {
                self.start_rename(self.focus);
            }
            let any = match self.focus {
                Side::Pc => !self.local.selected.is_empty(),
                Side::Phone => !self.remote.selected.is_empty(),
                Side::Other => self
                    .peer
                    .as_ref()
                    .is_some_and(|p| !p.listing.selected.is_empty()),
            };
            if super::kit::icon_text_button_enabled(ui, any, super::kit::Icon::Trash, "Delete…")
                .on_hover_text("Del or F8")
                .clicked()
            {
                self.delete(self.focus, ask);
            }
            ui.separator();
            ui.label("If it exists:");
            ui.selectable_value(&mut self.conflict, Conflict::Skip, "skip");
            ui.selectable_value(&mut self.conflict, Conflict::Overwrite, "overwrite")
                .on_hover_text("For this session only: the next start is back at \"skip\"");
            ui.selectable_value(&mut self.conflict, Conflict::Rename, "rename")
                .on_hover_text("Keep both: the copy gets a free name, as \"a (2).txt\"");
            ui.selectable_value(&mut self.conflict, Conflict::Newer, "if newer");
            ui.separator();
            if ui
                .add_enabled(self.peer.is_none(), egui::Button::new("Sync…"))
                .on_hover_text(
                    "Compare this computer's folder with the phone's and copy what differs",
                )
                .on_disabled_hover_text("Sync compares this computer with the phone: show this computer in the left pane")
                .clicked()
                && self.sync.is_none()
            {
                self.sync = Some(SyncDialog {
                    dir: SyncDirection::Both,
                    planning: None,
                    plan: None,
                    error: None,
                    cancel: Cancel::new(),
                });
            }
            ui.checkbox(&mut self.preview_on, "Preview");
            ui.checkbox(&mut self.show_hidden, "Hidden files")
                .on_hover_text(
                    "Show the hidden files and folders - names that start with a dot (.android, \
                     .thumbnails, ...). Off by default; kept for the next start.",
                );
        });
        self.local.show_hidden = self.show_hidden;
        self.remote.show_hidden = self.show_hidden;
        // (the ".." row: the setting, and only where there is a parent -
        // never at / or a drive's root; the other phone's pane too)
        // (a search's results have none: they are no folder)
        self.local.up = self.up_row && self.local_path.parent().is_some() && !self.local.is_found();
        self.remote.up =
            self.up_row && self.remote_path.as_slice() != b"/" && !self.remote.is_found();
        if !self.local.up {
            self.local.up_cursor = false;
        }
        if !self.remote.up {
            self.remote.up_cursor = false;
        }
        if let Some(p) = &mut self.peer {
            p.listing.show_hidden = self.show_hidden;
            p.listing.up = self.up_row && p.path.as_slice() != b"/" && !p.listing.is_found();
            if !p.listing.up {
                p.listing.up_cursor = false;
            }
        }
        self.sync_dialog(ui, jobs, key, dev);
        self.drop_choice_ui(ui, jobs, key, dev);
        self.slow_hold_ui(ui, jobs);
        if self.wayland {
            ui.label(
                RichText::new("Under Wayland, files can't be dropped here from the desktop (winit): use the PC pane and \"Copy to phone\", or start with WAYLAND_DISPLAY= for X11.")
                    .weak()
                    .small(),
            );
        }
        self.preview_tick(jobs, key, dev);
        self.small_dialogs(ui, jobs, key, dev);
        if let Some(n) = self.note.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(n).color(crate::theme::palette(ui.ctx()).warn));
                if dismiss_button(ui).clicked() {
                    self.note = None;
                }
            });
        }
        let transfers_h = if self.transfers.is_empty() {
            0.0
        } else {
            110.0
        };
        let preview_h = if self.preview_on { 210.0 } else { 0.0 };
        let h = (ui.available_height() - transfers_h - preview_h).max(160.0);
        self.hint = None;
        let mut panes = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        ui.columns(2, |cols| {
            cols[0].set_min_height(h);
            cols[1].set_min_height(h);
            let left = self.left();
            self.side_ui(&mut cols[0], jobs, key, dev, h, left, ask, phones, out);
            self.side_ui(
                &mut cols[1],
                jobs,
                key,
                dev,
                h,
                Side::Phone,
                ask,
                phones,
                out,
            );
            panes = (cols[0].min_rect(), cols[1].min_rect());
        });
        // the mouse's Back (the middle button, the side "back" one) and
        // Forward, in the pane under the pointer - as Alt+Left/Right there,
        // and not while a name is typed for a new folder or a rename, or a
        // question waits (as the keys: review 0.2.2 release, L-10)
        let busy = self.new_folder.is_some()
            || self.rename.is_some()
            || self.ask_local_delete.is_some()
            || self.drop_choice.is_some();
        for (rect, side) in [(panes.0, self.left()), (panes.1, Side::Phone)] {
            if busy {
                break;
            }
            let (back, fwd) = mouse_history(ui.ctx(), ui.layer_id(), rect);
            if back || fwd {
                self.focus = side;
            }
            if back {
                self.back(jobs, key, dev, side);
            }
            if fwd {
                self.forward(jobs, key, dev, side);
            }
        }
        if self.preview_on {
            self.preview_area(ui);
        }
        self.transfer_list(ui);
        self.props_window(ui.ctx());
        self.local_delete_dialog(ui.ctx(), jobs, key);
        self.new_file_dialog(ui.ctx(), jobs, key, dev);
        self.field_keys = ui.ctx().text_edit_focused();
    }

    /// The phone's file selected, opened in the editor.
    fn edit_selected(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.remote.selected.len() != 1 {
            return;
        }
        let Some(e) = self
            .remote
            .selected
            .first()
            .and_then(|&i| self.remote.items.get(i))
        else {
            return;
        };
        if e.is_dir() {
            self.note = Some("A folder is not edited: pick a file.".into());
            return;
        }
        let p = files::join(&self.remote.dir, &e.name);
        // (the never-list, said at once - the phone's side checks the
        // resolved path too: review 1 L3)
        if let Some(why) = buddy_device::edit::never_edited(&p) {
            self.note = Some(format!("Not opened: {why}."));
            return;
        }
        self.open_editor(jobs, key, dev, p);
    }

    /// The tabs of the open editors above the pane ("Files", then each
    /// file); true when an editor is shown (then it is drawn here and the
    /// file lists are not).
    fn editor_strip(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) -> bool {
        for e in &mut self.editors {
            for o in e.take_out() {
                let super::editor::EditorOut::Refresh(dir) = o;
                if buddy_device::fileops::normalize(&dir)
                    == buddy_device::fileops::normalize(&self.remote_path)
                {
                    self.remote_fresh = false;
                    ops::list_remote(
                        jobs,
                        key.clone(),
                        dev.clone(),
                        self.remote_path.clone(),
                        ListTo::Files,
                    );
                }
            }
        }
        self.editors.retain(|e| !e.closed);
        // (one closed while its save runs: hidden until the save ends)
        if self
            .shown_editor
            .is_some_and(|id| !self.editors.iter().any(|e| e.id == id && !e.closing))
        {
            self.shown_editor = None;
        }
        if self.editors.iter().all(|e| e.closing) {
            return false;
        }
        let labels: Vec<(Option<u64>, String)> = std::iter::once((None, "Panes".to_owned()))
            .chain(
                self.editors
                    .iter()
                    .filter(|e| !e.closing)
                    .map(|e| (Some(e.id), e.label())),
            )
            .collect();
        let choices: Vec<(Option<u64>, &str)> =
            labels.iter().map(|(id, l)| (*id, l.as_str())).collect();
        let mut shown = self.shown_editor;
        super::kit::tabs(ui, &mut shown, &choices);
        self.shown_editor = shown;
        let Some(id) = self.shown_editor else {
            return false;
        };
        if let Some(e) = self.editors.iter_mut().find(|e| e.id == id) {
            e.ui(ui, jobs, key, dev);
        }
        true
    }

    /// The "New file…" question (a modal), its result, and root mode where
    /// the shell user may not write - asked first.
    fn new_file_dialog(&mut self, ctx: &egui::Context, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let Some(nf) = &mut self.new_file else {
            return;
        };
        let mut go: Option<bool> = None;
        let mut close = false;
        let dir_shown = show_bytes(&nf.dir, 300);
        egui::Modal::new(egui::Id::unique("files-new-file")).show(ctx, |ui| {
            ui.heading("New file on the phone");
            ui.label(RichText::new(format!("In {dir_shown}")).monospace().small());
            let l = ui.label("Name:");
            let r = ui
                .add_enabled(
                    !nf.busy,
                    egui::TextEdit::singleline(&mut nf.name)
                        .id(egui::Id::unique("files-new-file-name"))
                        .desired_width(320.0),
                )
                .labelled_by(l.id);
            if nf.name.is_empty() && !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
                r.request_focus();
            }
            let l = ui.label("Its text (optional, UTF-8; empty makes an empty file):");
            egui::ScrollArea::vertical()
                .id_salt("files-new-file-text")
                .max_height(160.0)
                .show(ui, |ui| {
                    ui.add_enabled(
                        !nf.busy,
                        egui::TextEdit::multiline(&mut nf.text)
                            .id(egui::Id::unique("files-new-file-body"))
                            .code_editor()
                            .desired_rows(6)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(l.id);
                });
            ui.label(
                RichText::new("An existing name is never overwritten.")
                    .small()
                    .weak(),
            );
            if let Some(e) = &nf.error {
                super::error_label(ui, e);
            }
            if nf.root {
                ui.label(
                    RichText::new("Root mode (su) for this file: chosen.")
                        .color(crate::theme::palette(ui.ctx()).warn),
                );
            }
            if nf.ask_root {
                ui.label(
                    "Root mode writes the file as root (su) - the phone may ask you to allow it. A file in a folder of the system can stop the phone from starting.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Back").clicked() {
                        nf.ask_root = false;
                    }
                    if super::kit::danger_button(ui, !nf.busy, "Make it as root").clicked() {
                        nf.ask_root = false;
                        nf.root = true;
                        // (as asked: "Make and edit" opens it after)
                        go = Some(nf.then_edit);
                    }
                });
                return;
            }
            ui.horizontal(|ui| {
                // (Enter: the primary button's - review 2 L4)
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if super::kit::primary_button_enabled(ui, !nf.busy, "Make and edit").clicked()
                    || (enter && !nf.busy)
                {
                    go = Some(true);
                }
                if ui.add_enabled(!nf.busy, egui::Button::new("Make")).clicked() {
                    go = Some(false);
                }
                if nf.denied == Some(true)
                    && !nf.root
                    && ui
                        .add_enabled(!nf.busy, egui::Button::new("Make as root (su)…"))
                        .clicked()
                {
                    nf.ask_root = true;
                }
                // (Esc drops nothing typed: only an empty question closes
                // with it - review 2 L4)
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if !nf.busy && ui.input(|i| i.key_pressed(Key::Escape)) {
                    if nf.name.is_empty() && nf.text.is_empty() {
                        close = true;
                    } else {
                        nf.error = Some("Esc keeps what you typed: Cancel drops it.".into());
                    }
                }
                super::delayed_spinner(
                    ui,
                    nf.busy.then(|| Instant::now() - std::time::Duration::from_secs(1)),
                );
            });
        });
        if close {
            // (a make that runs is stopped: never made after a Cancel when
            // it can still be helped)
            nf.cancel.cancel();
            self.new_file = None;
            return;
        }
        if let Some(then_edit) = go {
            let name = nf.name.trim_end_matches(['\n', '\r']).to_owned();
            if let Some(p) = buddy_device::edit::name_problem(name.as_bytes()) {
                nf.error = Some(format!("Not made: {p}."));
                return;
            }
            if name.trim() != name {
                nf.error = Some(
                    "Not made: the name starts or ends with a space - remove it (or the phone gets a name that is hard to see).".into(),
                );
                return;
            }
            if let Some(why) =
                buddy_device::edit::never_edited(&files::join(&nf.dir, name.as_bytes()))
            {
                nf.error = Some(format!("Not made: {why}."));
                return;
            }
            nf.busy = true;
            nf.error = None;
            nf.then_edit = then_edit;
            nf.cancel = Cancel::new();
            crate::fileedit::create(
                jobs,
                key.clone(),
                dev.clone(),
                nf.dir.clone(),
                name.into_bytes(),
                nf.text.clone().into_bytes(),
                if nf.root {
                    buddy_device::edit::How::Root
                } else {
                    buddy_device::edit::How::Shell
                },
                then_edit,
                nf.cancel.clone(),
            );
        }
    }

    /// Selects one row (the phone's side or this computer's), as a click.
    pub fn select(&mut self, phone: bool, i: usize) {
        if phone {
            self.focus = Side::Phone;
            self.remote.click(i, Modifiers::NONE);
        } else if let Some(p) = &mut self.peer {
            // (the left pane shows another phone: its row)
            self.focus = Side::Other;
            p.listing.click(i, Modifiers::NONE);
        } else {
            self.focus = Side::Pc;
            self.local.click(i, Modifiers::NONE);
        }
    }

    /// Goes to a folder on the phone (as the path bar).
    pub fn open_phone_folder(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, path: &[u8]) {
        self.go_remote(jobs, key, dev, path.to_vec());
    }

    /// Goes to a folder of the other phone (as its path bar; the tests).
    pub fn open_other_folder(&mut self, jobs: &Jobs, key: &DeviceKey, path: &[u8]) {
        self.go_peer(jobs, key, path.to_vec());
    }

    /// The two tables' areas the last frame (this computer's, the phone's).
    pub fn pane_rects(&self) -> (egui::Rect, egui::Rect) {
        (self.pc_area, self.phone_area)
    }

    /// Goes to a folder of this computer (as the path bar).
    pub fn open_pc_folder(&mut self, jobs: &Jobs, key: &DeviceKey, path: &Path) {
        self.go_local(jobs, key, path.to_path_buf());
    }

    /// The single file selected on the focused side.
    fn selected_file(&self) -> Option<Target> {
        match self.focus {
            Side::Phone if self.remote.selected.len() == 1 => {
                let e = self.remote.items.get(*self.remote.selected.first()?)?;
                (e.stat.is_file())
                    .then(|| Target::Phone(files::join(&self.remote.dir, &e.name), e.stat.size))
            }
            Side::Pc if self.local.selected.len() == 1 => {
                let e = self.local.items.get(*self.local.selected.first()?)?;
                (!e.is_dir).then(|| Target::Pc(e.path.clone()))
            }
            Side::Other => {
                let v = self.peer.as_ref()?;
                if v.listing.selected.len() != 1 {
                    return None;
                }
                let e = v.listing.items.get(*v.listing.selected.first()?)?;
                (e.stat.is_file())
                    .then(|| Target::Other(files::join(&v.listing.dir, &e.name), e.stat.size))
            }
            _ => None,
        }
    }

    /// A preview asked for 150 ms after the selection settles (the last
    /// one stays shown until the new one is there).
    fn preview_tick(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if !self.preview_on {
            return;
        }
        let want = self.selected_file();
        if want != self.preview_target {
            self.preview_target = want;
            self.preview_due = Some(Instant::now() + std::time::Duration::from_millis(150));
        }
        let Some(due) = self.preview_due else { return };
        if Instant::now() < due {
            ui_repaint(jobs);
            return;
        }
        self.preview_due = None;
        if let Some(c) = self.preview_cancel.take() {
            c.cancel();
        }
        let Some(t) = self.preview_target.clone() else {
            return;
        };
        self.preview_seq += 1;
        let cancel = Cancel::new();
        self.preview_cancel = Some(cancel.clone());
        self.preview_since = Some(Instant::now());
        match t {
            Target::Phone(path, size) => ops::preview_phone(
                jobs,
                key.clone(),
                dev.clone(),
                self.preview_seq,
                path,
                size,
                cancel,
            ),
            Target::Pc(path) => ops::preview_pc(jobs, key.clone(), self.preview_seq, path, cancel),
            Target::Other(path, size) => {
                if let Some(d) = self.peer.as_ref().and_then(|p| p.dev.clone()) {
                    ops::preview_phone(jobs, key.clone(), d, self.preview_seq, path, size, cancel)
                }
            }
        }
    }

    pub fn preview_done(
        &mut self,
        ctx: &egui::Context,
        seq: u64,
        result: Result<ops::Preview, String>,
    ) {
        if seq != self.preview_seq {
            return;
        }
        self.preview_since = None;
        self.preview = Some(match result {
            Ok(p) => {
                let (texture, lines) = match p.out {
                    ops::PreviewOut::Image(img) if crate::texture::fits(ctx, &img) => (
                        Some(ctx.load_texture("file-preview", img, egui::TextureOptions::LINEAR)),
                        Vec::new(),
                    ),
                    ops::PreviewOut::Image(_) => {
                        (None, vec!["(the picture is too large to show)".into()])
                    }
                    ops::PreviewOut::Text(t) | ops::PreviewOut::Hex(t) => {
                        (None, t.lines().map(str::to_owned).collect())
                    }
                    ops::PreviewOut::Note(n) => (None, vec![n]),
                };
                Shown {
                    title: p.title,
                    texture,
                    lines,
                    cut: p.cut,
                }
            }
            Err(e) => Shown {
                title: String::new(),
                texture: None,
                lines: vec![format!("(no preview: {e})")],
                cut: false,
            },
        });
    }

    fn preview_area(&mut self, ui: &mut Ui) {
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Preview");
            delayed_spinner(ui, self.preview_since);
            if let Some(p) = &self.preview {
                ui.label(RichText::new(&p.title).weak().small());
                if p.cut {
                    ui.label(RichText::new("(the start of the file)").weak().small());
                }
            }
        });
        let h = 180.0;
        match &self.preview {
            None => {
                ui.allocate_space(egui::vec2(ui.available_width(), h));
            }
            Some(p) => {
                if let Some(t) = &p.texture {
                    let size = t.size_vec2();
                    let scale = (h / size.y).min(ui.available_width() / size.x).min(1.0);
                    ui.allocate_ui(egui::vec2(ui.available_width(), h), |ui| {
                        ui.image((t.id(), size * scale));
                    });
                } else {
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
                    egui::ScrollArea::both()
                        .id_salt("preview")
                        .max_height(h)
                        .auto_shrink([false, false])
                        .show_rows(ui, row_h, p.lines.len(), |ui, range| {
                            for line in &p.lines[range] {
                                ui.add(egui::Label::new(RichText::new(line).monospace()).extend());
                            }
                        });
                }
            }
        }
    }

    pub fn sync_planned(&mut self, result: Result<SyncPlan, String>) {
        if let Some(d) = &mut self.sync {
            d.planning = None;
            match result {
                Ok(p) => d.plan = Some(p),
                Err(e) => d.error = Some(e),
            }
        }
    }

    fn sync_dialog(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let Some(d) = &mut self.sync else { return };
        let mut close = false;
        let mut run = None;
        crate::ui::kit::group_frame(ui).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Sync");
                ui.label(RichText::new(self.local_path.display().to_string()).monospace());
                ui.label("with the phone's");
                ui.label(RichText::new(show_bytes(&self.remote_path, 200)).monospace());
            });
            ui.horizontal(|ui| {
                let before = d.dir;
                ui.radio_value(&mut d.dir, SyncDirection::ToPhone, "this computer → phone");
                ui.radio_value(&mut d.dir, SyncDirection::ToPc, "phone → this computer");
                ui.radio_value(&mut d.dir, SyncDirection::Both, "both ways (newer wins)");
                if d.dir != before {
                    d.plan = None;
                }
            });
            ui.label(
                RichText::new("Compared by size and time. Nothing is deleted on either side.")
                    .weak()
                    .small(),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(d.planning.is_none(), egui::Button::new("Compare"))
                    .clicked()
                {
                    d.plan = None;
                    d.error = None;
                    d.planning = Some(Instant::now());
                    ops::sync_plan(
                        jobs,
                        key.clone(),
                        dev.clone(),
                        self.local_path.clone(),
                        self.remote_path.clone(),
                        d.dir,
                        d.cancel.clone(),
                    );
                }
                delayed_spinner(ui, d.planning);
                if let Some(p) = &d.plan {
                    let can = !p.is_empty();
                    if ui.add_enabled(can, egui::Button::new("Copy now")).clicked() {
                        run = Some(());
                    }
                }
                if ui.button("Close").clicked() {
                    d.cancel.cancel();
                    close = true;
                }
            });
            if let Some(e) = &d.error {
                error_label(ui, e);
            }
            if let Some(p) = &d.plan {
                ui.label(format!(
                    "{} to the phone ({}), {} to this computer ({}), {} the same{}",
                    p.to_phone,
                    human_bytes(p.bytes_to_phone),
                    p.to_pc,
                    human_bytes(p.bytes_to_pc),
                    p.same,
                    if p.conflicts.is_empty() {
                        String::new()
                    } else {
                        format!(", {} left alone (same time, other size)", p.conflicts.len())
                    }
                ));
                let row_h = ui.text_style_height(&egui::TextStyle::Body) + 2.0;
                egui::ScrollArea::vertical()
                    .id_salt("sync-plan")
                    .max_height(100.0)
                    .show_rows(ui, row_h, p.sample.len(), |ui, range| {
                        for line in &p.sample[range] {
                            ui.label(RichText::new(line).small());
                        }
                    });
            }
        });
        if run.is_some()
            && let Some(plan) = self.sync.as_mut().and_then(|d| d.plan.take())
        {
            let (id, cancel) = self.new_row(format!(
                "Sync {} ↔ {}",
                self.local_path.display(),
                show_bytes(&self.remote_path, 60)
            ));
            ops::sync_run(jobs, key.clone(), dev.clone(), id, plan, cancel);
            close = true;
        }
        if close {
            self.sync = None;
        }
    }

    /// The keyboard, when no text field has it: on the focused side.
    fn keys(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        ask: &mut AskOut,
        out: &mut Vec<FilesOut>,
    ) {
        // (typing in a field, or a question open: its keys are its own - a
        // row or a button with egui's focus is not typing: 012-ui L1)
        if ui.ctx().text_edit_focused()
            || std::mem::take(&mut self.field_keys)
            || ui.memory(|m| m.top_modal_layer().is_some())
            || self.new_folder.is_some()
            || self.rename.is_some()
            || self.ask_local_delete.is_some()
            || self.drop_choice.is_some()
            || self.new_file.is_some()
        {
            return;
        }
        // Tab: the other pane (as in the commanders), never egui's walk
        // through the buttons, which left the file keys dead (012-ui L1)
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab))
            || ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Tab))
        {
            self.focus = self.opposite(self.focus);
            if let Some(r) = ui
                .memory(|m| m.focused())
                .and_then(|id| ui.ctx().read_response(id))
            {
                r.surrender_focus();
            }
        }
        // (the clipboard's keys come as Copy/Cut/Paste from the window,
        // or as keys)
        let (copy, cut, paste) = ui.input(|i| {
            let mut c = (false, false, false);
            for e in &i.events {
                match e {
                    egui::Event::Copy => c.0 = true,
                    egui::Event::Cut => c.1 = true,
                    egui::Event::Paste(_) | egui::Event::PasteImage(_) => c.2 = true,
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.command_only() => match key {
                        Key::C => c.0 = true,
                        Key::X => c.1 = true,
                        Key::V => c.2 = true,
                        _ => {}
                    },
                    _ => {}
                }
            }
            c
        });
        let side = self.focus;
        if copy {
            self.clip_selection(ui.ctx(), side, false);
        }
        if cut {
            self.clip_selection(ui.ctx(), side, true);
        }
        if paste {
            self.paste(jobs, key, dev, side, None, ask);
        }
        let k = |key: Key, m: Modifiers| ui.input_mut(|i| i.consume_key(m, key));
        let shift = ui.input(|i| i.modifiers.shift);
        let m = if shift {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        if k(Key::F5, Modifiers::NONE) {
            self.send_other(jobs, key, dev, false, ask);
        }
        if k(Key::F6, Modifiers::NONE) {
            self.send_other(jobs, key, dev, true, ask);
        }
        if k(Key::F7, Modifiers::NONE) {
            self.new_folder = Some((side, String::new()));
        }
        // (the editor, 0.3.0: F4 edits the phone's file, Shift+F4 makes one)
        if k(Key::F4, Modifiers::SHIFT) {
            self.ask_new_file();
        }
        if k(Key::F4, Modifiers::NONE) && side == Side::Phone {
            self.edit_selected(jobs, key, dev);
        }
        if k(Key::F2, Modifiers::NONE) {
            self.start_rename(side);
        }
        // (Mac laptops have no forward Delete: ⌘⌫ deletes there, as in the
        // Finder - 012-ui I3)
        if k(Key::F8, Modifiers::NONE)
            || k(Key::Delete, Modifiers::NONE)
            || (cfg!(target_os = "macos") && k(Key::Backspace, Modifiers::COMMAND))
        {
            self.delete(side, ask);
        }
        if k(Key::A, Modifiers::COMMAND) {
            match side {
                Side::Pc => self.local.select_all(),
                Side::Phone => self.remote.select_all(),
                Side::Other => {
                    if let Some(p) = &mut self.peer {
                        p.listing.select_all();
                    }
                }
            }
        }
        if k(Key::R, Modifiers::COMMAND) {
            self.refresh(jobs, key, dev, side);
        }
        if k(Key::ArrowLeft, Modifiers::ALT) {
            self.back(jobs, key, dev, side);
        }
        if k(Key::ArrowRight, Modifiers::ALT) {
            self.forward(jobs, key, dev, side);
        }
        if k(Key::ArrowUp, Modifiers::ALT) || k(Key::Backspace, Modifiers::NONE) {
            // (a search's results: back to their folder first)
            if self.found_shown(side) {
                self.close_search(side);
            } else {
                self.up(jobs, key, dev, side);
            }
        }
        // Esc: a search's results closed, else the filter emptied
        if k(Key::Escape, Modifiers::NONE) {
            if self.found_shown(side) || self.finder(side).is_some_and(|f| f.is_running()) {
                self.close_search(side);
            } else {
                match side {
                    Side::Pc => {
                        self.local.filter.clear();
                        self.local.forget_typed();
                    }
                    Side::Phone => {
                        self.remote.filter.clear();
                        self.remote.forget_typed();
                    }
                    Side::Other => {
                        if let Some(p) = &mut self.peer {
                            p.listing.filter.clear();
                            p.listing.forget_typed();
                        }
                    }
                }
            }
        }
        let page = match side {
            Side::Pc => self.local.page(),
            Side::Phone => self.remote.page(),
            Side::Other => self.peer.as_ref().map_or(1, |p| p.listing.page()),
        };
        for (key_, delta) in [
            (Key::ArrowDown, 1),
            (Key::ArrowUp, -1),
            (Key::PageDown, page),
            (Key::PageUp, -page),
            (Key::End, filelist::END),
            (Key::Home, filelist::HOME),
        ] {
            if k(key_, m) {
                match side {
                    Side::Pc => self.local.step(delta, shift),
                    Side::Phone => self.remote.step(delta, shift),
                    Side::Other => {
                        if let Some(p) = &mut self.peer {
                            p.listing.step(delta, shift);
                        }
                    }
                }
            }
        }
        // switching sides: Ctrl+Left / Ctrl+Right
        if k(Key::ArrowLeft, Modifiers::COMMAND) {
            self.focus = self.left();
        }
        if k(Key::ArrowRight, Modifiers::COMMAND) {
            self.focus = Side::Phone;
        }
        if k(Key::Enter, Modifiers::NONE) {
            let (item, up) = match side {
                Side::Pc => (self.local.cursor, self.local.up && self.local.up_cursor),
                Side::Phone => (self.remote.cursor, self.remote.up && self.remote.up_cursor),
                Side::Other => self.peer.as_ref().map_or((None, false), |p| {
                    (p.listing.cursor, p.listing.up && p.listing.up_cursor)
                }),
            };
            if up {
                self.up(jobs, key, dev, side);
            } else if let Some(i) = item {
                self.open(jobs, key, dev, side, i);
            }
        }
        // what the right click has, by keyboard too (012-ui L1): Alt+Enter
        // Properties, Ctrl+Shift+C the path, Ctrl+I install on this phone
        let row = match side {
            Side::Pc => self.local.cursor.or(self.local.selected.first().copied()),
            Side::Phone => self.remote.cursor.or(self.remote.selected.first().copied()),
            Side::Other => self
                .peer
                .as_ref()
                .and_then(|p| p.listing.cursor.or(p.listing.selected.first().copied())),
        };
        if k(Key::Enter, Modifiers::ALT)
            && let Some(i) = row
        {
            self.properties(jobs, key, dev, side, i);
        }
        if k(Key::C, Modifiers::COMMAND | Modifiers::SHIFT) {
            let text = match self.srcs(side) {
                Srcs::Pc(v) => v
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
                Srcs::Phone(v) | Srcs::Other(_, v) => v
                    .iter()
                    .map(|p| String::from_utf8_lossy(p).into_owned())
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            if !text.is_empty() {
                ui.ctx().copy_text(text);
            }
        }
        // the type-ahead: a name's first letters (unmodified printable
        // keys only - every shortcut above has a modifier or is no text)
        match side {
            Side::Pc => {
                quickfind::type_ahead(ui, &mut self.local);
            }
            Side::Phone => {
                quickfind::type_ahead(ui, &mut self.remote);
            }
            Side::Other => {
                if let Some(p) = &mut self.peer {
                    quickfind::type_ahead(ui, &mut p.listing);
                }
            }
        }
        if k(Key::I, Modifiers::COMMAND)
            && let Some(i) = row
            && let Some(src) = self.apks(side, i)
        {
            // (on the phone of the pane the keyboard is in)
            let target = match (side, &self.peer) {
                (Side::Other, Some(p)) => p.key.clone(),
                _ => key.clone(),
            };
            let src = match src {
                ApkSource::Phone { paths, .. } => ApkSource::Phone { paths, from: None },
                s => s,
            };
            out.push(FilesOut::Install { target, src });
        }
    }

    /// A double click or Enter: a folder opened, a file previewed.
    fn open(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side, i: usize) {
        // (a search's result: its folder, with it selected)
        if self.found_shown(side) {
            self.reveal(jobs, key, dev, side, i);
            return;
        }
        match side {
            Side::Pc => {
                let Some(e) = self.local.items.get(i) else {
                    return;
                };
                if e.is_dir {
                    let p = e.path.clone();
                    self.go_local(jobs, key, p);
                } else {
                    self.focus = Side::Pc;
                    self.local.click(i, Modifiers::NONE);
                    self.preview_on = true;
                    self.preview_target = None;
                }
            }
            Side::Phone => {
                let Some(e) = self.remote.items.get(i) else {
                    return;
                };
                if e.is_dir() {
                    let p = files::join(&self.remote.dir, &e.name);
                    self.go_remote(jobs, key, dev, p);
                } else {
                    self.focus = Side::Phone;
                    self.remote.click(i, Modifiers::NONE);
                    self.preview_on = true;
                    self.preview_target = None;
                }
            }
            Side::Other => {
                let Some(v) = &mut self.peer else { return };
                let Some(e) = v.listing.items.get(i) else {
                    return;
                };
                if e.is_dir() {
                    let p = files::join(&v.listing.dir, &e.name);
                    self.go_peer(jobs, key, p);
                } else {
                    v.listing.click(i, Modifiers::NONE);
                    self.focus = Side::Other;
                    self.preview_on = true;
                    self.preview_target = None;
                }
            }
        }
    }

    fn ask_delete(&mut self, ask: &mut AskOut) {
        let Srcs::Phone(paths) = self.srcs(Side::Phone) else {
            return;
        };
        let mut names: Vec<String> = paths.iter().take(5).map(|p| shown_path(p, 100)).collect();
        if paths.len() > 5 {
            names.push(format!("… and {} more", paths.len() - 5));
        }
        let folders = self
            .remote
            .selected
            .iter()
            .filter_map(|&i| self.remote.items.get(i))
            .filter(|e| e.is_dir())
            .count();
        let body = format!(
            "Delete {} item(s){} on the phone? This cannot be undone.\n\n{}",
            paths.len(),
            if folders > 0 {
                format!(", {folders} of them folders with everything in them")
            } else {
                String::new()
            },
            names.join("\n")
        );
        *ask = Some((
            "Delete on the phone".into(),
            body,
            "Delete".into(),
            AskAction::Delete(paths),
        ));
    }

    /// The question before files of this computer are deleted (Cancel first).
    fn local_delete_dialog(&mut self, ctx: &egui::Context, jobs: &Jobs, key: &DeviceKey) {
        let Some(paths) = &self.ask_local_delete else {
            return;
        };
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::unique("files-local-delete")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading("Delete on this computer");
            let mut names: Vec<String> =
                paths.iter().take(5).map(|p| p.display().to_string()).collect();
            if paths.len() > 5 {
                names.push(format!("… and {} more", paths.len() - 5));
            }
            ui.label(format!(
                "Delete {} item(s) on this computer, folders with everything in them? They do not go to the trash: this cannot be undone.\n\n{}",
                paths.len(),
                names.join("\n")
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel");
                if ui.memory(|m| m.focused().is_none()) {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    answer = Some(false);
                }
                let pal = crate::theme::palette(ui.ctx());
                if ui
                    .button(RichText::new("Delete").color(pal.bad))
                    .clicked()
                {
                    answer = Some(true);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                let paths = self.ask_local_delete.take().unwrap_or_default();
                self.start_delete(jobs, key, ops::DeleteWhat::Pc(paths));
            }
            Some(false) => self.ask_local_delete = None,
            None => {}
        }
    }

    /// The delete on this computer answered yes (as its button; the tests).
    pub fn local_delete_yes(&mut self, jobs: &Jobs, key: &DeviceKey) {
        if let Some(paths) = self.ask_local_delete.take() {
            self.start_delete(jobs, key, ops::DeleteWhat::Pc(paths));
        }
    }

    fn small_dialogs(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if let Some((side, name)) = &mut self.new_folder {
            let side = *side;
            let mut done = None;
            ui.horizontal(|ui| {
                let l = ui.label(match side {
                    Side::Phone => "New folder on the phone:",
                    Side::Other => "New folder on the other phone:",
                    Side::Pc => "New folder here:",
                });
                let r = ui.text_edit_singleline(name).labelled_by(l.id);
                // (Enter first: a focus asked for again would hide its end)
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if !enter && !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                if enter || ui.button("Make").clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    done = Some(false);
                }
            });
            if let Some(ok) = done {
                let name = std::mem::take(name);
                self.new_folder = None;
                let problem = ok.then(|| name_problem(&name, side)).flatten();
                if let Some(p) = problem {
                    self.note = Some(format!("Not made: {p}."));
                } else if ok {
                    match side {
                        Side::Phone => ops::change(
                            jobs,
                            key.clone(),
                            dev.clone(),
                            Pane::Files,
                            ops::Change::Mkdir(files::join(&self.remote_path, name.as_bytes())),
                        ),
                        Side::Pc => ops::change(
                            jobs,
                            key.clone(),
                            dev.clone(),
                            Pane::Files,
                            ops::Change::MkdirLocal(self.local_path.join(&name)),
                        ),
                        // (on the other phone: its device does it, the
                        // result comes to this pane)
                        Side::Other => {
                            if let Some(p) = &self.peer
                                && let Some(d) = p.dev.clone()
                            {
                                ops::change(
                                    jobs,
                                    key.clone(),
                                    d,
                                    Pane::Files,
                                    ops::Change::Mkdir(files::join(&p.path, name.as_bytes())),
                                );
                            }
                        }
                    }
                }
            }
        }
        if let Some((side, from, name)) = &mut self.rename {
            let side = *side;
            let mut done = None;
            ui.horizontal(|ui| {
                let l = ui.label("New name:");
                let r = ui.text_edit_singleline(name).labelled_by(l.id);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if !enter && !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                if enter || ui.button("Rename").clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    done = Some(false);
                }
            });
            if let Some(ok) = done {
                let (from, name) = (from.clone(), std::mem::take(name));
                self.rename = None;
                let problem = ok.then(|| name_problem(&name, side)).flatten();
                if let Some(p) = problem {
                    self.note = Some(format!("Not renamed: {p}."));
                } else if ok {
                    let mut on = dev.clone();
                    let change = match from {
                        Target::Phone(from, _) => {
                            let to = files::join(&files::parent(&from), name.as_bytes());
                            ops::Change::Rename { from, to }
                        }
                        Target::Pc(from) => {
                            let to = from.with_file_name(&name);
                            ops::Change::RenameLocal { from, to }
                        }
                        Target::Other(from, _) => {
                            let Some(d) = self.peer.as_ref().and_then(|p| p.dev.clone()) else {
                                self.note = Some(format!("{} Not renamed.", self.peer_words()));
                                return;
                            };
                            on = d;
                            let to = files::join(&files::parent(&from), name.as_bytes());
                            ops::Change::Rename { from, to }
                        }
                    };
                    ops::change(jobs, key.clone(), on, Pane::Files, change);
                }
            }
        }
    }

    /// The path as buttons: a click goes there. A path wider than the pane
    /// keeps its last parts as buttons and puts the ones before them in a
    /// "…" menu at its start - nothing of it is ever out of reach (a long
    /// path: macOS's temporary folders, a phone's app data).
    fn breadcrumb(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side) {
        let mut go: Option<Dest> = None;
        // (each part's label and where it goes)
        let mut crumbs: Vec<(String, Dest)> = Vec::new();
        match side {
            Side::Pc => {
                let mut acc = PathBuf::new();
                let mut prefix: Option<String> = None;
                for c in self.local_path.components() {
                    acc.push(c);
                    let label = match c {
                        std::path::Component::Prefix(p) => {
                            prefix = Some(p.as_os_str().to_string_lossy().into_owned());
                            continue;
                        }
                        // (Windows: the drive and its root are one button,
                        // "C:\" - "C:" alone is that drive's current
                        // folder, not its root: 012-ui L4)
                        std::path::Component::RootDir => match prefix.take() {
                            Some(p) => format!("{p}{}", std::path::MAIN_SEPARATOR),
                            None => "/".to_owned(),
                        },
                        c => c.as_os_str().to_string_lossy().into_owned(),
                    };
                    crumbs.push((label, Dest::Pc(acc.clone())));
                }
            }
            Side::Phone | Side::Other => {
                let path = match (side, &self.peer) {
                    (Side::Other, Some(p)) => &p.path,
                    _ => &self.remote_path,
                };
                crumbs.push(("/".to_owned(), Dest::Phone(b"/".to_vec())));
                let mut acc = Vec::new();
                for part in path.split(|&c| c == b'/').filter(|p| !p.is_empty()) {
                    acc.push(b'/');
                    acc.extend_from_slice(part);
                    crumbs.push((show_bytes(part, 60), Dest::Phone(acc.clone())));
                }
            }
        }
        egui::ScrollArea::horizontal()
            .id_salt(match side {
                Side::Pc => "crumbs-pc",
                Side::Phone => "crumbs-phone",
                Side::Other => "crumbs-other",
            })
            .max_height(ui.spacing().interact_size.y + 4.0)
            .stick_to_right(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    // (Windows: the other drives, a menu before the path)
                    if side == Side::Pc && !self.drives.is_empty() {
                        ui.menu_button("Drives", |ui| {
                            for d in &self.drives {
                                if ui.button(d.display().to_string()).clicked() {
                                    go = Some(Dest::Pc(d.clone()));
                                    ui.close();
                                }
                            }
                        });
                    }
                    let first = crumbs_shown_from(ui, &crumbs);
                    if first > 0 {
                        ui.menu_button("…", |ui| {
                            for (label, dest) in &crumbs[..first] {
                                if ui.button(label).clicked() {
                                    go = Some(dest.clone());
                                    ui.close();
                                }
                            }
                        })
                        .response
                        .on_hover_text("The folders above these");
                    }
                    for (label, dest) in &crumbs[first..] {
                        if ui.small_button(label).clicked() {
                            go = Some(dest.clone());
                        }
                    }
                });
            });
        match go {
            Some(Dest::Pc(p)) => self.go_local(jobs, key, p),
            Some(Dest::Phone(p)) if side == Side::Other => self.go_peer(jobs, key, p),
            Some(Dest::Phone(p)) => self.go_remote(jobs, key, dev, p),
            Some(Dest::Other(..)) | None => {}
        }
    }

    /// The left pane's header: which source it shows - this computer, or
    /// another connected phone (0.2.0) - picked here.
    fn left_picker(&mut self, ui: &mut Ui, key: &DeviceKey, phones: &Phones) {
        let shown = match &self.peer {
            Some(p) => format!("● {}", p.name),
            None => "This computer".to_owned(),
        };
        let mut pick: Option<Option<PhoneTag>> = None;
        let r = egui::ComboBox::from_id_salt("left-source")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(self.peer.is_none(), "This computer")
                    .clicked()
                {
                    pick = Some(None);
                }
                for t in phones.iter().filter(|t| &t.key != key) {
                    let on = self.peer.as_ref().is_some_and(|p| p.key == t.key);
                    let r = ui
                        .horizontal(|ui| {
                            ui.label(
                                RichText::new("●").color(crate::theme::phone_colour(t.colour)),
                            );
                            let b = ui.add_enabled(
                                t.dev.is_some(),
                                egui::Button::selectable(on, t.name()),
                            );
                            // (why it cannot be picked, and what to do)
                            match t.why_not_ready() {
                                Some(m) => b.on_disabled_hover_text(format!(
                                    "{} {}",
                                    m.text(),
                                    m.steps()
                                        .into_iter()
                                        .find_map(|s| match s {
                                            crate::nextstep::Step::Say(t) => Some(t),
                                            crate::nextstep::Step::Do(_) => None,
                                        })
                                        .unwrap_or_default()
                                )),
                                None => b,
                            }
                        })
                        .inner;
                    if r.clicked() {
                        pick = Some(Some(t.clone()));
                    }
                }
            });
        r.response
            .on_hover_text("What the left pane shows: this computer, or another connected phone (copy and move between two phones)");
        if let Some(p) = pick {
            self.show_left(p.as_ref());
        }
    }

    /// One pane: its header, path, table and status line.
    #[allow(clippy::too_many_arguments)]
    fn side_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        h: f32,
        side: Side,
        ask: &mut AskOut,
        phones: &Phones,
        out: &mut Vec<FilesOut>,
    ) {
        let pal = crate::theme::palette(ui.ctx());
        let focused = self.focus == side;
        // (each phone's colour beside its name, and a bar of it along the
        // pane: which phone is which, at a glance and in words)
        let colour = match side {
            Side::Pc => None,
            Side::Phone => self.tags.iter().find(|t| &t.key == key).map(|t| t.colour),
            Side::Other => self.peer.as_ref().map(|p| p.colour),
        };
        ui.horizontal(|ui| {
            // (the pane with the keyboard: a marker and words, never the
            // colour alone - 012-ui M4)
            if focused {
                ui.label(RichText::new("▶").strong().color(pal.ink));
            }
            match side {
                Side::Pc | Side::Other => self.left_picker(ui, key, phones),
                Side::Phone => {
                    let name = self.own_name(key);
                    match colour {
                        Some(c) if self.peer.is_some() || phones.len() > 1 => {
                            phones::strong(ui, c, &name)
                        }
                        _ => {
                            ui.strong("Phone");
                        }
                    }
                }
            }
            if focused {
                ui.label(RichText::new("(keyboard)").small().color(pal.muted));
            }
            delayed_spinner(
                ui,
                match side {
                    Side::Pc => self.local.loading_since,
                    Side::Phone => self.remote.loading_since,
                    Side::Other => self.peer.as_ref().and_then(|p| p.listing.loading_since),
                },
            );
        });
        ui.horizontal(|ui| {
            let (can_back, can_fwd) = match side {
                Side::Pc => (
                    !self.hist_local.back.is_empty(),
                    !self.hist_local.fwd.is_empty(),
                ),
                Side::Phone => (
                    !self.hist_remote.back.is_empty(),
                    !self.hist_remote.fwd.is_empty(),
                ),
                Side::Other => self.peer.as_ref().map_or((false, false), |p| {
                    (!p.hist.back.is_empty(), !p.hist.fwd.is_empty())
                }),
            };
            if icon_button(ui, can_back, "⏴", "Back", "Back (Alt+Left)").clicked() {
                self.back(jobs, key, dev, side);
            }
            if icon_button(ui, can_fwd, "⏵", "Forward", "Forward (Alt+Right)").clicked() {
                self.forward(jobs, key, dev, side);
            }
            if icon_button(ui, true, "⬆", "Up", "Up (Backspace)").clicked() {
                self.up(jobs, key, dev, side);
            }
            if icon_button(ui, true, "⟳", "Refresh", &shortcut("Refresh (Ctrl+R)")).clicked() {
                self.refresh(jobs, key, dev, side);
            }
            self.breadcrumb(ui, jobs, key, dev, side);
        });
        let mut search = false;
        ui.horizontal(|ui| {
            let filter_w = 100.0;
            let path_w = (ui.available_width() - filter_w - 96.0).max(80.0);
            // (the path: Enter goes there, Tab completes a folder's name -
            // ui::quickfind)
            let go: Option<String> = match side {
                Side::Pc => quickfind::path_field(
                    ui,
                    &mut self.local_edit,
                    &self.local_path.display().to_string(),
                    &self.local,
                    true,
                    "pc",
                    path_w,
                    "This computer's folder (Enter to go there, Tab completes a folder's name)",
                    None,
                ),
                Side::Phone => quickfind::path_field(
                    ui,
                    &mut self.remote_edit,
                    &String::from_utf8_lossy(&self.remote_path),
                    &self.remote,
                    false,
                    "phone",
                    path_w,
                    "The phone's folder (Enter to go there, Tab completes a folder's name)",
                    None,
                ),
                Side::Other => match &mut self.peer {
                    Some(p) => {
                        let listed = String::from_utf8_lossy(&p.path).into_owned();
                        quickfind::path_field(
                            ui,
                            &mut p.edit,
                            &listed,
                            &p.listing,
                            false,
                            "other",
                            path_w,
                            "The other phone's folder (Enter to go there, Tab completes a folder's name)",
                    None,
                        )
                    }
                    None => None,
                },
            };
            let (filter, finder) = match side {
                Side::Pc => (&mut self.local.filter, &mut self.finder_pc),
                Side::Phone => (&mut self.remote.filter, &mut self.finder_phone),
                Side::Other => match &mut self.peer {
                    Some(p) => (&mut p.listing.filter, &mut p.finder),
                    None => return,
                },
            };
            let id = match side {
                Side::Pc => "pc",
                Side::Phone => "phone",
                Side::Other => "other",
            };
            if quickfind::filter_field(ui, filter, finder, id, filter_w, false) {
                search = true;
            }
            if quickfind::search_button(ui, !filter.trim().is_empty(), true, false) {
                search = true;
            }
            if let Some(to) = go {
                match side {
                    Side::Pc => self.go_local(jobs, key, PathBuf::from(to)),
                    Side::Phone | Side::Other => {
                        let mut p = to.into_bytes();
                        while p.len() > 1 && p.ends_with(b"/") {
                            p.pop();
                        }
                        if p.starts_with(b"/") {
                            if side == Side::Other {
                                self.go_peer(jobs, key, p);
                            } else {
                                self.go_remote(jobs, key, dev, p);
                            }
                        }
                    }
                }
            }
        });
        if search {
            self.start_search(jobs, key, dev, side);
        }
        // (a search running, or its results shown: its line)
        let shown = self.found_shown(side);
        let mut search_line = 0.0;
        if let Some(f) = self.finder(side)
            && (f.running.is_some() || f.done.is_some() || shown)
        {
            let r = ui.horizontal(|ui| quickfind::search_status(ui, f, shown));
            search_line = r.response.rect.height() + ui.spacing().item_spacing.y;
            if r.inner.close {
                self.close_search(side);
            }
        }
        if side != Side::Pc {
            ui.horizontal_wrapped(|ui| {
                for (label, path) in [
                    ("Storage", &b"/sdcard"[..]),
                    ("Download", b"/sdcard/Download"),
                    ("Camera", b"/sdcard/DCIM"),
                    ("tmp", b"/data/local/tmp"),
                ] {
                    if ui.small_button(label).clicked() {
                        if side == Side::Other {
                            self.go_peer(jobs, key, path.to_vec());
                        } else {
                            self.go_remote(jobs, key, dev, path.to_vec());
                        }
                    }
                }
            });
        }
        let err = match side {
            Side::Pc => self.local.error.clone(),
            Side::Phone => self.remote.error.clone(),
            Side::Other => self.peer.as_ref().and_then(|p| p.listing.error.clone()),
        };
        if let Some(e) = err {
            error_label(ui, &e);
        }
        if side == Side::Other
            && let Some(m) = self.peer.as_ref().and_then(|p| p.state.msg())
        {
            // (the state in words with its steps: waiting for an answer, opening,
            // gone, unusable - never a bare "not ready")
            ui.label(RichText::new(m.text()).color(pal.warn));
            super::wifi::draw_steps(ui, &m, &[]);
        }
        // the desktop's files held over the window: the pane they would go to
        let os_hover = ui.input(|i| !i.raw.hovered_files.is_empty());
        // (a search's line takes its room from the table)
        let table_h = (h - if side == Side::Pc { 96.0 } else { 120.0 } - search_line).max(80.0);
        let mut acts: Vec<Act> = Vec::new();
        let clip = self.clip.is_some();
        let several = phones.iter().filter(|t| t.dev.is_some()).count() > 1;
        // (the menus name the pane across: "Copy to Pixel 7 · #3fa2")
        let across = match self.opposite(side) {
            Side::Pc => "this computer".to_owned(),
            Side::Phone if self.peer.is_some() => self.own_name(key),
            Side::Phone => "phone".to_owned(),
            Side::Other => self
                .peer
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_default(),
        };
        let t: TableOut<DragFiles> = {
            let mut menu = |ui: &mut Ui, row: Option<filelist::MenuRow>| {
                menu_ui(ui, side, &across, row, clip, several, phones, &mut acts);
            };
            match side {
                Side::Pc => filelist::table(
                    ui,
                    &mut self.local,
                    "pc-rows",
                    table_h,
                    focused,
                    &mut menu,
                    true,
                ),
                Side::Phone => filelist::table(
                    ui,
                    &mut self.remote,
                    "phone-rows",
                    table_h,
                    focused,
                    &mut menu,
                    true,
                ),
                Side::Other => match &mut self.peer {
                    Some(p) => filelist::table(
                        ui,
                        &mut p.listing,
                        "other-rows",
                        table_h,
                        focused,
                        &mut menu,
                        true,
                    ),
                    None => return,
                },
            }
        };
        match side {
            Side::Pc | Side::Other => {
                self.pc_area = t.rect;
            }
            Side::Phone => {
                self.phone_area = t.rect;
            }
        }
        if let Some(c) = colour
            && (self.peer.is_some() || phones.len() > 1)
        {
            // (a bar of the phone's colour along the pane's left edge)
            let r = t.rect;
            ui.painter().line_segment(
                [
                    r.left_top() - egui::vec2(4.0, 0.0),
                    r.left_bottom() - egui::vec2(4.0, 0.0),
                ],
                egui::Stroke::new(3.0, crate::theme::phone_colour(c)),
            );
        }
        // (winit says nothing of where the desktop's files are held - no
        // position on X11, Windows or macOS: the drop asks where they go,
        // never guesses from a stale pointer - 012-ui M2)
        if os_hover && side == Side::Phone {
            self.hint = Some(
                "Let go: you are asked where the files go (the phone or this computer)".into(),
            );
        }
        if focused {
            // (the pane with the keyboard: a frame as well as the marker)
            ui.painter().rect_stroke(
                t.rect.expand(1.0),
                3.0,
                egui::Stroke::new(2.0, pal.muted),
                egui::StrokeKind::Outside,
            );
        }
        if t.clicked {
            self.focus = side;
        }
        if let Some(i) = t.open {
            self.open(jobs, key, dev, side, i);
        }
        if t.up {
            self.up(jobs, key, dev, side);
        }
        if t.drag_from.is_some() {
            self.focus = side;
            let payload = match self.srcs(side) {
                Srcs::Pc(pc) => DragFiles {
                    from: Side::Pc,
                    pc,
                    phone: Vec::new(),
                    peer: None,
                },
                Srcs::Phone(phone) => DragFiles {
                    from: Side::Phone,
                    pc: Vec::new(),
                    phone,
                    peer: None,
                },
                Srcs::Other(o, phone) => DragFiles {
                    from: Side::Other,
                    pc: Vec::new(),
                    phone,
                    peer: Some(o),
                },
            };
            egui::DragAndDrop::set_payload(ui.ctx(), payload);
        }
        if let Some(hover) = t.drop_hover
            && let Some(p) = egui::DragAndDrop::payload::<DragFiles>(ui.ctx())
        {
            let m = ui.input(|i| i.modifiers);
            let moving = drop_moves(p.from, side, m);
            self.hint = Some(format!(
                "Let go: {} {} (Ctrl: copy, Shift: move)",
                if moving { "moved" } else { "copied" },
                if hover.is_some() {
                    "into this folder"
                } else {
                    "here"
                }
            ));
        }
        if let Some((row, p, m)) = t.dropped {
            self.dropped(jobs, key, dev, side, row, &p, m, ask);
        }
        for a in acts {
            self.act(ui.ctx(), jobs, key, dev, side, a, ask, out);
        }
        // the status line: what is shown and selected
        let (shown, all, sel, bytes) = match side {
            Side::Pc => self.local.stats(),
            Side::Phone => self.remote.stats(),
            Side::Other => match &mut self.peer {
                Some(p) => p.listing.stats(),
                None => (0, 0, 0, 0),
            },
        };
        ui.horizontal(|ui| {
            let mut t = if shown == all {
                format!("{all} items")
            } else {
                format!("{shown} of {all} items")
            };
            if sel > 0 {
                t.push_str(&format!(" · {sel} selected"));
                if bytes > 0 {
                    t.push_str(&format!(" ({})", human_bytes(bytes)));
                }
            }
            ui.label(RichText::new(t).weak());
            // (the type-ahead's letters, or that no name starts so)
            match side {
                Side::Pc => quickfind::typed_note(ui, &self.local),
                Side::Phone => quickfind::typed_note(ui, &self.remote),
                Side::Other => {
                    if let Some(p) = &self.peer {
                        quickfind::typed_note(ui, &p.listing);
                    }
                }
            }
            if let Some(h) = &self.hint
                && focused_hint(side, h)
            {
                ui.label(RichText::new(h).color(pal.ink));
            }
        });
    }

    /// Something let go on `side` (a folder's row, or the free space).
    #[allow(clippy::too_many_arguments)]
    fn dropped(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        side: Side,
        row: Option<usize>,
        p: &DragFiles,
        m: Modifiers,
        ask: &mut AskOut,
    ) {
        // (a search's results are no folder: a drop on their free space -
        // or on a file's row, a short drag of the results themselves - is
        // never "here", which would pull results out of their folders into
        // the one searched without a word: review 0.2.1 M1. Onto a
        // folder's row still works.)
        if row.is_none() && self.found_shown(side) {
            self.note = Some(
                "Search results are no folder: drop onto a folder's row, or open a result's folder first (Enter)."
                    .into(),
            );
            return;
        }
        let dest = match (side, row) {
            (Side::Pc, Some(i)) => match self.local.items.get(i) {
                Some(e) if e.is_dir => Dest::Pc(e.path.clone()),
                _ => return,
            },
            (Side::Phone, Some(i)) => match self.remote.items.get(i) {
                Some(e) if e.is_dir() => Dest::Phone(files::join(&self.remote.dir, &e.name)),
                _ => return,
            },
            (Side::Other, Some(i)) => {
                let Some(v) = &self.peer else { return };
                let Some(o) = v.phone() else { return };
                match v.listing.items.get(i) {
                    Some(e) if e.is_dir() => Dest::Other(o, files::join(&v.listing.dir, &e.name)),
                    _ => return,
                }
            }
            (s, None) => self.here(s),
        };
        let srcs = match (p.from, &p.peer) {
            (Side::Pc, _) => Srcs::Pc(p.pc.clone()),
            (Side::Phone, _) => Srcs::Phone(p.phone.clone()),
            (Side::Other, Some(o)) => Srcs::Other(o.clone(), p.phone.clone()),
            (Side::Other, None) => return,
        };
        // (onto itself, or into its own folder: nothing)
        let into_self = match (&srcs, &dest) {
            (Srcs::Pc(v), Dest::Pc(d)) => v.iter().any(|s| d.starts_with(s)),
            (Srcs::Phone(v), Dest::Phone(d)) => {
                v.iter().any(|s| buddy_device::fileops::into_itself(s, d))
            }
            (Srcs::Other(a, v), Dest::Other(b, d)) if a == b => {
                v.iter().any(|s| buddy_device::fileops::into_itself(s, d))
            }
            _ => false,
        };
        if into_self {
            self.note = Some("A folder can't go into itself: nothing was done.".into());
            return;
        }
        let same_folder = match (&srcs, &dest) {
            (Srcs::Pc(v), Dest::Pc(d)) => v.iter().all(|s| s.parent() == Some(d.as_path())),
            (Srcs::Phone(v), Dest::Phone(d)) => v.iter().all(|s| files::parent(s) == *d),
            (Srcs::Other(a, v), Dest::Other(b, d)) if a == b => {
                v.iter().all(|s| files::parent(s) == *d)
            }
            _ => false,
        };
        let moving = drop_moves(p.from, side, m);
        if same_folder && moving {
            return;
        }
        self.focus = side;
        let job = FileJob {
            srcs,
            dest,
            moving,
            conflict: self.conflict,
        };
        self.run_job(jobs, key, dev, job, ask);
    }

    /// A right click's choice.
    #[allow(clippy::too_many_arguments)]
    fn act(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        side: Side,
        a: Act,
        ask: &mut AskOut,
        out: &mut Vec<FilesOut>,
    ) {
        self.focus = side;
        // (the menu's entry by name, now: gone since - a listing came
        // meanwhile - is nothing done, never another row: 012-robustness L6)
        let at = |me: &Self, name: &[u8]| match side {
            Side::Pc => me.local.index_of(name),
            Side::Phone => me.remote.index_of(name),
            Side::Other => me.peer.as_ref().and_then(|p| p.listing.index_of(name)),
        };
        let a = match a {
            Act::Open(n) => match at(self, &n) {
                Some(i) => Act2::Open(i),
                None => return,
            },
            Act::Paste(Some(n)) => match at(self, &n) {
                Some(i) => Act2::Paste(Some(i)),
                None => return,
            },
            Act::Paste(None) => Act2::Paste(None),
            Act::Properties(n) => match at(self, &n) {
                Some(i) => Act2::Properties(i),
                None => return,
            },
            Act::CopyPath(n) => match at(self, &n) {
                Some(i) => Act2::CopyPath(i),
                None => return,
            },
            Act::Install(t, n) => match at(self, &n) {
                Some(i) => Act2::Install(t, i),
                None => return,
            },
            Act::Edit(n) => match at(self, &n) {
                Some(i) => Act2::Edit(i),
                None => return,
            },
            Act::NewFile => Act2::NewFile,
            Act::Copy => Act2::Copy,
            Act::Cut => Act2::Cut,
            Act::ToOther(m) => Act2::ToOther(m),
            Act::Rename => Act2::Rename,
            Act::Delete => Act2::Delete,
            Act::NewFolder => Act2::NewFolder,
            Act::Refresh => Act2::Refresh,
            Act::SelectAll => Act2::SelectAll,
        };
        match a {
            Act2::Open(i) => self.open(jobs, key, dev, side, i),
            Act2::Edit(i) => {
                if side == Side::Phone
                    && let Some(e) = self.remote.items.get(i)
                    && !e.is_dir()
                {
                    let p = files::join(&self.remote.dir, &e.name);
                    self.open_editor(jobs, key, dev, p);
                }
            }
            Act2::NewFile => self.ask_new_file(),
            Act2::Copy => self.clip_selection(ctx, side, false),
            Act2::Cut => self.clip_selection(ctx, side, true),
            Act2::Paste(into) => {
                let into = into.and_then(|i| self.folder_dest(side, i));
                self.paste(jobs, key, dev, side, into, ask);
            }
            Act2::ToOther(moving) => self.send_other(jobs, key, dev, moving, ask),
            Act2::Rename => self.start_rename(side),
            Act2::Delete => self.delete(side, ask),
            Act2::NewFolder => self.new_folder = Some((side, String::new())),
            Act2::Refresh => self.refresh(jobs, key, dev, side),
            Act2::SelectAll => match side {
                Side::Pc => self.local.select_all(),
                Side::Phone => self.remote.select_all(),
                Side::Other => {
                    if let Some(p) = &mut self.peer {
                        p.listing.select_all();
                    }
                }
            },
            Act2::Properties(i) => self.properties(jobs, key, dev, side, i),
            Act2::CopyPath(i) => {
                let p = match side {
                    Side::Pc => self
                        .local
                        .items
                        .get(i)
                        .map(|e| e.path.display().to_string()),
                    Side::Phone => self.remote.items.get(i).map(|e| {
                        String::from_utf8_lossy(&files::join(&self.remote.dir, &e.name))
                            .into_owned()
                    }),
                    Side::Other => self.peer.as_ref().and_then(|p| {
                        p.listing.items.get(i).map(|e| {
                            String::from_utf8_lossy(&files::join(&p.listing.dir, &e.name))
                                .into_owned()
                        })
                    }),
                };
                if let Some(p) = p {
                    ctx.copy_text(p);
                }
            }
            Act2::Install(target, i) => {
                let src = self.apks(side, i);
                if let Some(src) = src {
                    // (the APKs' own phone: this pane's, or the left pane's
                    // other phone)
                    let (home, home_dev) = match (side, &self.peer) {
                        (Side::Other, Some(p)) => match &p.dev {
                            Some(d) => (p.key.clone(), d.clone()),
                            None => return,
                        },
                        _ => (key.clone(), dev.clone()),
                    };
                    let target = target.unwrap_or_else(|| home.clone());
                    // (another phone's install takes the APKs from this one)
                    let src = match src {
                        ApkSource::Phone { paths, .. } if target != home => ApkSource::Phone {
                            paths,
                            from: Some(home_dev),
                        },
                        ApkSource::Phone { paths, .. } => ApkSource::Phone { paths, from: None },
                        s => s,
                    };
                    out.push(FilesOut::Install { target, src });
                }
            }
        }
    }

    fn folder_dest(&self, side: Side, i: usize) -> Option<Dest> {
        match side {
            Side::Pc => self
                .local
                .items
                .get(i)
                .filter(|e| e.is_dir)
                .map(|e| Dest::Pc(e.path.clone())),
            Side::Phone => self
                .remote
                .items
                .get(i)
                .filter(|e| e.is_dir())
                .map(|e| Dest::Phone(files::join(&self.remote.dir, &e.name))),
            Side::Other => {
                let v = self.peer.as_ref()?;
                let o = v.phone()?;
                v.listing
                    .items
                    .get(i)
                    .filter(|e| e.is_dir())
                    .map(|e| Dest::Other(o, files::join(&v.listing.dir, &e.name)))
            }
        }
    }

    /// The APKs a right click on row `i` installs: the selected APKs and
    /// folders (a folder: one app's APKs, a base and its splits - the
    /// worker lists them), row `i` with them; or row `i`'s folder alone
    /// where it is not selected.
    fn apks(&mut self, side: Side, i: usize) -> Option<ApkSource> {
        match side {
            Side::Pc => {
                let sel = self.local.selection();
                let rows: Vec<usize> = if sel.contains(&i) {
                    sel
                } else if self.local.items.get(i).is_some_and(|e| e.is_dir) {
                    vec![i]
                } else {
                    sel.into_iter().chain(std::iter::once(i)).collect()
                };
                let pick: Vec<PathBuf> = rows
                    .iter()
                    .filter_map(|&k| self.local.items.get(k))
                    .filter(|e| e.is_dir || filelist::is_apk(e.name.as_bytes()))
                    .map(|e| e.path.clone())
                    .fold(Vec::new(), |mut v, p| {
                        if !v.contains(&p) {
                            v.push(p);
                        }
                        v
                    });
                (!pick.is_empty()).then_some(ApkSource::Pc(pick))
            }
            Side::Phone | Side::Other => {
                let list = match (side, &mut self.peer) {
                    (Side::Other, Some(p)) => &mut p.listing,
                    (Side::Other, None) => return None,
                    _ => &mut self.remote,
                };
                let sel = list.selection();
                let rows: Vec<usize> = if sel.contains(&i) {
                    sel
                } else if list.items.get(i).is_some_and(|e| e.is_dir()) {
                    vec![i]
                } else {
                    sel.into_iter().chain(std::iter::once(i)).collect()
                };
                let mut pick: Vec<Vec<u8>> = Vec::new();
                for &k in &rows {
                    if let Some(e) = list.items.get(k)
                        && (e.is_dir() || filelist::is_apk(&e.name))
                    {
                        let p = files::join(&list.dir, &e.name);
                        if !pick.contains(&p) {
                            pick.push(p);
                        }
                    }
                }
                (!pick.is_empty()).then_some(ApkSource::Phone {
                    paths: pick,
                    from: None,
                })
            }
        }
    }

    /// The Properties window for row `i` (a folder's size counted by a worker).
    fn properties(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, side: Side, i: usize) {
        if let Some(p) = self.props.take() {
            p.cancel.cancel();
        }
        let id = row_id();
        let cancel = Cancel::new();
        let (props, place) = match side {
            Side::Pc => {
                let Some(e) = self.local.items.get(i) else {
                    return;
                };
                (
                    Props {
                        id,
                        name: e.name.clone(),
                        path: e.path.display().to_string(),
                        kind: filelist::kind_of(e.name.as_bytes(), e.is_dir),
                        dir: e.is_dir,
                        size: e.size,
                        mode: e.mode,
                        mtime: Entry::mtime(e),
                        link: e.link,
                        since: e.is_dir.then(Instant::now),
                        total: None,
                        cancel: cancel.clone(),
                    },
                    ops::Place::Pc(e.path.clone()),
                )
            }
            Side::Phone | Side::Other => {
                let (list, on) = match (side, &self.peer) {
                    (Side::Other, Some(p)) => match &p.dev {
                        Some(d) => (&p.listing, d.clone()),
                        None => return,
                    },
                    (Side::Other, None) => return,
                    _ => (&self.remote, dev.clone()),
                };
                let Some(e) = list.items.get(i) else {
                    return;
                };
                let path = files::join(&list.dir, &e.name);
                (
                    Props {
                        id,
                        name: show_bytes(&e.name, 300),
                        path: show_bytes(&path, 400),
                        kind: filelist::kind_of(&e.name, e.is_dir()),
                        dir: e.is_dir(),
                        size: e.stat.size,
                        mode: Some(e.stat.mode),
                        mtime: e.stat.mtime,
                        link: e.stat.is_symlink(),
                        since: e.is_dir().then(Instant::now),
                        total: None,
                        cancel: cancel.clone(),
                    },
                    ops::Place::Phone(on, path),
                )
            }
        };
        if props.dir {
            ops::folder_size(jobs, key.clone(), id, place, cancel);
        }
        self.props = Some(props);
    }

    /// A folder's size counted (Properties).
    pub fn folder_sized(&mut self, id: u64, result: Result<Size, String>) {
        if let Some(p) = &mut self.props
            && p.id == id
        {
            p.since = None;
            p.total = Some(result);
        }
    }

    fn props_window(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.props else { return };
        let mut open = true;
        egui::Window::new("Properties")
            .id(egui::Id::unique("files-props"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("props-grid").num_columns(2).show(ui, |ui| {
                    ui.label("Name");
                    ui.label(&p.name);
                    ui.end_row();
                    ui.label("Where");
                    ui.label(RichText::new(&p.path).monospace());
                    ui.end_row();
                    ui.label("Type");
                    ui.label(if p.dir {
                        "folder".to_owned()
                    } else if p.link {
                        "link".to_owned()
                    } else if p.kind.is_empty() {
                        "file".to_owned()
                    } else {
                        format!("{} file", p.kind)
                    });
                    ui.end_row();
                    ui.label("Size");
                    if p.dir {
                        ui.horizontal(|ui| match &p.total {
                            None => {
                                ui.label(RichText::new("counting…").weak());
                                delayed_spinner(ui, p.since);
                            }
                            Some(Ok(s)) => {
                                ui.label(format!(
                                    "{}{} ({} bytes) in {} files, {} folders",
                                    if s.unreadable > 0 { "at least " } else { "" },
                                    human_bytes(s.bytes),
                                    s.bytes,
                                    s.files,
                                    s.folders
                                ));
                                if s.unreadable > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "({} folder(s) could not be read)",
                                            s.unreadable
                                        ))
                                        .weak(),
                                    );
                                }
                            }
                            Some(Err(e)) => error_label(ui, e),
                        });
                    } else {
                        ui.label(format!("{} ({} bytes)", human_bytes(p.size), p.size));
                    }
                    ui.end_row();
                    if let Some(m) = p.mode {
                        ui.label("Permissions");
                        ui.label(RichText::new(filelist::perms(m)).monospace());
                        ui.end_row();
                    }
                    ui.label("Changed");
                    ui.label(if p.mtime > 0 {
                        format!("{} UTC", filelist::when(p.mtime))
                    } else {
                        "not known".into()
                    });
                    ui.end_row();
                });
            });
        if !open && let Some(p) = self.props.take() {
            p.cancel.cancel();
        }
    }

    fn transfer_list(&mut self, ui: &mut Ui) {
        if self.transfers.is_empty() {
            return;
        }
        ui.separator();
        let mut dismiss = None;
        let mut toggle = None;
        egui::ScrollArea::vertical()
            .id_salt("transfers")
            .max_height(90.0)
            .show(ui, |ui| {
                for t in self.transfers.iter().rev() {
                    ui.horizontal(|ui| {
                        // (the phones it acts on, by their colours; the
                        // label names them)
                        for (c, name) in &t.marks {
                            ui.label(RichText::new("●").color(crate::theme::phone_colour(*c)))
                                .on_hover_text(name);
                        }
                        ui.label(&t.label);
                        match &t.result {
                            None => {
                                let p = &t.progress;
                                let frac = if p.bytes_total > 0 {
                                    p.bytes_done as f32 / p.bytes_total as f32
                                } else if p.files_total > 0 {
                                    p.files_done as f32 / p.files_total as f32
                                } else {
                                    0.0
                                };
                                ui.add(egui::ProgressBar::new(frac).desired_width(160.0).text(
                                    format!(
                                        "{} / {} · {}/{} files",
                                        human_bytes(p.bytes_done),
                                        human_bytes(p.bytes_total),
                                        p.files_done,
                                        p.files_total
                                    ),
                                ));
                                // (the speed and the time left, once there
                                // is something to go by - 012-ui I6)
                                if let Some(t) = speed_and_left(p, t.started.elapsed()) {
                                    ui.label(RichText::new(t).weak().small());
                                }
                                if ui.small_button("Cancel").clicked() {
                                    t.cancel.cancel();
                                }
                            }
                            Some(Ok(r)) => {
                                let pal = crate::theme::palette(ui.ctx());
                                let mut parts =
                                    vec![format!("{} file(s), {}", r.files, human_bytes(r.bytes))];
                                // (a delete's row: what it removed)
                                if r.files == 0 && r.deleted > 0 && r.hashed == 0 {
                                    parts = vec![format!("{} deleted", r.deleted)];
                                }
                                if r.skipped > 0 {
                                    parts.push(format!("{} skipped (exist)", r.skipped));
                                }
                                if r.renamed > 0 {
                                    parts.push(format!("{} renamed", r.renamed));
                                }
                                if r.hashed > 0 {
                                    parts.push(format!("{} verified by SHA-256", r.hashed));
                                }
                                if r.deleted > 0 && r.files > 0 {
                                    parts.push(format!("{} source(s) removed", r.deleted));
                                }
                                if r.left > 0 {
                                    parts.push(format!(
                                        "{} link(s) or device file(s) left where they are",
                                        r.left
                                    ));
                                }
                                if r.failed() > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "done with {} error(s): {}",
                                            r.failed(),
                                            parts.join(", ")
                                        ))
                                        .color(pal.bad),
                                    );
                                    if ui
                                        .small_button(if t.open {
                                            "Hide errors"
                                        } else {
                                            "Errors…"
                                        })
                                        .clicked()
                                    {
                                        toggle = Some(t.id);
                                    }
                                } else {
                                    ui.label(format!("done: {}", parts.join(", ")));
                                }
                                if dismiss_button(ui).clicked() {
                                    dismiss = Some(t.id);
                                }
                            }
                            Some(Err(e)) => {
                                error_label(ui, e);
                                if dismiss_button(ui).clicked() {
                                    dismiss = Some(t.id);
                                }
                            }
                        }
                    });
                    if t.open
                        && let Some(Ok(r)) = &t.result
                    {
                        // the errors per file: what failed and why (only the
                        // rows seen are laid out - up to 1000 of them)
                        crate::ui::kit::group_frame(ui).show(ui, |ui| {
                            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
                            egui::ScrollArea::vertical()
                                .id_salt(("errors", t.id))
                                .max_height(140.0)
                                .show_rows(ui, row_h, r.errors.len(), |ui, range| {
                                    for e in &r.errors[range] {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(&e.path).monospace().small());
                                            error_label(ui, &e.why);
                                        });
                                    }
                                });
                            if r.errors_more > 0 {
                                ui.label(format!("… and {} more", r.errors_more));
                            }
                        });
                    }
                }
            });
        if let Some(id) = toggle
            && let Some(t) = self.transfers.iter_mut().find(|t| t.id == id)
        {
            t.open = !t.open;
        }
        if let Some(id) = dismiss {
            self.transfers.retain(|t| t.id != id);
        }
    }
}

/// "12.3 MiB/s · 0:42 left" for a job's progress after `elapsed`; None
/// before two seconds or a first byte.
pub fn speed_and_left(p: &Progress, elapsed: std::time::Duration) -> Option<String> {
    let secs = elapsed.as_secs_f64();
    if secs < 2.0 || p.bytes_done == 0 {
        return None;
    }
    let rate = p.bytes_done as f64 / secs;
    let left = p.bytes_total.saturating_sub(p.bytes_done) as f64 / rate;
    let left = left.min(359_999.0) as u64;
    Some(format!(
        "{}/s · {}:{:02} left",
        human_bytes(rate as u64),
        left / 60,
        left % 60
    ))
}

/// Whether a drop moves (else copies): Ctrl copies, Shift moves; without
/// them a drop inside a pane moves and one across copies.
pub fn drop_moves(from: Side, to: Side, m: Modifiers) -> bool {
    if m.command || m.ctrl {
        false
    } else if m.shift {
        true
    } else {
        from == to
    }
}

/// A frame's wait for the preview's due time.
fn ui_repaint(jobs: &Jobs) {
    jobs.repaint();
}

fn focused_hint(_side: Side, _h: &str) -> bool {
    true
}

/// A right click's choices (a row by its name: the menu may outlive a
/// listing that moves the rows - 012-robustness L6).
#[derive(Clone, Debug)]
enum Act {
    Open(Vec<u8>),
    Copy,
    Cut,
    /// Into the folder of this row, or the pane's folder.
    Paste(Option<Vec<u8>>),
    ToOther(bool),
    Rename,
    Delete,
    NewFolder,
    Refresh,
    SelectAll,
    Properties(Vec<u8>),
    CopyPath(Vec<u8>),
    /// On this phone (None) or another; the row clicked.
    Install(Option<DeviceKey>, Vec<u8>),
    /// The phone's file in the editor (0.3.0).
    Edit(Vec<u8>),
    NewFile,
}

/// A choice with its row found again in the listing as it is now.
enum Act2 {
    Open(usize),
    Copy,
    Cut,
    Paste(Option<usize>),
    ToOther(bool),
    Rename,
    Delete,
    NewFolder,
    Refresh,
    SelectAll,
    Properties(usize),
    CopyPath(usize),
    Install(Option<DeviceKey>, usize),
    Edit(usize),
    NewFile,
}

/// The right click's menu: on a row, or on the free space (`row` None).
#[allow(clippy::too_many_arguments)]
fn menu_ui(
    ui: &mut Ui,
    side: Side,
    across: &str,
    row: Option<filelist::MenuRow>,
    clip: bool,
    several: bool,
    phones: &Phones,
    acts: &mut Vec<Act>,
) {
    let mut pick = |ui: &mut Ui, label: &str, hint: &str, act: Act, on: bool| {
        let b = if hint.is_empty() {
            egui::Button::new(label)
        } else {
            egui::Button::new(label).shortcut_text(shortcut(hint))
        };
        if ui.add_enabled(on, b).clicked() {
            acts.push(act);
            ui.close();
        }
    };
    match row {
        Some(f) => {
            let i = f.name.clone();
            pick(
                ui,
                if f.dir { "Open" } else { "Preview" },
                "Enter",
                Act::Open(i.clone()),
                true,
            );
            if side == Side::Phone && !f.dir {
                pick(ui, "Edit…", "F4", Act::Edit(i.clone()), true);
            }
            ui.separator();
            pick(ui, "Copy", "Ctrl+C", Act::Copy, true);
            pick(ui, "Cut", "Ctrl+X", Act::Cut, true);
            pick(
                ui,
                if f.dir { "Paste into folder" } else { "Paste" },
                "Ctrl+V",
                Act::Paste(f.dir.then(|| i.clone())),
                clip,
            );
            pick(
                ui,
                &format!("Copy to {across}"),
                "F5",
                Act::ToOther(false),
                true,
            );
            pick(
                ui,
                &format!("Move to {across}…"),
                "F6",
                Act::ToOther(true),
                true,
            );
            ui.separator();
            pick(ui, "Rename", "F2", Act::Rename, true);
            pick(ui, "Delete…", "Del", Act::Delete, true);
            pick(ui, "New folder", "F7", Act::NewFolder, true);
            if side == Side::Phone {
                pick(ui, "New file…", "Shift+F4", Act::NewFile, true);
            }
            ui.separator();
            pick(
                ui,
                "Properties",
                "Alt+Enter",
                Act::Properties(i.clone()),
                true,
            );
            pick(
                ui,
                "Copy path",
                "Ctrl+Shift+C",
                Act::CopyPath(i.clone()),
                true,
            );
            if f.apk || f.dir {
                ui.separator();
                let label = if f.apk {
                    "Install on Android"
                } else {
                    "Install the APKs in it on Android"
                };
                if several {
                    ui.menu_button(label, |ui| {
                        for t in phones.iter().filter(|t| t.dev.is_some()) {
                            let r = ui
                                .horizontal(|ui| {
                                    ui.label(
                                        RichText::new("●")
                                            .color(crate::theme::phone_colour(t.colour)),
                                    );
                                    ui.button(t.name())
                                })
                                .inner;
                            if r.clicked() {
                                acts.push(Act::Install(Some(t.key.clone()), i.clone()));
                                ui.close();
                            }
                        }
                    });
                } else {
                    pick(ui, label, "Ctrl+I", Act::Install(None, i.clone()), true);
                }
            }
        }
        None => {
            pick(ui, "Paste", "Ctrl+V", Act::Paste(None), clip);
            pick(ui, "New folder", "F7", Act::NewFolder, true);
            if side == Side::Phone {
                pick(ui, "New file…", "Shift+F4", Act::NewFile, true);
            }
            pick(ui, "Select all", "Ctrl+A", Act::SelectAll, true);
            pick(ui, "Refresh", "Ctrl+R", Act::Refresh, true);
        }
    }
}

/// The first of a breadcrumb's parts shown as buttons: all of them where
/// they fit in the row, else the last ones that fit beside a "…" menu that
/// holds the rest (at least the last part is a button).
fn crumbs_shown_from(ui: &Ui, crumbs: &[(String, Dest)]) -> usize {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let pad = ui.spacing().button_padding.x * 2.0 + ui.spacing().item_spacing.x + 1.0;
    let width = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), ui.visuals().text_color())
            .size()
            .x
            + pad
    };
    let widths: Vec<f32> = crumbs.iter().map(|(l, _)| width(l)).collect();
    let avail = ui.available_width();
    if widths.iter().sum::<f32>() <= avail {
        return 0;
    }
    let mut used = width("…") + ui.spacing().button_padding.x * 2.0;
    let mut first = crumbs.len();
    while first > 0 && (first == crumbs.len() || used + widths[first - 1] <= avail) {
        first -= 1;
        used += widths[first];
    }
    first
}

/// A search's result opened: once its folder is listed, it is selected
/// (and scrolled to); gone meanwhile - nothing.
fn select_named<T: Entry>(l: &mut Listing<T>, f: &mut Finder) {
    if let Some(name) = f.select.take()
        && let Some(i) = l.index_of(&name)
    {
        l.click(i, Modifiers::NONE);
        l.reveal_cursor();
    }
}

/// The folder a search runs in, as its pane's listing names its folder
/// (`Listing::dir`: this computer's path as text bytes).
pub(crate) fn search_root(at: &ops::SearchIn) -> Vec<u8> {
    match at {
        ops::SearchIn::Pc(p) => p.as_os_str().to_string_lossy().into_owned().into_bytes(),
        ops::SearchIn::Phone(_, p) => p.clone(),
    }
}
