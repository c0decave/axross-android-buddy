"""The freeze rule, checked (SPEC section 9): the GUI modules (src/ui/)
draw, read state and start work through src/ops.rs - they never touch a
socket, a file, a process or a blocking wait themselves.

    python3 scripts/check_gui_thread.py

Exits 1 and names file, line and the call for every hit. A line may carry
`// gui-ok: <why>` when a reviewer decided the call cannot block (it is
then still printed, as a note).
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GUI = ROOT / "src" / "ui"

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
    (r"\bimage::(load|open|ImageReader)\b", "image decode"),
    (r"\.to_socket_addrs\(|\blookup_host\b", "DNS"),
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


def check(path: Path) -> list[str]:
    hits = []
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        code = line.split("//", 1)[0] if "gui-ok:" not in line else line
        stripped = code.strip()
        if stripped.startswith("//") or stripped.startswith("///"):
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


def main() -> int:
    files = sorted(GUI.rglob("*.rs"))
    if not files:
        print("no GUI modules found in src/ui", file=sys.stderr)
        return 1
    hits = [h for f in files for h in check(f)]
    for h in hits:
        print(f"::error title=GUI thread::{h}" if "GITHUB_ACTIONS" in __import__("os").environ else h)
    if hits:
        print(f"{len(hits)} call(s) on the GUI thread that may block (SPEC section 9)", file=sys.stderr)
        return 1
    print(f"GUI thread: {len(files)} module(s) clean")
    return 0


if __name__ == "__main__":
    sys.exit(main())
