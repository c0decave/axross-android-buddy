# Settings, themes and designs

Part of the [full README](README-full.md#keys-and-settings).

## Contents

[What is kept](#what-is-kept) · [The design rule](#the-design-rule) · [Appearance](#appearance) ·
[Custom themes](#custom-themes)

## What is kept

**Settings** (**Ctrl+,**: the trust switch, privacy mode, previews, the conflict rule, the PC folder,
hidden files, the ".." row, the window's size, the appearance) are kept between runs in the user's
config folder. Each feature's own switches are described with it.

## The design rule

One rule (0.2.0): **amber is you, blue is the phone**.

- **The accent** marks what you do and choose (the main button, the current page, the picked row, your
  messages, the focus ring); **the cool colour** marks what a phone reports (readings, live state,
  unread counts, progress).
- Everything else is graphite (dark) or cool paper (light) in three steps with hairlines, no shadows.
- Status colours (ok, warn, bad) only for status, always with a word and a glyph.
- **Faces:** **Host Grotesk** for reading, **Atkinson Hyperlegible Mono** for measurements (both SIL
  OFL 1.1, bundled; Greek and Cyrillic fall back to egui's Ubuntu-Light).

## Appearance

**Settings → Appearance** (a preview each) changes the look at once.

| Theme | What |
|---|---|
| **Follow system** | Graphite or Daylight, switched live |
| **Graphite**, **Daylight** | the dark and light defaults |
| **High contrast** | every text at least 7:1, WCAG AAA |
| **Dark**, **Light**, **Neon Dusk** (violet night, pink and cyan), **Slate** (calm grey-blue), **Paper** (warm light) | 0.1's themes in the new system, each with its own "you" and "phone" colours |

- **Also:** **scale** (90–150 %), **density** (comfortable or compact), **corner rounding** (0–12 pt),
  **Reduce motion** (follows the system until set here).
- **Keys:** **Ctrl+plus** / **Ctrl+minus** scale, **Ctrl+0** back to 100 %. **Reset appearance**
  (Settings and the `…` menu).
- An unknown value falls back to the default and says so; a page too big at a large scale scrolls.
- **Warning colours** (destructive fastboot changes, root, the system CA, "same serial twice") are a
  clear red in every theme.
- **Contrast:** every read pair reaches WCAG AA (4.5:1 text, 3:1 field edges and focus ring; 7:1 in
  High contrast), tested for each built-in theme.

## Custom themes

In `themes.toml` next to the settings file, read at start and by **Reload custom themes**:

| System | Path |
|---|---|
| Linux | `~/.config/axross-android-buddy/themes.toml` |
| macOS | `~/Library/Application Support/axross-android-buddy/themes.toml` |
| Windows | `%APPDATA%\axross-android-buddy\themes.toml` |

```toml
[themes.harbour]          # the id: a-z, 0-9 and -, at most 32
name = "Harbour"          # shown in the menus (1-40 characters)
base = "graphite"         # graphite, daylight, high-contrast, dark, light, neon-dusk, slate or paper
# dark = true             # optional: egui's dark or light widgets (else the base's)

[themes.harbour.colors]   # any of the tokens below, as "#rrggbb"
bg = "#10202a"
raised = "#132631"
ink = "#e8f0f4"
accent = "#2f7fa8"
```

Colours not given are the base theme's. Tokens:

| Group | Tokens |
|---|---|
| frame and grounds | `chrome`, `bg`, `raised`, `raised_2`, `sunken`; hairlines `rule`, `rule_strong` |
| text | `ink`, `ink_2`, `muted` |
| you | `accent`, `accent_hover`, `accent_ink` (text on the accent), `accent_strong` (the accent as text or a ring), `accent_soft` (the picked row, your messages) |
| the phone | `cool`, `cool_soft` |
| status | `ok`, `ok_soft`, `warn`, `warn_soft`, `bad`, `bad_soft`; the gate's button `bad_fill`, `bad_ink`; `focus` |
| other | avatars `avatar_0` … `avatar_7`, `avatar_ink`; the pairing QR `qr_paper`, `qr_ink`; `scrim` (behind dialogs) |

**Checked:**

- Every problem is named in a notice; one bad value never stops the rest.
- Not `#rrggbb` or an unknown name: left out (the base's used).
- Unreadable text on its background: the theme is left out.
- A danger colour, gate banner or gate button that is not a clear readable red: the base's. An
  unreadable primary button label: the base's.
- Pairs below WCAG AA are named. At most 32 themes, 256 KiB.

### A themes.toml of 0.1

It still loads; old names map to new ones, named in a notice (a new name beside an old one wins).
`row_stripe` is read and not used.

| New | Old names |
|---|---|
| `raised` | `window`, `faint`, `widget`, `widget_active`, `bubble_in` |
| `sunken` | `extreme`, `code`, `shell_bg` |
| `raised_2` | `widget_hover` |
| `ink` | `text`, `text_strong`, `danger_text`, `bubble_text`, `row_file`, `shell_text`, `shell_cmd`, `notice_text`, `alert_text` |
| `muted` | `text_weak`, `log_verbose` |
| `rule_strong` | `widget_stroke`, `view_frame` |
| `accent_ink` | `accent_text` |
| `cool` | `hyperlink`, `info`, `row_dir`, `log_debug` |
| `bad` | `error`, `danger`, `shell_err`, `log_error` |
| `bad_soft` | `danger_bg`, `alert_bg` |
| `cool_soft` | `notice_bg` |
| `accent_soft` | `bubble_out` |
| `ok` | `log_info` |
| `warn` | `log_warn` |
| `scrim` | `overlay_bg` |
| `accent` | `overlay_text` |
