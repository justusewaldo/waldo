#!/bin/bash
# Is one of your own API keys in this repo, or in an app you built from it?
#
#   scripts/check-my-keys.sh                          the files and the history
#   scripts/check-my-keys.sh target/Waldo.app         and a built app
#   scripts/check-my-keys.sh /Volumes/Waldo           and a mounted DMG
#
# It looks for every key you saved in Waldo, and every key in the usual
# environment variables. It looks for each one as it is, in base64, and as the
# two-byte text some Mac apps hold. For each place it prints yes or no, and
# nothing about a key: not a part of it, a hash, a length, or whose it is.
#
# Exit 0: no key found. Exit 1: a yes. Treat that key as public: replace it with
# its provider first, then take it out. Exit 2: something could not be checked,
# and the line says what. That is not a no.
#
# The keys stay in this one process. They are never an argument of a command,
# and nothing is written to disk. It cannot see inside a compressed file, so
# mount a DMG and give its folder.
set -euo pipefail
exec python3 -I - "$0" "$@" <<'PY'
import base64, json, os, re, subprocess, sys

script, places = sys.argv[1], sys.argv[2:]
VARS = ("ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN GEMINI_API_KEY GOOGLE_API_KEY OPENAI_API_KEY CODEX_API_KEY "
        "XAI_API_KEY GROK_API_KEY GROQ_API_KEY OPENROUTER_API_KEY").split()
found = unsure = False


def stop(why):
    print(why, file=sys.stderr)
    sys.exit(2)


def say(place, check):
    """One line for a place. A check that fails is never a no."""
    global found, unsure
    try:
        hit = check()
    except Exception as e:  # the kind of failure only: its words could quote a file
        unsure = True
        print(f"{place}: could not check ({e if isinstance(e, Skip) else type(e).__name__})")
        return
    found |= hit
    print(f"{place}: {'yes' if hit else 'no'}")


class Skip(Exception):
    pass


def state_dir():
    if os.environ.get("WALDO_HOME"):
        return os.environ["WALDO_HOME"]
    home = os.path.expanduser("~")
    return os.path.join(home, "Library/Application Support/Waldo" if sys.platform == "darwin" else ".waldo")


def saved():
    keys = {os.environ.get(v, "").strip() for v in VARS}
    path = os.path.join(state_dir(), "keys.json")
    if os.path.lexists(path):
        try:
            with open(path, encoding="utf-8") as f:
                keys |= {v.strip() for v in json.load(f).values() if isinstance(v, str)}
        except Exception:
            stop("Could not read the keys saved in Waldo, so nothing was checked.")
    keys.discard("")
    if any(len(k) < 8 for k in keys):
        stop("One of the saved values does not look like a key, so nothing was checked.")
    return keys


def shapes(key):
    raw = key.encode()
    yield raw
    yield key.encode("utf-16-le")
    # In base64 a key reads three ways, by where it starts. The first and last
    # letters also depend on what is next to it, so they are left off.
    for skip in range(3):
        text = base64.b64encode(b"\0" * skip + raw)
        whole = (skip + len(raw)) // 3 * 4
        core = text[[0, 2, 3][skip]:whole]
        yield core
        yield core.translate(bytes.maketrans(b"+/", b"-_"))


def git(*args):
    out = subprocess.run(["git", "-C", repo, *args], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    if out.returncode:
        raise Skip("git failed")
    return out.stdout


def in_file(path):
    if hit(os.fsencode(path)):
        return True
    if os.path.islink(path):
        return bool(hit(os.fsencode(os.readlink(path))))
    with open(path, "rb") as f:
        return bool(hit(f.read()))


def in_repo():
    names = git("ls-files", "-z", "--cached", "--others", "--exclude-standard").split(b"\0")
    paths = [os.path.join(os.fsencode(repo), n) for n in names if n]
    return any([in_file(os.fsdecode(p)) for p in paths if os.path.lexists(p) and not os.path.isdir(p)])


def in_history():
    if git("rev-parse", "--is-shallow-repository").strip() == b"true":
        raise Skip("this clone holds only part of the history. Run git fetch --unshallow")
    # Every object git holds, in use or not: files, folders, commits, and tags.
    p = subprocess.Popen(["git", "-C", repo, "cat-file", "--batch-all-objects", "--batch", "--unordered"],
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    seen = False
    while True:
        head = p.stdout.readline().split()
        if not head:
            break
        size = int(head[2])
        body = p.stdout.read(size + 1)
        if len(body) != size + 1:
            raise Skip("git stopped early")
        seen |= bool(hit(body))
    if p.wait():
        raise Skip("git failed")
    return seen or bool(hit(git("for-each-ref")))


def in_folder(top):
    if not os.path.isdir(top):
        raise Skip("not a folder. For a DMG, mount it and give its folder")

    def fail(e):
        raise e

    seen, files = False, 0
    for folder, folders, names in os.walk(top, onerror=fail):
        for n in names + [d for d in folders if os.path.islink(os.path.join(folder, d))]:
            seen |= in_file(os.path.join(folder, n))
            files += 1
        seen |= bool(hit(os.fsencode(folder)))
    if not files:
        raise Skip("it is empty")
    return seen


top = subprocess.run(["git", "-C", os.path.dirname(os.path.abspath(script)), "rev-parse", "--show-toplevel"],
                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
if top.returncode:
    stop("This script has to sit in a clone of the repo.")
repo = os.fsdecode(top.stdout.rstrip(b"\n"))
keys = saved()
if not keys:
    stop("You have no key saved in Waldo or set in this shell, so there is nothing to look for.")
hit = re.compile(b"|".join(re.escape(s) for k in keys for s in shapes(k))).search

say("A key of yours in the repo's files", in_repo)
say("A key of yours in the git history", in_history)
for place in places:
    say(f"A key of yours in {place}", lambda: in_folder(place))
sys.exit(1 if found else 2 if unsure else 0)
PY
