"""The licences of what axross-android-buddy is built from, for one target, from
Cargo.lock (through `cargo metadata`): every crate linked into the program
(normal dependencies; not build scripts' or tests'), its licence, and the
licence texts its package carries - the files at its top and in its folders
two deep named LICENSE, COPYING, NOTICE, OFL, UFL ... (egui's fonts: the
OFL, the Ubuntu Font Licence and the icon fonts' licences in
epaint_default_fonts/fonts). A crate that carries no text gets the standard
text of its licence from scripts/licenses/. The fonts built into the program
are named in a section of their own. The output is the same on every OS
(paths with "/", one sort order, LF line ends): CI checks the three lists on
Linux, macOS and Windows.

    python3 scripts/third_party_licenses.py --target x86_64-unknown-linux-gnu --output THIRD_PARTY_LICENSES.md
    python3 scripts/third_party_licenses.py --target x86_64-unknown-linux-gnu --check THIRD_PARTY_LICENSES.md

--check exits 1 when the file is not what Cargo.lock gives now (a crate
added, updated or removed without the file made again).
"""

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
STANDARD = HERE / "licenses"
NAMES = re.compile(r"(licen[cs]e|copying|notice|copyright|unlicense|^ofl|^ufl)", re.I)
SKIP_DIRS = {"src", "tests", "benches", "examples", "target", ".git", ".github"}


def metadata(target, offline):
    args = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
    if offline:
        args.append("--offline")
    out = subprocess.run(args, cwd=ROOT, check=True, capture_output=True, text=True, encoding="utf-8").stdout
    return json.loads(out)


def linked(meta):
    """The packages linked into the program: from the root, normal edges."""
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]
    seen, todo = set(), [root]
    while todo:
        pid = todo.pop()
        for dep in nodes[pid]["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]) and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    packages = {p["id"]: p for p in meta["packages"]}
    # (the workspace's own crates - axross-buddy-adb, axross-buddy-device - are this
    # program, under its LICENSE: only crates from a registry are listed)
    return sorted(
        (packages[i] for i in seen if packages[i].get("source")),
        key=lambda p: (p["name"], p["version"]),
    )


# The fonts the program carries (egui's, in epaint_default_fonts: src/fonts.rs
# installs them all): (font file, what it is, licence, its text's file). The
# symbol fonts only with egui's `monochrome_emoji_fonts` feature on.
FONTS = [
    ("Ubuntu-Light.ttf", "the proportional text", "Ubuntu Font Licence 1.0", "fonts/UFL.txt", None),
    ("Hack-Regular.ttf", "the monospace text, the arrows", "MIT (Hack), Bitstream Vera Licence", "fonts/Hack-Regular.txt", None),
    ("egui-icons.ttf", "five logos", "MIT (a subset of emoji-icon-font)", "fonts/egui-icons.txt", None),
    ("NotoEmoji-Regular.ttf", "symbols (Noto Emoji)", "OFL-1.1", "fonts/OFL.txt", "monochrome_emoji_fonts"),
    ("emoji-icon-font.ttf", "symbols: record, stop, pause, folders, files", "MIT", "fonts/emoji-icon-font-mit-license.txt", "monochrome_emoji_fonts"),
]


# The design's own fonts (src/fonts.rs, assets/fonts/): (file, what it is,
# licence, its text's file, where it came from). Both from google/fonts at the
# commits named, pinned by SHA-256 in src/fonts.rs (tests/glyphs.rs).
OWN_FONTS = [
    ("HostGrotesk[wght].ttf", "the text (Host Grotesk 1.003)", "OFL-1.1", "assets/fonts/HostGrotesk-OFL.txt",
     "google/fonts 5b5a99d ofl/hostgrotesk"),
    ("AtkinsonHyperlegibleMono[wght].ttf", "measured values, logs, the shell (Atkinson Hyperlegible Mono 2.001)",
     "OFL-1.1", "assets/fonts/AtkinsonHyperlegibleMono-OFL.txt", "google/fonts a4ccc36 ofl/atkinsonhyperlegiblemono"),
]


def own_fonts():
    """The section naming the design's own fonts, and their licence texts."""
    lines = [
        "The program also carries the design's own fonts (assets/fonts/; pinned by SHA-256 in src/fonts.rs);",
        "their licence texts are below, under their names.",
        "",
        "| Font | For | Licence | Text | From |",
        "|---|---|---|---|---|",
    ]
    texts_ = []
    for name, what, lic, text, origin in OWN_FONTS:
        lines.append(f"| {name} | {what} | {lic} | {text} | {origin} |")
        body = (ROOT / text).read_text(encoding="utf-8").replace("\r\n", "\n").strip() + "\n"
        texts_.append((f"{name} ({text})", body))
    lines.append("")
    return lines, texts_


def fonts(meta, packages):
    """The section naming the fonts built into the program (the same text on
    every OS: nothing in it comes from a path)."""
    pkg = next((p for p in packages if p["name"] == "epaint_default_fonts"), None)
    if pkg is None:
        return []
    node = next(n for n in meta["resolve"]["nodes"] if n["id"] == pkg["id"])
    on = set(node.get("features", []))
    lines = [
        "## Fonts in the program",
        "",
        f"The program carries these fonts of epaint_default_fonts {pkg['version']} (egui's);",
        "their licence texts are below, under that crate.",
        "",
        "| Font | For | Licence | Text |",
        "|---|---|---|---|",
    ]
    for name, what, lic, text, feature in FONTS:
        if feature is None or feature in on:
            lines.append(f"| {name} | {what} | {lic} | {text} |")
    lines.append("")
    return lines


def texts(package):
    """(file, text) of the licence files the package carries."""
    top = Path(package["manifest_path"]).parent
    found = []
    # (sorted and named with "/" on every OS: the checked-in lists are compared
    # byte for byte, also on the Windows runner)
    for path in sorted(top.rglob("*"), key=lambda q: q.relative_to(top).as_posix()):
        rel = path.relative_to(top)
        if not path.is_file() or len(rel.parts) > 3:
            continue
        if any(part in SKIP_DIRS for part in rel.parts[:-1]):
            continue
        name = path.name
        fonts = "fonts" in rel.parts[:-1] and name.endswith(".txt")
        if not (NAMES.search(name) or fonts):
            continue
        if path.suffix in {".rs", ".toml", ".json", ".html", ".py", ".sh"}:
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        if text.strip():
            found.append((rel.as_posix(), text.strip() + "\n"))
    if package.get("license_file"):
        # (named with "/" on every OS, as the files found above)
        name = package["license_file"].replace("\\", "/")
        own = top / name
        if own.is_file() and all(f != name for f, _ in found):
            found.append((name, own.read_text(encoding="utf-8", errors="replace").strip() + "\n"))
    return found


# (how a carried text is known to be of a licence: one whose text is not
# carried gets the standard one)
MARKS = {
    "MIT": "Permission is hereby granted",
    "Apache-2.0": "Apache License",
    "BSL-1.0": "Boost Software License",
}


# Code a crate compiles into the program under a licence its Cargo.toml does
# not name: crate -> (what, its licence, the file in the package whose leading
# comment carries it). libsqlite3-sys (MIT, the rusqlite developers) compiles
# the SQLite amalgamation it bundles (rusqlite's "bundled" feature, the cache
# crate): SQLite is in the public domain, with a blessing in place of a licence.
BUNDLED = {
    "libsqlite3-sys": ("SQLite", "public domain (the SQLite blessing)", "sqlite3/sqlite3.h"),
}


def bundled(package):
    """(the licence column's addition, [(name, text)]) for what a crate bundles."""
    entry = BUNDLED.get(package["name"])
    if entry is None:
        return "", []
    what, lic, rel = entry
    path = Path(package["manifest_path"]).parent / rel
    head = path.read_text(encoding="utf-8").replace("\r\n", "\n").split("\n****", 1)[0]
    lines = [line.removeprefix("**").removeprefix(" ").rstrip() for line in head.split("\n")[1:]]
    text = "\n".join(lines).strip() + "\n"
    if "disclaims copyright" not in text:
        sys.exit(f"{package['name']} {package['version']}: no SQLite blessing at the top of {rel}")
    return f"; bundled {what}: {lic}", [(f"{rel}, {what}", text)]


def standard(expression, found):
    """The standard texts of the licences named in an SPDX expression that
    the package's own files do not carry."""
    out = []
    for spdx in sorted(set(re.findall(r"[A-Za-z0-9.\-+]+", expression or "")) - {"AND", "OR", "WITH"}):
        path = STANDARD / f"{spdx}.txt"
        mark = MARKS.get(spdx)
        if path.is_file() and not (mark and any(mark in t for _, t in found)):
            out.append((f"standard text: {spdx}", path.read_text(encoding="utf-8").strip() + "\n"))
    return out


def render(target, packages, meta=None):
    lines = [
        "# Third-party licences",
        "",
        f"What axross-android-buddy is built from for `{target}`, from Cargo.lock: each crate,",
        "its licence and the licence texts it carries (made by",
        "`scripts/third_party_licenses.py` - not edited by hand). axross-android-buddy itself:",
        "LICENSE (Apache-2.0).",
        "",
        "| Crate | Version | Licence |",
        "|---|---|---|",
    ]
    groups = {}
    missing = []
    for p in packages:
        lic = p.get("license") or ("see " + p["license_file"] if p.get("license_file") else "?")
        extra, extra_texts = bundled(p)
        lines.append(f"| {p['name']} | {p['version']} | {lic}{extra} |")
        found = texts(p)
        found += standard(p.get("license"), found)
        found += extra_texts
        if not found:
            missing.append(f"{p['name']} {p['version']} ({lic})")
        for name, text in found:
            groups.setdefault(text, []).append(f"{p['name']} {p['version']} ({name})")
    lines.append("")
    if meta is not None:
        lines += fonts(meta, packages)
        own, own_texts = own_fonts()
        lines += own
        for name, text in own_texts:
            groups.setdefault(text, []).append(name)
    lines += ["## The texts", ""]
    for text, users in sorted(groups.items(), key=lambda g: g[1][0]):
        lines.append("### " + ", ".join(users))
        lines.append("")
        lines.append("```text")
        lines.append(text.replace("```", "'''").rstrip("\n"))
        lines.append("```")
        lines.append("")
    return "\n".join(lines), missing


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", required=True)
    ap.add_argument("--check", metavar="FILE")
    ap.add_argument("--output", metavar="FILE", help="written as UTF-8 (else stdout)")
    ap.add_argument("--offline", action="store_true")
    a = ap.parse_args()
    meta = metadata(a.target, a.offline)
    text, missing = render(a.target, linked(meta), meta)
    if missing:
        print("no licence text for: " + "; ".join(missing), file=sys.stderr)
        sys.exit(1)
    if a.check:
        have = Path(a.check).read_text(encoding="utf-8")
        if have != text:
            print(f"{a.check} is not what Cargo.lock gives for {a.target}: make it again with\n"
                  f"  python3 scripts/third_party_licenses.py --target {a.target} --output {a.check}",
                  file=sys.stderr)
            # where it differs, as an annotation (the job's log is not always at hand)
            import difflib
            diff = list(difflib.unified_diff(have.splitlines(), text.splitlines(),
                                             a.check, "Cargo.lock", n=1, lineterm=""))[:30]
            msg = "\n".join(diff)[:3000].replace("%", "%25").replace("\r", "").replace("\n", "%0A")
            print(f"::error title=licences differ ({a.target})::{msg}")
            sys.exit(1)
        print(f"{a.check}: up to date")
        return
    if a.output:
        with open(a.output, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
    else:
        sys.stdout.buffer.write(text.encode("utf-8"))


if __name__ == "__main__":
    main()
