#!/bin/bash
# Tests check-commits.sh and check-my-keys.sh in a scratch repo, with a key made
# up on the spot. Your own keys are not read: HOME and WALDO_HOME are scratch.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/repo/scripts" "$T/home" "$T/app/Contents" "$T/bin"
cp "$here/check-commits.sh" "$here/check-my-keys.sh" "$T/repo/scripts/"
cd "$T/repo"
clean() { env -i PATH="$PATH" HOME="$T/home" WALDO_HOME="$T/home" "$@"; }
g() { clean git -c user.name=Test -c user.email=test@example.com -c commit.gpgsign=false "$@"; }
fail() { echo "FAILED: $1" >&2; exit 1; }
g init -q .

# ---- commit messages
passes() { g commit -q --allow-empty -m "$1"; clean scripts/check-commits.sh HEAD~1..HEAD >/dev/null || fail "should pass: $1"; }
fails() { g commit -q --allow-empty -m "$1"; ! clean scripts/check-commits.sh HEAD~1..HEAD >/dev/null || fail "should fail: $1"; }
g commit -q --allow-empty -m "First"
passes $'Fix a typo\n\nCo-authored-by: Ana Silva <ana@example.com>'
passes $'Fix a typo\n\nCo-authored-by: Claude Dupont <123+cdupont@users.noreply.github.com>'
passes $'Fix a typo\n\nCo-authored-by: Sam <sam@anthropic.com>'
passes $'New bindings\n\nGenerated with bindgen 0.70.'
passes $'Say who a co-author is\n\nA Co-Authored-By line for Claude Code no longer passes.'
fails $'Fix\n\nCo-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>'
fails $'Fix\n\nco-authored-by: Claude <noreply@anthropic.com>'
fails $'Fix\n\nCo-authored-by: Cursor <cursoragent@cursor.com>'
fails $'Fix\n\nCo-authored-by: Copilot <198982749+Copilot@users.noreply.github.com>'
fails $'Fix\n\n\xf0\x9f\xa4\x96 Generated with [Claude Code](https://claude.com/claude-code)'
[ "$(clean scripts/check-commits.sh nothing..HEAD >/dev/null 2>&1; echo $?)" = 2 ] || fail "a bad range is not a pass"

# ---- saved keys
look() { set +e; said=$(clean scripts/check-my-keys.sh "$@" 2>&1); code=$?; set -e; }
expect() { [ "$code" = "$1" ] && [ "$(grep -o ': .*' <<< "$said" | cut -c3- | paste -sd, -)" = "$2" ] || fail "$3: exit $code, $said"; }
KEY="made-up-$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')"
echo hello > file.txt
g add . && g commit -qm "A file"
echo "just an app" > "$T/app/Contents/tool"

look; [ "$code" = 2 ] || fail "no key to look for is not a no"
printf '{"gemini":"%s"}\n' "$KEY" > "$T/home/keys.json"
look "$T/app"; expect 0 no,no,no "nothing planted"

printf 'junk\0%s\0junk' "$KEY" > "$T/app/Contents/tool"
look "$T/app"; expect 1 no,no,yes "in the app"
for pad in "" a ab; do
    printf 'x %s x' "$(printf '%s%s tail' "$pad" "$KEY" | base64 | tr -d '\n')" > "$T/app/Contents/tool"
    look "$T/app"; expect 1 no,no,yes "in base64, $((${#pad})) along"
done
printf %s "$KEY" | sed 's/./&\n/g' | tr '\n' '\0' > "$T/app/Contents/tool"
look "$T/app"; expect 1 no,no,yes "as two-byte text"
echo "just an app" > "$T/app/Contents/tool"

echo "key=$KEY" > new.txt
look; expect 1 yes,no "in a file not added yet"
g add . && g commit -qm "Oops"
g rm -q new.txt && g commit -qm "Take it out"
look "$T/app"; expect 1 no,yes,no "only in the history"

look "$T/nowhere"; [[ "$said" == *"$T/nowhere: could not check"* ]] || fail "a missing folder is not a no"
g clone -q --depth 1 "file://$T/repo" "$T/shallow"
said=$(clean "$T/shallow/scripts/check-my-keys.sh" 2>&1) && fail "a shallow clone is not a no"
[[ "$said" == *"history: could not check"* ]] || fail "shallow: $said"

# The key is in no argument of any command it runs, and nowhere in what it says.
real=$(command -v git)
printf '#!/bin/bash\nprintf "%%s\\n" "$*" >> "%s/args"\nexec "%s" "$@"\n' "$T" "$real" > "$T/bin/git"
chmod +x "$T/bin/git"
PATH="$T/bin:$PATH" look "$T/app"
[ -s "$T/args" ] || fail "the stand-in git was not used"
! grep -qF "$KEY" "$T/args" || fail "the key was in an argument"
! grep -qF "${KEY:0:6}" <<< "$said" || fail "a part of the key was printed"
echo "ok"
