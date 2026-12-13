# Keys and navigation

Part of the [full README](README-full.md#keys-and-settings). **F1** (or **Keyboard** in the `…` menu)
lists every key in the program. Keys in the live view's chats: [MESSENGERS](MESSENGERS.md#enter-and-keys);
appearance keys: [SETTINGS](SETTINGS.md#appearance).

## Contents

[Navigation](#navigation) · [Quit](#quit) · [Files](#files)

## Navigation

| Key | Does |
|---|---|
| **Ctrl+P** (or a click on the phone switcher) | pick another phone |
| **Alt+1…9** | jump to a phone |
| **Ctrl+K** | "go to, or do": a page, a phone or an action |
| **Ctrl+1…9** | open Screen, Messages, Files, Apps, Device info, Network, Certificates, Logcat and Shell |
| **Ctrl+,** | Settings |
| **F1** | every key |

- **The phone switcher** sits atop the sidebar: name, connection, battery.
- **Pages in sections:** *Phone* (Screen, Messages, Files, Apps, Backup), *Inspect* (Device info,
  Health, Network, Certificates, Logcat), *Tools* (Shell, Modem/AT, Companion, Quick tools), *Boot and
  root*; plus **All phones** and **Settings**.
- **The window opens where you left off:** the last phone at its page (kept as a hash of its serial);
  with several phones and none of them the last one, on All phones.

## Quit

- The `…` menu → Quit, or exactly Ctrl+Q (⌘Q on macOS) - not Ctrl+Shift+Q or Ctrl+Alt+Q (how "@" is
  typed on a German keyboard under Windows).
- While a change runs that quitting would cut (a fastboot change, the system CA overlay, an app's data
  restored, an installed app being replaced) it asks first, as the close button does.
- **macOS:** the program has no app menu of its own (winit's took ⌘Q without asking): no About,
  Services, Hide (⌘H), Hide Others (⌥⌘H), Show All or Quit items; the Dock's Quit and logging out still
  end it without the question.

## Files

| Key | Does |
|---|---|
| arrows (Shift for a range), Home, End, Page Up/Down | move, select |
| Enter / Backspace / Alt+arrows | open / up one folder / back, forward, up |
| Ctrl+A | select all |
| F2 / F7 / Del or F8 | rename / new folder / delete |
| F5 / F6 | copy / move to the other pane |
| Ctrl+C / Ctrl+X / Ctrl+V | copy / cut / paste |
| Ctrl+R | refresh |
| Tab or Ctrl+Left/Right | the other side |
| Alt+Enter | properties |
| Ctrl+Shift+C | copy the path |
| Ctrl+I | install |
| Ctrl+F (⌘F), Esc | the filter, empty it |
| letters | jump to a name |
| F4 / Shift+F4 | edit the phone's file / a new file on the phone (0.3.0) |

- The mouse's middle and side "back" buttons go back, its "forward" button forward, in the pane under
  the pointer (and in the "Install APK…" browser).
- The side with the keyboard has a ▶, "(keyboard)" and a frame.

## The file editor

0.3.0 ([FILES: Edit files](FILES.md#edit-files)).

| Key | Does |
|---|---|
| Ctrl+S (⌘S) | save |
| Ctrl+Z (⌘Z) / Ctrl+Y (⌘Y) or Ctrl+Shift+Z (⌘⇧Z) | undo / redo |
| Ctrl+F (⌘F), then Enter, F3 / Shift+F3 | find, next / previous |
| Ctrl+G (⌘G) | go to an offset (its field takes the keyboard; on macOS ⌘G is not "find next" here) |
| Insert | overwrite or insert (hex and ASCII) |
| Tab | the hex or the ASCII column (hex view) |
| arrows (Shift: select), Home / End, Ctrl+Home / Ctrl+End (⌘Home / ⌘End), Page Up / Down | move: the row, the file |
| Ctrl+A (⌘A), Ctrl+C / Ctrl+X / Ctrl+V (⌘C / ⌘X / ⌘V) | select all, copy / cut (insert mode) / paste - hex in the hex column, text in the ASCII column |
| Backspace / Delete | remove bytes (insert mode; after one hex digit Backspace removes the byte it started); in overwrite mode Backspace moves left (after one hex digit: puts the byte back) |
| Esc | clear the selection; with none, leave the hex or ASCII view (the keyboard goes on) |
| Esc in a question | Cancel |
