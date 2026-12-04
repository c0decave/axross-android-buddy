"""The pins of Cisco's OpenH264 binaries (crates/buddy-media/src/openh264.rs,
PLATFORMS): for every platform there, the `.bz2` Cisco publishes on
https://ciscobinary.openh264.org/ and the library inside it, each by its
SHA-256. Run where that host is reachable (the sandbox that wrote this one
could not reach it); the hashes are written into openh264.rs, to be reviewed
and committed like any pin.

    python3 -I scripts/pin_openh264.py            # fetch, check, write the pins
    python3 -I scripts/pin_openh264.py --dry-run  # fetch, check, print only

Each download is checked against the SHA-256 Cisco publishes beside it
(`<file>.signed.sha256.txt`, a PGP-signed text; its signature is Cisco's to
verify with gpg and Cisco's key - this script reads the digest from it and
says so). The library is unpacked with Python's bz2 module, the same bytes
the program's own decompressor (crates/buddy-media/src/bzip2.rs) gives.
Only https to ciscobinary.openh264.org; no redirect elsewhere.
"""

import argparse
import bz2
import hashlib
import re
import sys
import urllib.request
from pathlib import Path
from urllib.parse import urlparse

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "crates" / "buddy-media" / "src" / "openh264.rs"
HOST = "ciscobinary.openh264.org"
MAX_BYTES = 16 << 20


class OnlyCisco(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        u = urlparse(newurl)
        if u.scheme != "https" or u.hostname != HOST:
            raise SystemExit(f"redirected away from {HOST}: {u.hostname}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def get(opener, url, limit):
    with opener.open(url, timeout=60) as r:
        data = r.read(limit + 1)
    if len(data) > limit:
        raise SystemExit(f"{url}: larger than {limit} bytes")
    return data


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dry-run", action="store_true")
    a = ap.parse_args()
    text = SRC.read_text(encoding="utf-8")
    block = text.split("pub const PLATFORMS", 1)[1].split("];", 1)[0]
    files = re.findall(r'file: "([^"]+\.bz2)"', block)
    if not files:
        raise SystemExit("no platforms in openh264.rs")
    opener = urllib.request.build_opener(OnlyCisco)
    pins = {}
    for f in files:
        url = f"https://{HOST}/{f}"
        data = get(opener, url, MAX_BYTES)
        bz2_sha = hashlib.sha256(data).hexdigest()
        signed = get(opener, url[: -len(".bz2")] + ".signed.sha256.txt", 64 << 10).decode("utf-8", "replace")
        published = set(re.findall(r"\b[0-9a-f]{64}\b", signed))
        lib = bz2.decompress(data)
        lib_sha = hashlib.sha256(lib).hexdigest()
        if bz2_sha not in published and lib_sha not in published:
            raise SystemExit(f"{f}: neither its SHA-256 nor its library's is in Cisco's {f}.signed.sha256.txt")
        print(f"{f}: bz2 {bz2_sha}, library {lib_sha} ({len(lib)} bytes); Cisco's published digest matches (its PGP signature: check with gpg)")
        pins[f] = (bz2_sha, lib_sha)
    if a.dry_run:
        return
    for f, (b, l) in pins.items():
        pattern = re.compile(
            r'(file: "' + re.escape(f) + r'",\s*bz2_sha256: )(None|Some\("[0-9a-f]{64}"\))(,\s*lib_sha256: )(None|Some\("[0-9a-f]{64}"\))'
        )
        text, n = pattern.subn(lambda m: f'{m.group(1)}Some("{b}"){m.group(3)}Some("{l}")', text)
        if n != 1:
            raise SystemExit(f"{f}: its entry in openh264.rs was not found once")
    SRC.write_text(text, encoding="utf-8")
    print(f"pins written to {SRC.relative_to(ROOT)}: review, then commit")


if __name__ == "__main__":
    sys.exit(main())
