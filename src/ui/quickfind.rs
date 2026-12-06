//! The quick search's parts every file list shares (0.2.1) - the Files
//! tab's panes (this computer, the phone, another phone) and the Apps
//! tab's "Install APK…" browser use the same ones:
//!
//! - the filter field (Ctrl+F / ⌘F focuses it, Esc empties it and gives
//!   the keyboard back to the list; `*` and `?` are wildcards, plain text
//!   means "contains");
//! - "Search subfolders": the search on a worker ([`crate::search`]),
//!   its progress, count and Cancel, its results in the list (with a
//!   Folder column) and "Back to the folder";
//! - the type-ahead: an unmodified printable key typed with the list
//!   focused jumps to the first name that starts with what was typed
//!   ([`Listing::type_ahead`]), said in the status line and to screen
//!   readers (a polite live region);
//! - Tab completion in a path field.

use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_adb::text::show_bytes;
use egui::{Key, RichText, Ui};

use super::filelist::{self, Entry, Listing};
use super::kit;

/// A list's quick search: the one running, or the results shown.
#[derive(Default)]
pub struct Finder {
    /// The search's number: its events carry it (a late one of an earlier
    /// search never lands).
    pub seq: u64,
    pub running: Option<Running>,
    /// The results shown: how many, whether there were more, a note.
    pub done: Option<Done>,
    /// The pattern searched for (a re-run after a change takes it again).
    pub pattern: Option<String>,
    /// Ctrl+F asked for the filter field's focus.
    pub focus_filter: bool,
    /// A result opened: its name, to select once its folder is listed.
    pub select: Option<Vec<u8>>,
    /// The folder the search runs in (its results' names are paths below
    /// it): they land only on a listing of that folder (review 0.2.1 M2).
    pub root: Vec<u8>,
    /// Results that came before their folder's listing: kept until it
    /// lands (or dropped with the search).
    pub pending: Option<crate::search::FoundItems>,
}

pub struct Running {
    pub since: Instant,
    pub cancel: Cancel,
    pub found: usize,
    pub looked: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Done {
    pub count: usize,
    pub limited: bool,
    pub note: Option<String>,
    pub error: Option<String>,
}

/// What a search's line asks for.
#[derive(Default)]
pub struct BarOut {
    /// Back to the folder (the results closed).
    pub close: bool,
}

/// A new search's number (one counter for the window).
pub fn next_seq() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Finder {
    /// A search starts: its number and its cancel (an earlier one is
    /// cancelled).
    pub fn begin(&mut self, pattern: &str, root: &[u8]) -> (u64, Cancel) {
        self.stop();
        self.root = root.to_vec();
        self.seq = next_seq();
        let cancel = Cancel::new();
        self.running = Some(Running {
            since: Instant::now(),
            cancel: cancel.clone(),
            found: 0,
            looked: 0,
        });
        self.pattern = Some(pattern.to_owned());
        // (the last one's count no longer stands)
        self.done = None;
        (self.seq, cancel)
    }

    /// The search running cancelled (its events no longer land).
    pub fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            r.cancel.cancel();
        }
        self.seq = 0;
        self.pending = None;
    }

    /// Results for the list whose folder is `dir`: Some when they may land
    /// there now - the folder searched is the one listed - else kept until
    /// it is ([`Finder::take_pending`]).
    pub fn arrive(
        &mut self,
        dir: &[u8],
        items: crate::search::FoundItems,
    ) -> Option<crate::search::FoundItems> {
        if dir == self.root.as_slice() {
            Some(items)
        } else {
            self.pending = Some(items);
            None
        }
    }

    /// Results kept for the folder now listed (`dir`), when it is theirs.
    pub fn take_pending(&mut self, dir: &[u8]) -> Option<crate::search::FoundItems> {
        if dir == self.root.as_slice() {
            self.pending.take()
        } else {
            None
        }
    }

    /// Nothing searched any more: the folder is shown again.
    pub fn reset(&mut self) {
        self.stop();
        self.done = None;
        self.pattern = None;
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// A progress event: true when it is this search's.
    pub fn progress(&mut self, seq: u64, found: usize, looked: usize) -> bool {
        match &mut self.running {
            Some(r) if self.seq == seq && seq != 0 => {
                r.found = found;
                r.looked = looked;
                true
            }
            _ => false,
        }
    }

    /// The results came: true when they are this search's (the caller
    /// puts them in its list).
    pub fn finished(
        &mut self,
        seq: u64,
        result: &Result<crate::search::SearchHits, String>,
    ) -> bool {
        if seq == 0 || self.seq != seq || self.running.is_none() {
            return false;
        }
        self.running = None;
        self.done = Some(match result {
            Ok(h) => Done {
                count: h.count,
                limited: h.limited,
                note: h.note.clone(),
                error: None,
            },
            Err(e) => Done {
                error: Some(e.clone()),
                ..Done::default()
            },
        });
        true
    }
}

/// The filter field: `id` its own, `width` its width. Ctrl+F (the
/// finder's `focus_filter`) focuses it; Esc there empties it and gives
/// the keyboard back to the list. True when Enter was pressed in it.
pub fn filter_field(
    ui: &mut Ui,
    filter: &mut String,
    finder: &mut Finder,
    id: &str,
    width: f32,
    apks: bool,
) -> bool {
    let l = ui.label("Filter:");
    let r = ui
        .add(
            egui::TextEdit::singleline(filter)
                .id_salt(("filter", id))
                .hint_text(if apks { "name, *.apk" } else { "name, *.jpg" })
                .desired_width(width),
        )
        .labelled_by(l.id)
        .on_hover_text(super::files::shortcut(
            "Show only names with this in them; * and ? are wildcards (*.jpg). Ctrl+F: here; Esc: empty it. Search subfolders looks below this folder.",
        ));
    if std::mem::take(&mut finder.focus_filter) {
        r.request_focus();
    }
    let gone = r.lost_focus();
    if gone && ui.input(|i| i.key_pressed(Key::Escape)) {
        filter.clear();
    }
    gone && ui.input(|i| i.key_pressed(Key::Enter))
}

/// "Search subfolders" (`apks`: "Find APKs in subfolders"); `icon`: the
/// icon alone (the Files tab's narrow panes), its name for screen readers.
/// True when clicked.
pub fn search_button(ui: &mut Ui, can: bool, icon: bool, apks: bool) -> bool {
    let label = if apks {
        "Find APKs in subfolders"
    } else {
        "Search subfolders"
    };
    let hint = if apks {
        "Find .apk, .apks and .xapk files in this folder and the folders below it (the filter narrows them)"
    } else {
        "Find names that match the filter in this folder and the folders below it (or Enter in the filter)"
    };
    let r = if icon {
        kit::icon_button_hint(ui, can, kit::Icon::Search, label, hint)
    } else {
        kit::icon_text_button_enabled(ui, can, kit::Icon::Search, label).on_hover_text(hint)
    };
    r.on_disabled_hover_text("Type a name or a pattern in the filter first")
        .clicked()
}

/// A search's line: while it runs, a spinner, how many it found and
/// Cancel; with its results shown, their count ("limit reached" when
/// there were more), a note, and "Back to the folder".
pub fn search_status(ui: &mut Ui, finder: &mut Finder, shown: bool) -> BarOut {
    let mut out = BarOut::default();
    let pal = crate::theme::palette(ui.ctx());
    if let Some(r) = &finder.running {
        if crate::theme::reduce_motion(ui.ctx()) {
            kit::icon(ui, kit::Icon::Clock, pal.cool);
        } else {
            ui.add(egui::Spinner::new().size(14.0).color(pal.cool));
        }
        ui.label(kit::secondary(ui, format!("Searching… {} found", r.found)))
            .on_hover_text(format!(
                "{} looked at so far, {} s",
                r.looked,
                r.since.elapsed().as_secs()
            ));
        if ui
            .button("Cancel")
            .on_hover_text("Stop the search (Esc)")
            .clicked()
        {
            finder.stop();
            if !shown {
                finder.done = None;
            }
        }
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    } else if let Some(d) = &finder.done {
        let t = match &d.error {
            Some(e) => format!("Search failed: {e}"),
            None if d.limited => format!("{} results (limit reached)", d.count),
            None if d.count == 1 => "1 result".to_owned(),
            None => format!("{} results", d.count),
        };
        let colour = if d.error.is_some() {
            pal.bad
        } else {
            pal.ink_2
        };
        let r = ui.label(RichText::new(t).color(colour));
        if let Some(n) = &d.note {
            r.on_hover_text(n);
        }
    }
    if shown
        && ui
            .button("Back to the folder")
            .on_hover_text("Close the results (Esc, Backspace)")
            .clicked()
    {
        out.close = true;
    }
    if !shown && finder.running.is_none() && finder.done.as_ref().is_some_and(|d| d.error.is_some())
    {
        let r = ui.small_button("×");
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Dismiss"));
        if r.on_hover_text("Dismiss").clicked() {
            finder.done = None;
        }
    }
    out
}

/// The type-ahead's keys for a list with the keyboard: the text typed
/// this frame without Ctrl, ⌘ or Alt (those combinations are shortcuts).
/// Some(true): moved to a name, Some(false): no name starts so.
pub fn type_ahead<T: Entry>(ui: &Ui, l: &mut Listing<T>) -> Option<bool> {
    let (text, now) = ui.input(|i| {
        let mut t = String::new();
        for e in &i.events {
            if let egui::Event::Text(s) = e
                && !(i.modifiers.ctrl
                    || i.modifiers.command
                    || i.modifiers.alt
                    || i.modifiers.mac_cmd)
            {
                t.push_str(s);
            }
        }
        (t, i.time)
    });
    if text.is_empty() {
        return None;
    }
    let r = l.type_ahead(&text, now);
    if r.is_some() {
        // (the note in the status line goes after the pause)
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(filelist::TYPE_AHEAD_PAUSE + 0.6));
    }
    r
}

/// The type-ahead's note in a status line - the letters typed, or that no
/// name starts so - and, to screen readers, the entry it moved to (a
/// polite live region).
pub fn typed_note<T: Entry>(ui: &mut Ui, l: &Listing<T>) {
    let now = ui.input(|i| i.time);
    let pal = crate::theme::palette(ui.ctx());
    // (the live region is always there, empty between jumps: a screen
    // reader hears a change of it, not always a region that appears)
    let (text, miss) = match l.typed(now) {
        None => (String::new(), false),
        Some((typed, true)) => (format!("No name starts with \"{typed}\""), true),
        Some((typed, false)) => {
            let name = l
                .cursor
                .and_then(|c| l.items.get(c))
                .map(|e| show_bytes(filelist::base_of(e.name_bytes()), 120))
                .unwrap_or_default();
            (format!("\"{typed}\": {name}"), false)
        }
    };
    let r = ui.label(
        RichText::new(text)
            .small()
            .color(if miss { pal.warn } else { pal.ink_2 }),
    );
    ui.ctx().accesskit_node_builder(r.id, |n| {
        n.set_live(egui::accesskit::Live::Polite);
    });
}

/// What Tab in a path field does.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Completion {
    /// The field's new text.
    pub text: Option<String>,
    /// The folder to list (the one completed, or the one typed).
    pub go: Option<String>,
}

/// Tab in a path field: the last part of `text` completed from the
/// folders of the listing shown (`listed`: its folder as text), when
/// `text`'s folder is that one - one folder: its name and a separator
/// (and it is listed, for the next Tab); several: what they share.
/// `text`'s folder another one: that one is listed (Tab again then).
pub fn complete<T: Entry>(text: &str, listed: &str, l: &Listing<T>, pc: bool) -> Completion {
    let seps: &[char] = if pc && cfg!(windows) {
        &['/', '\\']
    } else {
        &['/']
    };
    let sep = if pc { std::path::MAIN_SEPARATOR } else { '/' };
    let Some(cut) = text.rfind(seps) else {
        return Completion::default();
    };
    let (dir, part) = (&text[..=cut], &text[cut + 1..]);
    let trim = |s: &str| {
        let t = s.trim_end_matches(seps);
        if t.is_empty() {
            s[..1].to_owned()
        } else {
            t.to_owned()
        }
    };
    let same = if pc && (cfg!(windows) || cfg!(target_os = "macos")) {
        trim(dir).to_lowercase() == trim(listed).to_lowercase()
    } else {
        trim(dir) == trim(listed)
    };
    if !same {
        return Completion {
            text: None,
            go: Some(dir.to_owned()),
        };
    }
    let want = crate::namepattern::fold_text(part);
    let names: Vec<String> = l
        .items
        .iter()
        .filter(|e| e.is_dir() && (l.show_hidden || !filelist::hidden(e.name_bytes())))
        .map(|e| String::from_utf8_lossy(e.name_bytes()).into_owned())
        .filter(|n| crate::namepattern::starts_with_whole(&crate::namepattern::fold_text(n), &want))
        .collect();
    match names.as_slice() {
        [] => Completion::default(),
        [one] => {
            let t = format!("{dir}{one}{sep}");
            Completion {
                text: Some(t.clone()),
                go: Some(t),
            }
        }
        many => {
            // (what they share, as the first one writes it)
            let first: Vec<char> = many[0].chars().collect();
            let mut n = first.len();
            for m in &many[1..] {
                let common = first
                    .iter()
                    .zip(m.chars())
                    .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
                    .count();
                n = n.min(common);
            }
            let shared: String = first[..n].iter().collect();
            if shared.chars().count() > part.chars().count() {
                Completion {
                    text: Some(format!("{dir}{shared}")),
                    go: None,
                }
            } else {
                Completion::default()
            }
        }
    }
}

/// A path field with Tab completion ([`complete`]): `listed` the folder
/// the listing shows, as text. Some(folder) when Enter was pressed (go
/// there) or Tab completed a folder (list it).
#[allow(clippy::too_many_arguments)]
pub fn path_field<T: Entry>(
    ui: &mut Ui,
    text: &mut String,
    listed: &str,
    l: &Listing<T>,
    pc: bool,
    id: &str,
    width: f32,
    hint: &str,
    label: Option<egui::Id>,
) -> Option<String> {
    let te_id = ui.make_persistent_id(("path-field", id));
    let focused = ui.memory(|m| m.has_focus(te_id));
    let tab = focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
    // (Shift+Tab gives the keyboard back, as everywhere)
    let mut leave = focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::Tab));
    let mut go = None;
    if tab {
        let c = complete(text, listed, l, pc);
        // (nothing to complete: Tab leaves the field, as everywhere -
        // the keyboard is never kept in it: review 0.2.1 I1)
        if c == Completion::default() {
            leave = true;
        }
        if let Some(t) = c.text {
            *text = t;
            // (the cursor at the end of what was completed)
            if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), te_id) {
                let end = egui::text::CCursor::new(text.chars().count());
                st.cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(end)));
                st.store(ui.ctx(), te_id);
            }
        }
        go = c.go;
    }
    let mut r = ui.add(
        egui::TextEdit::singleline(text)
            .id(te_id)
            .lock_focus(true)
            .desired_width(width),
    );
    if let Some(l) = label {
        r = r.labelled_by(l);
    }
    let r = r.on_hover_text(hint);
    if leave {
        r.surrender_focus();
    }
    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        go = Some(text.clone());
    }
    go
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::LocalEntry;

    fn listing(names: &[(&str, bool)]) -> Listing<LocalEntry> {
        let mut l = Listing::default();
        l.set_items(
            names
                .iter()
                .map(|(n, d)| LocalEntry {
                    name: (*n).into(),
                    path: std::path::PathBuf::from("/x").join(n),
                    is_dir: *d,
                    size: 0,
                    modified: None,
                    mode: None,
                    link: false,
                })
                .collect(),
        );
        l
    }

    #[test]
    fn tab_completes_a_folder_of_the_listing() {
        let l = listing(&[
            ("Documents", true),
            ("Downloads", true),
            ("Desktop", true),
            ("download.txt", false),
            (".dotfolder", true),
            ("Music", true),
            ("Musik", true),
        ]);
        let pc = false;
        // one: completed with a separator, and listed
        let c = complete("/x/Des", "/x", &l, pc);
        assert_eq!(c.text.as_deref(), Some("/x/Desktop/"));
        assert_eq!(c.go.as_deref(), Some("/x/Desktop/"));
        // several: what they share (no case)
        let c = complete("/x/m", "/x", &l, pc);
        assert_eq!(c.text.as_deref(), Some("/x/Musi"));
        assert_eq!(c.go, None);
        assert_eq!(complete("/x/Musi", "/x", &l, pc), Completion::default());
        let c = complete("/x/dow", "/x", &l, pc);
        assert_eq!(c.text.as_deref(), Some("/x/Downloads/"));
        // a file is no folder; hidden ones only when shown
        assert_eq!(complete("/x/.d", "/x", &l, pc), Completion::default());
        // another folder: listed first
        let c = complete("/y/Do", "/x", &l, pc);
        assert_eq!(c.go.as_deref(), Some("/y/"));
    }
}
