#!/bin/bash
# Builds Waldo.app into target/Waldo.app: the app (app.swift and its welcome
# page), and in Contents/Helpers the waldo command, the overlay, and the gate
# panel. All of it is signed together: with WALDO_SIGN when set, else with
# the local identity from app/sign-local.sh, else ad hoc. macOS ties the
# grants to that signature, so an ad hoc build asks for them again after
# each rebuild.
#
# Every build has the hardened runtime. Without it, another program could load
# its own code into Waldo and use his grants. The app needs no entitlements:
# it loads no outside code and sends no Apple events, and what it does need
# (Accessibility and Screen Recording) macOS asks the person for.
# WALDO_RELEASE=1 adds a secure timestamp, for other people's Macs.
# app/dmg.sh sets it.
#
#   app/build.sh             build
#   app/build.sh install     build, then copy to /Applications and open it
set -euo pipefail
cd "$(dirname "$0")/.."

OUT="${CARGO_TARGET_DIR:-target}"
APP="$OUT/Waldo.app"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# Every binary runs on the oldest macOS that Info.plist names. Without this,
# each one asks for the macOS of the Mac that built it.
MIN=$(plutil -extract LSMinimumSystemVersion raw app/Info.plist)
ARCH=$(uname -m)
SWIFT=(-O -target "$ARCH-apple-macosx$MIN")
export MACOSX_DEPLOYMENT_TARGET="$MIN"

# Rust keeps source paths in a binary, for its panic messages. Leave out
# where this Mac keeps them. The last match wins. 0x1f parts the flags,
# because a path may hold a space.
SRC=$(pwd -P)
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build"$'\x1f'"--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"$'\x1f'"--remap-path-prefix=$SRC=/src"

# A web page as one Swift raw string constant, as Waldo builds its overlay.
embed() { # name file
    if grep -q '"""##' "$2"; then echo "$2 holds the end of a Swift raw string" >&2; exit 1; fi
    { printf 'let %s = ##"""\n' "$1"; cat "$2"; printf '\n"""##\n'; } > "$WORK/$1.swift"
}

echo "Building the waldo command"
cargo build --release -p waldo-mcp --locked

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Helpers" "$APP/Contents/Resources"

echo "Building the app"
mkdir -p "$WORK/app" "$WORK/overlay"
cp app/app.swift "$WORK/app/main.swift"
embed WELCOME app/welcome.html && mv "$WORK/WELCOME.swift" "$WORK/app/"
swiftc "${SWIFT[@]}" "$WORK/app/main.swift" "$WORK/app/WELCOME.swift" -o "$APP/Contents/MacOS/Waldo"

echo "Building the overlay and the gate panel"
cp crates/waldo-runtime/swift/overlay.swift "$WORK/overlay/main.swift"
embed PAGE crates/waldo-runtime/swift/overlay.html && mv "$WORK/PAGE.swift" "$WORK/overlay/"
swiftc "${SWIFT[@]}" "$WORK/overlay/main.swift" "$WORK/overlay/PAGE.swift" -o "$APP/Contents/Helpers/waldo-overlay"
swiftc "${SWIFT[@]}" crates/waldo-core/swift/ask.swift -o "$APP/Contents/Helpers/waldo-ask"
cp "$OUT/release/waldo" "$APP/Contents/Helpers/waldo"

sed "s/VERSION/$VERSION/g; s/ARCH/$ARCH/g" app/Info.plist > "$APP/Contents/Info.plist"
cp app/AppIcon.icns app/MenuIcon.png app/MenuIcon@2x.png "$APP/Contents/Resources/"
# The licenses ask to travel with every copy. A missing file ends the build.
cp LICENSE NOTICE COMMERCIAL-LICENSE.md THIRD-PARTY-NOTICES.md "$APP/Contents/Resources/"

echo "Signing"
# WALDO_SIGN names an identity, such as a Developer ID. Without it, the
# local identity from app/sign-local.sh keeps the grants across rebuilds.
# Without that too, the signature is ad hoc.
KC="$HOME/Library/Keychains/waldo-signing.keychain-db"
KEYCHAIN=()
if [ -n "${WALDO_SIGN:-}" ]; then
    SIGN="$WALDO_SIGN"
elif [ -f "$KC" ] && security find-certificate -c "Waldo Local Signing" "$KC" >/dev/null 2>&1; then
    security unlock-keychain -p waldo-local "$KC"
    SIGN="Waldo Local Signing"
    KEYCHAIN=(--keychain "$KC")
else
    SIGN="-"
    echo "Signing ad hoc. Run app/sign-local.sh once to keep the grants across rebuilds."
fi
OPTIONS=(--options runtime)
if [ "${WALDO_RELEASE:-}" = 1 ] && [ "$SIGN" != "-" ]; then OPTIONS+=(--timestamp); fi
for helper in "$APP"/Contents/Helpers/*; do
    codesign --force --sign "$SIGN" ${KEYCHAIN[@]+"${KEYCHAIN[@]}"} "${OPTIONS[@]}" --identifier "com.justusewaldo.waldo.$(basename "$helper")" "$helper"
done
codesign --force --sign "$SIGN" ${KEYCHAIN[@]+"${KEYCHAIN[@]}"} "${OPTIONS[@]}" "$APP"
codesign --verify --strict "$APP"
echo "Built $APP ($VERSION)"

if [ "${1:-}" = "install" ]; then
    # Never cut into a task in flight: its answer would have nowhere to go.
    if pgrep -f "/Applications/Waldo.app/Contents/Helpers/waldo do" >/dev/null && [ "${2:-}" != "--force" ]; then
        echo "Waldo is working on a task. Built $APP; install it when the task is done (or pass --force)."
        exit 0
    fi
    pkill -x Waldo 2>/dev/null || true
    # LaunchServices needs a moment to let go of the old one.
    for _ in 1 2 3 4 5 6 7 8 9 10; do pgrep -x Waldo >/dev/null || break; sleep 0.3; done
    sleep 1
    rm -rf /Applications/Waldo.app
    cp -R "$APP" /Applications/Waldo.app
    env \
        -u HTTP_PROXY -u HTTPS_PROXY -u http_proxy -u https_proxy -u ALL_PROXY -u all_proxy \
        -u SSL_CERT_FILE -u NODE_EXTRA_CA_CERTS -u CURL_CA_BUNDLE -u REQUESTS_CA_BUNDLE \
        -u AWS_CA_BUNDLE -u GIT_SSL_CAINFO -u GRPC_DEFAULT_SSL_ROOTS_FILE_PATH -u PIP_CERT -u npm_config_cafile \
        open /Applications/Waldo.app
    echo "Installed /Applications/Waldo.app"
fi
