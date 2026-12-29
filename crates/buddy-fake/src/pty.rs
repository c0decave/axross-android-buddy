//! The phone's interactive shell with a PTY (0.3.0, docs/SHELL.md): a
//! scripted fake, the same on Linux, macOS and Windows - a line discipline
//! (echo, backspace, ^C, ^D), a prompt (`$ `, `# ` after `su` on a rooted
//! phone, `run-as <pkg>` for the debuggable packages), the fake's command
//! interpreter for anything else, and a few programs for the tests: a TUI
//! on the alternate screen that reports keys and mouse, a bracketed-paste
//! reader, wide characters, a flood of lines and a title.
//!
//! Both services: the shell protocol v2 with `pty` (stdin, window-size and
//! close-stdin packets in; stdout and exit packets out) and the legacy
//! `shell:` stream (raw bytes both ways, no size, no status).

use std::io::{self, Read};
use std::time::Duration;

use crate::shell::{Sink, run_script};
use crate::{Peer, Slot};

/// The PTY shells' state of a phone.
#[derive(Clone, Debug, Default)]
pub struct FakePty {
    /// Sessions opened (v2 and legacy) and of those the legacy ones.
    pub opened: u32,
    pub legacy_opened: u32,
    /// Sessions running now.
    pub live: u32,
    /// Every window size received, in order (rows, cols).
    pub sizes: Vec<(u16, u16)>,
    /// The TERM each v2 session was opened with.
    pub terms: Vec<String>,
    /// Every byte typed into any session (at most 1 MiB kept).
    pub input: Vec<u8>,
    /// The lines entered at a prompt, as entered.
    pub lines: Vec<String>,
    /// Packages `run-as` works for (debuggable apps).
    pub debuggable: Vec<String>,
    /// The v2 open with `pty` is refused (a phone whose v2 PTY is broken).
    pub refuse_v2_pty: bool,
    /// adbd runs as root: `id -u` says 0, the prompt is `#`.
    pub adbd_root: bool,
    /// What the TUI and the paste reader saw (keys, mouse reports, pastes),
    /// one entry each.
    pub seen: Vec<String>,
}

/// The kept typed bytes' limit.
const MAX_INPUT: usize = 1 << 20;

/// `shell,v2,<opts>:<cmd>` with `pty` among the options: (options, cmd).
pub(crate) fn v2_pty(service: &[u8]) -> Option<(String, &[u8])> {
    let rest = service.strip_prefix(b"shell,v2,")?;
    let colon = rest.iter().position(|&c| c == b':')?;
    let opts = String::from_utf8_lossy(&rest[..colon]).into_owned();
    opts.split(',')
        .any(|o| o == "pty")
        .then_some((opts, &rest[colon + 1..]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wire {
    V2,
    Legacy,
}

/// What came from the client.
enum In {
    Data(Vec<u8>),
    Size(u16, u16),
    /// Close-stdin, or the stream's end.
    End,
    /// Nothing within the wait.
    Idle,
}

struct Io<'a> {
    peer: &'a mut Peer,
    wire: Wire,
}

impl Io<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        if b.is_empty() {
            return Ok(());
        }
        match self.wire {
            Wire::V2 => {
                for chunk in b.chunks(64 * 1024) {
                    let mut m = vec![1u8];
                    m.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
                    m.extend_from_slice(chunk);
                    self.peer.send(&m)?;
                }
                Ok(())
            }
            Wire::Legacy => self.peer.send(b),
        }
    }

    fn exit(&mut self, status: i32) -> io::Result<()> {
        if self.wire == Wire::V2 {
            self.peer.send(&[3, 1, 0, 0, 0, status as u8])?;
        }
        Ok(())
    }

    fn read(&mut self, wait: Duration) -> io::Result<In> {
        buddy_adb::conn::timeout_set(self.peer.stream.set_read_timeout(Some(wait)))?;
        let r = match self.wire {
            Wire::Legacy => {
                let mut b = vec![0u8; 16 * 1024];
                match self.peer.stream.read(&mut b) {
                    Ok(0) => Ok(In::End),
                    Ok(n) => {
                        b.truncate(n);
                        Ok(In::Data(b))
                    }
                    Err(e) => Err(e),
                }
            }
            Wire::V2 => {
                let mut head = [0u8; 5];
                match self.peer.stream.read(&mut head[..1]) {
                    Ok(0) => Ok(In::End),
                    Ok(_) => {
                        // (the rest of a packet comes at once: no timeout)
                        buddy_adb::conn::timeout_set(self.peer.stream.set_read_timeout(None))?;
                        self.peer.read_exact(&mut head[1..])?;
                        let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
                        if len > 1 << 20 {
                            return Err(io::ErrorKind::InvalidData.into());
                        }
                        let mut data = vec![0u8; len];
                        self.peer.read_exact(&mut data)?;
                        match head[0] {
                            0 => Ok(In::Data(data)),
                            4 => Ok(In::End),
                            5 => Ok(parse_size(&data)
                                .map(|(r, c)| In::Size(r, c))
                                .unwrap_or(In::Idle)),
                            _ => Err(io::ErrorKind::InvalidData.into()),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
        };
        let _ = self.peer.stream.set_read_timeout(None);
        match r {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(In::Idle)
            }
            // (a reset is an end too: the client went)
            Err(e) if e.kind() != io::ErrorKind::InvalidData => Ok(In::End),
            r => r,
        }
    }
}

/// `"<rows>x<cols>,<w>x<h>\0"`.
fn parse_size(b: &[u8]) -> Option<(u16, u16)> {
    let s = std::str::from_utf8(b).ok()?.trim_end_matches('\0');
    let (rc, _) = s.split_once(',').unwrap_or((s, ""));
    let (r, c) = rc.split_once('x')?;
    Some((r.parse().ok()?, c.parse().ok()?))
}

/// A shell level: the login shell, `su` or `run-as`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Level {
    Shell,
    Root,
    App(String),
}

struct Session<'a> {
    slot: &'a Slot,
    io: Io<'a>,
    rows: u16,
    cols: u16,
    levels: Vec<Level>,
    line: Vec<u8>,
    /// An escape sequence being swallowed at the prompt.
    esc: Option<Vec<u8>>,
    status: i32,
    /// The session was opened with a command that pushed a level: it ends
    /// when that level is left.
    end_with_level: bool,
}

/// Serves one PTY session to its end.
pub(crate) fn serve(
    peer: &mut Peer,
    slot: &Slot,
    wire: Wire,
    opts: &str,
    cmd: &[u8],
) -> io::Result<()> {
    {
        let mut p = slot.phone.lock().unwrap();
        p.pty.opened += 1;
        p.pty.live += 1;
        if wire == Wire::Legacy {
            p.pty.legacy_opened += 1;
        }
        if let Some(t) = opts.split(',').find_map(|o| o.strip_prefix("TERM=")) {
            p.pty.terms.push(t.to_owned());
        }
    }
    let mut s = Session {
        slot,
        io: Io { peer, wire },
        rows: 24,
        cols: 80,
        levels: vec![Level::Shell],
        line: Vec::new(),
        esc: None,
        status: 0,
        end_with_level: false,
    };
    let r = s.run(cmd);
    slot.phone.lock().unwrap().pty.live -= 1;
    r
}

impl Session<'_> {
    fn prompt(&mut self) -> io::Result<()> {
        let adbd_root = self.slot.phone.lock().unwrap().pty.adbd_root;
        let p = match self.levels.last() {
            Some(Level::Root) => "fake:/ # ".to_owned(),
            Some(Level::Shell) if adbd_root => "fake:/ # ".to_owned(),
            Some(Level::App(pkg)) => format!("fake:/data/user/0/{pkg} $ "),
            _ => "fake:/ $ ".to_owned(),
        };
        self.io.write(p.as_bytes())
    }

    fn note_input(&self, b: &[u8]) {
        let mut p = self.slot.phone.lock().unwrap();
        if p.pty.input.len() + b.len() <= MAX_INPUT {
            p.pty.input.extend_from_slice(b);
        }
    }

    fn seen(&self, what: String) {
        self.slot.phone.lock().unwrap().pty.seen.push(what);
    }

    fn size(&mut self, r: u16, c: u16) {
        self.rows = r;
        self.cols = c;
        self.slot.phone.lock().unwrap().pty.sizes.push((r, c));
    }

    /// The next input, sizes taken in on the way; None at the end.
    fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            match self.io.read(Duration::from_millis(200))? {
                In::Data(d) => {
                    self.note_input(&d);
                    return Ok(Some(d));
                }
                In::Size(r, c) => self.size(r, c),
                In::End => return Ok(None),
                In::Idle => {}
            }
        }
    }

    fn run(&mut self, cmd: &[u8]) -> io::Result<()> {
        // (v2: the client's window size comes first)
        let mut early = None;
        if self.io.wire == Wire::V2 {
            match self.io.read(Duration::from_millis(500))? {
                In::Size(r, c) => self.size(r, c),
                In::Data(d) => {
                    self.note_input(&d);
                    early = Some(d);
                }
                In::End => return self.io.exit(0),
                In::Idle => {}
            }
        }
        if !cmd.is_empty() {
            let line = String::from_utf8_lossy(cmd).into_owned();
            let depth = self.levels.len();
            if !self.exec(&line)? {
                return self.io.exit(self.status);
            }
            if self.levels.len() == depth {
                // (a command, not a shell: its status ends the session)
                return self.io.exit(self.status);
            }
            self.end_with_level = true;
        }
        self.prompt()?;
        while let Some(data) = match early.take() {
            Some(d) => Some(d),
            None => self.next()?,
        } {
            for &b in &data {
                if !self.key(b)? {
                    return self.io.exit(self.status);
                }
            }
        }
        self.io.exit(self.status)
    }

    /// One typed byte at the prompt; false: the session ends.
    fn key(&mut self, b: u8) -> io::Result<bool> {
        if let Some(seq) = &mut self.esc {
            // (an escape sequence - an arrow key, a paste's bracket - is
            // swallowed whole: the fake has no line editing)
            seq.push(b);
            let done = (seq.len() == 2 && b != b'[' && b != b'O')
                || (seq.len() > 2 && (0x40..=0x7e).contains(&b))
                || seq.len() > 32;
            if done {
                self.esc = None;
            }
            return Ok(true);
        }
        match b {
            0x1b => self.esc = Some(vec![b]),
            b'\r' | b'\n' => {
                self.io.write(b"\r\n")?;
                let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
                self.slot.phone.lock().unwrap().pty.lines.push(line.clone());
                if !self.exec(&line)? {
                    return Ok(false);
                }
                if self.end_with_level && self.levels.len() == 1 {
                    return Ok(false);
                }
                self.prompt()?;
            }
            0x03 => {
                self.line.clear();
                self.io.write(b"^C\r\n")?;
                self.status = 130;
                self.prompt()?;
            }
            0x04 if self.line.is_empty() => {
                self.io.write(b"\r\n")?;
                return self.leave(0);
            }
            0x7f | 0x08 => {
                if !self.line.is_empty() {
                    // (a whole UTF-8 character)
                    while let Some(c) = self.line.pop() {
                        if c & 0xC0 != 0x80 {
                            break;
                        }
                    }
                    self.io.write(b"\x08 \x08")?;
                }
            }
            0x20..=0xff | b'\t' => {
                self.line.push(b);
                self.io.write(&[b])?;
            }
            _ => {}
        }
        Ok(true)
    }

    /// `exit`, ^D: the level is left; false when it was the last one (or
    /// the one the session was opened with).
    fn leave(&mut self, status: i32) -> io::Result<bool> {
        self.status = status;
        if self.levels.len() > 1 {
            self.levels.pop();
            if self.end_with_level && self.levels.len() == 1 {
                return Ok(false);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Runs a line; false: the session ends.
    fn exec(&mut self, line: &str) -> io::Result<bool> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some(&first) = words.first() else {
            return Ok(true);
        };
        match first {
            "exit" => {
                let st = words
                    .get(1)
                    .and_then(|w| w.parse().ok())
                    .unwrap_or(self.status);
                return self.leave(st);
            }
            "su" if words.len() == 1 => {
                if self.slot.phone.lock().unwrap().su {
                    self.levels.push(Level::Root);
                    self.status = 0;
                } else {
                    self.io.write(b"su: not found\r\n")?;
                    self.status = 127;
                }
            }
            "run-as" if words.len() >= 2 => {
                let pkg = words[1];
                let (known, debuggable) = {
                    let p = self.slot.phone.lock().unwrap();
                    (
                        p.packages.iter().any(|x| x.name == pkg)
                            || p.pty.debuggable.iter().any(|x| x == pkg),
                        p.pty.debuggable.iter().any(|x| x == pkg),
                    )
                };
                if !known {
                    self.out(format!("run-as: unknown package: {pkg}\n").as_bytes())?;
                    self.status = 1;
                } else if !debuggable {
                    self.out(format!("run-as: package not debuggable: {pkg}\n").as_bytes())?;
                    self.status = 1;
                } else if words.len() == 2 {
                    self.levels.push(Level::App(pkg.to_owned()));
                    self.status = 0;
                } else if words[2] == "id" {
                    self.out(b"uid=10123(u0_a123) gid=10123(u0_a123)\n")?;
                    self.status = 0;
                } else {
                    let rest = words[2..].join(" ");
                    self.script(&rest)?;
                }
            }
            "id" if words.len() == 1 => {
                let t: &[u8] = match self.levels.last() {
                    Some(Level::Root) => b"uid=0(root) gid=0(root) context=u:r:magisk:s0\n",
                    Some(Level::App(_)) => b"uid=10123(u0_a123) gid=10123(u0_a123)\n",
                    _ => b"uid=2000(shell) gid=2000(shell)\n",
                };
                self.out(t)?;
                self.status = 0;
            }
            "stty" if words.get(1) == Some(&"size") => {
                let t = format!("{} {}\n", self.rows, self.cols);
                self.out(t.as_bytes())?;
                self.status = 0;
            }
            "fake-wide" => {
                self.out("日本語 e\u{301} 👍 ok\n".as_bytes())?;
                self.status = 0;
            }
            "fake-title" => {
                let t = words[1..].join(" ");
                self.io.write(format!("\x1b]2;{t}\x07").as_bytes())?;
                self.status = 0;
            }
            "fake-flood" => {
                let n: usize = words.get(1).and_then(|w| w.parse().ok()).unwrap_or(1000);
                let mut buf = Vec::with_capacity(64 * 1024);
                for i in 0..n {
                    buf.extend_from_slice(
                        format!("line {i:07} \x1b[32mgreen\x1b[0m the quick brown fox\r\n")
                            .as_bytes(),
                    );
                    if buf.len() >= 60 * 1024 {
                        self.io.write(&buf)?;
                        buf.clear();
                    }
                }
                self.io.write(&buf)?;
                self.status = 0;
            }
            // the terminal's answers reach the phone: a cursor position
            // report asked for and said back (toybox top's size probe)
            "fake-cpr" => {
                self.io.write(b"\x1b[999C\x1b[999B\x1b[6n")?;
                let mut got: Vec<u8> = Vec::new();
                while !got.contains(&b'R') && got.len() < 64 {
                    let Some(d) = self.next()? else {
                        return Ok(false);
                    };
                    got.extend_from_slice(&d);
                }
                let shown = String::from_utf8_lossy(&got).replace('\x1b', "<ESC>");
                self.seen(format!("cpr:{shown}"));
                self.io.write(format!("\r\ncpr {shown}\r\n").as_bytes())?;
                self.status = 0;
            }
            // a flood of one expensive sequence (the GUI's frame budget)
            "fake-flood-seq" => {
                let seq: &[u8] = match words.get(1).copied().unwrap_or("") {
                    "rep" => b"x\x1b[65535b",
                    "su" => b"\x1b[999S",
                    "sd" => b"\x1b[999T",
                    "decaln" => b"\x1b#8",
                    "il" => b"\x1b[999L",
                    "dl" => b"\x1b[999M",
                    "ed" => b"\x1b[2J",
                    "ich" => b"\x1b[999@",
                    "alt" => b"\x1b[?1049h\x1b[?1049l",
                    "ris" => b"\x1bc",
                    "cht" => b"\x1b[65535I",
                    "cbt" => b"\x1b[65535Z",
                    _ => b"x",
                };
                let n: usize = words.get(2).and_then(|w| w.parse().ok()).unwrap_or(10_000);
                let chunk: Vec<u8> = seq.iter().copied().cycle().take(seq.len() * 2000).collect();
                let mut sent = 0;
                while sent < n {
                    self.io.write(&chunk)?;
                    sent += 2000;
                }
                self.io
                    .write(b"\x1b[?1049l\x1b[r\x1b[H\x1b[2Jflood done\r\n")?;
                self.status = 0;
            }
            // queries without end, the input never read (review M3)
            "fake-query-flood" => {
                let n: usize = words.get(1).and_then(|w| w.parse().ok()).unwrap_or(100_000);
                let chunk = b"\x1b[c".repeat(4096);
                let mut sent = 0;
                while sent < n {
                    self.io.write(&chunk)?;
                    sent += 4096;
                }
                self.io.write(b"queries done\r\n")?;
                self.status = 0;
            }
            "fake-tui" => return self.tui(words.get(1) != Some(&"nomouse")),
            "fake-paste" => return self.paste(),
            _ => self.script(line)?,
        }
        Ok(true)
    }

    /// Output with `\n` as the PTY's `\r\n`.
    fn out(&mut self, b: &[u8]) -> io::Result<()> {
        let mut o = Vec::with_capacity(b.len() + 16);
        for &c in b {
            if c == b'\n' {
                o.push(b'\r');
            }
            o.push(c);
        }
        self.io.write(&o)
    }

    fn script(&mut self, line: &str) -> io::Result<()> {
        let mut cap = Merged(Vec::new());
        self.status = run_script(self.slot, line.as_bytes(), &mut cap)?;
        let b = std::mem::take(&mut cap.0);
        self.out(&b)
    }

    /// A full-screen program: the alternate screen, application cursor
    /// keys, a box in DEC graphics, keys and (with `mouse`) mouse reports
    /// said on its last line; `q` ends it.
    fn tui(&mut self, mouse: bool) -> io::Result<bool> {
        self.io.write(b"\x1b[?1049h\x1b[?1h\x1b[?25l")?;
        if mouse {
            self.io.write(b"\x1b[?1002h\x1b[?1006h")?;
        }
        self.draw_tui("ready")?;
        loop {
            let Some(data) = self.next_or_resize()? else {
                return Ok(false);
            };
            let Some(data) = data else {
                self.draw_tui("resized")?;
                continue;
            };
            let mut what = Vec::new();
            let mut i = 0;
            let mut quit = false;
            while i < data.len() {
                let rest = &data[i..];
                let (name, used) = key_name(rest);
                if name == "q" {
                    quit = true;
                    break;
                }
                what.push(name);
                i += used.max(1);
            }
            for w in &what {
                self.seen(w.clone());
            }
            if quit {
                break;
            }
            let last = what.last().cloned().unwrap_or_default();
            self.draw_tui(&last)?;
        }
        self.io
            .write(b"\x1b[?25h\x1b[?1006l\x1b[?1002l\x1b[?1l\x1b[?1049l")?;
        self.status = 0;
        Ok(true)
    }

    /// The next input, or Some(None) for a resize; None at the end.
    fn next_or_resize(&mut self) -> io::Result<Option<Option<Vec<u8>>>> {
        loop {
            match self.io.read(Duration::from_millis(200))? {
                In::Data(d) => {
                    self.note_input(&d);
                    return Ok(Some(Some(d)));
                }
                In::Size(r, c) => {
                    self.size(r, c);
                    return Ok(Some(None));
                }
                In::End => return Ok(None),
                In::Idle => {}
            }
        }
    }

    fn draw_tui(&mut self, status: &str) -> io::Result<()> {
        let (r, c) = (self.rows.max(3) as usize, self.cols.max(4) as usize);
        let mut o = String::from("\x1b[H\x1b[2J\x1b(0");
        o.push('l');
        o.push_str(&"q".repeat(c - 2));
        o.push('k');
        for row in 2..r - 1 {
            o.push_str(&format!("\x1b[{row};1Hx\x1b[{row};{c}Hx"));
        }
        o.push_str(&format!("\x1b[{};1Hm", r - 1));
        o.push_str(&"q".repeat(c - 2));
        o.push('j');
        o.push_str("\x1b(B");
        o.push_str(&format!("\x1b[2;3HFAKE TUI {}x{}", self.rows, self.cols));
        o.push_str(&format!("\x1b[{r};1H\x1b[7m{status}\x1b[0m\x1b[K"));
        self.io.write(o.as_bytes())
    }

    /// Bracketed paste on; what is pasted is said back as text; the
    /// paste's end (or ^C) ends it.
    fn paste(&mut self) -> io::Result<bool> {
        self.io.write(b"\x1b[?2004hpaste now\r\n")?;
        let mut got: Vec<u8> = Vec::new();
        loop {
            let Some(data) = self.next()? else {
                return Ok(false);
            };
            got.extend_from_slice(&data);
            if got.contains(&0x03) && !got.starts_with(b"\x1b[200~") {
                break;
            }
            if let Some(end) = find(&got, b"\x1b[201~") {
                got.truncate(end + 6);
                break;
            }
        }
        let shown: String = got
            .iter()
            .map(|&c| match c {
                0x1b => "<ESC>".to_owned(),
                b'\r' => "<CR>".to_owned(),
                b'\n' => "<LF>".to_owned(),
                c if c < 0x20 => format!("<{c:02x}>"),
                c => (c as char).to_string(),
            })
            .collect();
        self.seen(format!("paste:{shown}"));
        self.io
            .write(format!("\x1b[?2004lgot {shown}\r\n").as_bytes())?;
        self.status = 0;
        Ok(true)
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A key's name from the start of `b` and the bytes it took: `up`, `down`,
/// `left`, `right` (CSI or SS3), `mouse:<SGR report>`, a character.
fn key_name(b: &[u8]) -> (String, usize) {
    if b.starts_with(b"\x1b[<") {
        if let Some(end) = b.iter().position(|&c| c == b'M' || c == b'm') {
            return (
                format!("mouse:{}", String::from_utf8_lossy(&b[3..=end])),
                end + 1,
            );
        }
        return ("mouse:?".into(), b.len());
    }
    if b.starts_with(b"\x1b[M") && b.len() >= 6 {
        return (format!("mouse-x10:{} {} {}", b[3], b[4], b[5]), 6);
    }
    for (seq, name) in [
        (b"\x1b[A".as_slice(), "up"),
        (b"\x1bOA", "up"),
        (b"\x1b[B", "down"),
        (b"\x1bOB", "down"),
        (b"\x1b[C", "right"),
        (b"\x1bOC", "right"),
        (b"\x1b[D", "left"),
        (b"\x1bOD", "left"),
    ] {
        if b.starts_with(seq) {
            return (name.to_owned(), seq.len());
        }
    }
    if b[0] == 0x1b {
        // another sequence: up to its final byte
        let end = b
            .iter()
            .skip(2)
            .position(|c| (0x40..=0x7e).contains(c))
            .map(|p| p + 3)
            .unwrap_or(b.len());
        return (format!("esc:{}", String::from_utf8_lossy(&b[1..end])), end);
    }
    let n = utf8_len(b[0]).min(b.len());
    (String::from_utf8_lossy(&b[..n]).into_owned(), n)
}

fn utf8_len(b: u8) -> usize {
    match b {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

/// stdout and stderr together (a PTY's one stream).
struct Merged(Vec<u8>);

impl Sink for Merged {
    fn out(&mut self, b: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(b);
        Ok(())
    }
    fn err(&mut self, b: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(b);
        Ok(())
    }
    fn input(&mut self, _n: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn wait_closed(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_and_sizes() {
        let (o, c) = v2_pty(b"shell,v2,TERM=xterm-256color,pty:su").unwrap();
        assert_eq!(o, "TERM=xterm-256color,pty");
        assert_eq!(c, b"su");
        assert!(v2_pty(b"shell,v2,raw:ls").is_none());
        assert_eq!(parse_size(b"24x80,0x0\0"), Some((24, 80)));
        assert_eq!(parse_size(b"bad"), None);
    }

    #[test]
    fn key_names() {
        assert_eq!(key_name(b"\x1bOA"), ("up".into(), 3));
        assert_eq!(key_name(b"\x1b[<0;5;7M"), ("mouse:0;5;7M".into(), 9));
        assert_eq!(key_name("é".as_bytes()), ("é".into(), 2));
    }
}
