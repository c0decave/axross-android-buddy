#!/usr/bin/env bash
# Pack a release archive: the program with its licence, the third-party
# licences, the README and SECURITY.md and (Linux) its desktop entry, in a
# folder of its own. (Taken from axross-amp's scripts/pack_release.sh.)
#
# Usage: scripts/pack_release.sh BINARY NAME OUTDIR THIRD_PARTY [linux]
#   BINARY       the built program
#   NAME         the archive's name without .tar.gz (and its folder's)
#   OUTDIR       where NAME.tar.gz goes
#   THIRD_PARTY  THIRD_PARTY_LICENSES*.md made for the binary's target
#   linux        with packaging/axross-android-buddy.desktop
set -euo pipefail

BINARY="${1:?usage: pack_release.sh BINARY NAME OUTDIR THIRD_PARTY [linux]}"
NAME="${2:?name}"
OUTDIR="${3:?outdir}"
THIRD="${4:?third-party licences}"
KIND="${5:-}"
HERE="$(cd -- "$(dirname -- "$0")/.." && pwd)"

STAGE="$(mktemp -d)"
trap 'rm -rf -- "$STAGE"' EXIT
DIR="$STAGE/$NAME"
mkdir -p -- "$DIR" "$OUTDIR"
install -m 0755 -- "$BINARY" "$DIR/$(basename -- "$BINARY")"
install -m 0644 -- "$HERE/LICENSE" "$DIR/LICENSE"
install -m 0644 -- "$THIRD" "$DIR/THIRD_PARTY_LICENSES.md"
install -m 0644 -- "$HERE/README.md" "$DIR/README.md"
install -m 0644 -- "$HERE/SECURITY.md" "$DIR/SECURITY.md"
install -m 0644 -- "$HERE/CHANGELOG.md" "$DIR/CHANGELOG.md"
if [ "$KIND" = linux ]; then
    install -m 0644 -- "$HERE/packaging/axross-android-buddy.desktop" "$DIR/axross-android-buddy.desktop"
fi
tar -C "$STAGE" -czf "$OUTDIR/$NAME.tar.gz" "$NAME"
echo ">>> $OUTDIR/$NAME.tar.gz"
LISTED="$(tar -tzf "$OUTDIR/$NAME.tar.gz")"
echo "$LISTED"
for f in "$(basename -- "$BINARY")" LICENSE THIRD_PARTY_LICENSES.md; do
    grep -qx -- "$NAME/$f" <<<"$LISTED" || { echo "::error::$f missing from $NAME.tar.gz" >&2; exit 1; }
done
