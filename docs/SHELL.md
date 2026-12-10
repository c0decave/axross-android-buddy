# The shell (0.3.0): a real terminal for the phone

Status: design for 0.3.0, written before the code (branch `shell-030`);
brought in line with the review of 2026-12-09 (/work/review-buddy-shell-030.md,
findings H1-H4, M1-M5, L1-L5 - see section 6).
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
  all tabs; the rest waits in the pipe). The budget is charged by work,
  not by bytes: every operation of the emulator counts the cells it
  touches, `Term::advance_budget` stops right after the operation that
  used up a quantum (32 Ki cells), and the clock is looked at between
  quanta - a few bytes such as `ESC[2J` can cost a screen, and no piece
  of output is fed whole any more (review H1). It draws only the visible rows.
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
- **Answers:** DA1, DA2 (`>41;380;0c`, as a current xterm: an old
  patch level made vim fall back to the X10 mouse encoding - review L4),
  DSR 5 and 6 (CPR), and DECRQM for the modes above. At most 4 KiB of
  answers wait between two takes, and the GUI drops answers while 64 KiB
  wait for the phone; both drops are counted and said in the tab (a
  program that floods queries and never reads cannot grow memory -
  review M3).
- **Never answered or done, for security:** title reports (CSI 21 t),
  colour queries (OSC 4/10/11 queries), OSC 52 clipboard access, and
  font and window manipulation. A phone's output can neither read this
  computer's clipboard nor type into it.
- **OSC 0/1/2 window title:** shown as the tab's name, cleaned and cut to
  80 characters.
- **Bounded work (review H1):** no operation costs more than about two
  screens of cells (measured: at most 2 Mi cells, ~20 ms at 1000x1000,
  the largest grid; the window's grid at 8 pt on a 4K screen is about a
  tenth of it). REP repeats at most one line; SU, SD, IL and DL rotate
  the region's rows once and blank the rows that came round, whatever
  their count; ED, DECALN, RIS and the alternate screen's clear write every
  cell once (rows x cols) - they are charged that. CHT and CBT move at most
  a line's worth of tab stops in one pass and are charged the columns
  passed; insert mode charges the row it moves; a row's combining marks
  are charged when they are looked through; bytes taken one by one (a
  string, an ignored or cancelled sequence) cost a unit per 8, and a CSI
  a unit per parameter (reviews H5, L-4).
  **Nothing goes uncharged by construction:** buddy-term's
  `every_sequence_is_charged_for_its_time` feeds every C0 control, every
  ESC final (with the intermediates the emulator knows), every CSI final
  with each private marker, intermediate and huge parameters, every mode
  and the strings, at 1000x1000, in quanta as the GUI feeds them - until
  at least three quanta are full, so a cheap class must fill one - and
  bounds both the time per charged unit and the time of a full quantum;
  `the_charges_are_what_operations_do` pins each costly part's charge.
- **Scrollback:** a configurable limit (default 10 000 lines, at most
  200 000), and at most 4 Mi cells (64 MiB) whichever comes first:
  a scrollback of full coloured rows is cut by its cells (review L3); a
  row's combining marks count too, each its tuple and text in cells of
  16 bytes (review N2). Trailing blank cells are trimmed as a row leaves the screen.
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
  from a point, in steps (`Searcher`, `search_step`) so the GUI runs a
  few rows a frame. A row is looked at with the query's length of the
  rows after it (a match may cross a soft wrap); a line that is never
  broken (base64, minified code) costs per row what any line does. KMP:
  linear whatever the query, which is cut at 256 characters. The
  highlights look at the rows shown only (review H2).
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
     carry over with their scrollback. The plain and app tabs that were
     live start a new session, marked by a "reconnected" line. A root
     tab does not: it says "the root session ended" and offers "Open
     root shell again" - su runs only on that click (review H4). A
     different phone under the same serial gets none of it: the existing
     identity check of chaos BUG-10 decides, and the shell never mixes
     devices. A phone that comes back while another phone is shown keeps
     its tabs ended, with Restart.
2. **VT emulator:** as in section 2.
3. **Input.**
   - Every key with Ctrl and Alt, the function keys, Home, End, PgUp,
     PgDn and the arrows in both cursor modes. IME and typed text arrive
     as egui's Text events.
   - egui turns Ctrl+C, Ctrl+X and Ctrl+V into Copy, Cut and Paste. In
     the terminal, Ctrl+C sends ^C and Ctrl+X sends ^X, and Ctrl+V and
     Ctrl+Shift+V paste (Ctrl+Shift+V asks egui for the clipboard).
     Shift+Insert pastes on every platform. A setting makes Ctrl+V send
     ^V (vim's block selection, the shell's quoted insert) - Ctrl+Shift+V
     and Shift+Insert paste then. The context menu's "Send key" sends
     ^V, ^C, ^Z, ^\\, ^Q, ^S and Esc whatever the platform keeps.
   - **Ctrl+C, each platform's own rule** (review L-6):
     - **Linux**, as its terminals: Ctrl+C is always ^C; Ctrl+Shift+C
       copies.
     - **Windows**, as Windows Terminal: with a selection Ctrl+C copies it
       (and clears it), without one it is ^C - egui gives Ctrl+C and
       Ctrl+Insert as the same Copy, so they cannot be told apart. A Cut
       with Shift held is Shift+Delete.
     - **macOS:** Cmd+C copies, Ctrl+C is always ^C.
   - "Ctrl+V sends ^V" works with an empty or picture clipboard too: egui
     then gives no Paste, and ^V is sent on the V key's release (with Ctrl
     still held). A paste asked of egui that brings nothing is let go
     after a few frames. Only the plain Ctrl+V sends ^V: Shift+Insert,
     Ctrl+Shift+V, the menu's Paste and the middle click never do, also
     when eframe answers them with a picture (review L-3).
   - Ctrl+Shift+C copies the selection. On macOS, Cmd+C and Cmd+V copy
     and paste, and Ctrl+C is ^C. "Option as Meta" (a setting, off by
     default) makes Option send ESC and the key there.
   - Ctrl+Alt+key is Meta+Ctrl (ESC and the control character), at once
     on every platform: a real AltGr reaches egui as text, not as
     Ctrl+Alt. With "Option as Meta" on macOS, Option+key sends ESC and
     the key only - the Option layer's character is not typed (review N3).
   - While a terminal has the focus, the window's keys (Ctrl+K, Ctrl+P,
     F1, Alt/Ctrl+digits) and its zoom keys (Ctrl+0, Ctrl+=, Ctrl+-) are
     the phone's; Ctrl+Shift+E leaves the terminal. Ctrl+Q still asks to
     quit. Not reachable: the keypad's own keys (egui has none), F13-F24.
   - **The paste question** (reviews H3, M1): a paste asks first when it
     has a line break (CR, LF or CRLF) or any control character but Tab
     - ^O runs the line in mksh and bash, ESC drives vi. It says how many
     lines it is and how many of them end in a line break (each runs),
     names the control characters (^O, ^[, ^?, <U+0085>) and shows every
     line whole - a long one goes on over several rows, in a list that
     scrolls. A middle click's paste always asks. A paste is sent
     bracketed when the program turned 2004 on (a `ESC[201~` inside it
     removed). A paste of more than 1 MiB is refused.
4. **Scrollback.** The limit is set in the display settings. The wheel and
   the touchpad scroll it (the touchpad's fine delta is added up), and so
   do Shift+PgUp, Shift+PgDn, Shift+Home and Shift+End. In the alternate
   screen without mouse reporting, the wheel sends arrow keys (1007).
   Typing returns the view to the bottom.
5. **Selection and copy.**
   - A drag selects (mouse reporting takes the mouse, and Shift goes
     around it), a double click selects a word, a triple click a line.
   - Copy and Paste are in the context menu. A selection of more than
     2000 lines is copied over the next frames (3 ms each, at most
     32 MiB). Ctrl+Shift+F opens the search bar (Enter next, Shift+Enter
     previous, case toggle, highlights); a search runs 3 ms a frame and
     says "searching…" (review H2).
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
     behind the user's back. A root tab has a red "ROOT" marker.
   - **ROOT in a plain tab** (reviews M2 and its confirmation) is the
     tab's state, not its prompt:
     - **adbd as root:** the read-only root check runs `id -u`; 0 (adb
       root, a userdebug build, an emulator) marks every plain tab.
     - **su entered:** at Enter the command is taken from the screen's
       line (so a recalled, edited or pasted line counts; pasted lines
       too), matched by its basename after `exec`, `command`, `env`,
       `nohup`, `busybox` (`/system/xbin/su`, `./su`), and `su -c <a
       shell>`, `sudo su`, `sudo -i/-s`, `sudo <a shell>` count; `su -c
       <cmd>` does not. The next prompt decides: `#` - or one of no known
       kind (zsh themes, a right prompt), at the next Enter: a missing
       warning is worse than an extra one - marks it; `$`, `%` or `>`
       does not. `su <user>` followed by a user prompt clears it, as does
       `exit` (or ^D on an empty line) and a user prompt.
     - A prompt alone, which a program can draw, neither sets nor clears
       it; it stays while a command is typed and in full-screen programs.
     - What clears it (`exit`, `logout`, `su <user>`) counts only when the
       user typed or pasted it: the screen's line at Enter may be a
       program's output, e.g. `tail -f` of a log (review L-2). What sets
       it may come from the screen line (a recalled line).
     - The typed-line tracker skips a key's escape sequence (an arrow,
       Alt+., Alt+Backspace, Alt+digit) and still takes the Enter, ^C or
       ^U after it (review L-1).
     - A session's start and end reset it (review N5).
     - Not caught: aliases (`alias r=su`) and a su typed ahead while
       another command runs.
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
     screen on a line the user typed something on (never a line the
     phone drew alone). It is kept in memory for the run, per phone (all
     its tabs).
   - **Saved history:** off by default (`shell_history`). When on, it is
     kept per phone in `shell-history.json` beside the settings (0600;
     at most 500 commands per phone, written by a worker), keyed by the
     phone's identity - serialno, build fingerprint and android_id, as
     the reconnect check compares them - hashed (SHA-256) with this
     installation's random salt (settings.json), so two phones sharing a
     serial have two histories and a key cannot be confirmed by hashing
     guessed serials (review L1).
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
    - Never into a full-screen program: a drop while one runs is refused,
      and a path whose push ends while one runs is said, not typed.
11. **Session logging.**
    - Opt-in, per tab: "Record to file…" with a path field that suggests
      `<PC folder>/shell-<model>-<time>.log`.
    - The file is created new: an existing file is never overwritten
      (the user picks another name). It is written by a worker. The log
      holds the raw output, as `script(1)` writes it.
    - The file is created 0600 on Unix (review M5; on Windows it gets the
      folder's permissions - the user's profile is private by default).
    - Privacy mode is one flag for the window (review N1), taken in each
      frame before any output goes to a recorder (review L-5): every
      phone's terminals - shown or not - drop their recordings at once,
      the recorder itself writes nothing more once the flag is set, and no
      recording starts while it is.
    - A red "● REC" marker shows on the tab and on the terminal while it
      records. It is never on by default and never carried over a restart
      of the program. Privacy mode stops a recording and refuses a new one.
12. **Run command:** the old one-shot mode as a sub-mode. Output and
    errors stay apart, the exit status shows, and Cancel works.
13. **Accessibility.**
    - The terminal is one widget for accesskit (role: Terminal). Its value
      is the text of the rows shown, made once per change - never the
      scrollback or a selection of it (review H2) - and its name is the
      tab's label.
    - The bell flashes the terminal's edge (not with reduced motion).
    - The tab bar is buttons, reachable with Tab, and the keys of item 6
      move between tabs.
    - The keyboard sheet (F1) lists the shell's keys.

## 4. Limits and safety

- The GUI never waits: input is an unbounded channel, but a paste is
  capped at 1 MiB and typed keys are tiny. Output is a bounded pipe.
  Feeding the emulator has a time budget per frame, and the frame
  budgets of tests/gui.rs hold under a flood.
- No work on the GUI thread scales with the scrollback or with what an
  escape sequence asks for: feeding is charged by work, search and large
  copies run in steps, the highlights and the screen reader's text cover
  the rows shown (review H1, H2).
- Memory: a tab's scrollback holds at most 200 000 lines and 4 Mi cells
  (64 MiB) - with its two screens (at most rows x cols each) and 12 tabs
  per phone. A tab whose view is not shown is still fed, so the phone's
  program never stalls. The terminal's answers are bounded (section 2).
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
- **Mutation checks of the guards** (each broken alone, the named tests
  run; scratchpad scripts `mutate.py`, `mutate2.py`):
  - first round: the paste bracket strip, the package-name check, the
    identity check on reconnect, privacy keeps no history, history off by
    default, no root without a click, a dropped path without Enter, Alt's
    text not typed twice - caught. The feed budget's deadline check was
    claimed here as checked, but the benign flood did not catch its
    removal (review M15): it is checked now by the hostile floods of
    tests/gui.rs (see section 6).
  - second round (after the review, 16 guards): the REP cap, the
    history's and the recording's 0600, the 1 MiB paste cap, no root
    shell offered without root, the feed's quantum and its deadline, the
    answers sent, the paste question's control characters, a root tab
    waiting after a reconnect, the root marker not from a prompt, the
    answer queue's cap and the emulator's, ICH on wide characters, the
    stepped search and the copy over frames - all caught.

## 6. The review of 2026-12-09

The independent review (NO-SHIP, 6/10) found the following; each is fixed
and tested:

- **H1** hostile output froze the GUI (REP, SU, DECALN, IL/DL, ED cost up
  to 874 ms a 16 KiB piece): work-charged feeding, REP one line, rotated
  scrolling; tests: buddy-term `every_operation_costs_at_most_a_few_screens`,
  `the_budget_is_charged_per_operation`, `rep_is_one_line_at_most`;
  tests/gui.rs `hostile_output_stays_within_the_frame_budget`.
- **H2** search, highlights, Select all and the screen reader's text were
  whole-scrollback work per keystroke or frame: stepped search, row
  windows, KMP, the 256-character cap, view-only highlights and
  accessibility text, copies over frames; test:
  `search_and_select_all_on_a_full_scrollback_stay_within_the_frame_budget`.
- **H3** the paste question missed control characters; **M1** it cut
  lines and missed CR: section 3.3; tests `pastes_that_ask_and_how_they_show`,
  `control_characters_in_a_paste_ask_and_show`.
- **H4** a reconnect ran su again: `a_root_shell_is_not_started_again_by_a_reconnect`.
- **M2** the root marker followed the prompt: section 3.7;
  `root_is_marked_offered_only_when_found_and_never_started_alone`.
- **M3** answers could pile up: section 2; `answers_are_bounded`,
  `answers_to_a_query_flood_are_bounded`.
- **M4** ICH on a wide character left a lone half: `inserting_onto_a_wide_character`
  and the pairing invariant in the fuzz.
- **M5** recordings were world-readable: 0600, checked in the recording test.
- **L1** history keyed by the serial's hash; **L2** keys (section 3.3);
  **L3** scrollback memory; **L4** DA2, the pending piece's offset, the
  bell, REC on the terminal, privacy and recording, per-phone history,
  history from typed lines, drops into full-screen programs; **L5** the
  middle click's paste asks.
- Mutation survivors of the review, now caught: M7 (REP cap), M9
  (history 0600), M11 (1 MiB paste cap), M13 (root shell offered without
  root), M15 (the feed budget: by the hostile floods), M18 (answers
  reaching the phone, `the_terminals_answers_reach_the_phone`).

## 7. The confirmation review of 2026-12-09

NO-SHIP, 8/10; each finding fixed and tested:

- **H5** RIS and CHT/CBT charged (nearly) nothing: RIS is charged two
  screens and blanks the rows in place; CHT/CBT move at most a line's
  worth in one pass, charged per column; the audit also charges insert
  mode, a row's combining marks, TBC and bytes taken one by one. The three
  sequences are in buddy-term's HOSTILE list, its fuzz alphabet and the
  GUI flood (`hostile_output_stays_within_the_frame_budget`);
  `every_sequence_is_charged_for_its_time` checks every sequence by time.
- **N1** privacy mode stops every recording: `privacy_mode_stops_a_recording_out_of_sight`.
- **N2** marks count in the scrollback's cells: `combining_marks_count_in_the_scrollback`.
- **N3** Option as Meta types no Option character: `option_as_meta_types_no_option_character` (macOS).
- **N4** ^V with an empty clipboard, unanswered pastes let go, one Ctrl+C
  rule, Ctrl+Alt at once: `middle_click_shift_insert_and_an_empty_clipboard`.
- **N5** the root state resets with the session: `a_session_end_resets_root`.
- **N6** the highlights are borrowed, a copy whose selection went says so,
  the salt is the system's randomness.
- **M2** the recommendation adopted (section 3.7): `root_from_the_line_at_enter`,
  `unknown_prompts_and_one_commands`, `a_pasted_su`, `adbd_as_root_marks_plain_tabs`.
- Mutation survivors, now with tests: the privacy stop (above), the middle
  click's question and Shift+Insert (above), the history salt
  (`the_history_key_depends_on_the_salt`), the copy cap
  (`a_copy_takes_at_most_its_cap`), the line selection's cap
  (`a_line_selection_is_capped`).
- Third mutation round (17 guards, scratchpad `mutate3.py`): all caught
  but one equivalent mutant - removing CHT's `n.min(cols)` changes
  nothing, as its single pass stops at the last column anyway.

## 8. The second confirmation review of 2026-12-10

SHIP, 8.5/10; its six Lows folded in, each with a test:

- **L-1** a Meta key's escape swallowed the next Enter or ^C:
  `meta_keys_do_not_swallow_enter`.
- **L-2** phone output at Enter could clear ROOT: clearing takes typed
  commands only - `output_at_enter_does_not_clear_root`.
- **L-3** a requested paste of a picture sent ^V:
  `ctrl_v_setting_sends_one_v_and_only_for_ctrl_v` (also: one ^V, not
  two, for a plain Ctrl+V).
- **L-4** byte-wise input and long CSI cost ~10 ms a quantum: a unit per
  8 bytes, CSI per parameter; the timing test fills three quanta of every
  sequence; `the_charges_are_what_operations_do` kills the six charge
  mutants (CHT, CBT, insert mode and print's marks, the mark scan, TBC,
  print_ascii's marks).
- **L-5** privacy is synced before the shell's feed.
- **L-6** Linux Ctrl+C is always ^C: `the_copy_rule_of_each_platform`.
- Survivors: RIS's marks and wraps (`ris_is_a_fresh_terminal`, a
  differential of 400 rounds), the copy cap's content
  (`a_copy_takes_at_most_its_cap` checks the copied text), the history's
  touched-line guard (`a_line_the_phone_drew_is_not_history`).
