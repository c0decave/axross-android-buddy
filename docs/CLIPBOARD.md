# The Clipboard page: design

A page per phone with two halves, **Phone** and **Computer**: what each
clipboard holds now (text or a picture), and buttons to carry it across.

## The way to the phone's clipboard

Android 10+ lets only three callers read the clipboard: the app in front,
the keyboard, and whoever holds `READ_CLIPBOARD_IN_BACKGROUND` - which
the shell does. Writing is not restricted, but a picture on the clipboard
is a `content://` address that some app's provider must serve.

| | (a) helper `axross-adb-clipboard`, run as the shell | (b) the companion app |
|---|---|---|
| Read text and pictures | yes, no app in front, no flicker | yes, its window comes to the front for a moment (Android 10+) |
| Notice a new clip (live) | yes (`OnPrimaryClipChangedListener`) | no: polling would flicker the phone's screen |
| Write text | yes | yes (`clipboard.set`) |
| Write a picture | **no**: a helper cannot be a content provider | yes (`clipboard.set_image`, its own provider) |
| Needs | ADB debugging; a pinned helper | the installed companion and its switches |
| Over the companion's own channel | no (it is an adb `exec:` stream) | yes |
| Secondary user / work profile | no (it is the owner's clipboard) | yes (the app's own user) |

So: **(a) for reading, watching and writing text** where it can run, **(b)
for writing pictures** always, and for reading and writing text where (a)
cannot run. The page says which way is in use.

(a) uses the public `ClipboardManager` with a context that calls itself
`com.android.shell`; the hidden service signatures that change from
version to version stay inside Android's own class. Only opening a
picture's `content://` address needs hidden calls
(`getContentProviderExternal`, `IContentProvider.openFile`); their
arguments are filled by type, which covers Android 8 to 16's shapes.

(a) is not used when: the helper is not pinned or not found; the phone is
older than Android 8; the current user is not the owner (user 0); the
connection's question is open (below); the helper failed to start. Then (b).

The helper is pinned by the SHA-256 of its jar (`PINNED` in
src/clipboard/helper.rs), as the screen helpers are. The pin is empty until
the companion release that carries the jar: until then every build uses
(b). A debug build takes `BUDDY_CLIPBOARD_JAR` with
`BUDDY_CLIPBOARD_TEST_PIN`. With `BUDDY_COMPANION_DEBUG` it takes the
`.debug` companion and only that one, so a test build is tried beside the
installed release companion (the two share a socket name: only one of
their services can run at a time).

Once that release is out, set `PINNED` to the jar's digest. Packaging,
`scripts/fetch_companion.py`, the release workflow and the companion update
already know this helper; while the pin is empty they leave it out, and a
release build of the release named in `CLIPBOARD_RELEASE` refuses to
compile with a pin that does not belong to it.

Each question to the helper has a deadline of its own (20 s for an answer,
30 s for the companion). Live may then be silent for hours.

The Screen tab's two buttons, **Phone clipboard -> here** and **To the
phone's clipboard**, keep asking the companion while its session is there.
Without one - "through the companion" off, or ADB fast mode - they take the
same way as the page, so text needs no companion.

## Rules

- **Nothing is read before the page is opened.** Opening it reads this
  computer's clipboard and the phone's, once. Live is off by default and
  per phone; while it is off there is no request without a click.
- **Clips are secrets.** Held in memory only: the current two and the last
  10 of this session ("Forget all"). Never in a log, a crash dump,
  `info.json`, the window title or a file - except "Save as file", which
  the user asks for. The types that carry content print only their size.
- **Sensitive** clips stay sensitive on every way. A phone clip with
  Android's `EXTRA_IS_SENSITIVE` is not fetched: the page says so. "Show
  anyway" (helper only) fetches that one clip - named by its timestamp, so a
  newer clip is never revealed by an old click. A clip of this computer
  that its program marked is hidden behind a button of its own. Neither is
  ever copied by live. In the recent list it reads "Sensitive clip" until
  "Show". Copied to this computer it gets the system's exclude mark; sent
  to the phone by a click it is set as sensitive there. A sensitive picture
  is not sent to the phone: the companion cannot keep the mark.

  The marks read on this computer (src/clipboard/concealed.rs):

  | system | mark |
  |---|---|
  | X11, Wayland | `x-kde-passwordManagerHint` = `secret` |
  | macOS | `org.nspasteboard.ConcealedType`, `org.nspasteboard.TransientType` |
  | Windows | `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory` = 0 |

  A password that its program copies without a mark is a clip like any
  other. A system that cannot be asked for the mark (on X11: an owner that
  does not say what it offers) is another case: live does not send that
  clip by itself and the page says so; by a click it goes as an ordinary
  one. The X11 row is tested against a real X server
  (tests/clipboard_mark_x11.rs, needs Xvfb); Wayland, macOS and Windows are
  not.
- **Limits:** text 1 MiB from the phone and 100 000 characters to it
  (Android's binder transaction cannot carry much more); pictures 20 MB and
  40 million pixels, checked from the header before decoding. Over a limit,
  the page says so. HTML, files and addresses in a clip are named, never
  opened. Pictures from the phone are untrusted input: decoded on a worker
  with the `image` crate under those limits.
- **Workers only.** Every read, write, decode and scale.

## Live and the loop

Two switches under Live, both off: **copy new phone clips to this
computer**, and **send new computer clips to the phone**. No clip goes
round:

- what buddy itself put on this computer's clipboard (from this or any
  other phone) is never sent by live - so one phone's clip does not travel
  on to another;
- what buddy sent to a phone is recognised when that phone reports it, and
  not copied back;
- after buddy sets a clipboard it reads it back and remembers that too
  (a platform may change line ends or the alpha channel);
- a last guard: more than 8 automatic copies in 10 seconds turns the
  automatic copying off and says so.

Live ends when the phone goes away, when its connection's question opens
again, or when the helper ends; a notice says so. While it runs, the
sidebar, the phone picker and the status bar say that it does.

## This computer's clipboard

Through `arboard` (already part of the program, for copy and paste), on one
worker thread that lives as long as the program. Its changes are found by
reading it once a second, only while "send new computer clips" is on.

Who holds the clip after buddy closes:

- **Windows, macOS:** the system; it stays.
- **X11:** the program that copied it serves it. A clipboard manager (most
  desktops run one) takes it over; without one it is gone when buddy closes.
- **Wayland:** the same; with `wlr`/`ext` data control buddy serves it
  until it closes. Compositors without data control (GNOME) are reached
  through XWayland.

## Compatibility

| buddy | companion | |
|---|---|---|
| old | new | unchanged: `clipboard.set`/`get`/`clear` answer as before without the new fields |
| new | old (no `clipboard.image`) | reading and text as before (8 MiB pictures, 100 000 characters, cut silently by the companion); sending a picture says "update the companion" |
| new | new | everything; the helper when the release pins it |

The new methods and fields are additive (protocol 2, `hello`'s revision
unchanged, capability `clipboard.image`): the companion's docs/PROTOCOL.md.

## Threat cases

| Case | What holds |
|---|---|
| Someone listens on an unencrypted link | The same question as for Messages and the other pages: until it is answered the page shows the question, nothing is read and adb refuses the helper's stream (`buddy_adb::gate`) |
| The phone's user turned a companion switch off | The companion's way refuses. The helper does not ask the switches: it runs with the rights ADB debugging already gave this computer (as the screen mirroring does). The page says which way is in use |
| A password on the clipboard | marked sensitive: not fetched or shown by itself, never sent by live, hidden in the recent list, marked again wherever it is copied. Not marked: it is a clip like any other |
| An app puts a `content://` address to private data on the clipboard | the helper and the companion refuse messages, contacts, call log, voicemail and the companion's own providers (except the one that serves the picture set from here); only `image/*` with a picture's first bytes is taken |
| A huge or broken picture | size and pixel limits before decoding; a decode error is a sentence on the page |
| A hostile helper or phone stream | header lines are bounded, lengths checked against the limits before any allocation |
| Another computer program reads this computer's clipboard | out of reach of buddy: that is what a clipboard is |
| A slow provider on the phone | 3 s deadline, on its own thread |
| Live copies passwords the user did not mean to send | live is off by default, per phone, marked on the page, the sidebar and the status bar; clips marked sensitive are never copied automatically |
