#!/bin/bash
# Fails when the license files, Cargo.toml, server.json, and the app disagree,
# or when the docs call the current version open source.
#
#   scripts/check-license.sh                               on every change
#   scripts/check-license.sh --release                     before a tag: no blank is left
#   scripts/check-license.sh --release target/Waldo.app    and the app carries its terms
#
# A blank is [WORDS IN CAPITALS] or [WORDS IN CAPITALS: a proposal], RELEASE DATE,
# a "from P" mark, or a "FOR A LAWYER" mark. "open source" is allowed after "not",
# and on a line that names an older version.
set -euo pipefail
cd "$(dirname "$0")/.."

SPDX=PolyForm-Noncommercial-1.0.0
# The official text: https://polyformproject.org/licenses/noncommercial/1.0.0.txt
TEXT=ffcca38841adb694b6f380647e15f17c446a4d1656fed51a1e2041d064c94cc8
OWNER="Versatile Technology Services Pty Ltd"

release=no
if [ "${1:-}" = --release ]; then release=yes; shift; fi
app=${1:-}
bad=0
fail() { echo "FAILED: $1" >&2; bad=1; }
sum() { if command -v shasum >/dev/null; then shasum -a 256; else sha256sum; fi | cut -d' ' -f1; }

# The license itself: one notice line, one empty line, and the official text.
[ "$(sed -n 1p LICENSE)" = "Required Notice: Copyright 2026 $OWNER (https://justusewaldo.com)" ] || fail "LICENSE does not start with the notice line"
[ -z "$(sed -n 2p LICENSE)" ] && [ "$(tail -n +3 LICENSE | sum)" = "$TEXT" ] || fail "LICENSE is not the official text"
for f in COMMERCIAL-LICENSE.md NOTICE; do
    grep -qF "$OWNER" "$f" || fail "$f does not name $OWNER"
done
for dir in crates/*/; do
    for f in LICENSE NOTICE; do cmp -s "$f" "$dir$f" || fail "$dir$f differs from $f"; done
    grep -qx 'license.workspace = true' "${dir}Cargo.toml" || fail "${dir}Cargo.toml does not take the license of the workspace"
done

# Every place that names the license.
grep -qx "license = \"$SPDX\"" Cargo.toml || fail "Cargo.toml does not say $SPDX"
python3 -I -c '
import json, sys
meta = json.load(open("server.json")).get("_meta", {}).get("io.modelcontextprotocol.registry/publisher-provided", {})
sys.exit(meta.get("license") != sys.argv[1])' "$SPDX" || fail "server.json does not say $SPDX"
grep -A1 NSHumanReadableCopyright app/Info.plist | grep -qF "$OWNER" || fail "app/Info.plist does not name $OWNER"
if grep -A1 NSHumanReadableCopyright app/Info.plist | grep -qi apache; then fail "app/Info.plist still says Apache"; fi

# Every crate in the lock file has its notice.
while read -r name; do
    grep -qE "(^|[^a-z0-9_-])$name([^a-z0-9_-]|\$)" THIRD-PARTY-NOTICES.md || fail "THIRD-PARTY-NOTICES.md does not name $name"
done < <(awk -F'"' '/^name = /{n=$2} /^source = /{print n}' Cargo.lock)

# Words. Tracked and new files, but not this script, the licenses, or the pictures.
files=()
while IFS= read -r -d '' f; do
    case "$f" in scripts/check-license.sh | */LICENSE | LICENSE | licenses/*) continue ;; esac
    if [ -f "$f" ]; then files+=("$f"); fi
done < <(git ls-files -z --cached --others --exclude-standard)
old='0\.[1-4]\.0|OS Control|SIL Open Font'
if hits=$(grep -InHiE 'open[ -]source' "${files[@]}" | sed 's/Veso-AI-Open-Source//g' | grep -viE "not open[ -]source|$old" | grep -iE ':.*open[ -]source'); then
    fail "the current version is called open source:"; echo "$hits" >&2
fi
if [ "$release" = yes ]; then
    text=()
    for f in "${files[@]}"; do case "$f" in *.md | *.json | *.yml | *.toml | *.plist | *.html | NOTICE) text+=("$f") ;; esac; done
    if hits=$(grep -InHE '\[[A-Z][A-Z]+( [A-Z]+)*(\]([^(]|$)|: )|RELEASE DA(TE|Y)|<!-- (from P|FOR A LAWYER)' "${text[@]}" | cut -c1-140); then
        fail "a blank is not filled in:"; echo "$hits" >&2
    fi
fi

# A person who gets only the app gets the terms and the notices with it.
if [ -n "$app" ]; then
    for f in LICENSE NOTICE COMMERCIAL-LICENSE.md THIRD-PARTY-NOTICES.md; do
        cmp -s "$f" "$app/Contents/Resources/$f" || fail "$app does not carry $f"
    done
fi

[ "$bad" = 0 ] && echo "The license files agree."
exit "$bad"
