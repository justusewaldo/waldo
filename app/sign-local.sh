#!/bin/bash
# Makes "Waldo Local Signing", a self-signed code signing identity, in a
# keychain of its own: ~/Library/Keychains/waldo-signing.keychain-db.
# app/build.sh signs with it when it exists. macOS ties Accessibility and
# Screen Recording to an app's signature, and an ad hoc signature changes
# with every build, so without this every rebuild asks for the grants again.
#
# The keychain's password is not a secret: it holds one key that signs local
# builds of Waldo, so the build can unlock it without asking you. Your login
# keychain is not touched. Remove it all with:
#   security delete-keychain ~/Library/Keychains/waldo-signing.keychain-db
set -euo pipefail
NAME="Waldo Local Signing"
KC="$HOME/Library/Keychains/waldo-signing.keychain-db"
PASS="waldo-local"
[ -f "$KC" ] || security create-keychain -p "$PASS" "$KC"
security set-keychain-settings "$KC"
security unlock-keychain -p "$PASS" "$KC"
if security find-certificate -c "$NAME" "$KC" >/dev/null 2>&1; then
    echo "$NAME is ready in $KC"
    exit 0
fi
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cat > "$WORK/cert.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
basicConstraints = critical, CA:false
CNF
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -keyout "$WORK/key.pem" -out "$WORK/cert.pem" -config "$WORK/cert.cnf" 2>/dev/null
/usr/bin/openssl pkcs12 -export -inkey "$WORK/key.pem" -in "$WORK/cert.pem" -out "$WORK/id.p12" -passout pass:waldo -name "$NAME"
security import "$WORK/id.p12" -k "$KC" -P waldo -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$PASS" "$KC" >/dev/null
echo "Made $NAME in $KC"
