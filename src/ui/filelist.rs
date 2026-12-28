//! A folder's listing as a table: columns that sort (name, size, date,
//! type), hidden files shown or not, a filter, a selection by mouse
//! (click, Ctrl-click, Shift-click) and keyboard, and rows that take a
//! drop. The Files tab's two panes and the Apps tab's APK browser use it.
//!
//! The view (the rows' order after the filter and the sort) is made again
//! only when the listing, the sort or the filter changed - never per frame
//! (a folder of 20,000 entries stays fast); the worker sends a listing in
//! the default order already (`ops::name_order`), so that one costs a pass.
//!
//! 0.2.1: the filter takes wildcards (`*`, `?`; plain text: "contains",
//! [`crate::namepattern`]); typing a name's first letters jumps to it
//! ([`Listing::type_ahead`]); and a listing can show a quick search's
//! results ([`Prepared::found`]) in place of the folder - each entry's
//! name is then its path below the folder searched, so every action that
//! joins the folder and a name reaches the file - with a Folder column,
//! the folder's own listing kept aside until the results are closed.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use buddy_adb::text::show_bytes;
use buddy_device::files::RemoteEntry;
use buddy_device::info::human_bytes;
use egui::{Align2, Modifiers, Rect, Sense, Ui, vec2};

use crate::ops::LocalEntry;

/// What a table shows of an entry.
pub trait Entry {
    /// The name as bytes (sorting, the filter, hidden files).
    fn name_bytes(&self) -> &[u8];
    /// The name as shown (cleaned).
    fn shown(&self) -> String;
    fn is_dir(&self) -> bool;
    fn size(&self) -> u64;
    /// Seconds since 1970 (0: not known).
    fn mtime(&self) -> i64;
    fn is_link(&self) -> bool;
}

impl Entry for LocalEntry {
    fn name_bytes(&self) -> &[u8] {
        self.name.as_bytes()
    }
    fn shown(&self) -> String {
        self.name.clone()
    }
    fn is_dir(&self) -> bool {
        self.is_dir
    }
    fn size(&self) -> u64 {
        self.size
    }
    fn mtime(&self) -> i64 {
        self.modified.map(buddy_device::transfer::secs).unwrap_or(0)
    }
    fn is_link(&self) -> bool {
        self.link
    }
}

impl Entry for RemoteEntry {
    fn name_bytes(&self) -> &[u8] {
        &self.name
    }
    fn shown(&self) -> String {
        show_bytes(&self.name, 300)
    }
    fn is_dir(&self) -> bool {
        RemoteEntry::is_dir(self)
    }
    fn size(&self) -> u64 {
        self.stat.size
    }
    fn mtime(&self) -> i64 {
        self.stat.mtime
    }
    fn is_link(&self) -> bool {
        self.stat.is_symlink()
    }
}

/// A file's type as the Type column shows it: its extension, lower case.
pub fn kind_of(name: &[u8], dir: bool) -> String {
    if dir {
        return "folder".into();
    }
    // (a search's entry is a path below its folder: its last part)
    let name = base_of(name);
    match name.iter().rposition(|&c| c == b'.') {
        Some(i) if i > 0 && i + 1 < name.len() && name.len() - i <= 12 => {
            String::from_utf8_lossy(&name[i + 1..]).to_lowercase()
        }
        _ => String::new(),
    }
}

/// Whether a name is an APK's.
pub fn is_apk(name: &[u8]) -> bool {
    let name = base_of(name);
    name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(b".apk")
}

/// Whether a name is an app's package: an APK, or a bundle of split APKs
/// (`.apks`, `.xapk` - found by the APK search, not installed as such).
pub fn is_package_file(name: &[u8]) -> bool {
    let name = base_of(name);
    let ends = |ext: &[u8]| {
        name.len() > ext.len() && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
    };
    ends(b".apk") || ends(b".apks") || ends(b".xapk")
}

/// A name's last part (a search's entry is a path below its folder; a
/// folder's entry has no `/`).
pub fn base_of(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&c| c == b'/') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// A hidden name: a dot first (a search's entry: in any of its parts).
pub fn hidden(name: &[u8]) -> bool {
    name.split(|&c| c == b'/').any(|p| p.starts_with(b"."))
}

/// A search entry's folder below the one searched (empty: that one).
pub fn folder_of(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&c| c == b'/') {
        Some(i) => &name[..i],
        None => &[],
    }
}

/// How long the type-ahead waits for the next letter of a name (seconds):
/// after that, a letter starts a new one.
pub const TYPE_AHEAD_PAUSE: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Size,
    Date,
    Type,
}

pub struct Listing<T> {
    /// The entries - a search's results while [`Listing::is_found`].
    pub items: Vec<T>,
    /// The folder `items` are from (the phone's path; on this computer the
    /// path's bytes): every path a row's action takes is made from this,
    /// never from the path bar - which changes at once when another folder
    /// is asked for (012-robustness M1).
    pub dir: Vec<u8>,
    pub loading_since: Option<Instant>,
    pub error: Option<String>,
    /// Selected entries (indices into `items`).
    pub selected: BTreeSet<usize>,
    /// The row a Shift-click or Shift-arrow extends from.
    pub anchor: Option<usize>,
    /// The keyboard's row.
    pub cursor: Option<usize>,
    pub sort: SortBy,
    pub desc: bool,
    pub filter: String,
    pub show_hidden: bool,
    /// A ".." row above the entries (the pane sets it each frame: the
    /// setting on, and the folder has a parent). It is no entry: never
    /// selected, sorted or filtered, never an action's source or target -
    /// a double click or Enter on it goes up.
    pub up: bool,
    /// The keyboard's row is the ".." row (then `cursor` is None).
    pub up_cursor: bool,
    /// Made once per listing (see [`Prepared`]): the folded names and
    /// the rows in each sort's order.
    keys: Vec<String>,
    orders: [Vec<u32>; 4],
    dirs: usize,
    view: Vec<usize>,
    view_key: Option<(u64, SortBy, bool, String, bool)>,
    generation: u64,
    /// The rows seen the last frame (positions in the view).
    seen: Range<usize>,
    /// Scroll so the cursor is seen (the keyboard moved it).
    scroll_to_cursor: bool,
    /// A search's results are shown: the folder's own listing, kept here.
    shelf: Option<Box<Shelf<T>>>,
    /// The type-ahead: the letters typed, when the last came (egui's time),
    /// and whether they name no entry.
    typed: String,
    typed_at: f64,
    typed_miss: bool,
}

/// A folder's listing kept aside while a search's results are shown.
struct Shelf<T> {
    items: Vec<T>,
    keys: Vec<String>,
    orders: [Vec<u32>; 4],
    dirs: usize,
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    cursor: Option<usize>,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            items: Vec::new(),
            dir: Vec::new(),
            loading_since: None,
            error: None,
            selected: BTreeSet::new(),
            anchor: None,
            cursor: None,
            sort: SortBy::Name,
            desc: false,
            filter: String::new(),
            show_hidden: false,
            up: false,
            up_cursor: false,
            keys: Vec::new(),
            orders: Default::default(),
            dirs: 0,
            view: Vec::new(),
            view_key: None,
            generation: 0,
            seen: 0..0,
            scroll_to_cursor: false,
            shelf: None,
            typed: String::new(),
            typed_at: f64::NEG_INFINITY,
            typed_miss: false,
        }
    }
}

/// `a` before `b` by `sort` (folders first always).
fn order<T: Entry>(a: &T, b: &T, sort: SortBy) -> std::cmp::Ordering {
    let name = || crate::ops::name_cmp(a.name_bytes(), b.name_bytes());
    b.is_dir().cmp(&a.is_dir()).then_with(|| match sort {
        SortBy::Name => name(),
        SortBy::Size => a.size().cmp(&b.size()).then_with(name),
        SortBy::Date => a.mtime().cmp(&b.mtime()).then_with(name),
        SortBy::Type => kind_of(a.name_bytes(), a.is_dir())
            .cmp(&kind_of(b.name_bytes(), b.is_dir()))
            .then_with(name),
    })
}

/// A listing with what its view needs made once - on the worker that
/// listed it, never per click or keystroke on the GUI thread: the
/// folded names (the filter and the type-ahead: [`crate::namepattern`])
/// and the rows in each sort's order (012-ui M1: a Type sort of 100,000
/// entries took 0.85 s a click).
pub struct Prepared<T> {
    pub items: Vec<T>,
    keys: Vec<String>,
    orders: [Vec<u32>; 4],
    dirs: usize,
    /// A search's results (names are paths below the folder searched).
    found: bool,
}

impl<T> std::fmt::Debug for Prepared<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Prepared({} entries)", self.items.len())
    }
}

impl<T: Entry> Prepared<T> {
    // gui-worker: the sorts (ops::list_local / list_remote's workers)
    pub fn new(items: Vec<T>) -> Prepared<T> {
        Self::make(items, false)
    }

    /// A search's results: each name a path below the folder searched. The
    /// Name sort, the filter and the type-ahead take its last part; the
    /// Type sort is by folder.
    // gui-worker: the sorts (the search's worker)
    pub fn found(items: Vec<T>) -> Prepared<T> {
        Self::make(items, true)
    }

    // gui-worker: the sorts (the listing's or the search's worker)
    fn make(items: Vec<T>, found: bool) -> Prepared<T> {
        let keys: Vec<String> = items
            .iter()
            .map(|e| crate::namepattern::fold_name(base_of(e.name_bytes())))
            .collect();
        // (the Type column: the extension - a search's: the folder)
        let kinds: Vec<Vec<u8>> = items
            .iter()
            .map(|e| {
                if found {
                    folder_of(e.name_bytes()).to_vec()
                } else {
                    kind_of(e.name_bytes(), e.is_dir()).into_bytes()
                }
            })
            .collect();
        let dirs = items.iter().filter(|e| e.is_dir()).count();
        let mut orders: [Vec<u32>; 4] = Default::default();
        for (k, sort) in [SortBy::Name, SortBy::Size, SortBy::Date, SortBy::Type]
            .into_iter()
            .enumerate()
        {
            let mut v: Vec<u32> = (0..items.len() as u32).collect();
            v.sort_by(|&a, &b| {
                let (x, y) = (&items[a as usize], &items[b as usize]);
                // (by the last part, then the whole: a stable order)
                let name = || {
                    crate::ops::name_cmp(base_of(x.name_bytes()), base_of(y.name_bytes()))
                        .then_with(|| x.name_bytes().cmp(y.name_bytes()))
                };
                let first = y.is_dir().cmp(&x.is_dir());
                match sort {
                    SortBy::Type if found => first
                        .then_with(|| crate::ops::name_cmp(&kinds[a as usize], &kinds[b as usize]))
                        .then_with(name),
                    SortBy::Type => first
                        .then_with(|| kinds[a as usize].cmp(&kinds[b as usize]))
                        .then_with(name),
                    SortBy::Name if found => first.then_with(name),
                    _ => order(x, y, sort),
                }
            });
            orders[k] = v;
        }
        Prepared {
            items,
            keys,
            orders,
            dirs,
            found,
        }
    }
}

impl<T: Entry> Listing<T> {
    /// A new listing (the selection starts empty).
    pub fn set_items(&mut self, items: Vec<T>) {
        self.set_prepared(Prepared::new(items));
    }

    /// A new listing made ready on a worker (the selection starts empty).
    /// A folder's listing while a search's results are shown is kept aside
    /// for when they are closed; a search's results put the folder's
    /// listing aside.
    pub fn set_prepared(&mut self, p: Prepared<T>) {
        if !p.found
            && let Some(s) = &mut self.shelf
        {
            s.items = p.items;
            s.keys = p.keys;
            s.orders = p.orders;
            s.dirs = p.dirs;
            s.selected.clear();
            s.anchor = None;
            s.cursor = None;
            return;
        }
        if p.found && self.shelf.is_none() {
            self.shelf = Some(Box::new(Shelf {
                items: std::mem::take(&mut self.items),
                keys: std::mem::take(&mut self.keys),
                orders: std::mem::take(&mut self.orders),
                dirs: self.dirs,
                selected: std::mem::take(&mut self.selected),
                anchor: self.anchor,
                cursor: self.cursor,
            }));
        }
        self.items = p.items;
        self.keys = p.keys;
        self.orders = p.orders;
        self.dirs = p.dirs;
        self.generation += 1;
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
        self.up_cursor = false;
        self.typed.clear();
    }

    /// A search's results are shown (in place of the folder's entries).
    pub fn is_found(&self) -> bool {
        self.shelf.is_some()
    }

    /// The search's results closed: the folder's listing back, with what
    /// was selected in it. False when none were shown.
    pub fn end_found(&mut self) -> bool {
        let Some(s) = self.shelf.take() else {
            return false;
        };
        let s = *s;
        self.items = s.items;
        self.keys = s.keys;
        self.orders = s.orders;
        self.dirs = s.dirs;
        self.generation += 1;
        self.selected = s.selected;
        self.anchor = s.anchor;
        self.cursor = s.cursor;
        self.up_cursor = false;
        self.scroll_to_cursor = self.cursor.is_some();
        self.typed.clear();
        true
    }

    /// Another folder is asked for: until its listing comes, nothing is
    /// selected - no action names a row of the old folder under the new
    /// path (012-robustness M1). The old rows stay shown (no blank flash).
    pub fn going(&mut self) {
        // (a search's results are of the folder left)
        self.end_found();
        self.typed.clear();
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
        self.up_cursor = false;
    }

    /// The listing failed: no rows of another folder stay under its path.
    pub fn failed(&mut self, dir: Vec<u8>, e: String) {
        self.set_items(Vec::new());
        self.dir = dir;
        self.error = Some(e);
    }

    /// The same folder listed again: the selection, the anchor and the
    /// cursor kept by name (one pass over the new listing).
    pub fn refresh_items(&mut self, items: Vec<T>) {
        self.refresh_prepared(Prepared::new(items));
    }

    /// As [`Listing::refresh_items`], made ready on a worker (a folder's
    /// listing while a search's results are shown: kept aside).
    pub fn refresh_prepared(&mut self, p: Prepared<T>) {
        if p.found != self.is_found() {
            return self.set_prepared(p);
        }
        let name = |l: &Self, i: Option<usize>| {
            i.and_then(|i| l.items.get(i))
                .map(|e| e.name_bytes().to_vec())
        };
        let picked: std::collections::HashSet<Vec<u8>> = self
            .selected
            .iter()
            .filter_map(|&i| self.items.get(i))
            .map(|e| e.name_bytes().to_vec())
            .collect();
        let (anchor, cursor) = (name(self, self.anchor), name(self, self.cursor));
        let up_cursor = self.up_cursor;
        self.set_prepared(p);
        self.up_cursor = up_cursor;
        if picked.is_empty() && anchor.is_none() && cursor.is_none() {
            return;
        }
        for (i, e) in self.items.iter().enumerate() {
            let n = e.name_bytes();
            if picked.contains(n) {
                self.selected.insert(i);
            }
            if anchor.as_deref() == Some(n) {
                self.anchor = Some(i);
            }
            if cursor.as_deref() == Some(n) {
                self.cursor = Some(i);
            }
        }
    }

    /// The entry named `name` now (a right click's menu keeps the name, not
    /// the row: a listing that came meanwhile moved the rows - 012-robustness
    /// L6); None when it is gone.
    pub fn index_of(&self, name: &[u8]) -> Option<usize> {
        self.items.iter().position(|e| e.name_bytes() == name)
    }

    /// The rows shown, in order (indices into `items`): one pass over the
    /// order made for this sort, never a sort here.
    pub fn view(&mut self) -> &[usize] {
        let key = (
            self.generation,
            self.sort,
            self.desc,
            self.filter.clone(),
            self.show_hidden,
        );
        if self.view_key.as_ref() != Some(&key) {
            let needle = crate::namepattern::NamePattern::new(&self.filter);
            let found = self.shelf.is_some();
            let k = match self.sort {
                SortBy::Name => 0,
                SortBy::Size => 1,
                SortBy::Date => 2,
                SortBy::Type => 3,
            };
            let base = &self.orders[k];
            let keep = |i: usize| {
                (self.show_hidden || {
                    // (a search's entry: a dot first in any part; a
                    // folder's: its name - one byte, 100,000 times a key)
                    let n = self.items[i].name_bytes();
                    !if found {
                        hidden(n)
                    } else {
                        n.starts_with(b".")
                    }
                }) && needle.matches_key(&self.keys[i])
            };
            let v: Vec<usize> = if self.desc {
                // (descending: folders stay first, each group turned round)
                let (folders, files) = base.split_at(self.dirs.min(base.len()));
                folders
                    .iter()
                    .rev()
                    .chain(files.iter().rev())
                    .map(|&i| i as usize)
                    .filter(|&i| keep(i))
                    .collect()
            } else {
                base.iter()
                    .map(|&i| i as usize)
                    .filter(|&i| keep(i))
                    .collect()
            };
            // (what the filter hides is no longer selected)
            if !self.selected.is_empty() && v.len() != self.items.len() {
                let shown: BTreeSet<usize> = v.iter().copied().collect();
                self.selected.retain(|i| shown.contains(i));
            }
            self.view = v;
            self.view_key = Some(key);
        }
        &self.view
    }

    fn pos_of(&mut self, item: usize) -> Option<usize> {
        self.view().iter().position(|&i| i == item)
    }

    /// A click on a row: this one; Ctrl/Cmd: toggled; Shift: a range.
    pub fn click(&mut self, item: usize, m: Modifiers) {
        if m.shift
            && let Some(a) = self.anchor
            && let (Some(pa), Some(pi)) = (self.pos_of(a), self.pos_of(item))
        {
            let (lo, hi) = if pa <= pi { (pa, pi) } else { (pi, pa) };
            let range: Vec<usize> = self.view()[lo..=hi].to_vec();
            if !m.command {
                self.selected.clear();
            }
            self.selected.extend(range);
        } else if m.command {
            if !self.selected.remove(&item) {
                self.selected.insert(item);
            }
            self.anchor = Some(item);
        } else {
            self.selected = [item].into();
            self.anchor = Some(item);
        }
        self.cursor = Some(item);
        self.up_cursor = false;
    }

    /// The ".." row clicked, or the keyboard on it: the cursor there and
    /// nothing selected (it is no entry - no action takes it).
    pub fn cursor_up(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
        self.up_cursor = true;
    }

    pub fn select_all(&mut self) {
        let all: Vec<usize> = self.view().to_vec();
        self.selected = all.into_iter().collect();
    }

    /// The keyboard: the cursor `delta` rows on (Shift: the selection
    /// grows from the anchor). [`HOME`] and [`END`] go to the first and
    /// the last row; with the ".." row shown the first is that one, and
    /// the cursor on it selects nothing.
    pub fn step(&mut self, delta: isize, shift: bool) {
        let n = self.view().len();
        // (the rows as the keyboard walks them: ".." first when shown)
        let top = usize::from(self.up);
        let rows = n + top;
        if rows == 0 {
            return;
        }
        let here = if self.up && self.up_cursor {
            Some(0)
        } else {
            self.cursor.and_then(|c| self.pos_of(c)).map(|p| p + top)
        };
        let last = rows as isize - 1;
        let to = if delta <= HOME {
            0
        } else if delta >= END {
            rows - 1
        } else {
            match here {
                None if delta < 0 => rows - 1,
                // (down from nowhere: the first entry, past "..")
                None => top.min(rows - 1),
                Some(p) => (p as isize + delta).clamp(0, last) as usize,
            }
        };
        self.scroll_to_cursor = true;
        if top == 1 && to == 0 {
            if shift {
                // (a range never takes "..": the cursor goes there only)
                self.cursor = None;
                self.up_cursor = true;
            } else {
                self.cursor_up();
            }
            return;
        }
        let item = self.view()[to - top];
        if shift {
            if self.anchor.is_none() {
                self.anchor = here.map(|p| self.view[p]).or(Some(item));
            }
            self.click(item, Modifiers::SHIFT);
        } else {
            self.click(item, Modifiers::NONE);
        }
    }

    /// The type-ahead: `text` typed (unmodified printable keys) at egui's
    /// time `now`. Within [`TYPE_AHEAD_PAUSE`] of the last letter it
    /// extends the prefix ("a", "b": the first entry from the cursor on
    /// whose name starts with "ab"); one letter again and again cycles
    /// through the entries that start with it (as Explorer and the
    /// Finder do); after the pause a letter starts anew. Names compare
    /// folded ([`crate::namepattern`]: `Ä` is `ä`, accents count), in the
    /// view's order (the sort, the filter, hidden files), never the ".."
    /// row. Some(true): the cursor and the selection moved to the entry;
    /// Some(false): no name starts so - nothing moved; None: nothing to
    /// type (spaces first, control characters).
    pub fn type_ahead(&mut self, text: &str, now: f64) -> Option<bool> {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if now - self.typed_at > TYPE_AHEAD_PAUSE {
            self.typed.clear();
            self.typed_miss = false;
        }
        let text = if self.typed.is_empty() {
            text.trim_start()
        } else {
            &text
        };
        if text.is_empty() {
            return None;
        }
        self.typed.push_str(text);
        self.typed_at = now;
        // (cap: a key held down types on and on)
        if self.typed.chars().count() > 64 {
            let cut: String = self.typed.chars().take(64).collect();
            self.typed = cut;
        }
        let first = self.typed.chars().next()?;
        let one = crate::namepattern::fold_text(first.encode_utf8(&mut [0; 4]));
        let same = self
            .typed
            .chars()
            .all(|c| crate::namepattern::fold_text(c.encode_utf8(&mut [0; 4])) == one);
        // (one letter, once or again and again: the next entry with it;
        // more: the first from the cursor on, the cursor's own included)
        let (needle, from_next) = if same {
            (one, true)
        } else {
            (crate::namepattern::fold_text(&self.typed), false)
        };
        let here = if self.up_cursor {
            None
        } else {
            self.cursor.and_then(|c| self.pos_of(c))
        };
        self.view();
        let (view, keys) = (&self.view, &self.keys);
        let n = view.len();
        let start = match here {
            Some(p) if from_next => p + 1,
            Some(p) => p,
            None => 0,
        };
        let hit = (0..n)
            .map(|k| view[(start + k) % n])
            .find(|&i| crate::namepattern::starts_with_whole(&keys[i], &needle));
        match hit {
            Some(i) => {
                self.typed_miss = false;
                self.click(i, Modifiers::NONE);
                self.scroll_to_cursor = true;
                Some(true)
            }
            None => {
                self.typed_miss = true;
                Some(false)
            }
        }
    }

    /// What the type-ahead has typed, while it is fresh (for the status
    /// line): the letters, and whether they name no entry.
    pub fn typed(&self, now: f64) -> Option<(&str, bool)> {
        (!self.typed.is_empty() && now - self.typed_at <= TYPE_AHEAD_PAUSE + 0.5)
            .then_some((self.typed.as_str(), self.typed_miss))
    }

    /// The type-ahead's letters forgotten (Esc, another folder).
    pub fn forget_typed(&mut self) {
        self.typed.clear();
        self.typed_miss = false;
    }

    /// The keyboard's row is scrolled to on the next frame.
    pub fn reveal_cursor(&mut self) {
        self.scroll_to_cursor = true;
    }

    /// How many rows a page is (the last frame's).
    pub fn page(&self) -> isize {
        (self.seen.len() as isize - 1).max(1)
    }

    /// The selected entries, in the view's order.
    pub fn selection(&mut self) -> Vec<usize> {
        let sel = self.selected.clone();
        self.view()
            .iter()
            .copied()
            .filter(|i| sel.contains(i))
            .collect()
    }

    /// (shown, all, selected, the selected files' bytes)
    pub fn stats(&mut self) -> (usize, usize, usize, u64) {
        let shown = self.view().len();
        let bytes = self
            .selected
            .iter()
            .filter_map(|&i| self.items.get(i))
            .filter(|e| !e.is_dir())
            .map(Entry::size)
            .sum();
        (shown, self.items.len(), self.selected.len(), bytes)
    }
}

/// [`Listing::step`]'s first row (Home) ...
pub const HOME: isize = -(isize::MAX / 4);
/// ... and its last (End).
pub const END: isize = isize::MAX / 4;

/// A date as the Date column shows it (UTC): `2026-11-29 16:35`.
pub fn when(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // (Howard Hinnant's days-to-civil)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// Permission bits as `rwxr-x---` (with the octal after).
pub fn perms(mode: u32) -> String {
    let mut s = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    format!("{s} ({:o})", mode & 0o7777)
}

/// What a table reports of a frame.
pub struct TableOut<P> {
    /// A row double-clicked (an entry of `items`).
    pub open: Option<usize>,
    /// The ".." row double-clicked: up one folder.
    pub up: bool,
    /// A drag started on this row (the selection holds it now): the
    /// caller sets the payload.
    pub drag_from: Option<usize>,
    /// Something dropped: onto a folder's row (Some) or the table's free
    /// space (None), with the keys held.
    pub dropped: Option<(Option<usize>, Arc<P>, Modifiers)>,
    /// A drop is held over the table (a row: Some(folder)).
    pub drop_hover: Option<Option<usize>>,
    /// The table or a row was clicked (the pane takes the focus).
    pub clicked: bool,
    /// The rows seen: (rect, entry) - for drops from the desktop.
    pub rows: Vec<(Rect, usize)>,
    /// The table's area.
    pub rect: Rect,
}

/// A row a right click's menu is for: its entry (by name: the menu can
/// outlive a listing that moves the rows - 012-robustness L6), a folder,
/// an APK.
#[derive(Clone, Debug)]
pub struct MenuRow {
    pub name: Vec<u8>,
    pub dir: bool,
    pub apk: bool,
}

/// The menu a right click opens: on a row or the free space (None).
pub type Menu<'a> = &'a mut dyn FnMut(&mut Ui, Option<MenuRow>);

/// The ".." row: a folder's look, never selected; a click puts the
/// keyboard's cursor on it, a double click goes up.
fn up_row<P>(
    ui: &mut Ui,
    l: &mut Listing<impl Entry>,
    focused: bool,
    row_h: f32,
    out: &mut TableOut<P>,
) {
    let pal = crate::theme::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
    let resp = ui.interact(rect, ui.scope_id().with(("up-row", &l.dir)), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ListItem, true, ".. (up one folder)")
    });
    if resp.hovered() {
        ui.painter().rect_filled(rect, 2.0, pal.raised_2);
    }
    if focused && l.up_cursor {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            2.0,
            egui::Stroke::new(2.0, pal.focus),
            egui::StrokeKind::Inside,
        );
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.painter().text(
        egui::pos2(rect.left() + 4.0, rect.center().y),
        Align2::LEFT_CENTER,
        "🗀 ..",
        font,
        pal.cool,
    );
    let resp = resp.on_hover_text("Up one folder (double click, or Enter)");
    if resp.double_clicked() {
        out.up = true;
        out.clicked = true;
    } else if resp.clicked() || resp.secondary_clicked() {
        out.clicked = true;
        l.cursor_up();
    }
}

/// The table: a header that sorts, the rows, the free space below.
/// `menu`: a right click's menu; `drops`: whether rows and the free space
/// take a dragged `P`.
pub fn table<T: Entry, P: std::any::Any + Send + Sync>(
    ui: &mut Ui,
    l: &mut Listing<T>,
    id: &str,
    height: f32,
    focused: bool,
    menu: Menu<'_>,
    drops: bool,
) -> TableOut<P> {
    let pal = crate::theme::palette(ui.ctx());
    // (rows of the design: 32 pt, 26 compact - DESIGN.md 2.4)
    let row_h =
        (ui.text_style_height(&egui::TextStyle::Body) + 6.0).max(ui.spacing().interact_size.y);
    let width = ui.available_width();
    // (a search's results: a Folder column where the Type column was)
    let found = l.is_found();
    let (size_w, date_w, type_w) = if width < 420.0 {
        (76.0, 0.0, 0.0)
    } else if found {
        (80.0, 130.0, (width * 0.3).clamp(80.0, 260.0))
    } else {
        (88.0, 140.0, 56.0)
    };
    let name_w = (width - size_w - date_w - type_w - 12.0).max(60.0);
    let mut out = TableOut {
        open: None,
        up: false,
        drag_from: None,
        dropped: None,
        drop_hover: None,
        clicked: false,
        rows: Vec::new(),
        rect: Rect::NOTHING,
    };
    // the header: a click sorts, again turns the order round
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (by, label, w, tip) in [
            (SortBy::Name, "Name", name_w, "Sort by name"),
            (SortBy::Size, "Size", size_w, "Sort by size"),
            (
                SortBy::Date,
                "Date",
                date_w,
                "Sort by the time of the last change (UTC)",
            ),
            if found {
                (SortBy::Type, "Folder", type_w, "Sort by folder")
            } else {
                (SortBy::Type, "Type", type_w, "Sort by type (the extension)")
            },
        ] {
            if w <= 0.0 {
                continue;
            }
            let arrow = match (l.sort == by, l.desc) {
                (true, false) => " ⏶",
                (true, true) => " ⏷",
                _ => "",
            };
            // (sentence-case heads in muted 500; the sorted one in ink with
            // its arrow - DESIGN.md 3, tables)
            let head = super::kit::medium(format!("{label}{arrow}")).color(if l.sort == by {
                pal.ink
            } else {
                pal.muted
            });
            let b = egui::Button::new(head)
                .frame(false)
                .min_size(vec2(w, row_h));
            if ui.add_sized([w, row_h], b).on_hover_text(tip).clicked() {
                if l.sort == by {
                    l.desc = !l.desc;
                } else {
                    l.sort = by;
                    l.desc = false;
                }
            }
        }
    });
    // (the ".." row first, when shown: no entry, so the rows' positions
    // are the view's plus one)
    let top = usize::from(l.up);
    let n = l.view().len() + top;
    let area = Rect::from_min_size(ui.cursor().min, vec2(width, height.max(row_h * 2.0)));
    out.rect = area;
    // the free space: behind the rows (they take what they cover)
    let bg = ui.interact(area, ui.scope_id().with((id, "free")), Sense::click());
    let modifiers = ui.input(|i| i.modifiers);
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(area.height())
        .auto_shrink([false, false]);
    if l.scroll_to_cursor {
        l.scroll_to_cursor = false;
        let p = if l.up && l.up_cursor {
            Some(0)
        } else {
            l.cursor.and_then(|c| l.pos_of(c)).map(|p| p + top)
        };
        if let Some(p) = p {
            let (top, bottom) = (l.seen.start, l.seen.end.max(l.seen.start + 1));
            if p <= top {
                scroll =
                    scroll.vertical_scroll_offset(p as f32 * (row_h + ui.spacing().item_spacing.y));
            } else if p + 1 >= bottom {
                let rows_seen = (area.height() / (row_h + ui.spacing().item_spacing.y))
                    .floor()
                    .max(1.0);
                let first = (p as f32 + 1.0 - rows_seen).max(0.0);
                scroll =
                    scroll.vertical_scroll_offset(first * (row_h + ui.spacing().item_spacing.y));
            }
        }
    }
    let mut seen = 0..0;
    scroll.show_rows(ui, row_h, n, |ui, range| {
        seen = range.clone();
        let mut range = range;
        if top == 1 && range.start == 0 {
            up_row(ui, l, focused, row_h, &mut out);
            range.start = 1;
        }
        // (the rows seen only: a copy of the view's part on the screen)
        let shown: Vec<usize> = l.view()[range.start - top..range.end - top].to_vec();
        for i in shown {
            let e = &l.items[i];
            let sel = l.selected.contains(&i);
            let dir = e.is_dir();
            // (a search's entry: its name, and its folder in a column)
            let (name, folder) = if found {
                let nb = e.name_bytes();
                (
                    show_bytes(base_of(nb), 300),
                    Some(show_bytes(folder_of(nb), 300)),
                )
            } else {
                (e.shown(), None)
            };
            let apk = !dir && is_apk(e.name_bytes());
            // (the row's id is its entry's name, not its place: a menu open
            // on it stays with it when a new listing moves the rows -
            // 012-robustness L6)
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
            let resp = ui.interact(
                rect,
                ui.scope_id().with(("row", &l.dir, e.name_bytes())),
                Sense::click_and_drag(),
            );
            resp.widget_info(|| {
                let label = match &folder {
                    Some(f) if f.is_empty() => format!("{name}, in this folder"),
                    Some(f) => format!("{name}, in {f}"),
                    None => name.clone(),
                };
                egui::WidgetInfo::selected(egui::Role::ListItem, true, sel, &label)
            });
            out.rows.push((rect, i));
            // the row's ground: picked (the accent's soft colour), hovered
            // (raised 2), the drop's target; a hairline under it - no
            // stripes (DESIGN.md 3, tables)
            let hovering = drops && dir && resp.dnd_hover_payload::<P>().is_some();
            if sel {
                ui.painter()
                    .rect_filled(rect, 2.0, ui.visuals().selection.bg_fill);
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, 2.0, pal.raised_2);
            }
            ui.painter().hline(
                rect.x_range(),
                rect.bottom() - 0.5,
                egui::Stroke::new(1.0, pal.rule),
            );
            if hovering {
                out.drop_hover = Some(Some(i));
                ui.painter().rect_stroke(
                    rect,
                    2.0,
                    egui::Stroke::new(2.0, pal.accent),
                    egui::StrokeKind::Inside,
                );
            }
            if focused && l.cursor == Some(i) {
                // (the keyboard's row: the 2 px focus ring - on a picked row
                // too, never the fill alone: 012-ui M4)
                ui.painter().rect_stroke(
                    rect.shrink(1.0),
                    2.0,
                    egui::Stroke::new(2.0, pal.focus),
                    egui::StrokeKind::Inside,
                );
            }
            let color = if sel {
                pal.ink
            } else if dir {
                pal.cool
            } else {
                pal.ink
            };
            // (the measured columns: muted, in the mono face; on the
            // selection in ink 2)
            let weak = if sel { pal.ink_2 } else { pal.muted };
            let font = egui::TextStyle::Body.resolve(ui.style());
            let mono = egui::FontId::monospace(13.0);
            let icon = if e.is_link() {
                "⮫"
            } else if dir {
                "🗀"
            } else {
                "🗋"
            };
            let mut x = rect.left() + 4.0;
            let y = rect.center().y;
            let cell = |x: f32, w: f32| {
                Rect::from_min_max(
                    egui::pos2(x, rect.top()),
                    egui::pos2(x + w - 4.0, rect.bottom()),
                )
            };
            ui.painter().with_clip_rect(cell(x, name_w)).text(
                egui::pos2(x, y),
                Align2::LEFT_CENTER,
                format!("{icon} {name}"),
                font.clone(),
                color,
            );
            x += name_w + 4.0;
            if !dir {
                ui.painter().with_clip_rect(cell(x, size_w)).text(
                    egui::pos2(x + size_w - 8.0, y),
                    Align2::RIGHT_CENTER,
                    human_bytes(e.size()),
                    mono.clone(),
                    if sel { pal.ink } else { pal.ink_2 },
                );
            }
            x += size_w + 4.0;
            if date_w > 0.0 {
                ui.painter().with_clip_rect(cell(x, date_w)).text(
                    egui::pos2(x, y),
                    Align2::LEFT_CENTER,
                    when(e.mtime()),
                    mono,
                    weak,
                );
                x += date_w + 4.0;
                let kind = match &folder {
                    Some(f) if f.is_empty() => ".".to_owned(),
                    Some(f) => f.clone(),
                    None => kind_of(e.name_bytes(), dir),
                };
                ui.painter().with_clip_rect(cell(x, type_w)).text(
                    egui::pos2(x, y),
                    Align2::LEFT_CENTER,
                    kind,
                    font,
                    weak,
                );
            }
            // the mouse (a drag with the main button only: the middle one
            // is Back - it never selects or carries a row)
            if resp.drag_started_by(egui::PointerButton::Primary) {
                if !sel {
                    l.selected = [i].into();
                    l.anchor = Some(i);
                    l.cursor = Some(i);
                }
                out.drag_from = Some(i);
            }
            if resp.double_clicked() {
                out.open = Some(i);
                out.clicked = true;
            } else if resp.clicked() {
                out.clicked = true;
                l.click(i, modifiers);
            }
            if resp.secondary_clicked() {
                out.clicked = true;
                if !sel {
                    l.click(i, Modifiers::NONE);
                }
            }
            resp.context_menu(|ui| {
                let facts = MenuRow {
                    name: l.items[i].name_bytes().to_vec(),
                    dir,
                    apk,
                };
                menu(ui, Some(facts))
            });
            if drops
                && dir
                && let Some(p) = resp.dnd_release_payload::<P>()
            {
                out.dropped = Some((Some(i), p, modifiers));
            }
        }
    });
    l.seen = seen;
    if drops {
        if bg.dnd_hover_payload::<P>().is_some() && out.drop_hover.is_none() {
            out.drop_hover = Some(None);
        }
        if out.dropped.is_none()
            && let Some(p) = bg.dnd_release_payload::<P>()
        {
            out.dropped = Some((None, p, modifiers));
        }
    }
    if bg.clicked() {
        out.clicked = true;
        if !modifiers.command && !modifiers.shift {
            l.selected.clear();
        }
    }
    if bg.secondary_clicked() {
        out.clicked = true;
    }
    bg.context_menu(|ui| menu(ui, None));
    if out.drop_hover == Some(None) {
        ui.painter().rect_stroke(
            area,
            3.0,
            egui::Stroke::new(2.0, pal.accent),
            egui::StrokeKind::Inside,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_modes() {
        assert_eq!(when(0), "");
        assert_eq!(when(1_700_000_000), "2023-11-14 22:13");
        assert_eq!(when(951_782_400), "2000-02-29 00:00");
        assert_eq!(perms(0o100644), "rw-r--r-- (644)");
        assert_eq!(perms(0o40771), "rwxrwx--x (771)");
        assert_eq!(kind_of(b"a.TXT", false), "txt");
        assert_eq!(kind_of(b".profile", false), "");
        assert_eq!(kind_of(b"x", true), "folder");
        assert!(is_apk(b"base.APK"));
        assert!(!is_apk(b".apk"));
    }

    fn entry(name: &str, dir: bool, size: u64, secs: u64) -> LocalEntry {
        LocalEntry {
            name: name.into(),
            path: std::path::PathBuf::from("/x").join(name),
            is_dir: dir,
            size,
            modified: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)),
            mode: None,
            link: false,
        }
    }

    fn names(l: &mut Listing<LocalEntry>) -> Vec<String> {
        let v = l.view().to_vec();
        v.iter().map(|&i| l.items[i].name.clone()).collect()
    }

    #[test]
    fn sort_filter_hidden_and_the_keyboard() {
        let mut l = Listing::<LocalEntry>::default();
        l.set_items(vec![
            entry("b.txt", false, 30, 3),
            entry("A.jpg", false, 10, 9),
            entry(".hidden", false, 1, 1),
            entry("zdir", true, 0, 5),
            entry("c.apk", false, 20, 7),
        ]);
        // folders first, names without case; hidden left out
        assert_eq!(names(&mut l), ["zdir", "A.jpg", "b.txt", "c.apk"]);
        l.show_hidden = true;
        assert_eq!(
            names(&mut l),
            ["zdir", ".hidden", "A.jpg", "b.txt", "c.apk"]
        );
        l.show_hidden = false;
        l.sort = SortBy::Size;
        assert_eq!(names(&mut l), ["zdir", "A.jpg", "c.apk", "b.txt"]);
        l.desc = true;
        assert_eq!(names(&mut l), ["zdir", "b.txt", "c.apk", "A.jpg"]);
        l.sort = SortBy::Date;
        l.desc = false;
        assert_eq!(names(&mut l), ["zdir", "b.txt", "c.apk", "A.jpg"]);
        l.sort = SortBy::Type;
        assert_eq!(names(&mut l), ["zdir", "c.apk", "A.jpg", "b.txt"]);
        l.sort = SortBy::Name;
        // the filter (case blind); the selection follows what is shown
        l.select_all();
        assert_eq!(l.selected.len(), 4);
        l.filter = "B.T".into();
        assert_eq!(names(&mut l), ["b.txt"]);
        assert_eq!(l.selected.len(), 1);
        l.filter.clear();
        // the keyboard: down, shift+down, home, end
        l.selected.clear();
        l.cursor = None;
        l.step(1, false);
        assert_eq!(l.selection(), vec![3]); // zdir
        l.step(1, true);
        l.step(1, true);
        assert_eq!(l.selection().len(), 3);
        l.step(isize::MAX / 4, false);
        assert_eq!(l.selection(), vec![4]); // c.apk, the last
        l.step(-(isize::MAX / 4), false);
        assert_eq!(l.selection(), vec![3]);
        // clicks: ctrl toggles, shift takes a range
        l.click(1, Modifiers::NONE); // A.jpg
        l.click(4, Modifiers::SHIFT); // .. c.apk
        assert_eq!(l.selection(), vec![1, 0, 4]);
        l.click(0, Modifiers::COMMAND);
        assert_eq!(l.selection(), vec![1, 4]);
        let (shown, all, sel, bytes) = l.stats();
        assert_eq!((shown, all, sel, bytes), (4, 5, 2, 30));
    }

    /// The ".." row: no entry - Home lands on it with nothing selected,
    /// Down leaves it, a range never takes it, the filter and the sort
    /// leave it first; without it Home is the first entry.
    #[test]
    fn the_up_row_is_no_entry() {
        let mut l = Listing::<LocalEntry>::default();
        l.set_items(vec![
            entry("b.txt", false, 30, 3),
            entry("a.txt", false, 10, 9),
            entry("zdir", true, 0, 5),
        ]);
        l.up = true;
        l.select_all();
        assert_eq!(l.selected.len(), 3, "select all: the entries only");
        l.step(HOME, false);
        assert!(l.up_cursor && l.cursor.is_none() && l.selected.is_empty());
        l.step(1, false);
        assert!(!l.up_cursor);
        assert_eq!(l.selection(), vec![2]); // zdir
        l.step(-1, false);
        assert!(l.up_cursor && l.selected.is_empty());
        l.step(END, false);
        assert_eq!(l.selection(), vec![0]); // b.txt, the last
        l.step(HOME, true);
        assert!(l.up_cursor, "Shift+Home: the cursor on ..");
        assert!(l.selection().iter().all(|&i| i < 3));
        l.sort = SortBy::Size;
        l.desc = true;
        l.filter = "nothing".into();
        assert!(l.view().is_empty() && l.up);
        // an empty folder: ".." only
        l.filter.clear();
        l.set_items(Vec::new());
        l.step(1, false);
        assert!(l.up_cursor);
        // without the row: Home is the first entry
        l.set_items(vec![entry("a", false, 1, 1), entry("b", false, 1, 1)]);
        l.up = false;
        l.sort = SortBy::Name;
        l.desc = false;
        l.step(HOME, false);
        assert!(!l.up_cursor);
        assert_eq!(l.selection(), vec![0]);
    }

    /// The same folder listed again (after a job): the selection stays on
    /// the same names, wherever they are now.
    #[test]
    fn a_refresh_keeps_the_selection_by_name() {
        let mut l = Listing::<LocalEntry>::default();
        l.set_items(vec![entry("a", false, 1, 1), entry("b", false, 1, 1)]);
        l.click(1, Modifiers::NONE);
        l.refresh_items(vec![
            entry("0new", false, 1, 1),
            entry("a", false, 1, 1),
            entry("b", false, 1, 1),
        ]);
        assert_eq!(l.selection(), vec![2]);
        assert_eq!(l.cursor, Some(2));
        l.refresh_items(vec![entry("a", false, 1, 1)]);
        assert!(l.selected.is_empty());
    }

    fn names_of(l: &Listing<LocalEntry>) -> Option<String> {
        l.cursor.map(|c| l.items[c].name.clone())
    }

    /// The type-ahead: one letter, the same again (cycling), a prefix of
    /// two within the pause, a new one after it, no match (nothing moves),
    /// folded names, the sort's order, the ".." row skipped.
    #[test]
    fn the_type_ahead_jumps_cycles_and_extends() {
        let mut l = Listing::<LocalEntry>::default();
        l.set_items(vec![
            entry("banana.txt", false, 1, 1),
            entry("Apple.txt", false, 2, 2),
            entry("apricot", true, 0, 3),
            entry("avocado.txt", false, 3, 4),
            entry("Ärger.txt", false, 4, 5),
            entry("abc.txt", false, 5, 6),
        ]);
        l.up = true;
        // folders first: apricot, then abc, Apple, avocado, banana, Ärger
        assert_eq!(l.type_ahead("a", 0.0), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("apricot"));
        assert_eq!(l.selection().len(), 1);
        assert!(!l.up_cursor);
        // the same letter again: the next one, then the next
        assert_eq!(l.type_ahead("a", 0.3), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("abc.txt"));
        assert_eq!(l.type_ahead("a", 0.6), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("Apple.txt"));
        // "aaap" is no name: nothing moves, said
        assert_eq!(l.type_ahead("p", 0.9), Some(false));
        assert_eq!(names_of(&l).as_deref(), Some("Apple.txt"));
        assert_eq!(l.typed(1.0), Some(("aaap", true)));
        // after the pause: anew - "av"
        assert_eq!(l.type_ahead("a", 3.0), Some(true));
        assert_eq!(l.type_ahead("v", 3.2), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("avocado.txt"));
        assert_eq!(l.typed(3.3), Some(("av", false)));
        assert_eq!(l.typed(9.0), None);
        // a prefix from the cursor on, the cursor's own included: "ap"
        // from avocado wraps round to apricot
        assert_eq!(l.type_ahead("a", 6.0), Some(true));
        assert_eq!(l.type_ahead("p", 6.1), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("apricot"));
        assert_eq!(l.type_ahead("p", 6.2), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("Apple.txt"), "app");
        // folded: Ä is ä, and "a" is not the "a" of an "ä"
        assert_eq!(l.type_ahead("ä", 10.0), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("Ärger.txt"));
        assert_eq!(l.type_ahead("B", 20.0), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("banana.txt"));
        // the sort turned round: "a" from nowhere is the first a in it
        l.desc = true;
        l.selected.clear();
        l.cursor = None;
        assert_eq!(l.type_ahead("a", 30.0), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("apricot"));
        assert_eq!(l.type_ahead("a", 30.1), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("avocado.txt"));
        // the filter hides what does not match: never jumped to
        l.desc = false;
        l.filter = "*.txt".into();
        assert_eq!(l.type_ahead("apr", 40.0), Some(false));
        l.filter.clear();
        // spaces first, control characters: nothing
        assert_eq!(l.type_ahead(" ", 50.0), None);
        assert_eq!(l.type_ahead("\u{8}", 50.1), None);
        // hidden names are not jumped to while hidden
        l.set_items(vec![entry(".hidden", false, 1, 1), entry("x", false, 1, 1)]);
        assert_eq!(l.type_ahead(".", 60.0), Some(false));
        l.show_hidden = true;
        assert_eq!(l.type_ahead(".", 62.0), Some(true));
    }

    /// A search's results in place of the folder: names are paths below
    /// it, the Name sort and the filter take their last part, the Type
    /// sort is by folder; a folder's listing meanwhile is kept aside; the
    /// folder (and its selection) back when they close.
    #[test]
    fn a_search_shows_in_place_of_the_folder_and_closes() {
        let mut l = Listing::<LocalEntry>::default();
        l.set_items(vec![entry("one", false, 1, 1), entry("two", false, 1, 1)]);
        l.click(1, Modifiers::NONE);
        l.set_prepared(Prepared::found(vec![
            entry("z/b.jpg", false, 1, 1),
            entry("a/c.jpg", false, 2, 2),
            entry("a/x/a.jpg", false, 3, 3),
            entry(".h/d.jpg", false, 3, 3),
        ]));
        assert!(l.is_found());
        assert!(l.selected.is_empty());
        assert_eq!(names(&mut l), ["a/x/a.jpg", "z/b.jpg", "a/c.jpg"]);
        l.sort = SortBy::Type;
        assert_eq!(names(&mut l), ["a/c.jpg", "a/x/a.jpg", "z/b.jpg"]);
        l.sort = SortBy::Name;
        l.filter = "b*".into();
        assert_eq!(names(&mut l), ["z/b.jpg"]);
        l.filter.clear();
        assert_eq!(l.type_ahead("c", 0.0), Some(true));
        assert_eq!(names_of(&l).as_deref(), Some("a/c.jpg"));
        // the folder listed again meanwhile: kept aside
        l.refresh_items(vec![
            entry("one", false, 1, 1),
            entry("two", false, 1, 1),
            entry("three", false, 1, 1),
        ]);
        assert!(l.is_found());
        assert_eq!(l.items.len(), 4);
        // the search again: the selection stays by name
        l.refresh_prepared(Prepared::found(vec![
            entry("a/c.jpg", false, 2, 2),
            entry("q.jpg", false, 2, 2),
        ]));
        assert_eq!(names_of(&l).as_deref(), Some("a/c.jpg"));
        assert!(l.end_found());
        assert!(!l.is_found());
        assert_eq!(names(&mut l), ["one", "three", "two"]);
        assert!(!l.end_found());
        assert_eq!(kind_of(b"a.b/c", false), "");
        assert!(is_apk(b"x.y/z.apk"));
        assert!(hidden(b"a/.b/c") && !hidden(b"a/b"));
    }

    /// This thread's CPU time (the wall clock where there is no such
    /// clock): the waits of a busy machine are not the algorithm's.
    fn cpu_now() -> std::time::Duration {
        #[cfg(unix)]
        {
            let mut ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: a valid timespec to write into, a clock id libc defines
            if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
                return std::time::Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32);
            }
        }
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed()
    }

    /// The type-ahead on 100,000 entries: the folded names are made once
    /// per listing (on the worker), a key costs one pass - well inside a
    /// frame, the worst case (no match) too.
    #[test]
    fn the_type_ahead_on_100k_entries_is_fast() {
        let items: Vec<LocalEntry> = (0..100_000)
            .map(|i| entry(&format!("IMG_{i:06}_Été.jpg"), false, 1, 1))
            .collect();
        // (the least of three runs of the whole typing: a loaded machine
        // delays a run, it never makes one faster - a slow algorithm stays
        // slow in all three)
        let mut made = std::time::Duration::MAX;
        let mut worst = std::time::Duration::MAX;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let p = Prepared::new(items.clone());
            made = made.min(t.elapsed());
            let mut l = Listing::<LocalEntry>::default();
            l.set_prepared(p);
            l.view();
            let mut run = std::time::Duration::ZERO;
            for (k, text) in ["i", "i", "m", "g", "_", "0", "9", "9", "z", "x"]
                .iter()
                .enumerate()
            {
                let t = cpu_now();
                l.type_ahead(text, k as f64 * 0.1);
                run = run.max(cpu_now().saturating_sub(t));
            }
            let t = cpu_now();
            assert_eq!(l.type_ahead("q", 100.0), Some(false));
            run = run.max(cpu_now().saturating_sub(t));
            worst = worst.min(run);
        }
        // (debug build on a loaded CI machine: still far below a frame's
        // budget once built with optimisations)
        assert!(
            worst < std::time::Duration::from_millis(60),
            "a key took {worst:?}"
        );
        assert!(
            made < std::time::Duration::from_secs(5),
            "prepared in {made:?}"
        );
    }
}
