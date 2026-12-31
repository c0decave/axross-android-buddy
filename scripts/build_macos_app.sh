#!/usr/bin/env bash
# Build axross-android-buddy.app and a DMG holding it, the licences, the
# README, SECURITY.md and CHANGELOG.md - their links into the repository as
# GitHub URLs at the release's tag (scripts/release_docs.py), its icon
# (packaging/macos/axross-android-buddy.icns). (Taken from axross-amp's
# scripts/build_macos_app.sh.)
#
# Usage: scripts/build_macos_app.sh BINARY VERSION OUTDIR THIRD_PARTY [NAME]
#   BINARY       the macOS program (arm64, x86_64 or a universal one)
#   VERSION      0.1.0 (or a pre-release, 0.2.0-preview.1)
#   OUTDIR       where axross-android-buddy.app and NAME.dmg go
#   THIRD_PARTY  THIRD_PARTY_LICENSES-macos.md
#   NAME         the DMG's name (default axross-android-buddy-VERSION-macos)
# COMPANION_APK (required): the companion APK the release ships, checked
# against its pin when it was downloaded (scripts/fetch_companion.py) - into
# the .app's Resources (where the program looks for it) and beside the .app
# in the DMG, with packaging/COMPANION.txt.
# AUDIO_JAR, MIRROR_JAR and DISPLAY_JAR (required): the ADB helpers - the
# phone audio's (scripts/fetch_companion.py --audio), the fast mode's
# (--mirror) and the screen-off one (--display) - into
# the .app's Resources (where the program looks for them), with Cisco's
# OpenH264 binary licence.
# APP_ONLY=1 builds the .app alone (no hdiutil: for a check on any system).
# STAGE_ONLY=1 builds the DMG's folder as OUTDIR/NAME.dmg-folder and stops
# before hdiutil (the release test checks what the DMG would hold).
set -euo pipefail

BINARY="${1:?usage: build_macos_app.sh BINARY VERSION OUTDIR THIRD_PARTY [NAME]}"
VERSION="${2:?version}"
OUTDIR="${3:?outdir}"
THIRD="${4:?third-party licences}"
NAME="${5:-axross-android-buddy-$VERSION-macos}"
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

APP="$OUTDIR/axross-android-buddy.app"
rm -rf -- "$APP"
mkdir -p -- "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 0755 -- "$BINARY" "$APP/Contents/MacOS/axross-android-buddy"
install -m 0644 -- "$HERE/LICENSE" "$APP/Contents/Resources/LICENSE"
install -m 0644 -- "$HERE/NOTICE" "$APP/Contents/Resources/NOTICE"
install -m 0644 -- "$THIRD" "$APP/Contents/Resources/THIRD_PARTY_LICENSES.md"
install -m 0644 -- "$APK" "$APP/Contents/Resources/$APK_NAME"
install -m 0644 -- "$AUDIO" "$APP/Contents/Resources/$AUDIO_NAME"
install -m 0644 -- "$MIRROR" "$APP/Contents/Resources/$MIRROR_NAME"
install -m 0644 -- "$DISPLAY" "$APP/Contents/Resources/$DISPLAY_NAME"
if [ -n "$CLIPBOARD" ]; then
    install -m 0644 -- "$CLIPBOARD" "$APP/Contents/Resources/$(basename -- "$CLIPBOARD")"
fi
install -m 0644 -- "$HERE/docs/OPENH264-BINARY-LICENSE.txt" "$APP/Contents/Resources/OPENH264-BINARY-LICENSE.txt"
install -m 0644 -- "$HERE/packaging/COMPANION.txt" "$APP/Contents/Resources/COMPANION.txt"
# (macOS takes the bundle's versions as numbers only, "X.Y.Z": a
# pre-release, 0.2.0-preview.1, gives its X.Y.Z there; the DMG's name and
# volume keep the whole version)
BUNDLE_VERSION="${VERSION%%-*}"
case "$BUNDLE_VERSION" in
    [0-9]*.[0-9]*.[0-9]*) ;;
    *) echo "::error::$VERSION has no X.Y.Z for the bundle" >&2; exit 1 ;;
esac
sed -e "s/@VERSION@/$BUNDLE_VERSION/g" -- "$HERE/packaging/macos/Info.plist" > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
cp -- "$HERE/packaging/macos/axross-android-buddy.icns" "$APP/Contents/Resources/axross-android-buddy.icns"
echo ">>> $APP"
if [ "${APP_ONLY:-0}" = 1 ]; then
    exit 0
fi
if [ "${STAGE_ONLY:-0}" = 1 ]; then
    STAGE="$OUTDIR/$NAME.dmg-folder"
    rm -rf -- "$STAGE"
    mkdir -p -- "$STAGE"
else
    STAGE="$(mktemp -d)"
    trap 'rm -rf -- "$STAGE"' EXIT
fi
cp -R -- "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
cp -- "$HERE/LICENSE" "$STAGE/LICENSE"
cp -- "$THIRD" "$STAGE/THIRD_PARTY_LICENSES.md"
cp -- "$APK" "$STAGE/$APK_NAME"
cp -- "$HERE/packaging/COMPANION.txt" "$STAGE/COMPANION.txt"
PYTHON="$(command -v python3 || command -v python)"
"$PYTHON" "$HERE/scripts/release_docs.py" "$STAGE"
"$PYTHON" "$HERE/scripts/release_docs.py" --check "$STAGE"
if [ "${STAGE_ONLY:-0}" = 1 ]; then
    echo ">>> $STAGE"
    exit 0
fi
hdiutil create -volname "axross-android-buddy $VERSION" -srcfolder "$STAGE" -ov -format UDZO "$OUTDIR/$NAME.dmg"
echo ">>> $OUTDIR/$NAME.dmg"
