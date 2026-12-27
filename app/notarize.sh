#!/bin/bash
# Sends Waldo.dmg to Apple to be notarized, then staples Apple's answer to it.
# This uploads the DMG. Run app/dmg.sh first.
#
#   app/notarize.sh PROFILE
#
# PROFILE names a notarytool credential in your keychain. Make one once with
# `xcrun notarytool store-credentials PROFILE`. Without a name, this does
# nothing.
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE="${1:-}"
DMG="${CARGO_TARGET_DIR:-target}/Waldo.dmg"
if [ -z "$PROFILE" ]; then
    echo "Nothing was sent. Name a notarytool keychain profile: app/notarize.sh PROFILE" >&2
    exit 2
fi
[ -f "$DMG" ] || { echo "There is no $DMG. Run app/dmg.sh first." >&2; exit 1; }
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
codesign -dvv "$DMG" 2> "$WORK/signature" || true
grep -q '^Authority=Developer ID Application:' "$WORK/signature" || { echo "$DMG is not signed with a Developer ID. Nothing was sent." >&2; exit 1; }

echo "Sending $DMG to Apple"
xcrun notarytool submit "$DMG" --keychain-profile "$PROFILE" --wait --output-format json > "$WORK/answer.json"
STATUS=$(plutil -extract status raw "$WORK/answer.json")
ID=$(plutil -extract id raw "$WORK/answer.json")
if [ "$STATUS" != Accepted ]; then
    echo "Apple said $STATUS. To see why: xcrun notarytool log $ID --keychain-profile $PROFILE" >&2
    exit 1
fi
xcrun stapler staple "$DMG"
xcrun stapler validate "$DMG"
spctl -a -t open --context context:primary-signature "$DMG"
echo "Notarized and stapled $DMG"
# Stapling changes the file, so only this sum is the one to publish.
echo "$(stat -f %z "$DMG") bytes, sha256 $(shasum -a 256 "$DMG" | cut -d' ' -f1)"
