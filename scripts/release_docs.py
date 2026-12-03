"""The README, SECURITY.md and CHANGELOG.md as a release archive carries them
(every platform: scripts/pack_release.sh for Linux and macOS, the macOS
DMG through scripts/build_macos_app.sh, release.yml's Windows zip).

Their relative links point into the repository - docs/README-full.md,
docs/SPEC.md, the screenshots in docs/screenshots - which an archive does
not carry: each becomes an absolute GitHub URL at the release's tag
(v + the version in Cargo.toml), pictures as raw files. A link to a file
the archive carries itself (LICENSE, THIRD_PARTY_LICENSES.md and these
three) and a link within the page (#...) stay as they are.

    python3 scripts/release_docs.py OUTDIR
        writes OUTDIR/README.md, OUTDIR/SECURITY.md and OUTDIR/CHANGELOG.md
    python3 scripts/release_docs.py --check OUTDIR
        exits 1 when a packed document there has a relative link to a file
        that is not in OUTDIR
"""

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPO = "c0decave/axross-android-buddy"
DOCS = ["README.md", "SECURITY.md", "CHANGELOG.md"]
# (what every archive carries next to the documents)
PACKED = set(DOCS) | {"LICENSE", "THIRD_PARTY_LICENSES.md"}

# [text](target "title") and ![alt](target); <img src="..."> and <a href="...">;
# [name]: target
MD_LINK = re.compile(r'(!?)\[((?:[^\]\\]|\\.)*)\]\(\s*<?([^)\s>]+)>?((?:\s+"[^"]*")?\s*)\)')
HTML_LINK = re.compile(r'\b(src|href)\s*=\s*"([^"]+)"', re.I)
REF_DEF = re.compile(r'^(\s{0,3}\[[^\]]+\]:\s*)(\S+)(.*)$')
SCHEME = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")


def version():
    """The workspace's version (Cargo.toml's first `version = "..."`, the
    one the release workflow checks against the tag)."""
    for line in (ROOT / "Cargo.toml").read_text(encoding="utf-8").splitlines():
        m = re.match(r'^version = "([^"]+)"', line)
        if m:
            return m.group(1)
    raise SystemExit("no version in Cargo.toml")


def relative(target):
    """The repository path a relative link names, or None (absolute, a
    mail address, within the page)."""
    if not target or target.startswith("#") or target.startswith("/") or SCHEME.match(target):
        return None
    return target


def rewrite_target(target, picture, tag):
    rel = relative(target)
    if rel is None:
        return target
    path, _, frag = rel.partition("#")
    path = path.removeprefix("./")
    if path in PACKED:
        return target
    if picture:
        return f"https://raw.githubusercontent.com/{REPO}/{tag}/{path}"
    return f"https://github.com/{REPO}/blob/{tag}/{path}" + (f"#{frag}" if frag else "")


def rewrite(text, tag):
    out = []
    fence = False
    for line in text.split("\n"):
        if line.lstrip().startswith("```"):
            fence = not fence
            out.append(line)
            continue
        if fence:
            out.append(line)
            continue
        line = MD_LINK.sub(
            lambda m: f"{m.group(1)}[{m.group(2)}]({rewrite_target(m.group(3), m.group(1) == '!', tag)}{m.group(4)})",
            line,
        )
        line = HTML_LINK.sub(
            lambda m: f'{m.group(1)}="{rewrite_target(m.group(2), m.group(1).lower() == "src", tag)}"',
            line,
        )
        m = REF_DEF.match(line)
        if m:
            line = m.group(1) + rewrite_target(m.group(2), False, tag) + m.group(3)
        out.append(line)
    return "\n".join(out)


def links(text):
    """Every link target of a Markdown text (outside code blocks)."""
    found = []
    fence = False
    for line in text.split("\n"):
        if line.lstrip().startswith("```"):
            fence = not fence
            continue
        if fence:
            continue
        found += [m.group(3) for m in MD_LINK.finditer(line)]
        found += [m.group(2) for m in HTML_LINK.finditer(line)]
        m = REF_DEF.match(line)
        if m:
            found.append(m.group(2))
    return found


def check(outdir, packed_too=False):
    """The relative links of the documents in `outdir` to files not there
    (with `packed_too`: the rest of the archive - LICENSE, the third-party
    licences - counted as there, it is packed next to them)."""
    bad = []
    for doc in DOCS:
        p = outdir / doc
        if not p.is_file():
            bad.append(f"{doc} is missing")
            continue
        for target in links(p.read_text(encoding="utf-8")):
            rel = relative(target)
            if rel is None:
                continue
            path = rel.partition("#")[0]
            if not ((outdir / path).is_file() or (packed_too and path in PACKED)):
                bad.append(f"{doc}: {target} is not in the archive")
    return bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("outdir")
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--version", help="default: Cargo.toml's")
    a = ap.parse_args()
    outdir = Path(a.outdir)
    if a.check:
        bad = check(outdir)
        for b in bad:
            print(b, file=sys.stderr)
        sys.exit(1 if bad else 0)
    tag = "v" + (a.version or version())
    outdir.mkdir(parents=True, exist_ok=True)
    for doc in DOCS:
        text = (ROOT / doc).read_text(encoding="utf-8")
        # (open with newline=: Path.write_text has no newline argument before
        # Python 3.10, and the Linux release builds on AlmaLinux 9's 3.9)
        with open(outdir / doc, "w", encoding="utf-8", newline="\n") as f:
            f.write(rewrite(text, tag))
    bad = check(outdir, packed_too=True)
    if bad:
        print("\n".join(bad), file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
