#!/usr/bin/env python3
"""Sign an axross-android-buddy release's SHA256SUMS on the maintainer's machine.

CI builds a release as a draft (.github/workflows/release.yml) and never
sees a key. The maintainer signs the draft's ``SHA256SUMS`` here:
``SHA256SUMS.sig`` is the raw 64-byte Ed25519 signature of its exact
bytes, made with a key whose public half security/release-keys.txt pins.
The private key never goes to CI, into a repository or into a package
(docs/RELEASING.md). (Taken from axross-amp's scripts/sign_release.py; the
buddy has no updater yet, so the pins live in a file of their own.)

    sign_release.py pubkey  --key KEY             the public half (to pin)
    sign_release.py sign    SHA256SUMS --key KEY  writes SHA256SUMS.sig (pins:
                                                  security/release-keys.txt only)
    sign_release.py verify  SHA256SUMS [SIG]      checks a signature against
                                                  the pinned keys (no key)
    sign_release.py release vX.Y.Z --key KEY [--publish]
        the draft's SHA256SUMS downloaded, every file of the draft checked
        against it, signed, SHA256SUMS.sig uploaded; --publish then makes the
        draft the latest release
    sign_release.py self-test                     signs and checks with a key
                                                  made in memory (no key read)

A key whose public half is not pinned is refused (a release signed with it
could not be checked by anyone). Needs Python 3.9+, the ``cryptography``
package and, for ``release``, the GitHub CLI (``gh``) logged in with write
access to the repository.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PINS = ROOT / "security" / "release-keys.txt"
REPO = "c0decave/axross-android-buddy"
SUMS = "SHA256SUMS"
SIG = "SHA256SUMS.sig"
_LINE = re.compile(r"([0-9a-f]{64}) [ *]([A-Za-z0-9][A-Za-z0-9._-]{0,199})")


def _crypto():
    try:
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.asymmetric.ed25519 import (
            Ed25519PrivateKey,
            Ed25519PublicKey,
        )
    except ImportError:
        sys.exit("sign_release.py needs the Python package cryptography (pip install cryptography)")
    return serialization, Ed25519PrivateKey, Ed25519PublicKey


def load_key(path: Path):
    serialization, private_type, _ = _crypto()
    st = path.stat()
    if os.name == "posix" and st.st_mode & 0o077:
        sys.exit(f"{path}: others may read the release key (chmod 600 it)")
    key = serialization.load_pem_private_key(path.read_bytes(), password=None)
    if not isinstance(key, private_type):
        sys.exit(f"{path} is not an Ed25519 private key")
    return key


def public_raw(key) -> bytes:
    serialization, _, _ = _crypto()
    return key.public_key().public_bytes(serialization.Encoding.Raw,
                                         serialization.PublicFormat.Raw)


def pinned_keys(source: Path = PINS) -> list[bytes]:
    """The keys security/release-keys.txt pins: one base64 public key per
    line, a comment after it; '#' lines and empty ones are skipped."""
    keys = []
    for n, line in enumerate(source.read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        word = line.split()[0]
        try:
            raw = base64.b64decode(word, validate=True)
        except binascii.Error:
            sys.exit(f"{source}:{n}: not a base64 key: {word[:60]!r}")
        if len(raw) != 32:
            sys.exit(f"{source}:{n}: an Ed25519 public key is 32 bytes, this is {len(raw)}")
        if raw not in keys:
            keys.append(raw)
    return keys


def check_sums(sums: bytes) -> dict[str, str]:
    """SHA256SUMS' entries (name: digest); any other line is refused."""
    listed = {}
    for line in sums.decode("utf-8").splitlines():
        if not line.strip():
            continue
        match = _LINE.fullmatch(line)
        if not match:
            sys.exit(f"{SUMS}: a line that is not '<sha256>  <name>': {line[:80]!r}")
        if match.group(2) in listed:
            # (one name, two digests: `sha256sum -c` fails one of them)
            sys.exit(f"{SUMS}: {match.group(2)} is listed twice")
        listed[match.group(2)] = match.group(1)
    if not listed:
        sys.exit(f"{SUMS} lists no file")
    return listed


def sign(sums: bytes, key, trusted: list[bytes]) -> bytes:
    """The signature of *sums*, checked against the key's public half and
    refused when that is not one of *trusted*."""
    _, _, public_type = _crypto()
    raw = public_raw(key)
    if raw not in trusted:
        sys.exit("this key's public half is not pinned in security/release-keys.txt: "
                 f"{base64.b64encode(raw).decode()} (docs/RELEASING.md, 'The key')")
    check_sums(sums)
    signature = key.sign(sums)
    public_type.from_public_bytes(raw).verify(signature, sums)
    assert len(signature) == 64
    return signature


def verify(sums: bytes, signature: bytes, trusted: list[bytes]) -> bytes:
    """The pinned key that made *signature* over *sums*; exits when none did."""
    _, _, public_type = _crypto()
    from cryptography.exceptions import InvalidSignature

    if len(signature) != 64:
        sys.exit(f"{SIG}: {len(signature)} bytes, an Ed25519 signature is 64")
    for raw in trusted:
        try:
            public_type.from_public_bytes(raw).verify(signature, sums)
        except InvalidSignature:
            continue
        check_sums(sums)
        return raw
    sys.exit(f"{SIG} is not a signature of this {SUMS} by a pinned key")


def gh(*args: str, capture: bool = False) -> str:
    """The GitHub CLI; a failure is said in one line, never a traceback
    (buddy review 6, N6-L6)."""
    try:
        out = subprocess.run(["gh", *args], check=True, text=True,
                             stdout=subprocess.PIPE if capture else None)
    except FileNotFoundError:
        sys.exit("the GitHub CLI (gh) is not installed")
    except subprocess.CalledProcessError as e:
        sys.exit(f"gh {args[0]} {args[1] if len(args) > 1 else ''} failed (exit {e.returncode}): nothing was signed or uploaded after it")
    return out.stdout if capture else ""


# vX.Y.Z, or a pre-release vX.Y.Z-<pre> (v0.2.0-preview.1)
_TAG = re.compile(r"v[0-9]{1,6}\.[0-9]{1,6}\.[0-9]{1,6}(-[0-9A-Za-z][0-9A-Za-z.]{0,31})?")


def publish_args(tag: str) -> list[str]:
    """`gh release edit`'s arguments that publish the draft: a full release
    becomes the latest; a pre-release stays a pre-release and never the
    latest (the program's updater offers only full releases)."""
    if "-" in tag:
        return ["--draft=false", "--prerelease", "--latest=false"]
    return ["--draft=false", "--latest"]


def release(tag: str, key, trusted: list[bytes], repo: str, publish: bool,
            verify_files: bool) -> None:
    if not _TAG.fullmatch(tag):
        sys.exit(f"{tag!r} is no vX.Y.Z (or vX.Y.Z-<pre-release>) tag")
    # (the key before any network call: an unpinned key is refused at once
    # - buddy review 6, N6-L6)
    raw = public_raw(key)
    if raw not in trusted:
        sys.exit("this key's public half is not pinned in security/release-keys.txt: "
                 f"{base64.b64encode(raw).decode()} (docs/RELEASING.md, 'The key')")
    with tempfile.TemporaryDirectory(prefix="buddy-sign-") as tmp:
        folder = Path(tmp)
        gh("release", "download", tag, "--repo", repo, "--pattern", SUMS, "--dir", tmp)
        sums = (folder / SUMS).read_bytes()
        listed = check_sums(sums)
        names = gh("release", "view", tag, "--repo", repo, "--json", "assets",
                   "--jq", ".assets[].name", capture=True).split()
        files = [n for n in names if n not in (SUMS, SIG)]
        missing = [n for n in files if n not in listed]
        if missing:
            sys.exit(f"files of the release without an entry in {SUMS}: {missing}")
        gone = [n for n in listed if n not in files]
        if gone:
            sys.exit(f"entries of {SUMS} with no file in the release: {gone}")
        if verify_files:
            for name in files:
                gh("release", "download", tag, "--repo", repo, "--pattern", name,
                   "--dir", tmp, "--clobber")
                digest = hashlib.sha256((folder / name).read_bytes()).hexdigest()
                if digest != listed[name]:
                    sys.exit(f"{name}: its SHA-256 is not the one in {SUMS}")
                (folder / name).unlink()
                print(f"ok  {name}")
        (folder / SIG).write_bytes(sign(sums, key, trusted))
        gh("release", "upload", tag, str(folder / SIG), "--repo", repo, "--clobber")
        print(f"{SIG} uploaded to {repo} {tag}")
    if publish:
        gh("release", "edit", tag, "--repo", repo, *publish_args(tag))
        print(f"{tag} published")


def self_test() -> int:
    """Signs and checks with keys made in memory: no key file is read."""
    _, private_type, _ = _crypto()
    good, other = private_type.generate(), private_type.generate()
    sums = (b"%s  axross-android-buddy-0.1.0-linux-x86_64.tar.gz\n" % (b"a" * 64)
            + b"%s *axross-android-buddy-0.1.0-windows-x64.exe\n" % (b"b" * 64))
    trusted = [public_raw(good)]
    signature = sign(sums, good, trusted)
    assert verify(sums, signature, trusted) == trusted[0]

    def refused(f) -> bool:
        try:
            f()
        except SystemExit:
            return True
        return False

    assert refused(lambda: sign(sums, other, trusted)), "an unpinned key signed"
    assert refused(lambda: verify(sums + b"\n", signature, trusted)), "a changed SUMS passed"
    assert refused(lambda: verify(sums, signature, [public_raw(other)])), "another key passed"
    assert refused(lambda: sign(b"not a sums line\n", good, trusted)), "a bad line signed"
    assert refused(lambda: check_sums(b"")), "an empty SUMS passed"
    # an unpinned key is refused before any network call (gh is never run)
    calls = []
    real_gh = globals()["gh"]
    globals()["gh"] = lambda *a, **k: calls.append(a) or ""
    try:
        assert refused(lambda: release("v0.1.0", other, trusted, "x/y", False, True))
        assert calls == [], f"gh ran before the key was checked: {calls}"
    finally:
        globals()["gh"] = real_gh
    # a pre-release tag is taken and published as a pre-release, never the latest
    assert _TAG.fullmatch("v0.2.0-preview.1") and _TAG.fullmatch("v0.1.2")
    assert not _TAG.fullmatch("v0.2.0-") and not _TAG.fullmatch("v0.2.0-a b")
    assert not _TAG.fullmatch("0.2.0") and not _TAG.fullmatch("v0.2")
    assert publish_args("v0.2.0-preview.1") == ["--draft=false", "--prerelease", "--latest=false"]
    assert publish_args("v0.2.0") == ["--draft=false", "--latest"]
    # a failing gh is one line, not a traceback
    with tempfile.TemporaryDirectory() as tmp:
        if os.name != "posix":
            print("self-test: ok (the gh failure part runs on POSIX only)")
            return 0
        fake = Path(tmp) / "gh"
        fake.write_text("#!/bin/sh\nexit 3\n")
        fake.chmod(0o755)
        path = os.environ.get("PATH", "")
        os.environ["PATH"] = f"{tmp}{os.pathsep}{path}"
        try:
            assert refused(lambda: gh("release", "view", "v0.1.0")), "a failing gh passed"
        finally:
            os.environ["PATH"] = path
    twice = sums + b"%s  axross-android-buddy-0.1.0-linux-x86_64.tar.gz\n" % (b"c" * 64)
    assert refused(lambda: sign(twice, good, trusted)), "a name listed twice was signed"
    import contextlib
    import io
    with contextlib.redirect_stderr(io.StringIO()):
        assert refused(lambda: main(["sign", "x", "--key", "k", "--pinned-from", "p"])), \
            "sign took a pins file of its own"
    with tempfile.TemporaryDirectory() as tmp:
        pins = Path(tmp) / "pins.txt"
        pins.write_text("# comment\n\n" + base64.b64encode(trusted[0]).decode() + "  test key\n")
        assert pinned_keys(pins) == trusted
        pins.write_text("AAAA short\n")
        assert refused(lambda: pinned_keys(pins)), "a short key was pinned"
    print("self-test: ok")
    return 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("pubkey")
    p.add_argument("--key", type=Path, required=True)
    # (signing takes the repository's own pins only: a pins file of one's
    # own would let any key sign - buddy review 5, N5-L11)
    p = sub.add_parser("sign")
    p.add_argument("sums", type=Path)
    p.add_argument("--key", type=Path, required=True)
    p.add_argument("--out", type=Path)
    p = sub.add_parser("verify")
    p.add_argument("sums", type=Path)
    p.add_argument("sig", type=Path, nargs="?")
    p.add_argument("--pinned-from", type=Path, default=PINS)
    p = sub.add_parser("release")
    p.add_argument("tag")
    p.add_argument("--key", type=Path, required=True)
    p.add_argument("--repo", default=REPO)
    p.add_argument("--publish", action="store_true")
    p.add_argument("--no-verify-files", action="store_true",
                   help="sign without downloading every file to check its SHA-256")
    sub.add_parser("self-test")
    args = parser.parse_args(argv)
    if args.cmd == "self-test":
        return self_test()
    if args.cmd == "verify":
        sig = args.sig or args.sums.with_name(SIG)
        raw = verify(args.sums.read_bytes(), sig.read_bytes(), pinned_keys(args.pinned_from))
        print(f"{args.sums}: signed by the pinned key {base64.b64encode(raw).decode()}")
        print("now check the files: sha256sum -c SHA256SUMS (in their folder)")
        return 0
    key = load_key(args.key)
    if args.cmd == "pubkey":
        raw = public_raw(key)
        print(f"{base64.b64encode(raw).decode()}  buddy-release-signing (add this line to "
              "security/release-keys.txt)")
        return 0
    if args.cmd == "sign":
        signature = sign(args.sums.read_bytes(), key, pinned_keys())
        out = args.out or args.sums.with_name(SIG)
        out.write_bytes(signature)
        print(f"{out} written")
        return 0
    release(args.tag, key, pinned_keys(), args.repo, args.publish, not args.no_verify_files)
    return 0


if __name__ == "__main__":
    sys.exit(main())
