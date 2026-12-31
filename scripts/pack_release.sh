#!/usr/bin/env bash
# Pack a release archive: the program with its licence, the third-party
# licences, the README, SECURITY.md and CHANGELOG.md and (Linux) its desktop
# entry, in a folder of its own. (Taken from axross-amp's
# scripts/pack_release.sh.) The documents' links into the repository
# (docs/README-full.md, the screenshots) become GitHub URLs at the release's
# tag (scripts/release_docs.py): every link of the packed README works.
#
# The companion APK the release ships (COMPANION_APK, checked against its
# pin by scripts/fetch_companion.py when it was downloaded) goes beside the
# program, with packaging/COMPANION.txt; so do the ADB helpers' jars - the
# phone audio's (AUDIO_JAR, scripts/fetch_companion.py --audio), the ADB
# fast mode's (MIRROR_JAR, --mirror) and the screen-off one (DISPLAY_JAR,
# --display), each checked against its pin when it was downloaded - and Cisco's OpenH264 binary licence (the program
# downloads Cisco's binary only on the user's click; its licence asks that
# its text be where licences are shown).
#
# Usage: COMPANION_APK=FILE AUDIO_JAR=FILE MIRROR_JAR=FILE DISPLAY_JAR=FILE scripts/pack_release.sh BINARY NAME OUTDIR THIRD_PARTY [linux]
#   BINARY       the built program
#   NAME         the archive's name without .tar.gz (and its folder's)
#   OUTDIR       where NAME.tar.gz goes
#   THIRD_PARTY  THIRD_PARTY_LICENSES*.md made for the binary's target
#   linux        with packaging/axross-android-buddy.desktop and its icon
set -euo pipefail

BINARY="${1:?usage: pack_release.sh BINARY NAME OUTDIR THIRD_PARTY [linux]}"
NAME="${2:?name}"
OUTDIR="${3:?outdir}"
THIRD="${4:?third-party licences}"
KIND="${5:-}"
HERE="$(cd -- "$(dirname -- "$0")/.." && pwd)"
APK="${COMPANION_APK:?COMPANION_APK: the companion APK the release ships (scripts/fetch_companion.py)}"
APK_NAME="$(basename -- "$APK")"
case "$APK_NAME" in
    axross-android-companion-*.apk) ;;
    *) echo "::error::$APK_NAME is not a companion APK's name" >&2; exit 1 ;;
esac
AUDIO="${AUDIO_JAR:?AUDIO_JAR: the phone audio helper the release ships (scripts/fetch_companion.py --audio)}"
MIRROR="${MIRROR_JAR:?MIRROR_JAR: the fast mode helper the release ships (scripts/fetch_companion.py --mirror)}"
DISPLAY="${DISPLAY_JAR:?DISPLAY_JAR: the screen-off helper the release ships (scripts/fetch_companion.py --display)}"
# (empty while no companion release carries it - scripts/fetch_companion.py
# --clipboard)
CLIPBOARD="${CLIPBOARD_JAR:-}"
AUDIO_NAME="$(basename -- "$AUDIO")"
MIRROR_NAME="$(basename -- "$MIRROR")"
DISPLAY_NAME="$(basename -- "$DISPLAY")"
case "$AUDIO_NAME" in
    axross-adb-audio-*.jar) ;;
    *) echo "::error::$AUDIO_NAME is not the audio helper's name" >&2; exit 1 ;;
esac
case "$MIRROR_NAME" in
    axross-adb-mirror-*.jar) ;;
    *) echo "::error::$MIRROR_NAME is not the fast mode helper's name" >&2; exit 1 ;;
esac
case "$DISPLAY_NAME" in
    axross-adb-display-*.jar) ;;
    *) echo "::error::$DISPLAY_NAME is not the screen-off helper's name" >&2; exit 1 ;;
esac
if [ -n "$CLIPBOARD" ]; then
    case "$(basename -- "$CLIPBOARD")" in
        axross-adb-clipboard-*.jar) ;;
        *) echo "::error::$CLIPBOARD is not the clipboard helper's name" >&2; exit 1 ;;
    esac
fi

STAGE="$(mktemp -d)"
trap 'rm -rf -- "$STAGE"' EXIT
DIR="$STAGE/$NAME"
mkdir -p -- "$DIR" "$OUTDIR"
install -m 0755 -- "$BINARY" "$DIR/$(basename -- "$BINARY")"
install -m 0644 -- "$HERE/LICENSE" "$DIR/LICENSE"
install -m 0644 -- "$HERE/NOTICE" "$DIR/NOTICE"
install -m 0644 -- "$THIRD" "$DIR/THIRD_PARTY_LICENSES.md"
install -m 0644 -- "$APK" "$DIR/$APK_NAME"
install -m 0644 -- "$HERE/packaging/COMPANION.txt" "$DIR/COMPANION.txt"
install -m 0644 -- "$AUDIO" "$DIR/$AUDIO_NAME"
install -m 0644 -- "$MIRROR" "$DIR/$MIRROR_NAME"
install -m 0644 -- "$DISPLAY" "$DIR/$DISPLAY_NAME"
if [ -n "$CLIPBOARD" ]; then
    install -m 0644 -- "$CLIPBOARD" "$DIR/$(basename -- "$CLIPBOARD")"
fi
install -m 0644 -- "$HERE/docs/OPENH264-BINARY-LICENSE.txt" "$DIR/OPENH264-BINARY-LICENSE.txt"
PYTHON="$(command -v python3 || command -v python)"
"$PYTHON" "$HERE/scripts/release_docs.py" "$DIR"
if [ "$KIND" = linux ]; then
    install -m 0644 -- "$HERE/packaging/axross-android-buddy.desktop" "$DIR/axross-android-buddy.desktop"
    install -m 0644 -- "$HERE/packaging/axross-android-buddy.png" "$DIR/axross-android-buddy.png"
fi
# (every relative link of the documents to a file in the archive)
"$PYTHON" "$HERE/scripts/release_docs.py" --check "$DIR"
tar -C "$STAGE" -czf "$OUTDIR/$NAME.tar.gz" "$NAME"
echo ">>> $OUTDIR/$NAME.tar.gz"
LISTED="$(tar -tzf "$OUTDIR/$NAME.tar.gz")"
echo "$LISTED"
for f in "$(basename -- "$BINARY")" LICENSE THIRD_PARTY_LICENSES.md README.md SECURITY.md CHANGELOG.md "$APK_NAME" COMPANION.txt "$AUDIO_NAME" "$MIRROR_NAME" "$DISPLAY_NAME" OPENH264-BINARY-LICENSE.txt; do
    grep -qx -- "$NAME/$f" <<<"$LISTED" || { echo "::error::$f missing from $NAME.tar.gz" >&2; exit 1; }
done
