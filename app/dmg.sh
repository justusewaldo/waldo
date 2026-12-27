#!/bin/bash
# Builds Waldo.dmg, for people who have no Xcode and no Rust: Waldo.app with
# every helper inside, beside a link to Applications. It signs with this
# Mac's Developer ID, found at build time, then checks the result. With no
# Developer ID it makes an unsigned test DMG and says so. It never signs with
# the local identity from app/sign-local.sh.
#
# It uploads nothing. app/notarize.sh does that, as a step of its own.
#
#   app/dmg.sh
#   WALDO_SIGN=<sha1> app/dmg.sh     when there are two or more Developer IDs
set -euo pipefail
cd "$(dirname "$0")/.."

OUT="${CARGO_TARGET_DIR:-target}"
APP="$OUT/Waldo.app"
DMG="$OUT/Waldo.dmg"
WORK=$(mktemp -d)
MNT="$WORK/mnt"
cleanup() {
    if [ -d "$MNT/Waldo.app" ]; then hdiutil detach "$MNT" -quiet || true; fi
    # A disk that did not let go stays: never delete through a mount.
    if [ ! -d "$MNT/Waldo.app" ]; then rm -rf "$WORK"; fi
}
trap cleanup EXIT
fail() { echo "$1" >&2; exit 1; }

# The checks below run Waldo's helpers. Keep them out of the real Waldo folder.
export WALDO_HOME="$WORK/home" WALDO_OVERLAY=off

[ "$(uname -m)" = arm64 ] || fail "Build the DMG on a Mac with Apple silicon. Waldo ships for Apple silicon only."

IDS=$(security find-identity -v -p codesigning | awk '/"Developer ID Application:/ { print $2 }' | sort -u)
SIGN="${WALDO_SIGN:-$IDS}"
if [ -z "$SIGN" ]; then
    SIGN="-"
    echo "NO DEVELOPER ID on this Mac. Building an UNSIGNED TEST DMG. Do not give it to anyone."
elif ! grep -qxF -- "$SIGN" <<< "$IDS" || [ "$(wc -l <<< "$SIGN")" -ne 1 ]; then
    fail "Set WALDO_SIGN to the SHA-1 of one Developer ID Application identity, from: security find-identity -v -p codesigning"
fi

rm -f "$DMG"
WALDO_RELEASE=1 WALDO_SIGN="$SIGN" app/build.sh

echo "Checking the binaries"
MIN=$(plutil -extract LSMinimumSystemVersion raw "$APP/Contents/Info.plist")
for name in waldo waldo-overlay waldo-ask; do
    [ -x "$APP/Contents/Helpers/$name" ] || fail "$name is missing from the app."
done
for bin in "$APP"/Contents/MacOS/* "$APP"/Contents/Helpers/*; do
    name=$(basename "$bin")
    codesign -dvv "$bin" 2> "$WORK/signature"
    grep -q 'flags=.*runtime' "$WORK/signature" || fail "$name has no hardened runtime."
    [ "$(lipo -archs "$bin")" = arm64 ] || fail "$name is not built for Apple silicon alone."
    needs=$(vtool -show-build "$bin" | awk '$1 == "minos" { print $2 }')
    [ "$needs" = "$MIN" ] || fail "$name needs macOS $needs. Info.plist says $MIN."
    strings -a "$bin" > "$WORK/strings"
    if grep -qE '/Users/[A-Za-z0-9]' "$WORK/strings"; then fail "$name holds a home folder path."; fi
    if grep -qE 'AIzaSy[A-Za-z0-9_-]{33}|AQ\.[A-Za-z0-9_-]{30}' "$WORK/strings"; then fail "$name holds a Google API key."; fi
    # Every library must be part of macOS.
    if otool -L "$bin" | awk 'NR > 1 { print $1 }' | grep -qvE '^(/usr/lib|/System/Library)/'; then fail "$name needs a library that macOS does not have."; fi
done

echo "Checking the license files"
scripts/check-license.sh "$APP"

echo "Making the DMG"
mkdir "$WORK/dmg"
ditto "$APP" "$WORK/dmg/Waldo.app"
ln -s /Applications "$WORK/dmg/Applications"
cp LICENSE "$WORK/dmg/License.txt"
hdiutil create -quiet -volname Waldo -srcfolder "$WORK/dmg" -fs APFS -format UDZO "$DMG"
if [ "$SIGN" != "-" ]; then
    codesign --sign "$SIGN" --timestamp --identifier com.justusewaldo.waldo.dmg "$DMG"
fi

echo "Checking the DMG"
hdiutil verify -quiet "$DMG"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$MNT" "$DMG"
[ "$(readlink "$MNT/Applications")" = /Applications ] || fail "The link to Applications is missing."
codesign --verify --deep --strict "$MNT/Waldo.app"
if [ "$SIGN" != "-" ]; then
    codesign --verify --strict "$DMG"
    for code in "$DMG" "$MNT/Waldo.app" "$MNT"/Waldo.app/Contents/Helpers/*; do
        codesign -dvv "$code" 2> "$WORK/signature"
        grep -q '^Authority=Developer ID Application:' "$WORK/signature" || fail "$(basename "$code") is not signed with a Developer ID."
        grep -q '^Timestamp=' "$WORK/signature" || fail "$(basename "$code") has no secure timestamp."
    done
    # Signed and not yet notarized is the one refusal to expect here.
    { spctl -a -vv -t exec "$MNT/Waldo.app" 2>&1 || true; } > "$WORK/gatekeeper"
    grep -qE '^source=(Unnotarized|Notarized) Developer ID$' "$WORK/gatekeeper" || fail "Gatekeeper gave an answer that was not expected."
    echo "Gatekeeper: $(grep '^source=' "$WORK/gatekeeper")"
fi
"$MNT/Waldo.app/Contents/Helpers/waldo" --help > /dev/null
"$MNT/Waldo.app/Contents/Helpers/waldo" schema --compact > /dev/null
"$MNT/Waldo.app/Contents/Helpers/waldo-overlay" --selftest
# The disk can stay busy for a moment after a program on it ends.
for try in 1 2 3 4 5 6; do
    if hdiutil detach "$MNT" -quiet; then break; fi
    [ "$try" -lt 6 ] || fail "The test disk did not let go."
    sleep 2
done

VERSION=$(plutil -extract CFBundleShortVersionString raw "$APP/Contents/Info.plist")
echo "Built $DMG: Waldo $VERSION, Apple silicon, macOS $MIN or newer"
echo "$(stat -f %z "$DMG") bytes, sha256 $(shasum -a 256 "$DMG" | cut -d' ' -f1)"
if [ "$SIGN" = "-" ]; then
    echo "UNSIGNED TEST DMG. macOS will block it on other Macs."
else
    echo "Signed, not notarized. macOS will block it on other Macs until app/notarize.sh has run."
fi
