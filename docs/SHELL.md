# The shell (0.3.0): a real terminal for the phone

Status: design for 0.3.0, written before the code (branch `shell-030`).
User request, 2026-12-09: "fuer android buddy - full blown shell support
einbauen mit allen features" (full-blown shell support, with all the
features).

Before 0.3.0 the Shell tab ran one command at a time, each on an exec
stream of its own, stdout and stderr apart: no PTY, no terminal emulation,
no interactive programs (`top`, `vi`, `su`, `less` did not work). 0.3.0
makes the tab a terminal: interactive PTY sessions in tabs, a VT emulator,
root and app shells. The old mode stays as "Run command".

## 1. Architecture

```
 phone (adbd)                    worker threads (jobs)                 GUI thread (egui)
 ─────────────                   ─────────────────────                 ─────────────────
 shell,v2,TERM=…,pty:<cmd>  ◄──  pty-in job:  PtyCmd → stdin/resize ◄─ TermTab.input (unbounded,
   (or legacy shell:)             packets (Conn clone)                  never waits; paste capped)
                            ──►  pty-out job: v2 packets → PtyOut   ──► buddy_rt::pipe (Block,
                                  (Opened, Data, Ended{status})          4 MiB / 256 items)
                                                                         │ drained in App::logic
                                                                         ▼ under a time budget
                                                                       buddy_term::Term.advance()
                                                                         │ rows carry a generation
                                                                         ▼
                                                                       TermView: galleys cached per
                                                                       row generation (dirty rows only)
```

- **buddy-adb `pty`** (crates/buddy-adb/src/pty.rs): opens the session.
  - Shell protocol v2 with a PTY:
    `shell,v2,TERM=xterm-256color,pty:<command>` (an empty command is the
    login shell). Window-size packets (id 5, `"<rows>x<cols>,<w>x<h>\0"` as
    adb's own client sends them), stdin packets (id 0), close-stdin (id 4)
    and the exit packet (id 3) with the status.
  - The legacy service `shell:` (an adbd without `shell_v2`, Android < 7,
    or one that refuses the v2 open): adbd gives an empty command a PTY of
    its own. There are no resize and no exit status ("ended, status not
    known"). A root or app shell there types `su` / `run-as <pkg>` as its
    first line, since a legacy `shell:<cmd>` has no PTY.
  - The reader and writer are two handles of one connection
    (`Conn::try_clone`). Each has its own `Ctl`; the session's cancel
    shuts the socket at once.
- **The session's workers** (src/term_session.rs): `start(jobs, dev, kind,
  size) -> PtyHandle`. Two jobs per session. `pty-out` reads and sends
  `PtyOut` into a bounded `buddy_rt::pipe` with `Overflow::Block`, so a
  flood slows the phone's program (as a real PTY does) and never the GUI
  or memory. `pty-in` waits on the input channel in 100 ms slices and
  writes stdin and resize packets.
- **The emulator** (crates/buddy-term, `axross-buddy-term`, `buddy_term`):
  pure Rust. Its only dependency is unicode-width 0.2.3, already in the
  lock and reviewed. No I/O and no threads.
- **The GUI** (src/ui/shell/): it owns each tab's `Term` and feeds it in
  `App::logic` within a time budget (`FEED_BUDGET`, 3 ms a frame across
  all tabs; the rest waits in the pipe). It draws only the visible rows.
  Each row's galley is cached under the row's generation, so a row is laid
  out again only when it changed. Glyphs come from egui's font atlas.
  Nothing on the GUI thread blocks (`scripts/check_gui_thread.py`): input
  goes into an unbounded channel, output comes out of a pipe with
  `try_recv`, and files and phones are touched only by jobs.

## 2. The emulator: own implementation (buddy-term)

| | vt100 0.18.1 | alacritty_terminal 0.26.0 | termwiz 0.23.3 | own (buddy-term) |
|---|---|---|---|---|
| direct deps | itoa, unicode-width, vte | 16 (parking_lot, polling, rustix, signal-hook, regex-automata, miow, windows-sys, …) | 37 (nix, pest, phf, sha2, terminfo, wezterm-*, …) | unicode-width (in the lock, reviewed) |
| new crates for this lock | vte, itoa (+ vte's) | ~12 | ~40 | **0** |
| last release | 2026-10-19 | 2026-04-06 | 2025-03-20 | — |
| scrollback with stable line ids (selection and search survive trimming) | no (view offset only) | yes | yes | yes |
| key, mouse and paste encoding | no | no (alacritty's frontend does it) | yes | yes |
| its own PTY / event loop that we would not use | no | yes (tty, polling, signal-hook) | yes | no |
| limits we control (OSC length, params, title, OSC 52 off) | partly | partly | partly | all |

**Decision: our own implementation.**
- vt100 would still leave key, mouse and paste encoding, selection,
  search, wrapped-line joins and per-row damage to us, and adds a parser
  crate.
- alacritty_terminal and termwiz bring a PTY layer, an event loop and
  dozens of crates that a terminal fed by an ADB socket does not need.
  Every one of those crates must pass the supply-chain gate with a real
  review and stay reviewed on every bump.
- The VT subset a phone's mksh, toybox `top`, `vi`, `less` and ncurses
  programs use is well defined (xterm's ctlseqs), and it is testable byte
  for byte.

**Supply-chain gate:** the lock gains no crate from outside. Only
`axross-buddy-term` (own) is added to the `own` list of
security/supply-chain-cargo.toml; unicode-width 0.2.3 has its reviewed
entry already.

The emulator implements:
- **Parser:** the DEC/VT500 state machine (Paul Williams'), with
  incremental UTF-8. Invalid bytes become U+FFFD. Limits: at most 32
  parameters, an OSC string of at most 4 KiB, and DCS, SOS, PM and APC
  are swallowed.
- **Screen:** primary and alternate screens (1049/1047/47 with the
  1048/DECSC cursor save), scroll regions (DECSTBM), origin mode,
  autowrap with the pending-wrap state, insert mode, tab stops,
  IL/DL/ICH/DCH/ECH/REP, SU/SD, IND/RI/NEL, ED/EL including ED 3, DECSC,
  DECRC, RIS, DECSTR, DECALN and the DEC special-graphics charset.
- **Colours:** SGR with 16, 256 and truecolor (`38;2;r;g;b`,
  `38:2::r:g:b`), bold, dim, italic, underline (incl. double), blink,
  inverse, hidden, strikethrough.
- **Unicode:** wide characters take two cells (with a spacer). Combining
  marks join the cell before them. Zero-width characters are dropped.
- **Modes:** application cursor keys (DECCKM) and keypad (DECKPAM),
  bracketed paste (2004), mouse 9/1000/1002/1003 with the encodings
  default, 1005, 1006 (SGR) and 1015, focus events (1004), cursor visible
  (25), cursor style and blink (DECSCUSR, 12), reverse video (5) and
  alternate scroll (1007, on by default).
- **Answers:** DA1, DA2, DSR 5 and 6 (CPR), and DECRQM for the modes
  above.
- **Never answered or done, for security:** title reports (CSI 21 t),
  colour queries (OSC 4/10/11 queries), OSC 52 clipboard access, and
  font and window manipulation. A phone's output can neither read this
  computer's clipboard nor type into it.
- **OSC 0/1/2 window title:** shown as the tab's name, cleaned and cut to
  80 characters.
- **Scrollback:** a configurable limit (default 10 000 lines, at most
  200 000). Trailing blank cells are trimmed as a row leaves the screen.
  Line ids are absolute (`u64`), so a selection or a search match keeps
  its place while old lines are trimmed. While the view is scrolled back
  it stays on its lines as output comes in. The alternate screen has no
  scrollback.
- **Resize:** no reflow (as xterm). Shrinking pushes the top rows into
  the scrollback, and growing pulls them back.
- **Selection:** by character, by word (double click) or by line (triple
  click). The copied text joins soft-wrapped rows and drops trailing
  blanks.
- **Search:** plain text, with or without case, forwards and backwards
  from a point. It covers the scrollback and the screen, and a match may
  cross a soft wrap.
- **Encoding:** keys (both cursor modes, xterm modifier parameters,
  Ctrl and Alt combos, F1–F12, Home, End, PgUp, PgDn, Insert, Delete,
  BackTab), paste (bracketed or not: a `ESC[201~` inside a paste is
  removed, so the pasted text cannot end the bracket early), mouse
  reports and focus reports.

## 3. Features (all in 0.3.0)

1. **Interactive PTY sessions.**
   - v2 with resize packets sent as the view's size changes. The legacy
     fallback is said in the tab ("legacy shell: no resize, no exit
     status").
   - When the session ends, the tab says so with its status ("exited with
     status 3", "the connection was lost", "the phone went away") and
     offers Restart.
   - Reconnect: when the selected phone comes back and its identity
     (serialno, fingerprint, android_id) is the one before, its tabs
     carry over with their scrollback. The ones that were live start a
     new session, marked by a "reconnected" line. A different phone under
     the same serial gets none of it: the existing identity check of
     chaos BUG-10 decides, and the shell never mixes devices.
2. **VT emulator:** as in section 2.
3. **Input.**
   - Every key with Ctrl and Alt, the function keys, Home, End, PgUp,
     PgDn and the arrows in both cursor modes. IME and typed text arrive
     as egui's Text events.
   - egui turns Ctrl+C, Ctrl+X and Ctrl+V into Copy, Cut and Paste. In
     the terminal, Ctrl+C sends ^C and Ctrl+X sends ^X, and Ctrl+V,
     Shift+Insert and Ctrl+Shift+V paste (Ctrl+Shift+V asks egui for the
     clipboard).
   - Ctrl+Shift+C copies the selection. On macOS, Cmd+C and Cmd+V copy
     and paste, and Ctrl+C is ^C.
   - A paste of several lines asks first and shows them (the count, and
     the first 12 lines). A paste is sent bracketed when the program
     turned 2004 on. A paste of more than 1 MiB is refused.
4. **Scrollback.** The limit is set in the display settings. The wheel and
   the touchpad scroll it (the touchpad's fine delta is added up), and so
   do Shift+PgUp, Shift+PgDn, Shift+Home and Shift+End. In the alternate
   screen without mouse reporting, the wheel sends arrow keys (1007).
   Typing returns the view to the bottom.
5. **Selection and copy.**
   - A drag selects (mouse reporting takes the mouse, and Shift goes
     around it), a double click selects a word, a triple click a line.
   - Copy and Paste are in the context menu. Ctrl+Shift+F opens the
     search bar (Enter next, Shift+Enter previous, case toggle, the
     match count and highlights).
6. **Tabs.**
   - Each phone has its own tabs. A tab's label names the phone (its
     colour and model) and the shell type. Several phones each keep their
     tabs running while another phone is shown.
   - A split view shows two of the phone's tabs side by side.
   - Keys: Ctrl+Shift+T opens a tab, Ctrl+Shift+W closes one, and
     Ctrl+PgUp and Ctrl+PgDn move between tabs. Ctrl+Shift+E leaves the
     terminal (focus to the tab bar).
7. **Shell types.**
   - **Plain:** the adb shell.
   - **Root:** `su` in the PTY. It is offered only when root was detected
     on a worker the way the Boot and root tab does it: a `su` at one of
     `bootroot::SU_PATHS`, or a root app of `bootroot::ROOT_APPS`. It
     opens only on the user's click: no auto-escalation, no `su -c`
     behind the user's back. A root tab has a red "ROOT" marker. A plain
     tab whose prompt line ends in `# ` also gets a red "root prompt"
     marker, since the user typed `su` there.
   - **App:** `run-as <package>`, with the package name checked
     (Android's package-name rule). It is started from the Apps tab
     ("App shell (run-as)") or from the new-tab menu. It is probed first
     (`run-as <pkg> id`), so a non-debuggable app is said plainly and
     opens nothing.
8. **Display settings.** Font (Atkinson Hyperlegible Mono, the design's,
   or Hack, egui's), size 8–32, colour scheme, cursor style (block,
   underline, bar), blink, and the scrollback limit. Each is a default in
   settings.json, and each tab can override them ("this tab only").
   - **Colour schemes:** "Follow the window's theme", one scheme per
     built-in theme (Graphite, Daylight, High contrast, Dark, Light,
     Neon Dusk, Slate, Paper), all derived from that theme's palette
     (sunken ground, ink, and the status colours for the ANSI colours),
     and "xterm".
9. **History and snippets.**
   - **History:** commands from Run command, and the line after the
     prompt when Enter is pressed in a terminal outside the alternate
     screen. It is kept in memory for the run, per tab.
   - **Saved history:** off by default (`shell_history`). When on, it is
     kept per phone, keyed by the hash the log uses for the phone (never
     the serial), in `shell-history.json` beside the settings (at most
     500 commands per phone, written by a worker).
   - **Privacy mode:** keeps none, neither in memory nor on disk, and
     says so.
   - **Clear history** removes this phone's history from memory and from
     the file in one click.
   - **Snippets:** saved commands (name and text) in settings.json.
     Inserting one types it without Enter. A snippet of several lines
     goes through the paste question.
10. **Files into the shell.**
    - A file dropped on the terminal is pushed by a job to /sdcard/Download
      (or the folder set in the display settings) under a free name.
    - Then its quoted path is typed into the terminal without Enter.
      Quoting is POSIX single quoting, so a name with spaces or `'` stays
      one word.
    - A folder is pushed whole and its path typed.
11. **Session logging.**
    - Opt-in, per tab: "Record to file…" with a path field that suggests
      `<PC folder>/shell-<model>-<time>.log`.
    - The file is created new: an existing file is never overwritten
      (the user picks another name). It is written by a worker. The log
      holds the raw output, as `script(1)` writes it.
    - A red "● REC" marker shows on the tab and the terminal while it
      records. It is never on by default and never carried over a restart
      of the program.
12. **Run command:** the old one-shot mode as a sub-mode. Output and
    errors stay apart, the exit status shows, and Cancel works.
13. **Accessibility.**
    - The terminal is one widget for accesskit (role: a multi-line text
      area). Its value is the screen's text (or the selected text), and
      its name is the tab's label.
    - The tab bar is buttons, reachable with Tab, and the keys of item 6
      move between tabs.
    - The keyboard sheet (F1) lists the shell's keys.

## 4. Limits and safety

- The GUI never waits: input is an unbounded channel, but a paste is
  capped at 1 MiB and typed keys are tiny. Output is a bounded pipe.
  Feeding the emulator has a time budget per frame, and the frame
  budgets of tests/gui.rs hold under a flood.
- Memory: the scrollback is capped (lines × trimmed rows). A tab whose
  view is not shown is still fed, so the phone's program never stalls.
- Nothing typed or shown in a shell is logged by the program's own log
  (src/logfile.rs), only the session's start and end and the status.
  History follows privacy mode.
- A phone's output cannot reach this computer's clipboard (no OSC 52)
  and cannot make the terminal answer with the title or colours.
- Root is never escalated by the program: only the user's "Root shell"
  click runs `su`, and Magisk asks on the phone as usual.

## 5. Tests

- **buddy-term unit tests:** the parser, every sequence of section 2, the
  wide and combining characters, the scroll regions, the alternate
  screen, resize, the scrollback and its stable ids, selection, search
  and the encoders. A byte-for-byte replay of a scripted TUI.
- **buddy-fake:** the PTY shell, a scripted fake that is the same on
  Linux, macOS and Windows.
  - It has a line discipline (echo, backspace, ^C, ^D), the interpreter's
    commands, and a prompt `$ ` or `# ` (after `su` on a rooted phone).
  - `run-as <pkg>` for the phone's debuggable packages.
  - Test programs:
    - `fake-tui`: the alternate screen, a box, cursor keys and mouse
      reports echoed.
    - `fake-paste`: 2004 on, what came is shown.
    - `fake-wide`: wide and combining characters.
    - `fake-flood <n>`.
    - `stty size`.
  - Its window size follows the resize packets. The bytes each session
    received are recorded, so the tests can check the exact encoding.
- **Integration (tests/shell_pty.rs):**
  - v2 and legacy;
  - resize;
  - the alternate screen;
  - mouse modes;
  - bracketed paste;
  - wide characters;
  - scrollback behaviour;
  - search;
  - root marker detection;
  - run-as;
  - file drop;
  - reconnect and the device swap;
  - history privacy;
  - logging off by default.
- **GUI (tests/shell_gui.rs, egui_kittest):** real key and pointer events
  into the terminal widget, the paste question, tab keys, the
  accessibility node, and frame budgets under a flood of output (the
  WAIT_SLACK rule).
- **Mutation checks of the guards:** each guard is broken by hand and the
  test that catches it is named in the commit:
  - the paste bracket strip;
  - the package-name check;
  - the identity check on reconnect;
  - privacy keeps no history;
  - logging off by default;
  - the feed budget.
