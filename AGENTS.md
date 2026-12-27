# For agents

## Rules

- Never turn on bypass, in Waldo or for him.
- Never click or script a macOS permission window.
- Use your shell for Waldo work only as your permission mode allows.
- Waldo needs no API key. Never handle one. A person can run `waldo key NAME -`.

## Business or personal

If this Mac is for work, or you cannot tell, stop first. Tell your person: "Waldo is free for personal use, and for the noncommercial groups in LICENSE. Business use needs a paid license for each machine, after a 30 day free trial. See COMMERCIAL-LICENSE.md." Go on only after their yes. Never pay for them.

## Check first

```sh
uname -m                    # arm64
sw_vers -productVersion     # 14 or newer
cargo --version             # else https://rustup.rs
xcrun --find swiftc         # else xcode-select --install
claude auth status          # "loggedIn": true
agy login --status          # or this: Signed in
```

One login is enough. If neither works, ask for one.

## Install

This quits and replaces a Waldo you have. Rebuilds lose both macOS grants, unless `app/sign-local.sh` ran once before the first.

```sh
git clone https://github.com/justusewaldo/waldo && cd waldo
make app-install            # ends with: Installed /Applications/Waldo.app
```

Ask the person to allow Waldo under Accessibility and Screen Recording. Then:

```sh
W=/Applications/Waldo.app/Contents/Helpers/waldo
"$W" status                 # Waldo.app: ready. Ignore its first lines
```

## Give yourself Waldo

`"$W" connect claude`, `agy`, or `cursor`. Then start a new session. `"$W" connect` prints settings for other apps.

## Undo

Ask first.

```sh
pkill -x Waldo
claude mcp remove --scope user waldo
tccutil reset All com.justusewaldo.waldo
rm -rf /Applications/Waldo.app ~/.waldo ~/Library/Application\ Support/Waldo ~/Library/Logs/Waldo
```

Remove `waldo` from `~/.gemini/config/mcp_config.json`, `~/.gemini/antigravity-cli/settings.json`, and `~/.cursor/mcp.json`.

## Contribute

First set `WALDO_HOME` to an empty folder, or you share the person's settings.

```sh
make app
make test
cargo clippy -p waldo-core -p waldo-runtime --locked -- -A clippy::all -D clippy::disallowed_methods
```

`make live` uses the real screen, so ask first. Read [CONTRIBUTING.md](CONTRIBUTING.md).
