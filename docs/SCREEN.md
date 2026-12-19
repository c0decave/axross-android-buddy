# Screen, phone audio, screen off, unlocking

Part of the [full README](README-full.md#screen). Typing into messenger apps: [MESSENGERS](MESSENGERS.md).

## Contents

[Three ways to see the screen](#three-ways-to-see-the-screen) · [Fast mode and its helpers](#fast-mode-and-its-helpers) ·
[Views of their own](#views-of-their-own) · [Drawing, H.264, input](#drawing-h264-input) ·
[Phone audio](#phone-audio) · [Phone screen off while mirroring](#phone-screen-off-while-mirroring) ·
[Unlocking the phone](#unlocking-the-phone-from-the-computer)

## Three ways to see the screen

| Way | What | Needs |
|---|---|---|
| **Through the companion** (0.4.1: protocol 2, revisions 3 to 5, `optins.show`) | JPEG, or **H.264** from the phone's hardware encoder, up to 60 pictures a second | companion switches + Android's capture consent |
| **Fast mode over ADB…** | a pinned helper (axross-adb-mirror) with ADB's shell rights, MediaCodec H.264 up to 60 pictures a second, injects input itself | your explicit choice each time; OpenH264 |
| **Screenshots over ADB** | raw `screencap` (no PNG made on the phone), two in flight, decoded here | nothing |

- **The order is automatic:** companion H.264, companion JPEG (H.264 off or no OpenH264), the fast
  mode, screenshots. Each step is tried only where the one before cannot be used: no companion, one
  that is not a release this buddy knows, one before revision 3, or a fast mode that was allowed
  for this phone. The status line names the way in use and its live numbers; **(slow)** is said of
  screenshots only, with the reason on the same line and one-click ways out: **Use fast mode**
  (its notice asks first), **Install the companion** / **Update the companion** (the Companion tab).
- **The fast mode's consent is per phone:** the notice has "Remember this for this phone" (not
  ticked by itself). Allowed once, the fast mode starts by itself on that phone where the companion cannot
  stream; **Withdraw** in the side panel takes it back (the settings keep only the phone's hash).
  It is never started behind a no on the phone: a companion whose screen switch is off or whose
  capture was refused stays "not allowed on the phone". If the helper does not start three times in
  a row, or H.264 does not decode, the view goes on with screenshots and says why.

- **H.264:** a lost picture asks for a key frame at once. If H.264 does not decode here (no decoder,
  three failed key frames in a row, or no picture for 8 s) the view goes back to JPEG by itself and
  says so; the phone asks for its screen once more (one consent is one stream).
- **Screen additions** `screen.adapt`, `screen.clock`, `input.touch` (by capability; no released
  companion has them yet): bit rate and size adapt to the link, phone-to-picture latency is measured,
  and a touch goes as it happens (down, moves, up).
- **Switches:** with the companion, each part needs its switch plus Android's consent for the screen.
  With "control" off, taps, keys and typing are refused - they never fall back to `adb shell input` by
  themselves. Only **Control over ADB…**, your choice (shown in red while on), steers the phone through
  `adb shell input` with the switch off.
- A protected screen (FLAG_SECURE) stays black every way.

## Fast mode and its helpers

- **Fast mode** is asked with a notice each time ([SECURITY](../SECURITY.md#the-adb-fast-mode)).
  - The helper is built from source in the companion's repository, pinned by SHA-256 and checked
    before every push and again on the phone.
  - It runs for the session in /data/local/tmp and deletes itself; nothing is installed.
  - It needs no companion - so **none of the companion's switches or Android's capture consent
    apply**, which the view says while it runs. If H.264 does not decode, it ends and says why.
- **Helpers from the companion's APK:** companion 0.4.0+ carries all three ADB helpers (fast mode and
  its views, phone audio, screen off).
  - With it installed they run from there and nothing is pushed - only after checking the installed
    APK: its SHA-256 a known release (pinned or in a signed `SHA256SUMS`), 0.4.0 or newer, the pinned
    signing certificate, and the digest checked again in the command that starts the helper.
  - Otherwise the pinned jar is pushed.
  - The views say which ("helper: from companion 0.4.1" or "helper: pushed");
    [SECURITY](../SECURITY.md#helpers-run-from-the-companions-apk).

## Views of their own

scrcpy-style, each from its own notice, in its own window; each a session of the fast mode's helper,
so the same rules apply ([SECURITY](../SECURITY.md#views-of-their-own-the-camera-app-windows-hid-devices)).
Each view ends with its window, when the phone goes, and with the program.

| View | What |
|---|---|
| **📷 Camera…** (Android 12+) | back, front or external camera, automatic or chosen size, switched from its window; **⟳ Turn** turns the picture a quarter. While on: "● The phone's camera is on" here, Android's green dot on the phone, its "Camera access" switch still applies. One camera at a time; closing the window turns it off. |
| **🗗 App in its own window…** (Android 10+) | one app (from the Apps list or typed) on a display of its own; taps, wheel, keys and typing go there only; Back, Home and Apps act there. Up to four views per phone. The display is like the phone's screen or portrait, landscape or tablet; it does not turn (letterboxed). Closing removes the display and the app's task on it. |
| **Keyboard as a real keyboard (HID)** (app windows and fast mode) | your keyboard becomes "axross keyboard" through the phone's `/dev/uhid` - works over Wi-Fi too. The phone uses its own layout for it (**Keyboard layout on the phone…**, set once), dead keys included, and repeats held keys. |
| **Gamepad (HID)** | the first gamepad as "axross gamepad" (Linux evdev, Windows XInput; macOS not yet). |

HID is not offered where the shell can't open `/dev/uhid`.

## Drawing, H.264, input

- **Drawing:** decoded off the GUI thread into the texture's layout, only the newest shown, only
  changed rows updated, an unchanged picture costs no frame; the window never polls. The last picture
  stays until a new one decoded (reconnects never blank).
- **Status line:** codec, pictures a second, bit rate, decode time, phone-to-picture latency (fast
  mode, `screen.clock`) and input-to-picture time.
- **H.264 with Cisco's OpenH264…** (on that click, after a notice with Cisco's licence):
  - Cisco's own OpenH264 2.7.0 is downloaded from ciscobinary.openh264.org (https only), checked
    against the built-in SHA-256, kept in the cache folder, loaded at run time (dlopen) and checked
    before each load.
  - The **H.264** switch turns its use off and on ("OpenH264 Video Codec provided by Cisco Systems,
    Inc.").
  - Licence: [OPENH264-BINARY-LICENSE.txt](OPENH264-BINARY-LICENSE.txt), also in every release
    archive. Without it the view stays JPEG.
- **Input:** click = tap, hold = long press, drag = swipe, wheel = scroll; typing and keys go to the
  phone. Back, Home, Apps, Notifications, Power and volume are buttons.
- **Paste** types into the focused field through the companion (same field check as typing); without
  its text path it goes through the phone's clipboard and the paste key.
- **Save and record:** save a picture; record the view as MJPEG AVI (real time: a still screen repeats
  its last picture), or on the phone with `screenrecord`.
- **Wake, Unlock…, Lock:** see [Unlocking the phone](#unlocking-the-phone-from-the-computer).

## Phone audio

The phone's sound on this computer while the live view runs, as with scrcpy (Android 11+). Tick
**Phone audio here**; off by default, off again at every start, ends with the view, an unplug or the
program. [SECURITY](../SECURITY.md#phone-audio).

- **How:** a helper from the companion's release (`axross-adb-audio-<version>.jar`, in the release
  archive or downloaded on a click, or run from the companion's APK) is pushed and started over ADB
  with the shell's rights - no app, no install, no consent dialog (ADB is the boundary).
  - Its SHA-256 is pinned and checked before every push and on the phone; it deletes its jar as it
    starts and exits when the connection ends.
  - Details: the companion's
    [docs/ADB-AUDIO.md](https://github.com/c0decave/axross-android-companion/blob/main/docs/ADB-AUDIO.md).
- **On the phone:**
  - *keep playing* (Android 13+, the default): the phone plays on, the sound is here too. Apps that
    refuse capture (`allowAudioPlaybackCapture="false"`) stay on the phone only.
  - *mute*: the phone is quiet; Android routes **all** its sound here, also apps that ask not to be
    captured. Android 11 and 12 can only do this (the remote submix); on Android 11 the phone must be
    unlocked when it starts (the shell's screen comes to the front for a moment).
  - Never calls (voice communication), never the microphone.
- **Sound:** raw PCM, 48 kHz stereo 16-bit (~1.5 Mbit/s, no codec).
  - A jitter buffer keeps 50 ms, so the sound is ~60-80 ms behind the phone (buffer, the output's
    10 ms, the phone's 21 ms capture blocks), steadily.
  - Clock drift (a few hundred ppm) is absorbed by resampling up to 0.5 %.
  - Late sound is dropped; a gap is silence.
- **Output and volume:** any output (ALSA on Linux - PipeWire and PulseAudio via their ALSA plugins;
  CoreAudio; WASAPI), System default unless chosen; choice and volume (0-200 %) are kept. An unplugged
  chosen device stops phone audio and says so - it never jumps to another device.
- **Connection:** retried 5 times (pauses 0.5-8 s); 3 s of silence from the phone counts as dropped.
- **Privacy:** nothing is recorded or saved (recordings stay pictures only); the sound is never
  logged, only that it started or stopped and why.
- **Requirements:** Android 11 (keep playing: 13); Linux `libasound.so.2`.

## Phone screen off while mirroring

The phone's panel dark while it is mirrored here, as scrcpy's `--turn-screen-off`: not locked, not
asleep, view and control go on. [SECURITY](../SECURITY.md#the-phones-screen-off).

- **📴 Phone screen off** in the toolbar toggles it while the view shows the screen (not during the
  capture consent). **Turn the phone's screen off when the view starts** (off by default, kept) does it
  at the first picture.
- **Back on** when you untick it, stop the view, the view fails, the phone is unplugged or the program
  quits.
  - After a crash or a cut cable the helper turns it on itself when its connection ends; if the helper
    is killed, its guard (a second process in its own session) does.
  - The power button pressed twice lights it too - the toggle then goes off and says so.
- **How** (scrcpy's way, the display power call as the shell): Android 8-9 the built-in display; 10-13
  every physical display (a foldable's both); 14+ via the system server's DisplayControl. Android 15's
  `cmd display power-off` is not used (unreliable; nothing would turn it on after a crash).
- **Helper:** `axross-adb-display-<version>.jar`, a companion release asset (built reproducibly in its
  CI, its docs/ADB-DISPLAY.md), beside the program or downloaded on a click (or from the companion's
  APK); checked against the pinned SHA-256 before the push and on the phone, deletes itself as it
  starts. No install, no permission, no companion switch.
- **Limits:** a system restart sets the display up anew (on). Some phones keep the touch screen live
  while the panel is off. Keep the screen on as well, or the screen timeout locks the phone.

## Unlocking the phone from the computer

The live view's toolbar and the Device info tab have **Wake**, **Unlock…** and **Lock**.

| Button | How |
|---|---|
| **Wake** | `input keyevent KEYCODE_WAKEUP` |
| **Lock** | `KEYCODE_SLEEP`; the power key only if the screen is still on after it (`dumpsys power`) |
| **Unlock…**, no secret (swipe) | wakes the phone, reads its lock screen (`dumpsys window policy`, `dumpsys lock_settings`), then `wm dismiss-keyguard` (a swipe up before Android 8) |
| **Unlock…**, PIN or password | typed in a small dialog, sent with `input text` and Enter - plain ASCII only |
| **Unlock…**, pattern | drawn on a 3×3 grid, sent as one gesture (`input motionevent`, Android 10+) where `uiautomator dump` places the pattern view - never a guessed place |

Fingerprint and face can't be given.

- **Security:** this goes through `adb shell input`, not the companion (its switches don't apply).
  Whoever can use this program with the phone attached can type into its lock screen.
- **The secret** is held for one attempt only (moved out of the dialog, undo history removed,
  overwritten after), never logged, saved or shown; it does pass through the phone's shell as a
  command line for that moment.
- **Never repeated by itself;** after **two wrong tries** no more are offered for that phone (Android
  locks out or may wipe after repeated wrong tries). No "remember the PIN".
