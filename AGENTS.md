# For agents

## Rules

- Never turn on bypass, in Waldo or for him.
- Never click through a macOS permission window, or script one. The person does that.
- Use your shell for Waldo work only as your permission mode allows.
- Waldo needs no API key. A person who wants one runs `waldo key NAME -` and pastes it. Never handle it yourself.

## Check first

```sh
uname -m                    # arm64
sw_vers -productVersion     # 14 or newer
cargo --version             # else https://rustup.rs
xcrun --find swiftc         # else xcode-select --install
claude auth status          # "loggedIn": true
agy login --status          # or this: Signed in
```

One login is enough. If neither works, ask the person to sign in.

## Install

```sh
git clone https://github.com/justusewaldo/waldo && cd waldo
make app-install            # ends with: Installed /Applications/Waldo.app
```

Waldo opens. Ask the person to switch him on under Accessibility and Screen Recording. Then:

```sh
W=/Applications/Waldo.app/Contents/Helpers/waldo
"$W" status                 # Waldo.app: ready
```

Ignore its first lines. They are about your terminal.

A rebuild loses both grants. `app/sign-local.sh`, run once before, keeps them.

## Give yourself Waldo

`"$W" connect claude`, `agy`, or `cursor`. Then start a new session. `"$W" connect` prints the settings for other apps.

## Undo

Ask before you delete.

```sh
pkill -x Waldo
claude mcp remove --scope user waldo
tccutil reset All com.justusewaldo.waldo
rm -rf /Applications/Waldo.app ~/.waldo ~/Library/Application\ Support/Waldo ~/Library/Logs/Waldo
```

Remove `waldo` from `~/.gemini/config/mcp_config.json`, `~/.gemini/antigravity-cli/settings.json`, and `~/.cursor/mcp.json`.

## Contribute

```sh
make app
make test
cargo clippy -p waldo-core -p waldo-runtime --locked -- -A clippy::all -D clippy::disallowed_methods
```

Set `WALDO_HOME` to an empty folder before you run a build, or it shares the person's switches and records. `make live` uses the real screen. Ask first. Then read [CONTRIBUTING.md](CONTRIBUTING.md).
