#!/bin/bash
# Fails when a commit message has a line that an AI coding tool added for
# itself: a Co-Authored-By for the tool, or "Generated with" the tool.
#
#   scripts/check-commits.sh                     every commit on this branch
#   scripts/check-commits.sh origin/main..HEAD   only yours
#
# People are welcome as co-authors. A line that names a person always passes,
# and so does work made with an AI. The commit is yours, so it carries your name.
set -euo pipefail
cd "$(dirname "$0")/.."

# Known by the address or the exact name a tool signs with, so that a person who
# happens to be called Claude, or works at one of these companies, passes.
ADDRESS='noreply@(anthropic|openai|opencode)\.(com|ai)|codex@openai\.com|cursoragent@cursor\.com|amp@ampcode\.com|(\+|<)(copilot|claude|codex|devin-ai-integration|gemini-code-assist|google-labs-jules|cursor)(-swe-agent)?(\[bot\])?@users\.noreply\.github\.com'
NAME='claude code|claude (opus|sonnet|haiku|fable)( [0-9.]+)?|(github )?copilot|cursor( agent)?|(openai )?codex|gemini( cli)?|aider( \(.*\))?|devin( ai)?|antigravity( cli)?|opencode'
LINE="^[[:space:]]*co-authored-by:([[:space:]]*($NAME)[[:space:]]*<|.*($ADDRESS))|^[^[:alnum:]]*generated (with|by) .*(claude|copilot|codex|cursor|gemini|aider|devin|antigravity|opencode)"

list=$(git rev-list "${1:-HEAD}") || { echo "git does not know the range ${1:-HEAD}." >&2; exit 2; }
bad=0 n=0
for c in $list; do
    n=$((n + 1))
    if lines=$(git log -1 --format=%B "$c" | grep -iE "$LINE"); then
        bad=$((bad + 1))
        printf '%s\n' "$(git log -1 --format='%h %s' "$c")" "$lines" | sed '2,$s/^/    /'
    fi
done
if [ "$bad" -eq 0 ]; then
    echo "$n commit messages, and none signed by an AI tool."
    exit 0
fi
cat <<'FIX'

These lines were added by an AI tool. Your work is welcome, and only the lines
have to go. Lines that name a person can stay.

  The last commit:   git commit --amend         and delete the line
  An older one:      git rebase -i origin/main  mark it "reword", and delete the line
  Then:              git push --force-with-lease

To stop Claude Code from adding them, put this in ~/.claude/settings.json:
  "attribution": { "commit": "", "pr": "" }
FIX
exit 1
