"""The freeze rule, checked (SPEC section 9): code the GUI thread runs
draws, reads state and starts work on workers - it never touches a
socket, a file, a process or a blocking wait itself.

    python3 scripts/check_gui_thread.py

Every module of src/ is scanned (buddy review 1, L10). Code that runs on a
worker is left out:

- the body of a closure handed to `.spawn(` (jobs.spawn, thread::Builder)
  or the first closure handed to `.spawn_or(` (the job; its second, the
  "aborted" one, only posts an event);
- the body of a function whose line before `fn` is a comment
  `// gui-worker: <why>` - a reviewer's note that only workers call it;
- `#[cfg(test)]` items (the tests).

The relay (crates/buddy-companion/src/relay, M3) is covered two ways:

- its blocking entry points are forbidden on the GUI thread like any socket
  call: `RelayHost::` (stop and wait block up to 500 ms, joins), `Listener::bind`
  and the listener's drop (a bounded join), `register` (talks to the adb
  server), the peer check and `listening_pid(s)` (they scan /proc), a
  `relay::host`/`relay::listener`/`relay::peer` path in `src/`: workers only;
- inside the relay module itself `carrier.close()` is never called under the
  lock (M4 contract: a carrier's close may wait for a lock of its own): a line
  with it must carry `// off-lock: <why>`.

Exits 1 and names file, line and the call for every hit. A line may carry
`// gui-ok: <why>` when a reviewer decided the call cannot block (it is
then still printed, as a note).
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "src"
RELAY = ROOT / "crates" / "buddy-companion" / "src" / "relay"

# what may block, or scale with the machine, on the GUI thread
FORBIDDEN = [
    (r"\bstd::fs\b|\bfs::(read|write|create|remove|rename|metadata|symlink_metadata|canonicalize|copy|File)", "file system"),
    (r"\bFile::(open|create)\b|\bOpenOptions\b", "file open"),
    (r"\bTcpStream\b|\bTcpListener\b|\bUdpSocket\b|\bUnixStream\b", "socket"),
    (r"\bCommand::new\b|\bprocess::Command\b", "process spawn"),
    (r"\.recv\(\)|\.recv_timeout\(", "blocking channel receive"),
    (r"\.join\(\)", "thread join"),
    (r"\bthread::sleep\b", "sleep"),
    (r"\bread_to_end\b|\bread_to_string\b|\bread_dir\b", "file read"),
    (r"\.lock\(\)", "lock (a worker may hold it)"),
    (r"\bbuddy_adb::(shell|sync)::|\bSync::open\b|\bAdb::.*\b(devices|version|open)\(", "ADB call"),
    (r"\bbuddy_device::(files|packages|info|logcat|identity)::[a-z_]+\(", "device call"),
    # (the editor's phone calls, however imported: `edit::save(`,
    # `files::stat(` after `use buddy_device::files;`, a device's own
    # commands, a file's hash - review 2 of the editor, M6)
    (r"\b(edit|files|between)::(open|save|create|create_with|read_page|version_now|has_su|stat|lstat|resolve|sums_on|list)\(", "device call"),
    (r"\bdev\.(run|run_ok|exec|still_same)\(", "device call"),
    (r"\bsha256_hex\(", "hash of a file"),
    (r"\bimage::(load|open|ImageReader)\b", "image decode"),
    (r"\.to_socket_addrs\(|\blookup_host\b", "DNS"),
    # (the local cache: SQLite and the OS keyring - docs/CACHE.md)
    (r"\bbuddy_cache::sync::|\bbuddy_cache::keyring::system\(|\bcache::(open_for|phone_ids)\(", "cache call"),
    (r"\.(get_key|set_key|delete_key)\(", "keyring call"),
    # (the relay: sockets, threads, /proc scans, bounded joins - workers only)
    (r"\brelay::(host|listener|peer|sock)::|\bRelayHost::|\bListener::bind\b|\blistener::register\(", "relay call (sockets, threads, /proc)"),
    (r"\blistening_pids?\(|\bpeer::check\(|\.stop_with\(|\.note_closing\(", "relay call (blocks or scans /proc)"),
    (r"\b(relay|relay_host|rhost)\.(stop|wait|user_acted|live_streams|stats)\(", "relay call (takes the relay's lock)"),
    (r"\.(clear_all|forget|put_bugle|replace_contacts|replace_rows|put_threads|drop_threads|release_if_blocked)\(", "cache call"),
    (r"\bcache\.(open|list|clear)\(|\bdev\.(threads|thread|contacts|chats|bugle|rows|state)\(", "cache call"),
]

# calls that look alike but do not block: the checks above are textual
ALLOWED = [
    r"\.join\(\s*\"",          # [..].join(", ") - joining strings
    r"\.join\(&",              # path.join(&name)
    r"\.join\(name\)",
    r"files::join\(",          # buddy_device::files::join - path bytes
    r"files::parent\(",
    r"local_path\.join\(",
    r"self\.local_path\.join\(",
]

# the kit's copy of diag.rs cannot carry `// gui-ok:` marks (kit.lock holds it
# byte for byte): these functions of it are never called by a frame - at the
# start before the window, at the process's end, or from its watchdog thread
KIT_OFF_GUI = {
    "src/diag.rs": {"start_ticks", "alive", "start", "finish", "rss_kb", "install", "watch_tick"},
}
FN = re.compile(r"^\s*(?:pub(?:\([a-z]+\))? )?(?:unsafe )?(?:extern \"C\" )?fn (\w+)")


STRING = re.compile(r'"(?:\\.|[^"\\])*"')
CHAR = re.compile(r"'(?:\\.|[^'\\])'")


def braces(code: str) -> int:
    """Opening minus closing braces of a line, its strings and chars left out."""
    code = STRING.sub('""', code)
    code = CHAR.sub("''", code)
    code = code.split("//", 1)[0]
    return code.count("{") - code.count("}")


def worker_lines(lines: list[str]) -> set[int]:
    """Line numbers (1-based) inside worker regions."""
    inside: set[int] = set()
    depth = 0
    regions: list[int] = []  # the depth each open region started at
    pending = False  # a region starts at the next opening brace
    for n, line in enumerate(lines, 1):
        stripped = line.strip()
        if regions:
            inside.add(n)
        if stripped.startswith("// gui-worker:") or stripped == "#[cfg(test)]":
            # (a noted worker function, or the tests)
            pending = True
            continue
        if (".spawn(" in line or ".spawn_or(" in line) and not stripped.startswith("//"):
            pending = True
        before = depth
        delta = braces(line)
        depth += delta
        if pending and depth > before:
            regions.append(before)
            pending = False
            inside.add(n)
        elif pending and stripped.endswith(";"):
            # (a spawn of a named function, no closure body here)
            pending = False
        while regions and depth <= regions[-1]:
            regions.pop()
    return inside


def check(path: Path) -> list[str]:
    hits = []
    lines = path.read_text(encoding="utf-8").splitlines()
    workers = worker_lines(lines)
    kit = KIT_OFF_GUI.get(path.relative_to(ROOT).as_posix(), set())
    function = None
    for n, line in enumerate(lines, 1):
        if m := FN.match(line):
            function = m.group(1)
        if n in workers or function in kit:
            continue
        code = line.split("//", 1)[0] if "gui-ok:" not in line else line
        stripped = code.strip()
        if stripped.startswith("//") or stripped.startswith("///") or stripped.startswith("use "):
            continue
        scrubbed = code
        for a in ALLOWED:
            scrubbed = re.sub(a, "", scrubbed)
        for pattern, what in FORBIDDEN:
            if re.search(pattern, scrubbed):
                rel = path.relative_to(ROOT)
                if "gui-ok:" in line:
                    print(f"note: {rel}:{n}: {what} (allowed: {line.split('gui-ok:', 1)[1].strip()})")
                else:
                    hits.append(f"{rel}:{n}: {what}: {line.strip()}")
    return hits


CARRIER_CLOSE = re.compile(r"\bcarrier\.close\(\)")


def check_relay(path: Path) -> list[str]:
    """`carrier.close()` in the relay module only where a reviewer noted it is
    off the lock (`// off-lock: <why>`); the tests are left out."""
    hits = []
    lines = path.read_text(encoding="utf-8").splitlines()
    workers = worker_lines(lines)
    for n, line in enumerate(lines, 1):
        if n in workers:
            continue
        code = line.split("//", 1)[0]
        if CARRIER_CLOSE.search(code) and "off-lock:" not in line:
            rel = path.relative_to(ROOT)
            hits.append(f"{rel}:{n}: carrier close without `// off-lock:` (never under the lock): {line.strip()}")
    return hits


def self_test() -> int:
    """The checker on known text (buddy review 1, L10): a call outside
    src/ui/ is caught; one in a spawned closure or a noted function is not."""
    import tempfile

    text = """
pub fn on_the_gui(jobs: &Jobs) {
    let x = format!("{}", 1);
    let _ = std::fs::read("a");
    jobs.spawn("w", move |jobs| {
        let _ = std::fs::read("b");
        if true { let _ = rx.recv(); }
    });
    let _ = rx.recv_timeout(d);
}

// gui-worker: tests
fn worker() {
    let _ = std::fs::read("c");
}

fn after() {
    std::thread::sleep(d);
}

fn cache_on_the_gui(app: &App) {
    let _ = crate::cache::open_for(&app.cache, &dev);
    let _ = keyring.get_key("cache-1");
    jobs.spawn("c", move |_| {
        let _ = cache.clear_all();
    });
}

fn relay_on_the_gui(app: &App, jobs: &Jobs) {
    let h = RelayHost::computer(c, cfg, rx);
    let l = Listener::bind(PeerPolicy::SameUser);
    let _ = buddy_companion::relay::host::real_clock();
    let _ = listening_pid(5037);
    app.relay.stop();
    jobs.spawn("r", move |jobs| {
        let _ = RelayHost::computer(c, cfg, rx);
        relay.wait();
    });
}

fn editor_on_the_gui(dev: &Device, jobs: &Jobs) {
    let _ = edit::version_now(dev, &p, &c);
    let _ = buddy_device::edit::save(dev, &p, &b, 0, None, How::Shell, &c, &mut |_, _| {});
    let _ = files::stat(dev, &p, &ctl);
    let _ = edit::has_su(dev);
    let _ = dev.run(&Cmd::new("id"), &ctl);
    let _ = buddy_device::edit::read_page(dev, &p, 1, 0, &c);
    let _ = edit::sha256_hex(self.buf.bytes());
    let _ = files::join(&a, &b);
    let _ = fileedit::save(jobs, k, d, 1, p, b, 2, to, how, c);
    jobs.spawn_or("e", move |jobs| {
        let _ = edit::open(&dev, &p, &c, &mut |_, _| {});
    }, move |jobs| {});
}
"""
    with tempfile.TemporaryDirectory() as d:
        p = Path(d) / "ops.rs"
        p.write_text(text, encoding="utf-8")
        global ROOT
        old, ROOT = ROOT, Path(d)
        try:
            hits = check(p)
        finally:
            ROOT = old
    lines = sorted({int(h.split(":")[1]) for h in hits})
    want = [4, 9, 18, 22, 23, 30, 31, 32, 33, 34, 42, 43, 44, 45, 46, 47, 48]
    if lines != want:
        print(f"self-test: hits on lines {lines}, want {want}", file=sys.stderr)
        return 1
    # the relay module: a carrier close needs its note, the tests do not
    rtext = """
fn end(&self) {
    self.carrier.close();
    self.carrier.close(); // off-lock: the closer thread holds no lock
}
#[cfg(test)]
mod tests {
    fn t() { carrier.close(); }
}
"""
    with tempfile.TemporaryDirectory() as d:
        p = Path(d) / "host.rs"
        p.write_text(rtext, encoding="utf-8")
        old, ROOT = ROOT, Path(d)
        try:
            rhits = check_relay(p)
        finally:
            ROOT = old
    rlines = sorted({int(h.split(":")[1]) for h in rhits})
    if rlines != [3]:
        print(f"self-test: relay hits on lines {rlines}, want [3]", file=sys.stderr)
        return 1
    print("self-test: ok")
    return 0


def main() -> int:
    if "--self-test" in sys.argv:
        return self_test()
    files = sorted(SRC.rglob("*.rs"))
    if not files:
        print("no modules found in src", file=sys.stderr)
        return 1
    relay = sorted(RELAY.glob("*.rs"))
    if not relay:
        print("no relay modules found in crates/buddy-companion/src/relay", file=sys.stderr)
        return 1
    hits = [h for f in files for h in check(f)] + [h for f in relay for h in check_relay(f)]
    for h in hits:
        print(f"::error title=GUI thread::{h}" if "GITHUB_ACTIONS" in __import__("os").environ else h)
    if hits:
        print(f"{len(hits)} call(s) on the GUI thread that may block (SPEC section 9)", file=sys.stderr)
        return 1
    print(f"GUI thread: {len(files)} module(s) clean, {len(relay)} relay module(s) clean")
    return 0


if __name__ == "__main__":
    sys.exit(main())
