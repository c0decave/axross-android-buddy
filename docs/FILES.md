# Files

Part of the [full README](README-full.md#files). Two panes: this computer and the phone - or **phone to
phone** (0.2.0). The keys: [KEYS](KEYS.md#files).

## Contents

[Copy and move](#copy-and-move) · [Phone to phone](#phone-to-phone) · [Safe moves and names](#safe-moves-and-names) ·
[Lists, jump, filter](#lists-jump-filter) · [Search subfolders](#search-subfolders) · [Jobs, sync, preview](#jobs-sync-preview)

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
- **Right click:** open or preview, copy, cut, paste, rename, delete, new folder, properties (a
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
