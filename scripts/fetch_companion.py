"""The companion APK a release ships beside the program: the release
crates/buddy-companion/src/setup.rs names as NEEDED_RELEASE, downloaded from
its GitHub release by its tag and checked against the SHA-256 PINNED there
for it. A mismatch (or any failure) fails the release - nothing unchecked is
ever packed. With --audio, --mirror, --display or --clipboard: an ADB helper's jar
instead, a release asset of the companion - the phone audio's
(axross-adb-audio-<AUDIO_RELEASE>.jar, pinned in src/audio/helper.rs), the
ADB fast mode's (axross-adb-mirror-<MIRROR_RELEASE>.jar, src/fastmode.rs)
the screen-off helper (axross-adb-display-<DISPLAY_RELEASE>.jar,
src/display.rs) or the clipboard's (axross-adb-clipboard-<CLIPBOARD_RELEASE>.jar,
src/clipboard/helper.rs). While the clipboard's helper has no pin at all (no
companion release carries it yet) nothing is fetched and nothing printed.

    python3 scripts/fetch_companion.py [--audio | --mirror | --display | --clipboard] OUTDIR
        writes OUTDIR/<the file> and prints its path
    python3 scripts/fetch_companion.py [--audio | --mirror | --display | --clipboard] --check FILE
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
# The ADB helpers: the file that pins each one, its release constant, and
# what it is called in a message.
HELPERS = {
    "audio": (ROOT / "src" / "audio" / "helper.rs", "AUDIO_RELEASE", "the phone audio's helper"),
    "mirror": (ROOT / "src" / "fastmode.rs", "MIRROR_RELEASE", "the fast mode's helper"),
    "display": (ROOT / "src" / "display.rs", "DISPLAY_RELEASE", "the screen-off helper"),
    "clipboard": (ROOT / "src" / "clipboard" / "helper.rs", "CLIPBOARD_RELEASE", "the clipboard's helper"),
}
# Left out of a release while it has no pin at all (the page then uses the
# companion): once one is pinned, the named release's must be.
OPTIONAL = {"clipboard"}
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


def needed_helper(helper):
    """(version, sha256) of the ADB helper the program pins."""
    path, const, what = HELPERS[helper]
    text = path.read_text(encoding="utf-8")
    m = re.search(r'pub const ' + const + r': &str = "([^"]+)";', text)
    if not m:
        raise SystemExit(f"no {const} in {path.relative_to(ROOT)}")
    version = m.group(1)
    block = text.split("pub const PINNED", 1)[1].split(";", 1)[0]
    pins = dict(re.findall(r'\(\s*"([0-9][^"]*)",\s*"([0-9a-f]{64})",?\s*\)', block))
    if helper in OPTIONAL and not pins:
        return None
    if version not in pins:
        raise SystemExit(f"no SHA-256 pinned for {what} {version}")
    return version, pins[version]


HELPER = None  # (None: the companion APK)


def name(version):
    if HELPER:
        return f"axross-adb-{HELPER}-{version}.jar"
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
        what = HELPERS[HELPER][2] if HELPER else "the companion APK"
        raise SystemExit(f"{what}'s SHA-256 is {have}, not the pinned {sha}: refused")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("target")
    ap.add_argument("--check", action="store_true")
    which = ap.add_mutually_exclusive_group()
    for h in HELPERS:
        which.add_argument(f"--{h}", dest="helper", action="store_const", const=h)
    a = ap.parse_args()
    global HELPER
    HELPER = a.helper
    pinned = needed_helper(HELPER) if HELPER else needed()
    if pinned is None:
        print(f"{HELPERS[HELPER][2]}: not pinned yet, not shipped", file=sys.stderr)
        return
    version, sha = pinned
    if a.check:
        check(Path(a.target).read_bytes(), sha)
        what = HELPERS[HELPER][2] if HELPER else "the companion"
        print(f"{a.target}: {what} {version}, as pinned")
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
