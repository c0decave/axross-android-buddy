# Security and privacy: messenger apps

axross-android-buddy can drive messenger apps (WhatsApp, Signal,
Telegram, Threema, Element, the SMS app) on a phone connected over ADB,
through the axross companion (protocol 2, revision 4). This page says
what it reads, what it keeps, and what it never does. The architecture
and the general security model are in [docs/SPEC.md](docs/SPEC.md); the
companion's side is in its own docs/SECURITY.md.

## The phone's user decides

Every part is behind a switch in the companion app on the phone, off
until the user turns it on there - the program never taps a switch:

| Switch | Gates |
|---|---|
| control | taps, typing, keys (also through `adb shell input`: the switch is read again before keys), opening apps |
| clipboard | setting the phone's clipboard (paste) |
| clipboard_read | reading the phone's clipboard |
| share | sharing files into apps |
| notifications | the notification mirror, and only for the apps ticked there, with notification access given in Settings |

A switch is the user's consent, shown on the phone; it is not a boundary
against a computer the user allowed ADB to (ADB itself is that).

## What is never kept or logged

- Typed text, message text, notification titles and texts, clipboard
  contents: never written to a log, a crash report or the settings file.
  The program writes no log of its own; errors shown name what failed,
  not what was in it.
- The settings file holds package names and flags only (whether Enter
  sends per app, right click as long press, keep the screen on).
- The notification mirror is off by default, held in memory while the
  live view runs, cleared when it is turned off or the view stops.
- The phone's clipboard is read only when the user clicks **Phone
  clipboard → here**: text goes into this computer's clipboard, an image
  into the folder the user chose.

## Text goes only where it was meant to

Before each piece of typed text the program asks which field has the
focus (by an opaque name - never its text) and sends the text for that
field only. If the focus moved meanwhile (another chat, a dialog), the
companion refuses it and the program says so: text is never typed into
another field, and never typed late (input carries an expiry: see the
chaos review's BUG-15). Password fields are never read.

## Protected screens (FLAG_SECURE)

Apps that protect a screen - Signal's screen security (on by default),
Telegram's secret chats, WhatsApp's view-once media - show black to every
screen capture. The program detects the black picture, asks the
companion which app is in front, and explains it with what the user can
do in that app's own settings. It never works around it: no root, no
Xposed, no secure-surface tricks, no reading of protected content
through accessibility. Taps and typing still work.

## Files shared into apps

A file goes into the phone's `Download/axross-share` folder (the media
store indexes it), then the app's own share screen is opened with
ACTION_SEND, the file's content URI and a read grant; the user picks the
chat there. Shared files are removed after an hour or when the live view
stops. Names are reduced to letters, digits, `.`, `-` and `_`.

## The screen stays on

While the live view runs, `svc power stayon true` keeps the screen on
(when the phone is plugged in). The setting as it was is saved on the
phone first (`/data/local/tmp/axross-buddy-stayon`) and put back when the
view stops; after a crash the saved value is kept and put back when the
next live view stops.
