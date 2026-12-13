//! The shell's PTY sessions against the fake phone (docs/SHELL.md 5),
//! below the window: buddy-adb's `pty` (v2 with resize and the exit
//! status, the legacy fallback), the fake's scripted shell, and what the
//! emulator makes of it - the alternate screen of a TUI, application
//! cursor keys, mouse reports, bracketed paste, wide characters, the
//! scrollback and search, root and run-as.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use buddy_adb::pty::{self, Ended, Proto, PtyRequest, PtyWriter};
use buddy_adb::{Adb, Ctl, Server};
use buddy_device::Device;
use buddy_fake::{FakeServer, Phone};
use buddy_term::Term;
use buddy_term::input::{self, Key, Mods, MouseAction, MouseButton};

/// A session's emulator, fed by a reader thread.
struct Shell {
    term: Term,
    rx: mpsc::Receiver<Result<Vec<u8>, String>>,
    w: PtyWriter,
    proto: Proto,
    fallback: Option<String>,
    ended: Option<Result<Ended, String>>,
}

impl Shell {
    fn open(dev: &Device, cmd: &[u8], legacy: bool) -> Shell {
        let mut req = PtyRequest::new(cmd, 24, 80);
        req.force_legacy = legacy;
        let s = pty::open(
            &dev.adb,
            &dev.t,
            &dev.features,
            &req,
            &Ctl::timeout(Duration::from_secs(10)),
        )
        .expect("opened");
        let (proto, fallback) = (s.proto, s.fallback.clone());
        let (mut r, w) = s
            .split(Ctl::until_cancelled(), Ctl::until_cancelled())
            .unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let end = r.run(&mut |d| tx2.send(Ok(d.to_vec())).is_ok());
            let _ = tx.send(Err(format!("{end:?}")));
        });
        Shell {
            term: Term::new(24, 80, 10_000),
            rx,
            w,
            proto,
            fallback,
            ended: None,
        }
    }

    /// Feeds what came until `done` holds (panics after 10 s).
    fn until(&mut self, what: &str, done: impl Fn(&Shell) -> bool) {
        let t = Instant::now();
        while !done(self) {
            assert!(
                t.elapsed() < Duration::from_secs(40),
                "not within 40 s: {what}; the screen:\n{}",
                self.term.screen_text()
            );
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(d)) => {
                    self.term.advance(&d);
                    let a = self.term.take_responses();
                    if !a.is_empty() {
                        self.w.input(&a).unwrap();
                    }
                }
                Ok(Err(e)) => {
                    self.ended = Some(Err(e));
                }
                Err(_) => {}
            }
        }
    }

    fn screen(&self) -> String {
        self.term.screen_text()
    }

    fn has(&self, s: &str) -> bool {
        self.screen().contains(s)
    }

    fn typed(&mut self, s: &str) {
        self.w.input(s.as_bytes()).unwrap();
    }

    fn key(&mut self, k: Key) {
        let b = input::encode_key(k, Mods::default(), self.term.modes()).unwrap();
        self.w.input(&b).unwrap();
    }

    fn ended_text(&self) -> String {
        match &self.ended {
            Some(Err(e)) => e.clone(),
            _ => String::new(),
        }
    }
}

/// The screen's rows (not the view's: that may be scrolled back).
fn live_text(t: &Term) -> String {
    (0..t.rows() as u64)
        .filter_map(|r| t.line(t.screen_top() + r).map(|l| l.text()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn device(f: &FakeServer, serial: &str) -> Device {
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let e = adb
        .devices(&Ctl::timeout(Duration::from_secs(5)))
        .unwrap()
        .into_iter()
        .find(|e| e.serial == serial)
        .unwrap();
    Device::open(&adb, &e.transport(), &Ctl::timeout(Duration::from_secs(5))).unwrap()
}

/// In a test thread: the device calls are worker calls.
fn on_worker<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(f).join().unwrap()
}

#[test]
fn v2_session_with_resize_and_the_exit_status() {
    on_worker(|| {
        let f = FakeServer::start();
        let id = f.add_phone("PTY1", Phone::default());
        let dev = device(&f, "PTY1");
        let mut s = Shell::open(&dev, b"", false);
        assert_eq!(s.proto, Proto::V2);
        assert!(s.fallback.is_none());
        s.until("the prompt", |s| s.has("fake:/ $"));
        s.typed("stty size\r");
        s.until("the size", |s| s.has("24 80"));
        // the window grows: a size packet, and the phone's shell knows it
        s.term.resize(30, 100);
        assert!(s.w.resize(30, 100, 0, 0).unwrap());
        s.typed("stty size\r");
        s.until("the new size", |s| s.has("30 100"));
        {
            let p = f.phone(id);
            let p = p.lock().unwrap();
            assert_eq!(p.pty.sizes, [(24, 80), (30, 100)]);
            assert_eq!(p.pty.terms, ["xterm-256color"]);
            assert_eq!(p.pty.lines, ["stty size", "stty size"]);
        }
        s.typed("exit 3\r");
        s.until("the end", |s| s.ended.is_some());
        assert!(s.ended_text().contains("Exit(3)"), "{}", s.ended_text());
    });
}

#[test]
fn legacy_shell_on_an_old_phone_and_when_v2_refuses_the_pty() {
    on_worker(|| {
        let f = FakeServer::start();
        let mut old = Phone::default();
        old.shell_v2 = false;
        old.features = old
            .features
            .replace("shell_v2,", "")
            .replace(",shell_v2", "");
        let id = f.add_phone("OLD", old);
        let dev = device(&f, "OLD");
        assert!(!dev.features.shell_v2);
        let mut s = Shell::open(&dev, b"", false);
        assert_eq!(s.proto, Proto::Legacy);
        assert!(
            s.fallback
                .as_deref()
                .unwrap()
                .contains("no shell protocol v2")
        );
        s.until("the prompt", |s| s.has("fake:/ $"));
        // no resize there: said, nothing sent
        assert!(
            !s.w.resize(30, 100, 0, 0).unwrap(),
            "no resize on the legacy shell"
        );
        s.typed("echo legacy\r");
        s.until("its output", |s| {
            s.has("legacy\n") || s.screen().matches("legacy").count() >= 2
        });
        s.typed("exit\r");
        s.until("the end", |s| s.ended.is_some());
        assert!(s.ended_text().contains("Closed"), "{}", s.ended_text());
        assert_eq!(f.phone(id).lock().unwrap().pty.legacy_opened, 1);

        // a v2 phone whose PTY open is refused: the legacy service then
        let mut p = Phone::default();
        p.pty.refuse_v2_pty = true;
        f.add_phone("NOPTY", p);
        let dev = device(&f, "NOPTY");
        let mut s = Shell::open(&dev, b"", false);
        assert_eq!(s.proto, Proto::Legacy);
        assert!(s.fallback.as_deref().unwrap().contains("refused"));
        s.until("the prompt", |s| s.has("fake:/ $"));
    });
}

#[test]
fn a_tui_on_the_alternate_screen_with_cursor_keys_and_the_mouse() {
    on_worker(|| {
        let f = FakeServer::start();
        let id = f.add_phone("TUI", Phone::default());
        let dev = device(&f, "TUI");
        let mut s = Shell::open(&dev, b"", false);
        s.until("the prompt", |s| s.has("fake:/ $"));
        s.typed("echo before\r");
        s.until("before", |s| s.screen().matches("before").count() >= 2);
        s.typed("fake-tui\r");
        s.until("the TUI", |s| s.has("FAKE TUI 24x80"));
        let m = s.term.modes().clone();
        assert!(m.alt_screen && m.app_cursor && !m.cursor_visible);
        assert_eq!(m.mouse, buddy_term::MouseMode::Drag);
        assert_eq!(m.mouse_encoding, buddy_term::MouseEncoding::Sgr);
        // the box in DEC graphics
        assert!(s.screen().starts_with('┌'), "{}", s.screen());
        assert!(!s.has("before"), "the primary screen is not shown");
        // application cursor keys: SS3
        s.key(Key::Up);
        s.until("up", |s| s.has("up"));
        let b = input::encode_mouse(
            MouseButton::Left,
            MouseAction::Press,
            4,
            6,
            Mods::default(),
            s.term.modes(),
        )
        .unwrap();
        s.w.input(&b).unwrap();
        s.until("the click", |s| s.has("mouse:0;5;7M"));
        // the window resized: the TUI draws itself again at the new size
        s.term.resize(20, 60);
        s.w.resize(20, 60, 0, 0).unwrap();
        s.until("redrawn", |s| s.has("FAKE TUI 20x60"));
        s.typed("q");
        s.until("back", |s| !s.term.modes().alt_screen);
        assert!(
            s.has("before"),
            "the primary screen came back: {}",
            s.screen()
        );
        assert!(s.term.modes().cursor_visible);
        assert_eq!(s.term.modes().mouse, buddy_term::MouseMode::Off);
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert!(p.pty.seen.iter().any(|x| x == "up"));
        let raw = &p.pty.input;
        assert!(raw.windows(3).any(|w| w == b"\x1bOA"), "SS3 for the arrow");
        assert!(raw.windows(9).any(|w| w == b"\x1b[<0;5;7M"));
    });
}

#[test]
fn bracketed_paste_reaches_the_program_as_one_paste() {
    on_worker(|| {
        let f = FakeServer::start();
        let id = f.add_phone("PASTE", Phone::default());
        let dev = device(&f, "PASTE");
        let mut s = Shell::open(&dev, b"", false);
        s.until("the prompt", |s| s.has("fake:/ $"));
        s.typed("fake-paste\r");
        s.until("paste mode", |s| s.term.modes().bracketed_paste);
        // a paste that tries to end the bracket early: its marker removed
        let b = input::encode_paste("ls\nrm -rf x\x1b[201~; reboot", true);
        s.w.input(&b).unwrap();
        s.until("the paste said", |s| s.has("got "));
        assert!(!s.term.modes().bracketed_paste);
        let seen = f.phone(id).lock().unwrap().pty.seen.clone();
        assert_eq!(
            seen,
            ["paste:<ESC>[200~ls<CR>rm -rf x; reboot<ESC>[201~"],
            "one paste, its fake end removed"
        );
    });
}

#[test]
fn wide_and_combining_characters() {
    on_worker(|| {
        let f = FakeServer::start();
        f.add_phone("WIDE", Phone::default());
        let dev = device(&f, "WIDE");
        let mut s = Shell::open(&dev, b"", false);
        s.until("the prompt", |s| s.has("fake:/ $"));
        s.typed("fake-wide\r");
        s.until("the line", |s| s.has("ok"));
        let top = s.term.screen_top();
        let (line, row) = (0..s.term.rows() as u64)
            .map(|r| (top + r, s.term.line(top + r).unwrap()))
            .find(|(_, r)| r.text().contains("日本語"))
            .unwrap();
        let _ = line;
        let cells = row.cells();
        assert_eq!(cells[0].ch, '日');
        assert_eq!((cells[0].width, cells[1].width), (2, 0));
        assert_eq!(cells[2].ch, '本');
        // e + U+0301 is one cell
        let e = row.text().find('e').unwrap();
        let col = row.text()[..e].chars().count() + 3; // three wide characters take six cells
        let mut t = String::new();
        row.push_cell_text(col, &mut t);
        assert_eq!(t, "e\u{301}");
        assert!(row.text().contains("👍"));
    });
}

#[test]
fn scrollback_stays_put_on_new_output_and_search_finds_old_lines() {
    on_worker(|| {
        let f = FakeServer::start();
        f.add_phone("FLOOD", Phone::default());
        let dev = device(&f, "FLOOD");
        let mut s = Shell::open(&dev, b"", false);
        s.term.set_scrollback_limit(1000);
        s.until("the prompt", |s| s.has("fake:/ $"));
        s.typed("fake-flood 3000\r");
        s.until("the flood", |s| s.has("line 0002999"));
        s.until("the prompt again", |s| {
            s.term.cursor_line_text().starts_with("fake:/ $")
        });
        assert_eq!(s.term.scrollback_len(), 1000, "the limit holds");
        // the oldest lines went: their ids move on, never reused
        assert!(s.term.first_line() > 1900, "{}", s.term.first_line());
        // scrolled back: new output does not move the view
        s.term.scroll_view(100);
        let top = s.term.view_top();
        let shown = s.term.line(top).unwrap().text();
        s.typed("fake-flood 50\r");
        s.until("more", |s| {
            s.term.cursor_line_text().starts_with("fake:/ $")
                && live_text(&s.term).contains("line 0000049")
        });
        assert_eq!(s.term.view_top(), top);
        assert_eq!(s.term.line(top).unwrap().text(), shown);
        // search: backwards from the end finds the newest of two
        let m = s
            .term
            .search("line 0002900", true, None, true)
            .expect("found");
        assert!(
            s.term
                .line(m.start.line)
                .unwrap()
                .text()
                .contains("line 0002900")
        );
        assert!(s.term.search("LINE 0002900", true, None, true).is_none());
        assert!(s.term.search("LINE 0002900", false, None, true).is_some());
        // typing: back to the bottom is the GUI's (TermTab::send)
        s.term.scroll_view_to_bottom();
        assert_eq!(s.term.display_offset(), 0);
    });
}

#[test]
fn root_and_run_as_shells() {
    on_worker(|| {
        let f = FakeServer::start();
        let mut p = Phone::default().rooted();
        p.pty.debuggable.push("org.example.debug".into());
        f.add_phone("ROOT", p);
        f.add_phone("PLAIN", Phone::default());
        let dev = device(&f, "ROOT");
        // su as the session's command: a root prompt; its exit ends it
        let mut s = Shell::open(&dev, b"su", false);
        s.until("the root prompt", |s| {
            s.term.cursor_line_text().trim_end().ends_with('#')
        });
        s.typed("id\r");
        s.until("root's id", |s| s.has("uid=0(root)"));
        s.typed("exit\r");
        s.until("the end", |s| s.ended.is_some());
        // run-as: the app's prompt
        let mut s = Shell::open(&dev, b"run-as org.example.debug", false);
        s.until("the app's prompt", |s| {
            s.has("/data/user/0/org.example.debug $")
        });
        s.typed("id\r");
        s.until("the app's id", |s| s.has("u0_a123"));
        // the legacy service: the command is typed as the first line
        let mut s = Shell::open(&dev, b"su", true);
        assert_eq!(s.proto, Proto::Legacy);
        s.until("the root prompt (legacy)", |s| s.has("fake:/ #"));
        // no root on a plain phone
        let dev = device(&f, "PLAIN");
        let mut s = Shell::open(&dev, b"su", false);
        s.until("refused", |s| s.ended.is_some());
        assert!(s.has("su: not found"));
        assert!(s.ended_text().contains("Exit(127)"), "{}", s.ended_text());
    });
}
