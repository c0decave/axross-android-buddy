"""The companion APK a release ships beside the program: the release
crates/buddy-companion/src/setup.rs names as NEEDED_RELEASE, downloaded from
its GitHub release by its tag and checked against the SHA-256 PINNED there
for it. A mismatch (or any failure) fails the release - nothing unchecked is
ever packed. With --audio: the phone audio's helper instead
(axross-adb-audio-<AUDIO_RELEASE>.jar, a release asset of the companion,
pinned in src/audio/helper.rs).

    python3 scripts/fetch_companion.py [--audio] OUTDIR
        writes OUTDIR/<the file> and prints its path
    python3 scripts/fetch_companion.py [--audio] --check FILE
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
AUDIO = ROOT / "src" / "audio" / "helper.rs"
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


def needed_audio():
    """(version, sha256) of the phone audio's helper the program pins."""
    text = AUDIO.read_text(encoding="utf-8")
    m = re.search(r'pub const AUDIO_RELEASE: &str = "([^"]+)";', text)
    if not m:
        raise SystemExit("no AUDIO_RELEASE in src/audio/helper.rs")
    version = m.group(1)
    block = text.split("pub const PINNED", 1)[1].split(";", 1)[0]
    pins = dict(re.findall(r'\(\s*"([0-9][^"]*)",\s*"([0-9a-f]{64})",?\s*\)', block))
    if version not in pins:
        raise SystemExit(f"no SHA-256 pinned for the audio helper {version}")
    return version, pins[version]


AUDIO_MODE = False


def name(version):
    if AUDIO_MODE:
        return f"axross-adb-audio-{version}.jar"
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
        what = "the audio helper" if AUDIO_MODE else "the companion APK"
        raise SystemExit(f"{what}'s SHA-256 is {have}, not the pinned {sha}: refused")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("target")
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--audio", action="store_true")
    a = ap.parse_args()
    global AUDIO_MODE
    AUDIO_MODE = a.audio
    version, sha = needed_audio() if AUDIO_MODE else needed()
    if a.check:
        check(Path(a.target).read_bytes(), sha)
        print(f"{a.target}: the {'audio helper' if AUDIO_MODE else 'companion'} {version}, as pinned")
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
