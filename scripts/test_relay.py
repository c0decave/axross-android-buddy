#!/usr/bin/env python3
"""The whole test suite with every fake phone behind the sealed relay.

    python3 -I scripts/test_relay.py [--list-only]

The fake servers carry each phone's services adb server -> relay listener ->
relay -> sealed carrier -> fake companion -> fake adbd
(BUDDY_FAKE_OVER_RELAY=1). The tests that cannot apply to that are listed,
each with its reason, in tests/relay-not-applicable.txt; this runs
scripts/test-guarded.sh (no real adb) skipping exactly those.

The list is held to account: it fails when a listed test does not exist, when
another test has the same name (it would be skipped with it), and when a
listed test passes over the relay. --list-only stops after those checks.
"""
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIST = ROOT / "tests" / "relay-not-applicable.txt"


def entries(text):
    """(package, target, name, reason) of every line that is not a comment."""
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split(maxsplit=3)
        if len(parts) != 4:
            raise SystemExit(f"{LIST.name}:{n}: package, target, name and reason")
        out.append(tuple(parts))
    return out


def cargo(args, relay):
    env = dict(os.environ)
    env.pop("BUDDY_FAKE_OVER_RELAY", None)
    if relay:
        env["BUDDY_FAKE_OVER_RELAY"] = "1"
    return subprocess.run(
        ["cargo", "test", "--locked", *args], cwd=ROOT, env=env, capture_output=True, text=True
    )


def check(listed):
    every = cargo(["--workspace", "--", "--list"], relay=False)
    if every.returncode != 0:
        raise SystemExit(every.stderr[-4000:])
    names = [l.rsplit(": ", 1)[0] for l in every.stdout.splitlines() if l.endswith(": test")]
    problems = []
    for package, target, name, _ in listed:
        if names.count(name) != 1:
            problems.append(f"{name}: {names.count(name)} tests of this name (1 expected)")
            continue
        r = cargo(["-p", package, "--test", target, "--", "--exact", name], relay=True)
        if "running 1 test" not in r.stdout:
            problems.append(f"{name}: not a test of {package} --test {target}")
        elif r.returncode == 0:
            problems.append(f"{name}: passes over the relay, so it applies: remove it from the list")
    if problems:
        raise SystemExit("\n".join(f"{LIST.name}: {p}" for p in problems))


def main():
    listed = entries(LIST.read_text(encoding="utf-8"))
    check(listed)
    print(f"{LIST.name}: {len(listed)} tests do not apply, each checked", flush=True)
    if "--list-only" in sys.argv[1:]:
        return 0
    skips = [a for _, _, name, _ in listed for a in ("--skip", name)]
    env = dict(os.environ, BUDDY_FAKE_OVER_RELAY="1")
    return subprocess.run(
        ["sh", str(ROOT / "scripts" / "test-guarded.sh"), "--", "--exact", *skips], cwd=ROOT, env=env
    ).returncode


if __name__ == "__main__":
    sys.exit(main())
