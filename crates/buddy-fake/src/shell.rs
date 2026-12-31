//! The phone's "shell": splits the command line the buddy sends (single and
//! double quotes, backslashes, `;` and `&&`), then runs a handful of
//! commands against the fake phone.

use std::cell::Cell;
use std::io::{self, Read};
use std::thread;
use std::time::Duration;

use crate::phone::{FakeLog, Node, normalize};
use crate::{Peer, Slot};

thread_local! {
    /// A script runs as root (`su -c` on a rooted phone): it may write in
    /// [`crate::Phone::root_dirs`].
    static AS_ROOT: Cell<bool> = const { Cell::new(false) };
}

/// Whether the shell user is refused writing a name at each of `paths`
/// (said on stderr then).
fn refused(slot: &Slot, paths: &[Vec<u8>], sink: &mut dyn Sink, cmd: &str) -> io::Result<bool> {
    if AS_ROOT.with(Cell::get) {
        return Ok(false);
    }
    let no = {
        let p = slot.phone.lock().unwrap();
        paths.iter().any(|t| p.root_only(t))
    };
    if no {
        sink.err(format!("{cmd}: Permission denied\n").as_bytes())?;
    }
    Ok(no)
}

/// Where a command's output goes.
pub(crate) trait Sink {
    fn out(&mut self, b: &[u8]) -> io::Result<()>;
    fn err(&mut self, b: &[u8]) -> io::Result<()>;
    /// `n` bytes of input (exec only).
    fn input(&mut self, n: usize) -> io::Result<Vec<u8>>;
    /// Blocks until the client closes the stream.
    fn wait_closed(&mut self);
    /// Some input as it comes (exec only): Ok(None) when nothing came
    /// within `wait`, Ok(Some(0)) at its end (crate::tools' display helper).
    fn input_some(&mut self, _buf: &mut [u8], _wait: Duration) -> io::Result<Option<usize>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

struct V2<'a>(&'a mut Peer);

impl Sink for V2<'_> {
    fn out(&mut self, b: &[u8]) -> io::Result<()> {
        packet(self.0, 1, b)
    }
    fn err(&mut self, b: &[u8]) -> io::Result<()> {
        packet(self.0, 2, b)
    }
    fn input(&mut self, _n: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn wait_closed(&mut self) {
        let mut b = [0u8; 256];
        while matches!(self.0.stream.read(&mut b), Ok(n) if n > 0) {}
    }
}

fn packet(p: &mut Peer, id: u8, b: &[u8]) -> io::Result<()> {
    for chunk in b.chunks(64 * 1024) {
        let mut m = vec![id];
        m.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        m.extend_from_slice(chunk);
        p.send(&m)?;
    }
    Ok(())
}

/// Raw output (exec:, or shell: without v2 where stderr is merged).
struct Raw<'a> {
    peer: &'a mut Peer,
    merge_err: bool,
    took_input: bool,
}

impl Sink for Raw<'_> {
    fn out(&mut self, b: &[u8]) -> io::Result<()> {
        self.peer.send(b)
    }
    fn err(&mut self, b: &[u8]) -> io::Result<()> {
        if self.merge_err {
            self.peer.send(b)
        } else {
            Ok(())
        }
    }
    fn input(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut b = vec![0u8; n];
        self.peer.read_exact(&mut b)?;
        self.took_input = true;
        Ok(b)
    }
    fn wait_closed(&mut self) {
        let mut b = [0u8; 256];
        while matches!(self.peer.stream.read(&mut b), Ok(n) if n > 0) {}
    }
    fn input_some(&mut self, buf: &mut [u8], wait: Duration) -> io::Result<Option<usize>> {
        buddy_adb::conn::timeout_set(self.peer.stream.set_read_timeout(Some(wait)))?;
        let r = self.peer.stream.read(buf);
        let _ = self.peer.stream.set_read_timeout(None);
        match r {
            Ok(n) => Ok(Some(n)),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            // (a reset is an end too: the client went)
            Err(_) => Ok(Some(0)),
        }
    }
}

pub(crate) fn run_v2(peer: &mut Peer, slot: &Slot, cmd: &[u8]) -> io::Result<()> {
    // the client's close-stdin comes first: read it (unread input at close
    // would reset the connection and lose the output)
    let mut head = [0u8; 5];
    peer.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut skip = vec![0u8; len];
    peer.read_exact(&mut skip)?;
    let status = {
        let mut sink = V2(peer);
        run_script(slot, cmd, &mut sink)?
    };
    packet(peer, 3, &[status as u8])?;
    Ok(())
}

pub(crate) fn run_raw(peer: &mut Peer, slot: &Slot, cmd: &[u8], merge_err: bool) -> io::Result<()> {
    let mut sink = Raw {
        peer,
        merge_err,
        took_input: false,
    };
    run_script(slot, cmd, &mut sink)?;
    Ok(())
}

/// [`run_raw`] of `exec:`: after a command that read its input, the number
/// of bytes the client sent beyond it (None: it read none).
pub(crate) fn run_exec(peer: &mut Peer, slot: &Slot, cmd: &[u8]) -> io::Result<Option<u64>> {
    let mut sink = Raw {
        peer,
        merge_err: false,
        took_input: false,
    };
    run_script(slot, cmd, &mut sink)?;
    if !sink.took_input {
        return Ok(None);
    }
    // (our side ends first, then what is left is read: closing with unread
    // data resets the connection on Windows and loses the answer)
    let stream = &mut sink.peer.stream;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    buddy_adb::conn::timeout_set(stream.set_read_timeout(Some(Duration::from_secs(10))))?;
    let (mut extra, mut b) = (0u64, [0u8; 4096]);
    while let Ok(n @ 1..) = stream.read(&mut b) {
        extra += n as u64;
    }
    Ok(Some(extra))
}

/// Runs a command line; the last status.
pub(crate) fn run_script(slot: &Slot, script: &[u8], sink: &mut dyn Sink) -> io::Result<i32> {
    let delay = slot.phone.lock().unwrap().shell_delay_ms;
    if delay > 0 {
        thread::sleep(Duration::from_millis(delay));
    }
    let mut status = 0;
    for (cmd, op) in split_commands(script) {
        match op {
            Op::And if status != 0 => continue,
            Op::Or if status == 0 => continue,
            _ => {}
        }
        let cmd = substitute(slot, &cmd)?;
        let mut words = words(&cmd, status);
        if words.is_empty() {
            continue;
        }
        // `exec`, after any assignments: the command replaces the shell -
        // nothing after it runs
        let first = words.iter().position(|w| !is_assignment(w));
        let exec = first.is_some_and(|i| words[i] == b"exec");
        if let Some(i) = first.filter(|_| exec) {
            words.remove(i);
            if words.is_empty() {
                continue;
            }
        }
        let hook = slot.phone.lock().unwrap().hook.clone();
        let line = hook.as_ref().map(|_| {
            let w: Vec<_> = words.iter().map(|w| s(w)).collect();
            w.join(" ")
        });
        if let (Some(h), Some(l)) = (&hook, &line) {
            h.call(l, false);
        }
        status = run_one(slot, &words, sink)?;
        if let (Some(h), Some(l)) = (&hook, &line) {
            h.call(l, true);
        }
        if exec {
            return Ok(status);
        }
    }
    Ok(status)
}

/// `NAME=value` (a word before a command).
fn is_assignment(w: &[u8]) -> bool {
    match w.iter().position(|&c| c == b'=') {
        Some(i) if i > 0 => w[..i]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || c == b'_'),
        _ => false,
    }
}

/// What a command's output is collected into (`$(...)`).
struct Capture(Vec<u8>);

impl Sink for Capture {
    fn out(&mut self, b: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(b);
        Ok(())
    }
    fn err(&mut self, _b: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn input(&mut self, _n: usize) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn wait_closed(&mut self) {}
}

/// `$(...)` outside single quotes replaced by the inner command line's
/// output, its trailing newlines cut (one level, as the buddy writes it).
fn substitute(slot: &Slot, s: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let (mut sq, mut dq, mut i) = (false, false, 0);
    while i < s.len() {
        let c = s[i];
        if c == b'\\' && !sq && i + 1 < s.len() {
            // (an escaped character: as it is)
            out.extend_from_slice(&s[i..i + 2]);
            i += 2;
            continue;
        }
        if c == b'\'' && !dq {
            sq = !sq;
        } else if c == b'"' && !sq {
            dq = !dq;
        } else if !sq && c == b'$' && s.get(i + 1) == Some(&b'(') {
            let start = i + 2;
            let mut depth = 1;
            let mut j = start;
            while j < s.len() {
                match s[j] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            let mut cap = Capture(Vec::new());
            run_script(slot, &s[start..j.min(s.len())], &mut cap)?;
            while cap.0.last() == Some(&b'\n') {
                cap.0.pop();
            }
            out.extend_from_slice(&cap.0);
            i = j + 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    Ok(out)
}

/// How a command follows the one before it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    /// `;` (or the first)
    Seq,
    /// `&&`
    And,
    /// `||`
    Or,
}

/// Commands and how each follows the one before.
fn split_commands(s: &[u8]) -> Vec<(Vec<u8>, Op)> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    let mut and = Op::Seq;
    let (mut sq, mut dq, mut esc) = (false, false, false);
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if esc {
            cur.push(c);
            esc = false;
        } else if sq {
            if c == b'\'' {
                sq = false;
            }
            cur.push(c);
        } else if dq {
            if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                dq = false;
            }
            cur.push(c);
        } else {
            match c {
                b'\\' => {
                    esc = true;
                    cur.push(c);
                }
                b'\'' => {
                    sq = true;
                    cur.push(c);
                }
                b'"' => {
                    dq = true;
                    cur.push(c);
                }
                b';' | b'\n' => {
                    out.push((std::mem::take(&mut cur), and));
                    and = Op::Seq;
                }
                b'&' if s.get(i + 1) == Some(&b'&') => {
                    out.push((std::mem::take(&mut cur), and));
                    and = Op::And;
                    i += 1;
                }
                b'|' if s.get(i + 1) == Some(&b'|') => {
                    out.push((std::mem::take(&mut cur), and));
                    and = Op::Or;
                    i += 1;
                }
                _ => cur.push(c),
            }
        }
        i += 1;
    }
    out.push((cur, and));
    out
}

/// The words of one command: quotes removed, `$?` expanded outside single
/// quotes, redirections like `2>/dev/null` dropped - only unquoted ones (a
/// quoted '>' is an argument: `input text '>'` types it).
fn words(s: &[u8], status: i32) -> Vec<Vec<u8>> {
    let mut out: Vec<(Vec<u8>, bool)> = Vec::new();
    let mut cur: Option<Vec<u8>> = None;
    let mut quoted = false;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        match c {
            b' ' | b'\t' => {
                if let Some(w) = cur.take() {
                    out.push((w, quoted));
                }
                quoted = false;
            }
            b'\'' => {
                quoted = true;
                let w = cur.get_or_insert_with(Vec::new);
                i += 1;
                while i < s.len() && s[i] != b'\'' {
                    w.push(s[i]);
                    i += 1;
                }
            }
            b'"' => {
                quoted = true;
                let w = cur.get_or_insert_with(Vec::new);
                i += 1;
                while i < s.len() && s[i] != b'"' {
                    if s[i] == b'\\' && i + 1 < s.len() && b"\"\\$".contains(&s[i + 1]) {
                        i += 1;
                    }
                    w.push(s[i]);
                    i += 1;
                }
            }
            b'\\' if i + 1 < s.len() => {
                i += 1;
                cur.get_or_insert_with(Vec::new).push(s[i]);
            }
            b'$' if s.get(i + 1) == Some(&b'?') => {
                cur.get_or_insert_with(Vec::new)
                    .extend_from_slice(status.to_string().as_bytes());
                i += 1;
            }
            _ => cur.get_or_insert_with(Vec::new).push(c),
        }
        i += 1;
    }
    if let Some(w) = cur {
        out.push((w, quoted));
    }
    out.into_iter()
        .filter(|(w, q)| *q || !(w.starts_with(b"2>") || w.starts_with(b">") || w == b"</dev/null"))
        .map(|(w, _)| w)
        .collect()
}

/// The health services' default answers (a phone's own `dumpsys` map
/// wins: it is asked first).
fn health_dumpsys(service: &[u8]) -> Option<&'static str> {
    Some(match service {
        b"thermalservice" => crate::health::THERMAL_MODERN,
        b"diskstats" => crate::health::DISKSTATS_MODERN,
        b"meminfo" => crate::health::MEMINFO_MODERN,
        b"telephony.registry" => crate::health::RADIO_MODERN,
        b"batterystats" => crate::health::BATTERYSTATS_MODERN,
        _ => return None,
    })
}

fn s(w: &[u8]) -> String {
    String::from_utf8_lossy(w).into_owned()
}

/// Paths after `--` (or every non-option word).
fn operands(args: &[Vec<u8>]) -> Vec<Vec<u8>> {
    if let Some(i) = args.iter().position(|a| a == b"--") {
        args[i + 1..].to_vec()
    } else {
        args.iter()
            .filter(|a| !a.starts_with(b"-"))
            .cloned()
            .collect()
    }
}

fn run_one(slot: &Slot, words: &[Vec<u8>], sink: &mut dyn Sink) -> io::Result<i32> {
    let name = s(&words[0]);
    let args = &words[1..];
    slot.phone
        .lock()
        .unwrap()
        .commands
        .push(words.iter().map(|w| s(w)).collect::<Vec<_>>().join(" "));
    let ph = &slot.phone;
    // (the phone's own time for the command: the typing tests' latency)
    let delay = ph.lock().unwrap().cmd_delay_ms.get(&name).copied();
    if let Some(ms) = delay.filter(|ms| *ms > 0) {
        thread::sleep(Duration::from_millis(ms));
    }
    // (the switches, the screen-off helper, bug reports: crate::tools)
    if let Some(r) = crate::tools::run(slot, &name, args, sink) {
        return r;
    }
    if let Some(cp) = name.strip_prefix("CLASSPATH=")
        && args.first().is_some_and(|a| a == b"app_process")
    {
        // (the helpers started with app_process, told apart by their main
        // class: the ADB fast mode's (crate::mirror), else the phone
        // audio's (crate::audio), which refuses any other)
        if args
            .get(2)
            .is_some_and(|m| m == crate::clipboard::MAIN.as_bytes())
        {
            let words: Vec<String> = args
                .iter()
                .skip(3)
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            return crate::clipboard::app_process(slot, cp, &words, sink);
        }
        if args
            .get(2)
            .is_some_and(|m| m == crate::mirror::MAIN.as_bytes())
        {
            return crate::mirror::app_process(slot, cp, &args[1..], &mut |b| sink.out(b));
        }
        return crate::audio::app_process(slot, cp, &args[1..], &mut |b| sink.out(b));
    }
    match name.as_str() {
        "sh" if args.first().map(|a| a.as_slice()) == Some(b"-c") && args.len() >= 2 => {
            run_script(slot, &args[1], sink)
        }
        "true" => Ok(0),
        // `[ a = b ]`, `[ a != b ]`, `[ a ]` (what the helpers' start
        // command checks the companion's APK digest with)
        "[" | "test" => {
            let mut a: Vec<&[u8]> = args.iter().map(Vec::as_slice).collect();
            if name == "[" {
                if a.last() != Some(&&b"]"[..]) {
                    sink.err(b"[: missing ]\n")?;
                    return Ok(2);
                }
                a.pop();
            }
            Ok(match a.as_slice() {
                [x, b"=", y] => i32::from(x != y),
                [x, b"!=", y] => i32::from(x == y),
                [x] => i32::from(x.is_empty()),
                [] => 1,
                _ => 2,
            })
        }
        // (the fake's files have no owners or modes: nothing to change)
        // (chown and chmod: kept in order - the editor's root save sets
        // the owner before the mode)
        "chown" | "chmod" => {
            ph.lock().unwrap().perm_ops.push(format!(
                "{name} {}",
                args.iter().map(|a| s(a)).collect::<Vec<_>>().join(" ")
            ));
            Ok(0)
        }
        "umask" | "restorecon" => Ok(0),
        // chcon [--] <label> <path>: the label kept (`stat -c %C` says it)
        "chcon" => {
            let ops: Vec<Vec<u8>> = args.iter().filter(|a| *a != b"--").cloned().collect();
            if ops.len() != 2 {
                sink.err(b"chcon: needs a label and a file\n")?;
                return Ok(1);
            }
            if refused(slot, &ops[1..], sink, "chcon")? {
                return Ok(1);
            }
            let mut p = ph.lock().unwrap();
            let label = s(&ops[0]);
            p.perm_ops.push(format!("chcon {label} {}", s(&ops[1])));
            p.chcons.push((label.clone(), ops[1].clone()));
            p.labels.insert(ops[1].clone(), label);
            Ok(0)
        }
        "false" => Ok(1),
        "echo" => {
            let mut line = args.iter().map(|a| s(a)).collect::<Vec<_>>().join(" ");
            line.push('\n');
            sink.out(line.as_bytes())?;
            Ok(0)
        }
        "sleep" => {
            let secs: f64 = args
                .first()
                .map(|a| s(a))
                .and_then(|a| a.parse().ok())
                .unwrap_or(1.0);
            thread::sleep(Duration::from_secs_f64(secs.min(600.0)));
            Ok(0)
        }
        // `head -c N /dev/zero`: N zero bytes (the link probe's stream)
        "head" if args.len() == 3 && s(&args[0]) == "-c" && args[2].as_slice() == b"/dev/zero" => {
            let mut left: usize = s(&args[1]).parse().unwrap_or(0).min(64 << 20);
            let chunk = vec![0u8; 16 * 1024];
            while left > 0 {
                let n = left.min(chunk.len());
                if sink.out(&chunk[..n]).is_err() {
                    break;
                }
                left -= n;
            }
            Ok(0)
        }
        "yes" => {
            let chunk = b"y\n".repeat(32 * 1024);
            loop {
                if sink.out(&chunk).is_err() {
                    return Ok(0);
                }
            }
        }
        "id" => {
            // (adbd as root - `adb root`, a userdebug build: the PTY fake's
            // adbd_root)
            if ph.lock().unwrap().pty.adbd_root {
                sink.out(b"0\n")?;
            } else {
                sink.out(b"2000\n")?;
            }
            Ok(0)
        }
        // the Wi-Fi address: `ip -f inet addr show wlan0`, `ip route`
        "ip" => {
            let ip = ph.lock().unwrap().wifi_ip.clone();
            let a: Vec<String> = args.iter().map(|a| s(a)).collect();
            let a: Vec<&str> = a.iter().map(String::as_str).collect();
            match (a.as_slice(), ip) {
                (["-f", "inet", "addr", "show", "wlan0"], Some(ip)) => {
                    sink.out(format!("30: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc mq state UP group default qlen 3000\n    inet {ip}/24 brd 192.168.1.255 scope global wlan0\n       valid_lft forever preferred_lft forever\n").as_bytes())?;
                    Ok(0)
                }
                (["-f", "inet", "addr", "show", "wlan0"], None) => {
                    sink.err(b"Device \"wlan0\" does not exist.\n")?;
                    Ok(1)
                }
                (["route"], ip) => {
                    sink.out(b"10.0.0.0/8 dev rmnet_data0 proto kernel scope link src 10.1.2.3\n")?;
                    if let Some(ip) = ip {
                        sink.out(
                            format!("192.168.1.0/24 dev wlan0 proto kernel scope link src {ip}\n")
                                .as_bytes(),
                        )?;
                    }
                    Ok(0)
                }
                _ => Ok(1),
            }
        }
        // the Wi-Fi signal (Android 11+)
        "cmd" if args.len() == 2 && args[0] == b"wifi" && args[1] == b"status" => {
            let (ip, rssi) = {
                let p = ph.lock().unwrap();
                (p.wifi_ip.clone(), p.rssi)
            };
            match (ip, rssi) {
                (Some(_), Some(r)) => sink.out(format!("Wifi is enabled\nWifi is connected to \"FakeNet\"\nWifiInfo: SSID: \"FakeNet\", BSSID: 02:00:00:00:00:00, MAC: 02:00:00:00:00:00, Security type: 2, Supplicant state: COMPLETED, Wi-Fi standard: 11ac, RSSI: {r}, Link speed: 433Mbps\n").as_bytes())?,
                _ => sink.out(b"Wifi is enabled\nWifi is not connected\n")?,
            }
            Ok(0)
        }
        // run-as <pkg> <cmd>: the debuggable apps of the PTY fake
        // (crate::pty) only, as Android's run-as refuses the others
        "run-as" if !args.is_empty() => {
            let pkg = s(&args[0]);
            let (known, debuggable) = {
                let p = ph.lock().unwrap();
                let d = p.pty.debuggable.contains(&pkg);
                (d || p.packages.iter().any(|x| x.name == pkg), d)
            };
            if !known {
                sink.err(format!("run-as: unknown package: {pkg}\n").as_bytes())?;
                return Ok(1);
            }
            if !debuggable {
                sink.err(format!("run-as: package not debuggable: {pkg}\n").as_bytes())?;
                return Ok(1);
            }
            if args.get(1).map(|a| a.as_slice()) == Some(b"id") {
                sink.out(b"uid=10123(u0_a123) gid=10123(u0_a123)\n")?;
                return Ok(0);
            }
            run_one(slot, &args[1..], sink)
        }
        // (toybox which: the path, or exit 1)
        "which" if args.len() == 1 && s(&args[0]) == "su" => {
            if ph.lock().unwrap().su {
                sink.out(b"/system/bin/su\n")?;
                Ok(0)
            } else {
                Ok(1)
            }
        }
        // the modem's channel, as `ls -l` shows a character device
        "ls" if args.len() == 2 && s(&args[0]) == "-l" && s(&args[1]) == "/dev/umts_router" => {
            if ph.lock().unwrap().modem.is_some() {
                sink.out(b"crw-rw---- 1 radio radio 234,   1 2026-12-01 10:00 /dev/umts_router\n")?;
                Ok(0)
            } else {
                sink.err(b"ls: /dev/umts_router: No such file or directory\n")?;
                Ok(1)
            }
        }
        "getprop" => {
            let p = ph.lock().unwrap();
            match args.first() {
                Some(k) => {
                    let v = p.props.get(&s(k)).cloned().unwrap_or_default();
                    drop(p);
                    sink.out(format!("{v}\n").as_bytes())?;
                }
                None => {
                    let all: String = p
                        .props
                        .iter()
                        .map(|(k, v)| format!("[{k}]: [{v}]\n"))
                        .collect();
                    drop(p);
                    sink.out(all.as_bytes())?;
                }
            }
            Ok(0)
        }
        "cat" => {
            let mut status = 0;
            for a in operands(args) {
                // (a file the phone was given wins: the README's demo phone
                // has sockets of its own)
                let given = match ph.lock().unwrap().resolve(&a) {
                    Some((_, Node::File { data, .. })) => Some(data.clone()),
                    _ => None,
                };
                let special: Option<Vec<u8>> = match a.as_slice() {
                    _ if given.is_some() => given,
                    b"/proc/meminfo" => Some(
                        b"MemTotal:        7864320 kB\nMemFree:          524288 kB\nMemAvailable:    3145728 kB\nBuffers:           65536 kB\nCached:          2097152 kB\nSwapCached:        12288 kB\nSwapTotal:       4194300 kB\nSwapFree:        2959733 kB\n"
                            .to_vec(),
                    ),
                    b"/proc/stat" => {
                        let mut p = ph.lock().unwrap();
                        p.health_reads += 1;
                        Some(crate::health::proc_stat(p.cpus, p.health_reads).into_bytes())
                    }
                    a if a.starts_with(b"/sys/devices/system/cpu/") => {
                        let p = ph.lock().unwrap();
                        crate::health::cpu_sysfs(p.cpus, p.health_reads, a).map(String::into_bytes)
                    }
                    b"/proc/uptime" => Some(b"12345.67 23456.78\n".to_vec()),
                    b"/proc/net/tcp" => Some(
                        b"  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:13AD 00000000:0000 0A 00000000:00000000 00:00000000 00000000  2000        0 1 1\n   1: 0F02000A:C350 4A7D2B8E:01BB 01 00000000:00000000 00:00000000 00000000 10123        0 2 1\n"
                            .to_vec(),
                    ),
                    b"/proc/net/tcp6" => Some(
                        b"  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0000000000000000FFFF00000F02000A:C351 0000000000000000FFFF00004A7D2B8E:01BB 01 00000000:00000000 00:00000000 00000000 10200 0 3 1\n"
                            .to_vec(),
                    ),
                    b"/proc/net/udp" => Some(
                        b"  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 00000000:14E9 00000000:0000 07 00000000:00000000 00:00000000 00000000  1051        0 5 2\n"
                            .to_vec(),
                    ),
                    b"/proc/net/udp6" => Some(b"  sl  local_address rem_address   st\n".to_vec()),
                    b"/proc/sys/kernel/random/boot_id" => {
                        Some(format!("{}\n", ph.lock().unwrap().boot_id).into_bytes())
                    }
                    _ => None,
                };
                let data = special.or_else(|| match ph.lock().unwrap().resolve(&a) {
                    Some((_, Node::File { data, .. })) => Some(data.clone()),
                    _ => None,
                });
                match data {
                    Some(d) => sink.out(&d)?,
                    None => {
                        sink.err(
                            format!("cat: {}: No such file or directory\n", s(&a)).as_bytes(),
                        )?;
                        status = 1;
                    }
                }
            }
            Ok(status)
        }
        "pm" => pm(slot, args, sink),
        "cmd" if args.first().map(|a| a.as_slice()) == Some(b"package") => {
            pm(slot, &args[1..], sink)
        }
        "am" if args.first().map(|a| a.as_slice()) == Some(b"get-current-user") => {
            let (none, user) = {
                let p = ph.lock().unwrap();
                (p.no_current_user, p.current_user)
            };
            if none {
                sink.err(b"Unknown command: get-current-user\n")?;
                return Ok(255);
            }
            sink.out(format!("{user}\n").as_bytes())?;
            Ok(0)
        }
        "am" => {
            let comp = args
                .iter()
                .position(|a| a == b"-n")
                .and_then(|i| args.get(i + 1))
                .map(|a| s(a));
            let token = args
                .windows(3)
                .find(|w| w[0] == b"--es" && w[1] == b"token")
                .map(|w| s(&w[2]));
            if let Some(c) = comp {
                crate::companion::am(slot, &c, token.as_deref());
            }
            Ok(0)
        }
        // (the phone's input: recorded in `commands`; a lock screen, when
        // the phone has one, takes it)
        "input" if ph.lock().unwrap().input_fails => {
            sink.err(b"java.lang.SecurityException: Injecting input events requires the caller (or the source of the instrumentation, if any) to have the INJECT_EVENTS permission.\n\tat android.os.Parcel.createExceptionOrNull(Parcel.java:3034)\n")?;
            Ok(1)
        }
        "input" => {
            // (a bench screen shows the touch: tap-to-photon)
            if let Some(b) = ph.lock().unwrap().bench.clone() {
                b.touch();
            }
            let a: Vec<String> = args.iter().map(|x| s(x)).collect();
            ph.lock()
                .unwrap()
                .input_log
                .push((std::time::Instant::now(), a.join(" ")));
            let r = match ph.lock().unwrap().keyguard.as_mut() {
                Some(k) => k.input(&a),
                None => Ok(()),
            };
            match r {
                Ok(()) => Ok(0),
                Err(e) => {
                    sink.err(format!("{e}\n").as_bytes())?;
                    Ok(1)
                }
            }
        }
        "wm" if args.first().map(|a| a.as_slice()) == Some(b"dismiss-keyguard") => {
            if let Some(k) = ph.lock().unwrap().keyguard.as_mut() {
                k.dismiss();
            }
            Ok(0)
        }
        "dumpsys"
            if ph.lock().unwrap().keyguard.is_some()
                && matches!(
                    args.iter()
                        .map(|a| s(a))
                        .collect::<Vec<_>>()
                        .join(" ")
                        .as_str(),
                    "window policy" | "power" | "lock_settings"
                ) =>
        {
            let k = ph.lock().unwrap().keyguard.clone().unwrap();
            let t = match s(&args[0]).as_str() {
                "window" => k.window_policy(),
                "power" => k.power(),
                _ => k.lock_settings(),
            };
            sink.out(t.as_bytes())?;
            Ok(0)
        }
        "uiautomator" if args.first().map(|a| a.as_slice()) == Some(b"dump") => {
            let dump = {
                let p = ph.lock().unwrap();
                p.keyguard
                    .as_ref()
                    .map(|k| k.ui_dump())
                    .unwrap_or_else(|| Some("<hierarchy/>".into()))
            };
            let Some(xml) = dump else {
                sink.err(b"ERROR: null root node returned by UiTestAutomationBridge.\n")?;
                return Ok(0);
            };
            // (the file is the first word that is not an option; the
            // default is /sdcard/window_dump.xml)
            let path = args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with(b"-"))
                .cloned()
                .unwrap_or_else(|| b"/sdcard/window_dump.xml".to_vec());
            ph.lock()
                .unwrap()
                .files
                .insert(normalize(&path), Node::file(xml.as_bytes()));
            sink.out(format!("UI hierchary dumped to: {}\n", s(&path)).as_bytes())?;
            Ok(0)
        }
        "pkill" => Ok(0),
        "date" if args.first().map(|a| a.as_slice()) == Some(b"+%s") => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            sink.out(format!("{now}\n").as_bytes())?;
            Ok(0)
        }
        "date" if args.first().map(|a| a.as_slice()) == Some(b"+%Y-%m-%d %H:%M:%S") => {
            sink.out(format!("{}\n", crate::phone::local_now_text()).as_bytes())?;
            Ok(0)
        }
        "screenrecord" => {
            let path = operands(args).into_iter().last();
            std::thread::sleep(Duration::from_millis(300));
            if let Some(p) = path {
                ph.lock()
                    .unwrap()
                    .files
                    .insert(normalize(&p), Node::file(b"\x00\x00\x00\x18ftypmp42"));
            }
            Ok(0)
        }
        // (a phone without its own `sha256sum` on the path, or without
        // toybox: the hash's fallbacks - between.rs)
        "sha256sum" if ph.lock().unwrap().no_sha256sum => {
            sink.err(b"/system/bin/sh: sha256sum: inaccessible or not found\n")?;
            Ok(127)
        }
        "sha256sum" => sha256sum(ph, args, sink),
        "dd" => {
            // dd if=<path> bs=<n> skip=<blocks> count=<blocks> (what the
            // install's check reads an APK in place with)
            let opt = |k: &str| {
                args.iter().find_map(|a| {
                    a.strip_prefix(format!("{k}=").as_bytes())
                        .map(<[u8]>::to_vec)
                })
            };
            let num = |k: &str| opt(k).and_then(|v| s(&v).parse::<usize>().ok());
            let (Some(path), Some(bs)) = (opt("if"), num("bs")) else {
                sink.err(b"dd: unsupported\n")?;
                return Ok(1);
            };
            // (the lock let go before any answer is written)
            let found = match ph.lock().unwrap().resolve(&path) {
                Some((_, Node::File { data, .. })) => Some(data.clone()),
                _ => None,
            };
            let Some(data) = found else {
                sink.err(b"dd: can't open\n")?;
                return Ok(1);
            };
            ph.lock().unwrap().dd_reads += 1;
            let from = (num("skip").unwrap_or(0) * bs).min(data.len());
            let to = num("count")
                .map(|c| (from + c * bs).min(data.len()))
                .unwrap_or(data.len());
            sink.out(&data[from..to])?;
            Ok(0)
        }
        "toybox" if ph.lock().unwrap().no_toybox => {
            sink.err(b"/system/bin/sh: toybox: inaccessible or not found\n")?;
            Ok(127)
        }
        "toybox" if args.first().map(|a| a.as_slice()) == Some(b"sha256sum") => {
            sha256sum(ph, &args[1..], sink)
        }
        "toybox" if !args.is_empty() => run_one(slot, args, sink),
        "mkdir" => {
            let mut p = ph.lock().unwrap();
            // without -p an existing folder (or a missing parent) fails, as
            // there: the overlay's lock is an mkdir (chaos BUG-04)
            let parents = args.iter().any(|a| a == b"-p");
            for d in operands(args) {
                let d = normalize(&d);
                if !parents {
                    let parent = match d.iter().rposition(|&c| c == b'/') {
                        Some(0) => b"/".to_vec(),
                        Some(i) => d[..i].to_vec(),
                        None => b"/".to_vec(),
                    };
                    if p.files.contains_key(&d)
                        || (parent != b"/" && !p.files.contains_key(&parent))
                    {
                        drop(p);
                        sink.err(b"mkdir: cannot create directory\n")?;
                        return Ok(1);
                    }
                }
                let mut at = 1;
                loop {
                    let end = d[at..].iter().position(|&c| c == b'/').map(|i| at + i);
                    let part = &d[..end.unwrap_or(d.len())];
                    p.files.entry(part.to_vec()).or_insert_with(Node::dir);
                    match end {
                        Some(e) => at = e + 1,
                        None => break,
                    }
                }
            }
            Ok(0)
        }
        "readlink" if args.first().map(|a| a.as_slice()) == Some(b"-f") => {
            let p = ph.lock().unwrap();
            let mut out = Vec::new();
            let root = AS_ROOT.with(Cell::get);
            let mut status = 0;
            for t in operands(args) {
                let real = p.real_path(&t);
                // (the shell user can't look into some places: nothing said)
                if !root
                    && p.shell_blind.iter().any(|b| {
                        real == *b || (real.starts_with(b) && real.get(b.len()) == Some(&b'/'))
                    })
                {
                    status = 1;
                    continue;
                }
                out.extend_from_slice(&real);
                out.push(b'\n');
            }
            drop(p);
            sink.out(&out)?;
            Ok(status)
        }
        "rmdir" => {
            let mut p = ph.lock().unwrap();
            for t in operands(args) {
                let t = normalize(&t);
                if !p.files.contains_key(&t) || !p.children(&t).is_empty() {
                    drop(p);
                    sink.err(b"rmdir: failed\n")?;
                    return Ok(1);
                }
                p.remove_tree(&t);
            }
            Ok(0)
        }
        "ls" if args.iter().any(|a| a == b"-R") => {
            let all = args.iter().any(|a| a == b"-a");
            let mut status = 0;
            for dir in operands(args) {
                let mut p = ph.lock().unwrap();
                match crate::findexpr::ls_r(&p, &dir, all) {
                    Some((t, n)) => {
                        p.find_names += n;
                        drop(p);
                        for chunk in t.chunks(4096) {
                            sink.out(chunk)?;
                        }
                    }
                    None => {
                        drop(p);
                        sink.err(
                            format!("ls: {}: No such file or directory\n", s(&dir)).as_bytes(),
                        )?;
                        status = 1;
                    }
                }
            }
            Ok(status)
        }
        "ls" => {
            let mut status = 0;
            for dir in operands(args) {
                let p = ph.lock().unwrap();
                if !p.files.contains_key(&dir) {
                    drop(p);
                    sink.err(format!("ls: {}: No such file or directory\n", s(&dir)).as_bytes())?;
                    status = 1;
                    continue;
                }
                let mut t = String::new();
                for (name, _) in p.children(&dir) {
                    t.push_str(&String::from_utf8_lossy(&name));
                    t.push('\n');
                }
                drop(p);
                sink.out(t.as_bytes())?;
            }
            Ok(status)
        }
        "touch" => {
            if refused(slot, &operands(args), sink, "touch")? {
                return Ok(1);
            }
            let mut p = ph.lock().unwrap();
            for t in operands(args) {
                p.files.entry(t).or_insert_with(|| Node::file(b""));
            }
            Ok(0)
        }
        "setprop" if args.len() == 2 => {
            ph.lock().unwrap().props.insert(s(&args[0]), s(&args[1]));
            Ok(0)
        }
        "magisk"
            if ph
                .lock()
                .unwrap()
                .files
                .contains_key(b"/data/adb/magisk".as_slice()) =>
        {
            match args.first().map(|a| a.as_slice()) {
                Some(b"-v") => sink.out(b"31.1:MAGISK:R\n")?,
                Some(b"-V") => sink.out(b"31100\n")?,
                _ => sink.out(b"magisk: fake\n")?,
            }
            Ok(0)
        }
        "tar" => fake_tar(slot, args, sink),
        "rm" => {
            if refused(slot, &operands(args), sink, "rm")? {
                return Ok(1);
            }
            let mut p = ph.lock().unwrap();
            for t in operands(args) {
                p.remove_tree(&t);
            }
            Ok(0)
        }
        "mv" => {
            let ops = operands(args);
            let no_clobber = args.iter().any(|a| a == b"-n");
            if ops.len() != 2 {
                sink.err(b"mv: needs 2 arguments\n")?;
                return Ok(1);
            }
            if refused(slot, &ops, sink, "mv")? {
                return Ok(1);
            }
            let mut p = ph.lock().unwrap();
            let from = normalize(&ops[0]);
            let mut to = normalize(&ops[1]);
            if !p.files.contains_key(&from) {
                drop(p);
                sink.err(b"mv: no such file\n")?;
                return Ok(1);
            }
            if let Some(Node::Dir { .. }) = p.files.get(&to) {
                let base = from.rsplit(|&c| c == b'/').next().unwrap().to_vec();
                to.push(b'/');
                to.extend_from_slice(&base);
            }
            let there = p.files.contains_key(&to)
                || (p.casefold && p.through_links(&to) != from && p.resolve(&to).is_some());
            if no_clobber && there {
                return Ok(0);
            }
            let mut prefix = from.clone();
            prefix.push(b'/');
            // (the path and what is under it: ranges of the sorted keys)
            let mut moved: Vec<(Vec<u8>, Node)> = p
                .files
                .get(&from)
                .map(|n| vec![(from.clone(), n.clone())])
                .unwrap_or_default();
            moved.extend(
                p.files
                    .range(prefix.clone()..)
                    .take_while(|(k, _)| k.starts_with(&prefix))
                    .map(|(k, n)| (k.clone(), n.clone())),
            );
            p.remove_tree(&to);
            for (k, n) in moved {
                p.files.remove(&k);
                let mut nk = to.clone();
                nk.extend_from_slice(&k[from.len()..]);
                p.files.insert(nk, n);
            }
            Ok(0)
        }
        "cp" => {
            let ops = operands(args);
            let tree = args.iter().any(|a| a == b"-R" || a == b"-r" || a == b"-a");
            if ops.len() != 2 {
                sink.err(b"cp: needs 2 arguments\n")?;
                return Ok(1);
            }
            if refused(slot, &ops[1..], sink, "cp")? {
                return Ok(1);
            }
            let mut p = ph.lock().unwrap();
            let Some((from, node)) = p.resolve(&ops[0]).map(|(k, n)| (k, n.clone())) else {
                drop(p);
                sink.err(b"cp: No such file or directory\n")?;
                return Ok(1);
            };
            let mut to = normalize(&ops[1]);
            if let Some(Node::Dir { .. }) = p.files.get(&to) {
                let base = from.rsplit(|&c| c == b'/').next().unwrap().to_vec();
                to.push(b'/');
                to.extend_from_slice(&base);
            }
            let parent = match to.iter().rposition(|&c| c == b'/') {
                Some(0) | None => b"/".to_vec(),
                Some(i) => to[..i].to_vec(),
            };
            if !matches!(p.files.get(&parent), Some(Node::Dir { .. })) {
                drop(p);
                sink.err(b"cp: No such file or directory\n")?;
                return Ok(1);
            }
            match node {
                Node::File { data, mode, mtime } => {
                    let data = p.written(data);
                    p.files.insert(to, Node::File { data, mode, mtime });
                    Ok(0)
                }
                Node::Dir { .. } if tree => {
                    let mut prefix = from.clone();
                    prefix.push(b'/');
                    let mut all: Vec<(Vec<u8>, Node)> = p
                        .files
                        .get(&from)
                        .map(|n| vec![(from.clone(), n.clone())])
                        .unwrap_or_default();
                    all.extend(
                        p.files
                            .range(prefix.clone()..)
                            .take_while(|(k, _)| k.starts_with(&prefix))
                            .map(|(k, n)| (k.clone(), n.clone())),
                    );
                    for (k, n) in all {
                        let mut nk = to.clone();
                        nk.extend_from_slice(&k[from.len()..]);
                        let n = match n {
                            Node::File { data, mode, mtime } => Node::File {
                                data: p.written(data),
                                mode,
                                mtime,
                            },
                            n => n,
                        };
                        p.files.insert(nk, n);
                    }
                    Ok(0)
                }
                _ => {
                    drop(p);
                    sink.err(b"cp: omitting directory\n")?;
                    Ok(1)
                }
            }
        }
        "stat" if args.iter().any(|a| a == b"-c") => {
            if ph.lock().unwrap().no_stat {
                sink.err(b"/system/bin/sh: stat: not found\n")?;
                return Ok(127);
            }
            // -c FORMAT: %d (device), %i (inode), %s (size), %Y (mtime);
            // -L follows links (the fake always does for %d and %i)
            let fmt = args
                .iter()
                .position(|a| a == b"-c")
                .and_then(|i| args.get(i + 1))
                .map(|f| s(f))
                .unwrap_or_else(|| "%d".into());
            let after = args.iter().position(|a| a == b"--");
            let names: Vec<Vec<u8>> = match after {
                Some(i) => args[i + 1..].to_vec(),
                None => args
                    .iter()
                    .enumerate()
                    .filter(|(k, a)| !a.starts_with(b"-") && !(*k > 0 && args[*k - 1] == b"-c"))
                    .map(|(_, a)| a.clone())
                    .collect(),
            };
            let p = ph.lock().unwrap();
            let mut out = Vec::new();
            let mut status = 0;
            for t in names {
                match p.resolve(&t) {
                    Some((_, n)) => {
                        let (dev, ino) = p.file_id(&t);
                        let (size, mtime) = match n {
                            Node::File { data, mtime, .. } => (data.len() as u64, *mtime),
                            _ => (4096, 0),
                        };
                        // (the owner: root in a folder only root writes in,
                        // else the shell user)
                        let uid = if p.root_only(&t) { "0" } else { "2000" };
                        let mode = match n {
                            Node::File { mode, .. } | Node::Dir { mode, .. } => *mode,
                            Node::Symlink { .. } => 0o777,
                        };
                        let kind = match n {
                            Node::File { .. } => 0o100000,
                            Node::Dir { .. } => 0o040000,
                            Node::Symlink { .. } => 0o120000,
                        };
                        let label = p
                            .labels
                            .get(&t)
                            .cloned()
                            .unwrap_or_else(|| "u:object_r:fake_file:s0".into());
                        let links = p.nlinks.get(&t).copied().unwrap_or(1);
                        let line = fmt
                            .replace("%f", &format!("{:x}", kind | mode))
                            .replace("%C", &label)
                            .replace("%h", &links.to_string())
                            .replace("%u", uid)
                            .replace("%g", uid)
                            .replace("%a", &format!("{mode:o}"))
                            .replace("%d", &dev.to_string())
                            .replace("%i", &ino.to_string())
                            .replace("%s", &size.to_string())
                            .replace("%Y", &mtime.to_string());
                        out.extend_from_slice(format!("{line}\n").as_bytes());
                    }
                    None => status = 1,
                }
            }
            drop(p);
            sink.out(&out)?;
            if status != 0 {
                sink.err(b"stat: No such file or directory\n")?;
            }
            Ok(status)
        }
        "dumpsys" if args.first().map(|a| a.as_slice()) == Some(b"package") && args.len() == 2 => {
            let name = s(&args[1]);
            let p = ph.lock().unwrap();
            let Some(pkg) = p.packages.iter().find(|x| x.name == name).cloned() else {
                drop(p);
                sink.out(b"Unable to find package\n")?;
                return Ok(0);
            };
            let users = p
                .apps
                .get(&name)
                .map(|a| a.users.clone())
                .unwrap_or_else(|| vec![0]);
            let first = p
                .install_times
                .get(&name)
                .cloned()
                .unwrap_or_else(|| "2020-01-01 00:00:00".into());
            let installer = p.installers.get(&name).cloned();
            drop(p);
            let mut t = format!(
                "Packages:\n  Package [{}] (fake):\n    userId={}\n    versionCode={} minSdk=26 targetSdk=35\n    versionName={}\n    firstInstallTime={first}\n    lastUpdateTime={first}\n",
                pkg.name, pkg.uid, pkg.version_code, pkg.version_name
            );
            if let Some(i) = installer {
                t.push_str(&format!("    installerPackageName={i}\n"));
            }
            t.push_str("    requested permissions:\n");
            for (n, _) in &pkg.runtime {
                t.push_str(&format!("      {n}\n"));
            }
            t.push_str(&format!(
                "    User 0: ceDataInode=1 installed={}\n      runtime permissions:\n",
                users.contains(&0)
            ));
            for (n, g) in &pkg.runtime {
                t.push_str(&format!("        {n}: granted={g}, flags=[ ]\n"));
            }
            for u in users.iter().filter(|u| **u != 0) {
                t.push_str(&format!("    User {u}: ceDataInode=2 installed=true\n"));
            }
            // (an updated system app: the system image's copy listed too -
            // review 0.2.2 L-1)
            if pkg.system {
                t.push_str(&format!(
                    "\nHidden system packages:\n  Package [{}] (fake-system):\n    userId={}\n    versionCode=1 minSdk=26 targetSdk=35\n    versionName=factory\n    User 0: ceDataInode=0 installed=true\n",
                    pkg.name, pkg.uid
                ));
            }
            sink.out(t.as_bytes())?;
            Ok(0)
        }
        "su" => {
            if !ph.lock().unwrap().su {
                sink.err(b"su: not found\n")?;
                return Ok(127);
            }
            // a rooted phone of the boot-and-root tests: `su -c <script>`
            // runs the script (as root: /data/adb readable)
            if ph.lock().unwrap().root_shell && args.first().map(|a| a.as_slice()) == Some(b"-c") {
                let script = args.get(1).cloned().unwrap_or_default();
                if script == b"id -u" {
                    sink.out(b"0\n")?;
                    return Ok(0);
                }
                let was = AS_ROOT.with(|r| r.replace(true));
                let r = run_script(slot, &script, sink);
                AS_ROOT.with(|r| r.set(was));
                return r;
            }
            // `su -c "ls <dir>"`: a listing as root (a missing folder fails,
            // as there); anything else answers "0" (`id -u`)
            let cmd = args.get(1).map(|a| s(a)).unwrap_or_default();
            // the devinfo partition read (buddy_modem::devinfo): base64
            if cmd.contains("by-name/devinfo") {
                let img = ph.lock().unwrap().devinfo.clone();
                return match img {
                    Some(b) => {
                        sink.out(base64(&b).as_bytes())?;
                        Ok(0)
                    }
                    None => {
                        sink.err(b"devinfo: no such block device\n")?;
                        Ok(2)
                    }
                };
            }
            // a script run as root (buddy's RCS copy: src/rcs.rs - it
            // starts with umask): the phone's commands, as root
            // (and a clean-up of its leftovers: `rm -rf -- <paths>`)
            if cmd.starts_with("umask ") || cmd.starts_with("rm -rf -- /data/local/tmp/") {
                ph.lock().unwrap().su_scripts.push(cmd.clone());
                return run_script(slot, cmd.as_bytes(), sink);
            }
            if let Some(dir) = cmd.strip_prefix("ls ") {
                let p = ph.lock().unwrap();
                if !p.files.contains_key(dir.as_bytes()) {
                    // (no lock held across the client's I/O)
                    drop(p);
                    sink.err(format!("ls: {dir}: No such file or directory\n").as_bytes())?;
                    return Ok(1);
                }
                let mut t = String::new();
                for (name, _) in p.children(dir.as_bytes()) {
                    t.push_str(&String::from_utf8_lossy(&name));
                    t.push('\n');
                }
                drop(p);
                sink.out(t.as_bytes())?;
                return Ok(0);
            }
            sink.out(b"0\n")?;
            Ok(0)
        }
        "dumpsys"
            if (1..=2).contains(&args.len())
                && ph
                    .lock()
                    .unwrap()
                    .dumpsys
                    .contains_key(&args.iter().map(|a| s(a)).collect::<Vec<_>>().join(" ")) =>
        {
            let k = args.iter().map(|a| s(a)).collect::<Vec<_>>().join(" ");
            let t = ph.lock().unwrap().dumpsys[&k].clone();
            sink.out(t.as_bytes())?;
            Ok(0)
        }
        // (the window in front where a test set none: the launcher, as a
        // phone at its home screen - a real phone always answers this)
        "dumpsys" if args.len() == 2 && args[0] == b"window" && args[1] == b"windows" => {
            sink.out(
                b"  mCurrentFocus=Window{1a2b3c u0 com.android.launcher3/com.android.launcher3.Launcher}\n",
            )?;
            Ok(0)
        }
        "dumpsys" if args.len() == 1 && health_dumpsys(&args[0]).is_some() => {
            sink.out(health_dumpsys(&args[0]).unwrap_or_default().as_bytes())?;
            Ok(0)
        }
        // toybox ps (Android 8 and later): `ps -A -o PID,USER,RSS,TIME+,NAME`
        "ps" if args.iter().any(|a| a == b"-o") => {
            let mut p = ph.lock().unwrap();
            p.health_reads += 1;
            let t = crate::health::ps(p.health_reads);
            drop(p);
            sink.out(t.as_bytes())?;
            Ok(0)
        }
        // toolbox top (Android 7 and older)
        "top" => {
            sink.out(crate::health::top_old().as_bytes())?;
            Ok(0)
        }
        "du" => {
            let depth = args
                .iter()
                .position(|a| a == b"-d")
                .and_then(|i| args.get(i + 1))
                .and_then(|d| s(d).parse().ok());
            let root = operands(args)
                .into_iter()
                .rfind(|a| !a.iter().all(u8::is_ascii_digit))
                .unwrap_or_default();
            let t = crate::health::du(&ph.lock().unwrap(), &root, depth);
            match t {
                Some(t) => {
                    sink.out(t.as_bytes())?;
                    Ok(0)
                }
                None => {
                    sink.err(format!("du: {}: No such file or directory\n", s(&root)).as_bytes())?;
                    Ok(1)
                }
            }
        }
        "find" if ph.lock().unwrap().no_find => {
            sink.err(b"/system/bin/sh: find: not found\n")?;
            Ok(127)
        }
        // (the quick search's find: names, -print0 - crate::findexpr)
        "find" if !args.iter().any(|a| a == b"-size") => {
            let (out, status) = {
                let mut p = ph.lock().unwrap();
                let r = crate::findexpr::find(&p, args);
                if let Ok((_, n)) = &r {
                    p.find_names += n;
                }
                match r {
                    Ok((out, _)) => (out, 0),
                    Err(e) => (e.into_bytes(), 1),
                }
            };
            if status == 0 {
                // (as it comes, in pieces: a reader may stop early)
                for chunk in out.chunks(4096) {
                    sink.out(chunk)?;
                }
            } else {
                sink.err(&out)?;
            }
            Ok(status)
        }
        "find" => {
            let root = args.first().cloned().unwrap_or_default();
            let min = args
                .iter()
                .position(|a| a == b"-size")
                .and_then(|i| args.get(i + 1))
                .map(|a| s(a))
                .and_then(|a| a.trim_start_matches('+').trim_end_matches('k').parse().ok())
                .unwrap_or(0);
            let t = crate::health::find_big(&ph.lock().unwrap(), &root, min);
            match t {
                Some(t) => {
                    sink.out(t.as_bytes())?;
                    Ok(0)
                }
                None => {
                    sink.err(
                        format!("find: {}: No such file or directory\n", s(&root)).as_bytes(),
                    )?;
                    Ok(1)
                }
            }
        }
        "dumpsys" if args.first().map(|a| a.as_slice()) == Some(b"connectivity") => {
            sink.out(b"NetworkProvider{...}\nActive default network: 100\nCurrent Networks:\n  NetworkAgentInfo{network{100}  handle{...}  ni{WIFI CONNECTED}  Score(...)  Transports: WIFI Capabilities: INTERNET&NOT_VPN\n")?;
            Ok(0)
        }
        // `settings put global stay_on_while_plugged_in N`
        "settings" if args.first().map(|a| a.as_slice()) == Some(b"put") => {
            if args.get(2).map(|a| s(a)).as_deref() == Some("stay_on_while_plugged_in") {
                ph.lock().unwrap().stay_on = args.get(3).map(|a| s(a)).unwrap_or_default();
            }
            Ok(0)
        }
        "settings" if args.last().map(|a| s(a)).as_deref() == Some("stay_on_while_plugged_in") => {
            let v = ph.lock().unwrap().stay_on.clone();
            sink.out(format!("{v}\n").as_bytes())?;
            Ok(0)
        }
        "svc" => {
            // svc power stayon true|false|usb|ac|wireless
            if args.first().map(|a| a.as_slice()) == Some(b"power") {
                let v = match args.get(2).map(|a| s(a)).as_deref() {
                    Some("true") => "7",
                    Some("false") => "0",
                    Some("usb") => "2",
                    Some("ac") => "1",
                    _ => return Ok(1),
                };
                ph.lock().unwrap().stay_on = v.into();
            }
            Ok(0)
        }
        "monkey" => Ok(0),
        // the media store's row of a file: `content query --uri
        // content://media/external/file --projection _id --where _data='<path>'`
        // the call log, as the shell user reads it (Android 12+)
        "content"
            if args
                .windows(2)
                .any(|w| w[0] == b"--uri" && w[1] == b"content://call_log/calls") =>
        {
            let p = ph.lock().unwrap();
            if p.call_log_denied {
                let msg = b"Error while accessing provider:call_log\njava.lang.SecurityException: Permission Denial: opening provider com.android.providers.contacts.CallLogProvider from ProcessRecord{1 2:com.android.shell/2000} (pid=2, uid=2000) requires android.permission.READ_CALL_LOG or android.permission.WRITE_CALL_LOG\n";
                drop(p);
                sink.err(msg)?;
                return Ok(1);
            }
            let calls = p.call_log.clone();
            drop(p);
            if calls.is_empty() {
                sink.out(b"No result found.\n")?;
                return Ok(0);
            }
            let n = |o: &Option<String>| o.clone().unwrap_or_else(|| "NULL".into());
            let mut out = String::new();
            for (k, c) in calls.iter().enumerate() {
                out.push_str(&format!(
                    "Row: {k} _id={}, date={}, duration={}, type={}, subscription_id={}, features={}, number={}, name={}\n",
                    c.id,
                    c.date,
                    c.duration,
                    c.kind,
                    n(&c.account),
                    u8::from(c.video),
                    n(&c.number),
                    n(&c.name)
                ));
            }
            sink.out(out.as_bytes())?;
            Ok(0)
        }
        // the makers of Download's files (the Magisk wizard's patched image)
        "content"
            if args
                .windows(2)
                .any(|w| w[0] == b"--uri" && w[1] == b"content://media/external/downloads") =>
        {
            let p = ph.lock().unwrap();
            let mut out = String::new();
            let mut k = 0;
            for (path, node) in p.files.iter() {
                let Some(name) = path.strip_prefix(b"/sdcard/Download/") else {
                    continue;
                };
                let name = String::from_utf8_lossy(name).into_owned();
                if !matches!(node, Node::File { .. })
                    || name.contains('/')
                    || !name.starts_with("magisk_patched")
                {
                    continue;
                }
                let owner = p
                    .media_owners
                    .iter()
                    .find(|(n, _)| *n == name)
                    .and_then(|(_, o)| o.clone())
                    .unwrap_or_else(|| "NULL".into());
                out.push_str(&format!(
                    "Row: {k} _id={}, relative_path=Download/, _display_name={name}, owner_package_name={owner}\n",
                    1000 + k
                ));
                k += 1;
            }
            drop(p);
            if out.is_empty() {
                out = "No result found.\n".into();
            }
            sink.out(out.as_bytes())?;
            Ok(0)
        }
        "content" if args.first().map(|a| a.as_slice()) == Some(b"query") => {
            let w = args
                .windows(2)
                .find(|x| x[0] == b"--where")
                .map(|x| s(&x[1]))
                .unwrap_or_default();
            let path = w
                .split_once("_data='")
                .map(|(_, r)| r.trim_end_matches('\''))
                .unwrap_or("")
                .replace("/storage/emulated/0/", "/sdcard/");
            let p = ph.lock().unwrap();
            match p.files.keys().position(|k| k.as_slice() == path.as_bytes()) {
                Some(i) => {
                    drop(p);
                    sink.out(format!("Row: 0 _id={}\n", 1000 + i).as_bytes())?;
                }
                None => {
                    drop(p);
                    sink.out(b"No result found.\n")?;
                }
            }
            Ok(0)
        }
        "settings" => {
            let k = args.last().map(|a| s(a)).unwrap_or_default();
            let given = ph.lock().unwrap().secure_settings.get(&k).cloned();
            let v = match k.as_str() {
                _ if given.is_some() => given.unwrap_or_default(),
                "private_dns_mode" => "hostname".to_owned(),
                "private_dns_specifier" => "dns.example".to_owned(),
                "android_id" => {
                    let mut p = ph.lock().unwrap();
                    p.android_id_reads += 1;
                    if p.android_id_glitches > 0 {
                        p.android_id_glitches -= 1;
                        "null".to_owned()
                    } else {
                        p.android_id.clone()
                    }
                }
                _ => "null".to_owned(),
            };
            sink.out(format!("{v}\n").as_bytes())?;
            Ok(0)
        }
        "dumpsys" if args.first().map(|a| a.as_slice()) == Some(b"battery") => {
            sink.out(b"Current Battery Service state:\n  AC powered: false\n  USB powered: true\n  status: 2\n  health: 2\n  present: true\n  level: 87\n  scale: 100\n  voltage: 4123\n  temperature: 291\n  technology: Li-ion\n")?;
            Ok(0)
        }
        "df" => {
            if let Some(t) = ph.lock().unwrap().df.clone() {
                sink.out(t.as_bytes())?;
                return Ok(0);
            }
            sink.out(b"Filesystem     1K-blocks     Used Available Use% Mounted on\n/dev/block/dm-48 115282340 61234560 53916980  54% /data\n/dev/fuse      115282340 61234560 53916980  54% /storage/emulated\n")?;
            // (all of them when no folder is named)
            if operands(args).is_empty() {
                sink.out(b"/dev/block/dm-6    5683028  5664916     1728  100% /\ntmpfs              3863268     1404   3861864   1% /dev\n/dev/block/dm-7    1234567   987654    246913  80% /vendor\n/dev/fuse         62498048 20832682  41665366  34% /storage/1234-ABCD\n/dev/block/loop12      232      232         0 100% /apex/com.android.tzdata@1\n")?;
            }
            Ok(0)
        }
        "wm" => {
            match args.first().map(|a| a.as_slice()) {
                Some(b"size") => sink.out(b"Physical size: 1080x2400\n")?,
                Some(b"density") => sink.out(b"Physical density: 420\n")?,
                _ => {}
            }
            Ok(0)
        }
        "screencap" => {
            let png = args.iter().any(|a| a == b"-p");
            let bench = ph.lock().unwrap().bench.clone();
            if let Some(b) = bench {
                // (the bench screen's next picture, stamped as it leaves)
                let i = b.next_index();
                let out = if png {
                    b.encoded(1, b.width, b.height, |p| {
                        buddy_media::encode_png(p).unwrap()
                    })[i]
                        .clone()
                } else {
                    b.raw(i)
                };
                b.stamp(i);
                sink.out(&out)?;
                return Ok(0);
            }
            if png {
                let png = ph.lock().unwrap().screencap.clone();
                sink.out(&png)?;
            } else {
                // (raw: the phone's picture as raw pixels; one this fake
                // cannot read goes as it is - a format the buddy does not
                // know, which then asks for PNG)
                let png = ph.lock().unwrap().screencap.clone();
                match buddy_media::decode_png(&png) {
                    Ok(p) => sink.out(&crate::screen::screencap_raw(&p))?,
                    Err(_) => sink.out(&png)?,
                }
            }
            Ok(0)
        }
        "logcat" => logcat(slot, args, sink),
        _ => {
            sink.err(format!("/system/bin/sh: {name}: inaccessible or not found\n").as_bytes())?;
            Ok(127)
        }
    }
}

fn sha256sum(
    ph: &std::sync::Arc<std::sync::Mutex<crate::Phone>>,
    args: &[Vec<u8>],
    sink: &mut dyn Sink,
) -> io::Result<i32> {
    let mut status = 0;
    for a in operands(args) {
        let data = {
            let mut p = ph.lock().unwrap();
            // (a file changed between a check and a start: crate::companion::SwapAt)
            let swap = match &mut p.swap_at_hash {
                Some(w) if normalize(&w.path) == normalize(&a) => {
                    w.seen += 1;
                    (w.seen > w.after).then(|| w.data.take())
                }
                _ => None,
            };
            if let Some(data) = swap {
                p.swap_at_hash = None;
                match data {
                    Some(d) => {
                        p.files.insert(normalize(&a), Node::file(&d));
                    }
                    None => {
                        p.files.remove(&normalize(&a));
                    }
                }
            }
            if let Some(d) = p.sha_as.get(&normalize(&a)) {
                Some(d.clone())
            } else {
                match p.resolve(&a) {
                    // (a path whose digest lies: a copy a verification must
                    // refuse)
                    Some((_, Node::File { data, .. }))
                        if p.sha_lies.contains(&a)
                            || p.sha_lies_containing
                                .iter()
                                .any(|c| a.windows(c.len()).any(|w| w == c.as_slice())) =>
                    {
                        let mut d = data.clone();
                        d.push(b'!');
                        Some(d)
                    }
                    Some((_, Node::File { data, .. })) => Some(data.clone()),
                    _ => None,
                }
            }
        };
        match data {
            Some(d) => {
                sink.out(format!("{}  {}\n", crate::companion::sha256_hex(&d), s(&a)).as_bytes())?
            }
            None => {
                sink.err(b"sha256sum: no such file\n")?;
                status = 1;
            }
        }
    }
    Ok(status)
}

fn pm(slot: &Slot, args: &[Vec<u8>], sink: &mut dyn Sink) -> io::Result<i32> {
    let ph = &slot.phone;
    let sub = args.first().map(|a| s(a)).unwrap_or_default();
    let has = |f: &[u8]| args.iter().any(|a| a == f);
    match sub.as_str() {
        "help" => {
            let sdk = ph
                .lock()
                .unwrap()
                .props
                .get("ro.build.version.sdk")
                .and_then(|v| v.parse().ok())
                .unwrap_or(35);
            sink.out(crate::health::pm_help(sdk).as_bytes())?;
            Ok(0)
        }
        "trim-caches" => Ok(0),
        "list" if args.get(1).map(|a| a.as_slice()) == Some(b"users") => {
            let p = ph.lock().unwrap();
            let mut users: Vec<u32> = vec![0];
            for a in p.apps.values() {
                for u in &a.users {
                    if !users.contains(u) {
                        users.push(*u);
                    }
                }
            }
            drop(p);
            users.sort();
            let mut out = String::from("Users:\n");
            for u in users {
                let name = if u == 0 { "Owner" } else { "Work profile" };
                out.push_str(&format!("\tUserInfo{{{u}:{name}:c13}} running\n"));
            }
            sink.out(out.as_bytes())?;
            Ok(0)
        }
        "list" => {
            let mut p = ph.lock().unwrap();
            let mut out = String::new();
            let user: Option<u32> = args
                .iter()
                .position(|a| a == b"--user")
                .and_then(|i| args.get(i + 1))
                .and_then(|a| s(a).parse().ok());
            for pkg in &p.packages {
                if (has(b"-3") && pkg.system)
                    || (has(b"-s") && !pkg.system)
                    || (has(b"-d") && !pkg.disabled)
                    || user.is_some_and(|u| {
                        p.apps.get(&pkg.name).is_some_and(|a| !a.users.contains(&u))
                    })
                {
                    continue;
                }
                out.push_str("package:");
                if has(b"-f") {
                    out.push_str(&pkg.path);
                    out.push('=');
                }
                out.push_str(&pkg.name);
                if has(b"--show-versioncode") {
                    out.push_str(&format!(" versionCode:{}", pkg.version_code));
                }
                if has(b"-U") {
                    out.push_str(&format!(" uid:{}", pkg.uid));
                }
                if has(b"-i") {
                    out.push_str(&format!(
                        "  installer={}",
                        p.installers.get(&pkg.name).map_or("null", String::as_str)
                    ));
                }
                out.push('\n');
            }
            let mut status = 0;
            if has(b"-3") && has(b"-i") {
                if p.list_fails > 0 {
                    p.list_fails -= 1;
                    let keep = out.lines().next().unwrap_or("").to_owned();
                    out = format!("{keep}\npackage:org.cut.o");
                    status = 1;
                } else if p.list_cuts > 0 {
                    p.list_cuts -= 1;
                    out = format!("{}\n", out.lines().next().unwrap_or(""));
                }
            }
            drop(p);
            sink.out(out.as_bytes())?;
            Ok(status)
        }
        "resolve-activity" => {
            let name = args.last().map(|a| s(a)).unwrap_or_default();
            if !ph.lock().unwrap().packages.iter().any(|p| p.name == name) {
                sink.out(b"No activity found\n")?;
                return Ok(0);
            }
            sink.out(
                format!("priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\n{name}/.ui.MainActivity\n")
                    .as_bytes(),
            )?;
            Ok(0)
        }
        "path" => {
            let name = args.last().map(|a| s(a)).unwrap_or_default();
            let p = ph.lock().unwrap();
            let paths: Option<Vec<String>> = match p.apps.get(&name) {
                Some(a) => Some(a.apks.clone()),
                None => p
                    .packages
                    .iter()
                    .find(|x| x.name == name)
                    .map(|x| vec![x.path.clone()]),
            };
            drop(p);
            match paths {
                Some(paths) => {
                    for path in paths {
                        sink.out(format!("package:{path}\n").as_bytes())?;
                    }
                    Ok(0)
                }
                None => Ok(1),
            }
        }
        "grant" | "revoke" => {
            let (pkg, perm) = (
                args.get(1).map(|a| s(a)).unwrap_or_default(),
                args.get(2).map(|a| s(a)).unwrap_or_default(),
            );
            let mut p = ph.lock().unwrap();
            if sub == "grant" && p.hard_restricted.contains(&perm) {
                drop(p);
                sink.err(b"Exception occurred while executing 'grant':\njava.lang.SecurityException: Cannot grant hard restricted non-exempt permission\n")?;
                return Ok(255);
            }
            let Some(x) = p.packages.iter_mut().find(|x| x.name == pkg) else {
                drop(p);
                sink.err(b"Exception occurred: unknown package\n")?;
                return Ok(255);
            };
            match x.runtime.iter_mut().find(|(n, _)| *n == perm) {
                Some(e) => {
                    e.1 = sub == "grant";
                    // (the companion checks per request: granted, it is
                    // allowed from the next one on; revoked, refused)
                    if pkg == crate::companion::PACKAGE
                        && let Some(c) = p.companion.as_mut()
                    {
                        let short = perm.trim_start_matches("android.permission.").to_owned();
                        c.denied.retain(|d| *d != short);
                        if sub == "revoke" {
                            c.denied.push(short);
                        }
                    }
                    Ok(0)
                }
                None => {
                    drop(p);
                    sink.err(b"Exception occurred: not a changeable permission type\n")?;
                    Ok(255)
                }
            }
        }
        "disable-user" | "enable" => {
            let name = args.last().map(|a| s(a)).unwrap_or_default();
            let mut p = ph.lock().unwrap();
            if let Some(x) = p.packages.iter_mut().find(|x| x.name == name) {
                x.disabled = sub == "disable-user";
            }
            drop(p);
            sink.out(
                format!(
                    "Package {name} new state: {}\n",
                    if sub == "enable" {
                        "enabled"
                    } else {
                        "disabled-user"
                    }
                )
                .as_bytes(),
            )?;
            Ok(0)
        }
        "install-create" => {
            let mut p = ph.lock().unwrap();
            let id = 77 + p.sessions.len() as u64;
            p.sessions.insert(id, Vec::new());
            p.session_flags.insert(id, (has(b"-r"), has(b"-d")));
            drop(p);
            sink.out(format!("Success: created install session [{id}]\n").as_bytes())?;
            Ok(0)
        }
        "install-write" => {
            // install-write -S <size> <session> <name> -
            let size = args
                .iter()
                .position(|a| a == b"-S")
                .and_then(|i| args.get(i + 1))
                .and_then(|a| s(a).parse::<usize>().ok())
                .unwrap_or(0);
            let sid: u64 = args.get(3).and_then(|a| s(a).parse().ok()).unwrap_or(0);
            let data = match args.get(5) {
                Some(path) if path != b"-" => match pm_read(ph, path) {
                    Ok(d) if d.len() == size => d,
                    Ok(_) => {
                        sink.out(b"Failure [size]\n")?;
                        return Ok(1);
                    }
                    Err(m) => {
                        sink.err(m.as_bytes())?;
                        return Ok(1);
                    }
                },
                _ => sink.input(size)?,
            };
            let mut p = ph.lock().unwrap();
            match p.sessions.get_mut(&sid) {
                Some(v) => {
                    v.push(data);
                    drop(p);
                    sink.out(format!("Success: streamed {size} bytes\n").as_bytes())?;
                    Ok(0)
                }
                None => Ok(1),
            }
        }
        "install-commit" | "install-abandon" => {
            let sid: u64 = args.get(1).and_then(|a| s(a).parse().ok()).unwrap_or(0);
            let mut p = ph.lock().unwrap();
            let Some(apks) = p.sessions.remove(&sid) else {
                return Ok(1);
            };
            let (r, d) = p.session_flags.remove(&sid).unwrap_or((false, false));
            if sub == "install-commit"
                && let Some(why) = p.install_fails.clone()
            {
                drop(p);
                sink.out(format!("Failure [{why}]\n").as_bytes())?;
                return Ok(1);
            }
            if sub == "install-commit" {
                match p.install_apps(apks.clone(), r, d) {
                    Some(Err(why)) => {
                        drop(p);
                        sink.out(format!("Failure [{why}]\n").as_bytes())?;
                        return Ok(1);
                    }
                    Some(Ok(())) => {}
                    None => p.installed.extend(apks),
                }
                drop(p);
                sink.out(b"Success\n")?;
            }
            Ok(0)
        }
        "uninstall" | "clear" => {
            let name = args.last().map(|a| s(a)).unwrap_or_default();
            if sub == "uninstall" {
                let (delay, fails, lost) = {
                    let p = ph.lock().unwrap();
                    (
                        p.uninstall_delay_ms,
                        p.uninstall_fails.contains(&name),
                        p.uninstall_lost,
                    )
                };
                if delay > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                // (the answer lost on the way: the connection ends with none)
                if lost {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "answer lost",
                    ));
                }
                if fails {
                    sink.out(b"Failure [DELETE_FAILED_DEVICE_POLICY_MANAGER]\n")?;
                    return Ok(1);
                }
            }
            let mut p = ph.lock().unwrap();
            let user: Option<u32> = args
                .iter()
                .position(|a| a == b"--user")
                .and_then(|i| args.get(i + 1))
                .and_then(|a| s(a).parse().ok());
            if sub == "uninstall"
                && let Some(had) = p.uninstall_app(&name, user)
            {
                drop(p);
                if had {
                    sink.out(b"Success\n")?;
                    return Ok(0);
                }
                sink.out(b"Failure [DELETE_FAILED_INTERNAL_ERROR]\n")?;
                return Ok(1);
            }
            let found = p.packages.iter().any(|x| x.name == name);
            if sub == "uninstall" {
                p.packages.retain(|x| x.name != name);
            }
            drop(p);
            if found {
                sink.out(b"Success\n")?;
                Ok(0)
            } else {
                sink.out(b"Failure [DELETE_FAILED_INTERNAL_ERROR]\n")?;
                Ok(1)
            }
        }
        "install" if ph.lock().unwrap().install_fails.is_some() => {
            let why = ph.lock().unwrap().install_fails.clone().unwrap_or_default();
            // (the APK is read all the same, as pm does before it refuses)
            if let Some(size) = args
                .iter()
                .position(|a| a == b"-S")
                .and_then(|i| args.get(i + 1))
                .and_then(|a| s(a).parse::<usize>().ok())
            {
                sink.input(size)?;
            }
            sink.out(format!("Failure [{why}]\n").as_bytes())?;
            Ok(1)
        }
        "install" => {
            let size = args
                .iter()
                .position(|a| a == b"-S")
                .and_then(|i| args.get(i + 1))
                .and_then(|a| s(a).parse::<usize>().ok());
            let Some(size) = size else {
                // a path on the phone (`pm install [-r] [-d] -- <path>`)
                let Some(path) = operands(&args[1..]).into_iter().last() else {
                    sink.out(b"Failure [no size]\n")?;
                    return Ok(1);
                };
                return match pm_read(ph, &path) {
                    Ok(data) if data.starts_with(b"PK\x03\x04") => {
                        let mut p = ph.lock().unwrap();
                        match p.install_apps(vec![data.clone()], has(b"-r"), has(b"-d")) {
                            Some(Err(why)) => {
                                drop(p);
                                sink.out(format!("Failure [{why}]\n").as_bytes())?;
                                return Ok(1);
                            }
                            Some(Ok(())) => {}
                            None => p.installed.push(data),
                        }
                        drop(p);
                        sink.out(b"Success\n")?;
                        Ok(0)
                    }
                    Ok(_) => {
                        sink.out(b"Failure [INSTALL_PARSE_FAILED_NOT_APK]\n")?;
                        Ok(1)
                    }
                    Err(m) => {
                        sink.err(m.as_bytes())?;
                        Ok(1)
                    }
                };
            };
            let data = sink.input(size)?;
            if !data.starts_with(b"PK\x03\x04") {
                sink.out(b"Failure [INSTALL_PARSE_FAILED_NOT_APK]\n")?;
                return Ok(1);
            }
            let mut p = ph.lock().unwrap();
            match p.install_apps(vec![data.clone()], has(b"-r"), has(b"-d")) {
                Some(Err(why)) => {
                    drop(p);
                    sink.out(format!("Failure [{why}]\n").as_bytes())?;
                    return Ok(1);
                }
                Some(Ok(())) => {}
                None => p.installed.push(data),
            }
            let killed = p.replaced_kills.clone();
            drop(p);
            if let Some(r) = killed {
                r.kill();
                return Err(io::Error::new(io::ErrorKind::ConnectionReset, "app killed"));
            }
            sink.out(b"Success\n")?;
            Ok(0)
        }
        _ => {
            sink.err(b"pm: unknown command\n")?;
            Ok(1)
        }
    }
}

/// A file the package manager reads from the phone's storage (see
/// [`crate::Phone::pm_reads_tmp_only`]).
fn pm_read(ph: &std::sync::Mutex<crate::Phone>, path: &[u8]) -> Result<Vec<u8>, String> {
    let p = ph.lock().unwrap();
    let n = normalize(path);
    if p.pm_reads_tmp_only && !n.starts_with(b"/data/local/tmp/") {
        return Err(format!(
            "Error: Unable to open file: {}\nConsider using a file under /data/local/tmp/\n",
            s(path)
        ));
    }
    match p.resolve(&n) {
        Some((_, Node::File { data, .. })) => Ok(data.clone()),
        _ => Err(format!("Error: Unable to open file: {}\n", s(path))),
    }
}

/// `logcat -B`: logger_entry v4 records (len u16, hdr_size u16 = 28, pid
/// i32, tid u32, sec u32, nsec u32, lid u32, uid u32; payload prio, tag\0,
/// msg\0).
pub fn log_record(l: &FakeLog, sec: u32, nsec: u32) -> Vec<u8> {
    let mut payload = vec![l.prio];
    payload.extend_from_slice(l.tag.as_bytes());
    payload.push(0);
    payload.extend_from_slice(l.msg.as_bytes());
    payload.push(0);
    let mut r = Vec::with_capacity(28 + payload.len());
    r.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    r.extend_from_slice(&28u16.to_le_bytes());
    r.extend_from_slice(&l.pid.to_le_bytes());
    r.extend_from_slice(&(l.pid as u32).to_le_bytes());
    r.extend_from_slice(&sec.to_le_bytes());
    r.extend_from_slice(&nsec.to_le_bytes());
    r.extend_from_slice(&0u32.to_le_bytes());
    r.extend_from_slice(&10123u32.to_le_bytes());
    r.extend_from_slice(&payload);
    r
}

fn logcat(slot: &Slot, args: &[Vec<u8>], sink: &mut dyn Sink) -> io::Result<i32> {
    let (log, flood): (Vec<FakeLog>, bool) = {
        let p = slot.phone.lock().unwrap();
        (p.log.clone(), p.log_flood)
    };
    let dump = args.iter().any(|a| a == b"-d");
    let mut sec = 1_764_500_000u32;
    for l in &log {
        sink.out(&log_record(l, sec, 0))?;
        sec += 1;
    }
    if dump {
        return Ok(0);
    }
    if flood {
        let mut n = 0u64;
        let mut batch = Vec::new();
        loop {
            batch.clear();
            for _ in 0..256 {
                n += 1;
                let l = FakeLog {
                    prio: (n % 6 + 2) as u8,
                    tag: format!("Flood{}", n % 17),
                    msg: format!(
                        "line {n} \u{202e}reversed\u{202c} {}",
                        "x".repeat((n % 300) as usize)
                    ),
                    pid: 4000 + (n % 50) as i32,
                };
                batch.extend_from_slice(&log_record(&l, sec, (n % 1_000_000_000) as u32));
            }
            if sink.out(&batch).is_err() {
                return Ok(0);
            }
        }
    }
    sink.wait_closed();
    Ok(0)
}

/// Base64 as toybox's `base64` writes it (lines of 76).
fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut line = 0;
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        line += 4;
        if line == 76 {
            out.push('\n');
            line = 0;
        }
    }
    out.push('\n');
    out
}

/// One ustar header block (checksum written).
fn tar_header(name: &[u8], kind: u8, link: &[u8], size: usize) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
    h[100..108].copy_from_slice(b"0000600\0");
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    h[136..148].copy_from_slice(b"00000000000\0");
    h[156] = kind;
    h[157..157 + link.len().min(100)].copy_from_slice(&link[..link.len().min(100)]);
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&c| u32::from(c)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    h
}

/// One member of a ustar archive (a GNU long name first when needed).
fn tar_member(out: &mut Vec<u8>, name: &[u8], kind: u8, link: &[u8], data: &[u8]) {
    if name.len() > 100 {
        out.extend_from_slice(&tar_header(b"././@LongLink", b'L', b"", name.len() + 1));
        let mut d = name.to_vec();
        d.push(0);
        d.resize(d.len().div_ceil(512) * 512, 0);
        out.extend_from_slice(&d);
    }
    out.extend_from_slice(&tar_header(name, kind, link, data.len()));
    let mut d = data.to_vec();
    d.resize(d.len().div_ceil(512) * 512, 0);
    out.extend_from_slice(&d);
}

/// The members of a ustar archive: (path, kind, link, data); None when it
/// is not one.
#[allow(clippy::type_complexity)]
fn tar_members(mut b: &[u8]) -> Option<Vec<(Vec<u8>, u8, Vec<u8>, Vec<u8>)>> {
    let field = |b: &[u8]| b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())].to_vec();
    let mut out = Vec::new();
    let mut long = None;
    while b.len() >= 512 {
        let h = &b[..512];
        b = &b[512..];
        if h.iter().all(|&c| c == 0) {
            return Some(out);
        }
        if &h[257..262] != b"ustar" {
            return None;
        }
        let size = usize::from_str_radix(std::str::from_utf8(&field(&h[124..136])).ok()?.trim(), 8)
            .ok()?;
        let padded = size.div_ceil(512) * 512;
        if b.len() < padded {
            return None;
        }
        let data = b[..size].to_vec();
        b = &b[padded..];
        match h[156] {
            b'L' => long = Some(field(&data)),
            b'x' | b'g' => {}
            kind => {
                let prefix = field(&h[345..500]);
                let name = long.take().unwrap_or_else(|| {
                    if prefix.is_empty() {
                        field(&h[..100])
                    } else {
                        [prefix.as_slice(), b"/", &field(&h[..100])].concat()
                    }
                });
                out.push((name, kind, field(&h[157..257]), data));
            }
        }
    }
    None
}

/// The fakes' `tar`: `-cf <out> -C <dir> <name>` and `-xf <in> -C <dir>`,
/// in ustar (folders, files and links; no owners or modes).
fn fake_tar(slot: &Slot, args: &[Vec<u8>], sink: &mut dyn Sink) -> io::Result<i32> {
    let ph = &slot.phone;
    let flag = args.first().map(|a| s(a)).unwrap_or_default();
    let f = args.get(1).cloned().unwrap_or_default();
    let dir = args
        .iter()
        .position(|a| a == b"-C")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_default();
    let mut p = ph.lock().unwrap();
    if flag.contains('c') {
        let name = args.last().cloned().unwrap_or_default();
        let mut root = dir.clone();
        root.push(b'/');
        root.extend_from_slice(&name);
        if !p.files.contains_key(&root) {
            drop(p);
            sink.err(b"tar: no such file\n")?;
            return Ok(1);
        }
        let mut out = Vec::new();
        let prefix = {
            let mut x = dir.clone();
            x.push(b'/');
            x
        };
        for (path, node) in p.files.iter() {
            if path == &root || path.starts_with(&[root.as_slice(), b"/"].concat()) {
                let rel = &path[prefix.len()..];
                match node {
                    Node::File { data, .. } => tar_member(&mut out, rel, b'0', b"", data),
                    Node::Dir { .. } => tar_member(&mut out, rel, b'5', b"", b""),
                    Node::Symlink { target } => tar_member(&mut out, rel, b'2', target, b""),
                }
            }
        }
        out.extend_from_slice(&[0u8; 1024]);
        p.files.insert(f, Node::file(&out));
        return Ok(0);
    }
    if flag.contains('x') {
        let Some(Node::File { data, .. }) = p.files.get(&f).cloned() else {
            drop(p);
            sink.err(b"tar: no such archive\n")?;
            return Ok(1);
        };
        let Some(members) = tar_members(&data) else {
            drop(p);
            sink.err(b"tar: not an archive\n")?;
            return Ok(1);
        };
        for (rel, kind, link, body) in members {
            let mut path = dir.clone();
            path.push(b'/');
            path.extend_from_slice(rel.strip_suffix(b"/").unwrap_or(&rel));
            let mut at = 1;
            while let Some(i) = path[at..].iter().position(|&c| c == b'/') {
                p.files
                    .entry(path[..at + i].to_vec())
                    .or_insert_with(Node::dir);
                at += i + 1;
            }
            let node = match kind {
                b'5' => Node::dir(),
                b'2' => Node::Symlink { target: link },
                _ => Node::file(&body),
            };
            p.files.insert(path, node);
        }
        return Ok(0);
    }
    drop(p);
    sink.err(b"tar: usage\n")?;
    Ok(1)
}
