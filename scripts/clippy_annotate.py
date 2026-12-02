"""Clippy's findings as GitHub annotations: `python clippy_annotate.py LOG`.

CI keeps the clippy step's output (`--message-format=short`, tee) and runs
this when the step fails, so a lint that only fires on one platform (cfg
code for Windows or macOS) can be read from the check run's annotations
alone - the job's log is not always at hand. Always exits 0: the step's own
status fails the job."""
import re
import sys

MAX_ERRORS = 9
SHORT = re.compile(r"^(?P<file>[^:\s][^:]*):(?P<line>\d+):(?P<col>\d+): (?P<level>error|warning)(?:\[[^\]]+\])?: (?P<msg>.*)$")


def escape(text):
    return text.replace("%", "%25").replace("\r", "").replace("\n", "%0A")


def main(path):
    seen = []
    other = []
    with open(path, encoding="utf-8", errors="replace") as fh:
        for raw in fh:
            line = raw.rstrip("\n")
            m = SHORT.match(line)
            if m:
                key = (m["file"], m["line"], m["msg"])
                if key not in seen:
                    seen.append(key)
            elif line.startswith("error") and "aborting" not in line:
                other.append(line)
    for file, line, msg in seen[:MAX_ERRORS]:
        print(f"::error file={file.replace(chr(92), '/')},line={line},title=clippy::{escape(msg[:900])}")
    if len(seen) > MAX_ERRORS:
        rest = "; ".join(f"{f}:{l}" for f, l, _ in seen[MAX_ERRORS:])[:900]
        print(f"::error title=clippy ({len(seen) - MAX_ERRORS} more)::{escape(rest)}")
    if not seen and other:
        print(f"::error title=clippy::{escape(chr(10).join(other[:8])[:900])}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
