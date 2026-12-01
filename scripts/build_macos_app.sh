#!/usr/bin/env bash
# Build axross-android-buddy.app and a DMG holding it (and the licences).
# (Taken from axross-amp's scripts/build_macos_app.sh; no icon yet.)
#
# Usage: scripts/build_macos_app.sh BINARY VERSION OUTDIR THIRD_PARTY [NAME]
#   BINARY       the macOS program (arm64, x86_64 or a universal one)
#   VERSION      0.1.0
#   OUTDIR       where axross-android-buddy.app and NAME.dmg go
#   THIRD_PARTY  THIRD_PARTY_LICENSES-macos.md
#   NAME         the DMG's name (default axross-android-buddy-VERSION-macos)
# APP_ONLY=1 builds the .app alone (no hdiutil: for a check on any system).
set -euo pipefail

BINARY="${1:?usage: build_macos_app.sh BINARY VERSION OUTDIR THIRD_PARTY [NAME]}"
VERSION="${2:?version}"
OUTDIR="${3:?outdir}"
THIRD="${4:?third-party licences}"
NAME="${5:-axross-android-buddy-$VERSION-macos}"
HERE="$(cd -- "$(dirname -- "$0")/.." && pwd)"

APP="$OUTDIR/axross-android-buddy.app"
rm -rf -- "$APP"
mkdir -p -- "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 0755 -- "$BINARY" "$APP/Contents/MacOS/axross-android-buddy"
install -m 0644 -- "$HERE/LICENSE" "$APP/Contents/Resources/LICENSE"
install -m 0644 -- "$THIRD" "$APP/Contents/Resources/THIRD_PARTY_LICENSES.md"
sed -e "s/@VERSION@/$VERSION/g" -- "$HERE/packaging/macos/Info.plist" > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
echo ">>> $APP"
if [ "${APP_ONLY:-0}" = 1 ]; then
    exit 0
fi
STAGE="$(mktemp -d)"
trap 'rm -rf -- "$STAGE"' EXIT
cp -R -- "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
cp -- "$HERE/LICENSE" "$STAGE/LICENSE"
cp -- "$THIRD" "$STAGE/THIRD_PARTY_LICENSES.md"
hdiutil create -volname "axross-android-buddy $VERSION" -srcfolder "$STAGE" -ov -format UDZO "$OUTDIR/$NAME.dmg"
echo ">>> $OUTDIR/$NAME.dmg"
