# Messenger apps

Part of the [full README](README-full.md#messenger-apps). WhatsApp, Signal, Telegram, Threema, Element
and the SMS app, used from the live view (companion revision 4; an older companion falls back where
it can and says what needs it). Each part has its switch in the companion app; see
[SECURITY](../SECURITY.md#text-goes-only-where-the-typing-began).

## Contents

[Typing](#typing) · [Enter and keys](#enter-and-keys) · [Files and the clipboard](#files-and-the-clipboard) ·
[Protected screens](#protected-screens) · [More](#more)

## Typing

- **As it is:** umlauts, emoji, CJK, right-to-left, line breaks - through accessibility, so no keyboard
  or autocorrect changes it. Text goes in at the cursor; a held key is one command with a count; typed
  text is sent in short batches (no key repeat, nothing doubled).
- **Bound to its field:** the companion checks every piece, its Enter, a paste and every editing key
  (Backspace, Delete, arrows, Home/End - made by the companion right after its check) against the
  field's node, app and conversation (the chat title above the field without its subtitle; the
  window's title).
  - If the phone shows another field, dialog, app or chat, nothing more is typed, no key goes, Enter is
    held, and the program says so - until you act on the view (a click, swipe, scroll, an app,
    Back/Home/Recents or Tab).
  - An editing key never lets a held Enter go.
- **Failures hold the run:** a piece that is refused, errors or is dropped (no answer within a second)
  holds the run the same way, with or without the companion: the rest and its Enter don't go.
- **Limits:** two chats with the same title (two contacts named "Mama") in the same reused view can't
  be told apart, nor chats in an app that shows no readable title (the view says so when typing
  begins); the title is found by its place on the screen, so an unknown bar may be taken for it.
- **Without the companion's text path** (no companion, or "control over ADB"): plain ASCII goes as
  `adb shell input text`, other characters through the clipboard (cleared after the paste); a piece
  that can't go whole is refused whole and holds the run; there is no field check then.
- **Password fields** are only ever set by the companion, never typed as keys or pasted; Backspace
  there takes the last character off and sets the field again.
- **On a slow phone (0.2.2)** no key is lost:
  - input waits in order behind the call before it ("N key(s) wait here"; waiting text goes as one
    piece; "Typing is N s behind");
  - a bound typing piece may wait up to 5 s; everything else (the first piece after a tap, taps, keys,
    swipes) is dropped after 1 s and said, never done late;
  - a dropped tap or piece holds the typing until you click into the view again (fast mode too);
  - a touch as it happens (fast mode) is checked against the window in front like a tap: on the
    companion's own screen nothing goes; a stale look waits for a fresh one, and none is "not known" -
    nothing goes;
  - "Input to picture" is shown by stage: wait, look, call, phone, decoding, showing.

## Enter and keys

- **Enter** is a new line and Shift+Enter sends, as the apps ship (WhatsApp's "Enter is send" and
  Telegram's "Send by Enter" are off by default); a checkbox per app turns it round (turn on the app's
  own setting with it).
- With the companion, Enter presses the field's keyboard action, which some apps take as "done": if
  the field loses focus after it, the view says the app did not send; otherwise it says once per app
  that the send can't be confirmed.
- Esc is Back, Ctrl+Shift+H Home, Ctrl+Shift+R Recents.

## Files and the clipboard

- **Files and media into a chat:** drop files on the live view (or **Send to app…**), pick the app: the
  file goes into the phone's Download and the app's share screen opens. Shared files are removed after
  an hour or when the view stops.
- **Clipboard both ways:** Paste sends text; **Phone clipboard → here** brings the phone's text here,
  or saves an image into the folder on the left. A clip the phone marks sensitive (Android 13's flag,
  set by password managers that use it) is never sent; an unmarked clip is sent like any other.

## Protected screens

- Signal's screen security, Telegram's secret chats and WhatsApp's view-once media are black to every
  capture; the view names the app and how to turn it off where the app allows.
- For Telegram (and forks) it names three causes:
  - *Settings → Privacy and Security → Passcode Lock → "Show App Content in Task Switcher"* off (turn
    it on);
  - channels and groups with "Restrict saving content";
  - secret chats (always).
- It never works around it; taps and typing still work.

## More

- **Notification mirror** (off by default): title and text of the apps ticked in the companion, shown
  while the view runs, kept in memory only. Opening a chat or a quick reply acts as you, so it also
  needs the remote-control switch; without it the mirror only shows.
- A row of installed messengers to open; a held click is a long press (reactions, menus), a right
  click too if chosen; calls answered or hung up with a tap (audio stays on the phone).
- **Keep the screen on** while the view runs: only with the companion's "Keep the screen on" switch
  (off by default, asked again after a reconnect, let go at once when unticked) and the checkbox here;
  it ends with the connection, also after an unplug or a crash.
- **Phone audio here** (off by default): see [Phone audio](SCREEN.md#phone-audio).
