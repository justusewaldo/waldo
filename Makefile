BIN := $(HOME)/.local/bin
OUT := $(or $(CARGO_TARGET_DIR),target)

.PHONY: app app-install dmg notarize build debug test live bench install register install-bar bar status demo

# Waldo.app, in target/. It needs Rust and the Xcode command line tools, and no
# certificate and no key. Signed ad hoc unless WALDO_SIGN names an identity or
# app/sign-local.sh has made one.
app:
	app/build.sh

# Waldo.app into /Applications, then opens it.
app-install:
	app/build.sh install

# Waldo.dmg, for other people's Macs. Signed when this Mac has a Developer ID.
dmg:
	app/dmg.sh

# Uploads Waldo.dmg to Apple and staples the answer: make notarize PROFILE=name
notarize:
	app/notarize.sh "$(PROFILE)"

# Release build of the command line and the gate panel, without the app.
build:
	cargo build --release --locked -p waldo-mcp
	swiftc -O crates/waldo-core/swift/ask.swift -o "$(OUT)/release/waldo-ask"

debug:
	cargo build --locked -p waldo-mcp
	swiftc -O crates/waldo-core/swift/ask.swift -o "$(OUT)/debug/waldo-ask"

# Unit tests. They touch nothing on screen.
test:
	cargo test --workspace --locked

# Live checks on the real desktop. Calculator only, in the background.
live: debug
	python3 tests/live.py --pointer "$(OUT)/debug/waldo"

# Head-to-head Claude vs Gemini benchmark in the background (no overlay or input lock).
bench: debug
	python3 tests/bench.py --waldo "$(OUT)/debug/waldo"

# Puts waldo and its panel on the PATH. Sessions already running keep the
# old binary until they restart.
install: build
	install -d "$(BIN)"
	install -m 755 "$(OUT)/release/waldo" "$(OUT)/release/waldo-mcp" "$(OUT)/release/waldo-ask" "$(BIN)/"

# Gives the tools to every Claude Code session of this user.
register:
	claude mcp add --scope user waldo -- "$(BIN)/waldo" mcp

# The bar, from before Waldo.app. It is not part of the app. This builds it
# and puts it beside waldo.
install-bar: install
	cargo build --release --locked -p waldo-bar
	install -m 755 "$(OUT)/release/waldo-bar" "$(BIN)/"

# Opens the bar. Started from a terminal, it uses the terminal's grants.
bar: install-bar
	"$(BIN)/waldo-bar" &

status:
	"$(BIN)/waldo" status

# Records docs/media/real-demo.gif, with the bar. See demo/README.md.
demo: install-bar
	uv run demo/record.py
