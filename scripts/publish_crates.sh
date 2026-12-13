#!/usr/bin/env bash
# Publishes the workspace to crates.io, leaves first: the library crates
# (axross-buddy-<x>, in Rust buddy_<x>) and then the program, so that
# `cargo install axross-android-buddy` finds every crate it needs. A step
# of docs/RELEASING.md, after the GitHub release is published.
#
#   scripts/publish_crates.sh --dry-run [CARGO ARGS]   packs and builds every
#       crate as crates.io would get it, uploads nothing. Before the first
#       publish of a version its crates are not on crates.io yet: cargo
#       (1.90 and later) packs the whole workspace and verifies each crate
#       against the others' packed .crate files (a local overlay of the
#       registry), so every crate is built from its package, none skipped.
#   scripts/publish_crates.sh [CARGO ARGS]             publishes: per crate
#       `cargo publish --locked -p NAME` (verified: built from its package,
#       its dependencies from crates.io), then waits until crates.io's
#       index has that version before the next one. A crate whose version
#       is already in the index is skipped, so after a failed upload (or
#       an upload the sandbox did not approve in time) it is run again.
#
# CARGO ARGS go to cargo (e.g. -j 2). Cargo's own token (cargo login or
# CARGO_REGISTRY_TOKEN) is used; this script reads no credentials.
set -euo pipefail

cd -- "$(dirname -- "$0")/.."

DRY=0
if [ "${1:-}" = "--dry-run" ]; then
    DRY=1
    shift
fi

# The order: every crate after the workspace crates it depends on (normal,
# build and dev-dependencies with a version: crates.io resolves them all).
# Checked against `cargo metadata` below.
ORDER=(
    axross-buddy-adb
    axross-buddy-media
    axross-buddy-fastboot
    axross-buddy-rt
    axross-buddy-term
    axross-buddy-device
    axross-buddy-companion
    axross-buddy-cert
    axross-buddy-messages
    axross-buddy-cache
    axross-buddy-modem
    axross-android-buddy
)

META="$(cargo metadata --locked --no-deps --format-version 1)"
VERSION="$(printf '%s' "$META" | python3 -I -c '
import json, sys
order = sys.argv[1:]
m = json.load(sys.stdin)
pkgs = {p["name"]: p for p in m["packages"]}
published = sorted(n for n, p in pkgs.items() if p.get("publish") != [])
if sorted(order) != published:
    sys.exit(f"ORDER {sorted(order)} is not the publishable crates {published}")
versions = {pkgs[n]["version"] for n in order}
if len(versions) != 1:
    sys.exit(f"more than one version: {versions}")
(v,) = versions
for i, n in enumerate(order):
    for d in pkgs[n]["dependencies"]:
        dn, req = d["name"], d["req"]
        if dn not in pkgs or d.get("path") is None:
            continue
        if dn not in order:
            if d["kind"] != "dev" or req != "*":
                sys.exit(f"{n} needs {dn}, which is not published")
            continue  # (a path-only dev-dependency: left out of the package)
        if dn not in order[:i]:
            sys.exit(f"{n} needs {dn}: it must come first in ORDER")
        if req != "=" + v:
            sys.exit(f"{n}: {dn} = {req}, not ={v}")
print(v)
' "${ORDER[@]}")"

# crates.io's sparse index file of a crate (index.crates.io/<prefix>/<name>).
index_url() {
    local n
    n="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')"
    case ${#n} in
        1) echo "https://index.crates.io/1/$n" ;;
        2) echo "https://index.crates.io/2/$n" ;;
        3) echo "https://index.crates.io/3/${n:0:1}/$n" ;;
        *) echo "https://index.crates.io/${n:0:2}/${n:2:2}/$n" ;;
    esac
}

# Whether crates.io's index has version $VERSION of crate $1.
in_index() {
    local body
    body="$(curl -fsSL --max-time 30 -H 'Cache-Control: no-cache' "$(index_url "$1")" 2>/dev/null)" || return 1
    printf '%s\n' "$body" | grep -q "\"vers\":\"$VERSION\""
}

if [ "$DRY" = 1 ]; then
    echo "== dry run of $VERSION: ${ORDER[*]}"
    cargo publish --workspace --dry-run --locked "$@"
    echo "== the packages (crates.io takes up to 10 MB each):"
    # (cargo publish leaves them in package/tmp-crate, cargo package in package)
    PKG="$(printf '%s' "$META" | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')/package"
    for n in "${ORDER[@]}"; do
        f="$PKG/tmp-crate/$n-$VERSION.crate"
        [ -f "$f" ] || f="$PKG/$n-$VERSION.crate"
        size="$(wc -c < "$f")"
        if [ "$size" -ge 10000000 ]; then
            echo "$n: $size bytes, over crates.io's 10 MB" >&2
            exit 1
        fi
        printf '  %-28s %8s bytes\n' "$n" "$size"
    done
    echo "== dry run passed: nothing was uploaded"
    exit 0
fi

# A publish is of a released tag, from a clean tree.
if ! git diff --quiet HEAD --; then
    echo "the working tree has changes: publish from the tag v$VERSION" >&2
    exit 1
fi
if ! git tag --points-at HEAD | grep -qx "v$VERSION"; then
    echo "HEAD is not the tag v$VERSION: git checkout v$VERSION first" >&2
    exit 1
fi

for n in "${ORDER[@]}"; do
    if in_index "$n"; then
        echo "== $n $VERSION is on crates.io already: skipped"
        continue
    fi
    echo "== publishing $n $VERSION"
    cargo publish --locked -p "$n" "$@"
    # (cargo waits for the index itself, for a while; this waits longer and
    # makes sure the next crate's verify build finds this one)
    for i in $(seq 1 60); do
        if in_index "$n"; then
            break
        fi
        if [ "$i" = 60 ]; then
            echo "$n $VERSION is not in the index after 10 minutes: run this again later" >&2
            exit 1
        fi
        sleep 10
    done
    echo "== $n $VERSION is in the index"
done
case "$VERSION" in
    # (cargo install takes a pre-release only when it is named)
    *-*) echo "== published $VERSION: cargo install --locked axross-android-buddy --version $VERSION" ;;
    *) echo "== published $VERSION: cargo install --locked axross-android-buddy" ;;
esac
