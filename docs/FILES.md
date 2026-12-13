# Files

Part of the [full README](README-full.md#files). Two panes: this computer and the phone - or **phone to
phone** (0.2.0). The keys: [KEYS](KEYS.md#files).

## Contents

[Copy and move](#copy-and-move) · [Phone to phone](#phone-to-phone) · [Safe moves and names](#safe-moves-and-names) ·
[Lists, jump, filter](#lists-jump-filter) · [Search subfolders](#search-subfolders) · [Jobs, sync, preview](#jobs-sync-preview) ·
[Edit files](#edit-files)

## Copy and move

- **Ways:** buttons, F5 (copy) / F6 (move) to the other pane, Ctrl+C / Ctrl+X / Ctrl+V, or drag and
  drop between panes and onto folders (Ctrl copies, Shift moves; plain: inside a pane moves, across
  copies).
- **Drops from the desktop** ask where they go ("the phone: <folder>" or "this computer: <folder>"):
  - winit 0.30 tells no drop position (X11, Windows, macOS);
  - under Wayland it takes no drop at all (use the PC pane and "Copy to phone", or start with
    `WAYLAND_DISPLAY=` for X11);
  - a drop on a tab that takes none is said.
- Dragging out to the desktop is not possible (no drag source in winit 0.30). Ctrl+V pastes only what
  was copied in the program (egui hands over no file clipboard).
- **Right click:** open or preview, **edit** and **new file** (on the phone: [Edit files](#edit-files)),
  copy, cut, paste, rename, delete, new folder, properties (a
  folder's size counted in the background), copy the path, **Install on Android** for APKs (several:
  one app's base and splits; on the chosen phone). An APK on the phone is installed from its path, or
  via a copy in `/data/local/tmp`.

## Phone to phone

The left pane's header picks this computer or any connected phone; then every way of copying works
between two phones (F5/F6, buttons named after both phones, Ctrl+C/X/V, drag and drop, conflict rules,
progress, cancel, errors per file).

- **Streamed:** phone A's sync `RECV` feeds B's `SEND` through a 1 MiB buffer, nothing written here;
  only a broken stream to a still-present B is resent from a private spool file (removed at once).
- **Checked on both phones:** B's size, and the SHA-256 of A's file and B's copy (`sha256sum`,
  toybox's, or read back) against the stream's, for jobs up to 512 MiB and always for a renamed name.
- **A move between phones** is asked first, names both, and removes from A only what B has whole and
  verified.
- One phone shown twice (USB and Wi-Fi) can't copy to itself. Sync is off while the left pane shows a
  phone.

## Safe moves and names

- **Moves are safe:** a move across the cable is asked first; each file is copied and verified (size,
  and SHA-256 on both sides up to 512 MiB); sources are removed only if the whole copy went without
  error. On the phone a move is a rename on one file system, else the same verified copy.
  - Nothing moves into itself and a root is never moved, by any name: paths are compared as resolved
    (links, `/sdcard` and `/storage/emulated/0`, mount views like `/mnt/user/0/emulated/0`) and by
    device and inode.
  - A source still being written (size or time changed) is kept and said; a link moves as the link; a
    stopped job says what it had done.
- **Names:** names that are one name on the target (the phone's shared storage, Windows and macOS
  ignore case) get a number ("readme (2)"), also within one job: `README` and `readme` never overwrite
  each other. A case-only rename works.
- **If a file exists:** skip, overwrite, rename (keep both: "a (2).txt"), or copy only if newer.
  "Overwrite" holds for the session only (each start is back at "skip"). A folder onto a folder of its
  name is merged file by file.
- **Deletes:** on the phone asked first, naming the phone and checking it is the same phone; on this
  computer asked too (no trash).
- **Robust:** names with spaces, quotes, newlines or invalid UTF-8 round-trip (ADB's sync protocol,
  never `ls`); uploads land under a temporary name, renamed when complete.
- **Fast:** big trees go on four lanes with a connection each (~3.4 times faster than one at 2 ms per
  round trip); folders made in one command, renames batched, modification times kept both ways.

## Lists, jump, filter

- **Lists:** sortable columns (name, size, date, type), breadcrumb, back/forward/up, refresh. Folders
  of 200,000 entries sort and filter within a frame.
  - A **".." row** at the top (Settings → File manager → "Show a .. row", on by default; never at a
    root, never selected, copied or deleted).
  - **Hidden files** (dot names) off by default, kept.
- **Jump to a name** (0.2.1): typing a name's first letters selects it ("a", then "b" within a second:
  the first "ab…"; the same letter again: the next one; a pause starts anew).
  - Case and normalisation fold (`Ä` is `ä`, a precomposed `é` is a decomposed one), accents count
    (`a` does not jump to `ä`).
  - Only keys without Ctrl, ⌘ or Alt are letters, so AltGr on Windows (Ctrl+Alt) and Option on macOS
    don't jump; on Linux an AltGr character does.
  - Screen readers hear the name (a polite live region).
- **Filter** with `*` and `?` (`*.jpg`, `IMG_2026??*`); plain text means "contains". **Ctrl+F** (⌘F)
  focuses it, **Esc** empties it.
- **Tab** in the path field completes a folder's name.

## Search subfolders

The magnifier or Enter in the filter (0.2.1), on a worker.

| Side | How |
|---|---|
| Phone | one `find` (toybox, Android 6+) with `-iname`, at most 16 folders deep and 1,000 results ("1000 results (limit reached)"), with `-H` so a linked folder like `/sdcard` is searched. Android 5 and older: `ls -R` (a name with a newline is lost). |
| Computer | the same limits, never following a symbolic link or junction, never a folder twice |

- Every phone name is matched again by the filter's matcher, so phone and computer find the same names
  (`ß` is "ss", `ﬁ` "fi", a soft hyphen is left out, `?` takes an accented letter).
- Every argument single-quoted: quotes, `$()`, newlines or a leading `-` stay a name. A path too long
  for ADB's sync is left out and said.
- While it runs: a count and **Cancel** (Esc). Results replace the list with a **Folder** column;
  **Enter** opens a result's folder with it selected.
- Copy, move, delete, rename, properties, preview, drag and drop and **Install on Android** work on
  results; after a job the search runs again. **Back to the folder**, Esc or Backspace close them.
- The log has counts only.

## Jobs, sync, preview

- **Jobs:** progress, cancel and a result each; errors listed per file while the others go on; deletes
  are jobs too; the 50 newest ended jobs are kept. A job of a phone that went away is kept to its end;
  a copy on this computer alone goes on through a connection hiccup.
- **Sync** compares a computer folder with a phone folder by size and time, shows the plan (one way or
  both, newer wins), then copies. It never deletes.
- **Preview:** pictures (JPEG, PNG, BMP, known by their bytes), text (its start, cleaned) or hex; the
  last preview stays until the next is ready.

## Edit files

0.3.0. A file on the phone opened in the editor - **Edit…** in its right click, or **F4** - or a new
one made there - **New file…** (toolbar, right click, **Shift+F4**). Each open file is a tab above
the panes ("Panes", then each file - a long name cut to 40 characters, the whole one in the
editor's header; a dot marks unsaved changes). One file is open once: a file opened through a link
to a file open already shows that one.

**Never edited, root or not:** the phone's identity and radio calibration - `/efs`, `/persist`,
`/nvdata`, `/nvcfg`, `/protect_f`, `/protect_s`, `/data/nvram`, `/data/vendor/radio`, `/factory`
and their `/mnt/vendor/` places (IMEI, MAC, serial: NV data) - and `/dev`, `/proc`, `/sys`, `/d`.
The path is checked as typed and as the phone resolves it (a link to such a place is that place;
root mode asks as root, since the shell user can't look into most of these places, and writes
nothing where the phone does not say where the path leads);
opening, saving and **New file…** there are refused with a message that says why.

**New file…** makes a file in the phone's folder shown on the right: empty, or with a text typed in
the question (UTF-8). A name that is taken - a file or a folder - is refused and said; nothing is
ever overwritten (the file is written under a temporary name, checked, then renamed with `mv -n`).
**Make and edit** (Enter) opens it in the editor; **Make** only makes it. A name that starts or
ends with a space is refused (said, not trimmed). Esc closes the question only while nothing is
typed; **Cancel** drops what was typed and stops a file being made.

**Three views of one file**, switched in the editor's bar; the cursor goes along:

| View | Shows | Edits |
|---|---|---|
| **Hex** | offset, hex and ASCII columns, 8, 16 or 32 bytes a row | hex digits in the hex column, printable ASCII in the ASCII column (Tab switches) |
| **ASCII** | the bytes as characters, every other byte as a dot | printable ASCII; the dots stay the bytes they are |
| **UTF-8 text** | the file as text (files up to 512 KiB; with more than 1000 bytes that are no UTF-8 - a Latin-1 text - up to 64 KiB) | as text; see below |

- **Overwrite and insert** (the Insert key or the bar): in overwrite mode typing replaces bytes (and
  adds at the end), Backspace moves left (after one hex digit of a byte: puts the byte back as it
  was); in insert mode typing adds bytes, Backspace and Delete remove them (after one hex digit:
  Backspace removes the byte it started), a paste replaces the selection. A jump - a reload, a
  click, Select all, another part - leaves no half-typed byte: the next digit starts a byte.
- **Select** with Shift and the arrows, the mouse (drag, Shift+click) or Ctrl+A. **Copy** (Ctrl+C, the
  bar, the right click) as hex (`4F 6B 0A`) or as text: in the hex column as hex, in the ASCII column
  as text, at most 1 MiB. Bytes that are no UTF-8 can't be text: a copy as text says so (they are
  U+FFFD in it), and a paste of that same text here pastes the bytes themselves - as copied, CRLF
  too. Use Copy as hex to take them elsewhere. **Paste** (Ctrl+V): hex in the hex column (`4f 6b`,
  `0x4F,0x6B`, `4f:6b`, `\x4f`), text in the ASCII column; a paste that would make the file larger
  than 16 MiB is refused.
- **Esc** clears the selection; with nothing selected it leaves the hex or ASCII view (the keyboard
  goes on to the next control). Esc in a question is its Cancel.
- **Find** (Ctrl+F, then Enter, F3, Shift+F3): hex bytes, or text as UTF-8 - **Any case** folds ASCII
  letters byte for byte and other letters by their lower case. It runs on a worker on a snapshot.
- **Go to offset** (Ctrl+G, ⌘G on macOS - not "find next" here; the field takes the keyboard): hex (`1F40`, `0x1F40`, `1f40h`) or decimal with a `#` (`#8000`; `1d` is hex 0x1D).
- **Undo and redo** (Ctrl+Z, Ctrl+Y or Ctrl+Shift+Z) across the views; typing is one step until the
  cursor moves. Undone to the saved bytes is "not changed".

**The text view keeps every byte.** Bytes that are no UTF-8 are shown as marked boxes, one per byte,
and written back as the bytes they were unless you delete them; CRLF line ends stay CRLF (a new line
gets CRLF too), mixed line ends stay exactly as they are (a lone CR is shown marked); a byte order
mark stays. The bar says which, and has the BOM as a switch and "Make them LF / CRLF". A file opened
and saved unchanged is the same file, byte for byte.

**Large files.** Up to 16 MiB a file is read whole (with progress and Cancel) and can be edited. A
larger one opens **read-only**, shown in parts of 4 MiB, read from the phone a page (1 MiB) at a time
with `dd` as it scrolls into view (a few pages kept); a page that could not be read is said with
**Try again** (the other pages are still read), and a reload never mixes in a page of the version
before. Search and copy work on files up to 16 MiB, the text view on files up to 512 KiB. The views
paint only the rows on screen. Each editor holds up to 16 MiB of bytes plus its undo steps (up to
64 MiB) in memory.

**Saving** (Ctrl+S) never leaves a cut file:

1. The file on the phone is compared with the version opened - its size, its time and its SHA-256
   (taken on the phone). Changed - or gone - it asks, showing the hashes of what was opened, what is
   on the phone now and yours: **Reload the phone's version**, **Save mine as a copy** (beside it,
   "name (edited).ext", then the editor shows the copy), **Overwrite the phone's version** or Cancel.
2. The bytes go to a hidden temporary file beside it (`.name.buddy-edit-<hex>`), with the file's
   permissions; progress and **Cancel** are shown, and the view takes no edits meanwhile.
3. Its size and SHA-256 are checked on the phone (`sha256sum`, toybox's, or read back) against yours;
   the owner and mode are set as the file's where they differ (where the shell user may not, the
   note says so).
4. The file is looked at once more - size, time and SHA-256 - then the temporary file is renamed
   over it - one `rename` in one folder: the file is either the old or the new one, whole. A cable
   pulled at that moment is said ("saved or not - not known: reload to see"); your bytes stay in
   the editor.

A cancel or a cable pulled before the rename leaves the file as it was (a temporary file left by a
pulled cable stays hidden beside it; the next open of the file removes it and says so). A link is
edited at its file (the link stays a link). A file with other hard links is said when it opens: a
save gives this name the new bytes, the other names keep the old ones.

Closing, reloading or quitting with unsaved changes asks first; quitting during a save asks too
("Quit, stop the save"), naming every other reason as well. **Close** while a save runs closes the
editor when the save is done; a save that fails brings the editor back with your bytes and why.
**A phone that goes away** keeps its editors with unsaved changes (All phones says so, the phone's
page lists them): when the same phone comes back - same hardware serial, build and android_id -
they are in its Files tab again; a phone not known to be the same never gets them. Meanwhile
**Save on this computer** writes the bytes to the left pane's folder as "name (unsaved edit).ext"
(never over a file), and **Drop…** drops them, asked.

**Root-owned and read-only places.** The editor writes as ADB's shell user. Where it may not (a
folder of the system or of root, a read-only file system) the save or the new file is refused with a
clear message, and **Save as a copy** puts your bytes in the phone's Download folder instead. On a
phone with `su` (looked for with `which`, never run for that) it offers **Save as
root (su)…** / **Make as root (su)…**, asked once more; that choice holds for that file until its
editor closes (a copy is always saved as the shell user). As root the bytes are checked in a private
copy in `/data/local/tmp` first (removed after, or at the next connect), then copied, given the
file's owner, then its mode (in that order: a `chown` clears setuid), then its SELinux label
(`chcon`, checked after), checked by SHA-256 and renamed as above; root also looks at the file and
the temporary one (`stat` as root). A program - a file with an x bit, setuid or setgid - is never
saved as root: its file capabilities can't be kept. Files the shell user can't read are not opened.

**Privacy.** Neither the bytes nor the text of a file ever reach the log (the jobs are logged by name
only), the settings or a crash report. Copies go to this computer's clipboard only when you copy
(clipboard managers and cloud clipboard sync may keep them). The editor reads files through ADB,
never the screen: protected screens (FLAG_SECURE) are not involved.

**Keys** (in the editor; [KEYS](KEYS.md#the-file-editor); ⌘ for Ctrl on macOS): Ctrl+S save,
Ctrl+F find, F3 / Shift+F3 next / previous, Ctrl+G go to, Ctrl+Z / Ctrl+Y undo / redo, Insert
overwrite or insert, Tab the other column (hex view), arrows (Shift: select), Home / End the row,
Ctrl+Home / Ctrl+End the file, Page Up / Down, Esc the selection or out of the view.
