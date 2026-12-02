"""The companion APK a release ships beside the program: the release
crates/buddy-companion/src/setup.rs names as NEEDED_RELEASE, downloaded from
its GitHub release by its tag and checked against the SHA-256 PINNED there
for it. A mismatch (or any failure) fails the release - nothing unchecked is
ever packed. With --mirror: the ADB fast mode's helper instead
(axross-adb-mirror-<MIRROR_RELEASE>.jar, a release asset of the companion,
pinned in src/fastmode.rs).

    python3 scripts/fetch_companion.py [--mirror] OUTDIR
        writes OUTDIR/<the file> and prints its path
    python3 scripts/fetch_companion.py [--mirror] --check FILE
        exits 1 unless FILE is the pinned release (no network)
"""

import argparse
import hashlib
import re
import sys
import urllib.request
from pathlib import Path
from urllib.parse import urlparse

ROOT = Path(__file__).resolve().parent.parent
SETUP = ROOT / "crates" / "buddy-companion" / "src" / "setup.rs"
FASTMODE = ROOT / "src" / "fastmode.rs"
REPOSITORY = "c0decave/axross-android-companion"
MAX_BYTES = 64 << 20
HOSTS = {"github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"}


def needed():
    """(version, sha256) of the release the program needs."""
    text = SETUP.read_text(encoding="utf-8")
    m = re.search(r'pub const NEEDED_RELEASE: &str = "([^"]+)";', text)
    if not m:
        raise SystemExit("no NEEDED_RELEASE in setup.rs")
    version = m.group(1)
    pins = dict(re.findall(r'\(\s*"([0-9][^"]*)",\s*"([0-9a-f]{64})",?\s*\)', text))
    if version not in pins:
        raise SystemExit(f"no SHA-256 pinned for the companion {version}")
    return version, pins[version]


def needed_mirror():
    """(version, sha256) of the fast mode's helper the program pins."""
    text = FASTMODE.read_text(encoding="utf-8")
    m = re.search(r'pub const MIRROR_RELEASE: &str = "([^"]+)";', text)
    if not m:
        raise SystemExit("no MIRROR_RELEASE in fastmode.rs")
    version = m.group(1)
    block = text.split("pub const PINNED", 1)[1].split(";", 1)[0]
    pins = dict(re.findall(r'\(\s*"([0-9][^"]*)",\s*"([0-9a-f]{64})",?\s*\)', block))
    if version not in pins:
        raise SystemExit(f"no SHA-256 pinned for the helper {version}")
    return version, pins[version]


MIRROR = False


def name(version):
    if MIRROR:
        return f"axross-adb-mirror-{version}.jar"
    return f"axross-android-companion-{version}.apk"


def url(version):
    return f"https://github.com/{REPOSITORY}/releases/download/v{version}/{name(version)}"


class OnlyGitHub(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        u = urlparse(newurl)
        if u.scheme != "https" or u.hostname not in HOSTS:
            raise SystemExit(f"redirected outside GitHub: {u.hostname}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def check(data, sha):
    have = hashlib.sha256(data).hexdigest()
    if have != sha:
        raise SystemExit(f"{'the helper' if MIRROR else 'the companion APK'}'s SHA-256 is {have}, not the pinned {sha}: refused")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("target")
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--mirror", action="store_true")
    a = ap.parse_args()
    global MIRROR
    MIRROR = a.mirror
    version, sha = needed_mirror() if MIRROR else needed()
    if a.check:
        check(Path(a.target).read_bytes(), sha)
        print(f"{a.target}: the {'helper' if MIRROR else 'companion'} {version}, as pinned")
        return
    opener = urllib.request.build_opener(OnlyGitHub)
    with opener.open(url(version), timeout=60) as r:
        data = r.read(MAX_BYTES + 1)
    if len(data) > MAX_BYTES:
        raise SystemExit("the file is larger than any release of it")
    check(data, sha)
    out = Path(a.target)
    out.mkdir(parents=True, exist_ok=True)
    path = out / name(version)
    path.write_bytes(data)
    print(path)


if __name__ == "__main__":
    main()
