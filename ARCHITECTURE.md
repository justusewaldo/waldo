# Architecture

Waldo has no model of his own. He starts the AI you have, gives it ten tools, and checks each act before it happens.

```mermaid
flowchart LR
    you(["You"]) -->|task| app["Waldo.app"]
    app -->|starts| ai["Your claude or agy"]
    ai <-->|MCP| server["waldo mcp"]
    other["Cursor, or another MCP app"] <-->|MCP| server
    server --> gate{"Hard stop?"}
    gate -->|no| act["Your apps"]
    gate -->|yes| ask["Panel"]
    ask -->|"your click"| act
```

| Folder | What it holds |
|---|---|
| `crates/waldo-core` | The tools, the hard stops, and the input |
| `crates/waldo-runtime` | The connectors, the overlay, pause and steer, records. Linux and Android too |
| `crates/waldo` | The `waldo` command and the MCP server. The package is `waldo-mcp` |
| `app` | Waldo.app, and the scripts that build and sign it |

`Cargo.lock` has 12 crates from crates.io. Their licenses are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). Think twice before you add one.

## One task

1. The box starts `waldo do` (`crates/waldo/src/doit.rs`).
2. `harness.rs` picks the AI: your choice, or the first that is signed in, Claude Code before Antigravity.
3. Its connector (`connector/`) starts the maker's own command, on its own login.
4. The AI starts `waldo mcp` and calls a tool.
5. `runtime_hooks.rs` waits if you paused, and shows the hand.
6. `exec.rs` finds the control, passes the gate, acts, and looks at what changed.

When the AI has a saved API key, `direct.rs` calls its web API and runs the tools itself.

## Hard stops

- `rules.rs` holds the rules, for every system. `evaluate` compares an act with them, and `admit` makes a `Ticket` when an act may go ahead. Functions that press, type, scroll, drag, or open something take one, so code that skips the gate does not compile.
- `gate.rs` shows the panel, `swift/ask.swift`. It takes no keys, and only a click from a real mouse or trackpad.
- Right before a click, `exec.rs` looks again, and stops if something else is there.
- An act on Waldo himself is refused, with bypass on or off.

## Sockets and files

`waldo serve`, run by Waldo.app, listens on `waldo.sock`. A `waldo mcp` that another app starts hands its session over, so the app's grants cover it. Only your user can open the socket. `WALDO_MCP=direct` skips it.

Programs share switches as files in `~/Library/Application Support/Waldo`: `STOP`, `PAUSE`, `BYPASS`, `CORNER_ON`, and `EDGE_ON` are on while the file exists. `policy.json` and `keys.json` are there too. History and saved workflows are in `~/.waldo`. [docs/privacy.md](docs/privacy.md) lists every file. `WALDO_HOME` moves everything.

## Shared drawing code

The `waldo-motion` block in `overlay.html` and `app/welcome.html` is built elsewhere. Do not edit it here.
