# Add a connector or a tool

The commands here use this, because `waldo` is not on your `PATH`:

```sh
W=/Applications/Waldo.app/Contents/Helpers/waldo   # after make app: target/Waldo.app/Contents/Helpers/waldo
```

## No code: an AI that speaks ACP

ACP is the [Agent Client Protocol](https://agentclientprotocol.com/get-started/introduction). Waldo starts your agent and calls `initialize`, `session/new`, and `session/prompt`.

List it in `~/.waldo/harnesses.json`. If you set `WALDO_HOME`, the file is `$WALDO_HOME/harnesses.json`.

```json
[{ "id": "mine", "brand": "Mine", "bin": "my-agent", "args": ["acp"], "drop_env": ["MINE_API_KEY"] }]
```

Only `id` and `bin` are required. Do not reuse an id Waldo has, such as `claude`. A program on your `PATH` named `mine-acp` needs no file.

```sh
"$W" discover --refresh   # ready, or why not
"$W" use mine
```

When the agent asks, Waldo allows only his own tools. An agent that does not ask can use its own shell. Turn that off in its settings.

## Rust: an AI with only a command line

In `crates/waldo-runtime/src`:

1. Copy `connector/example.rs` to `connector/zorp.rs`. Replace every `acme`, `Acme`, and `ACME`. Delete the lines at the top about copying it, and the last two tests, which are not about your AI.
2. In `connector.rs`, add `pub mod zorp;` and put `&zorp::CONNECTOR` in `ADDED`. Use an id that nothing in Waldo has. The tests use `mine`.
3. Fill in the fields. `connector.rs` explains each one.

From `example.rs`:

```rust
fn build(cmd: &mut Command, turn: &Turn) {
    cmd.args(["run", "--json", "--no-tools"]);
    cmd.arg("--mcp-config").arg(mcp_config(turn.server.waldo, turn.server.env));
    cmd.arg("--system").arg(instructions());
    if let Some(id) = turn.task.resume {
        cmd.args(["--resume", id]);
    }
    if let Some(model) = turn.task.model {
        cmd.args(["--model", model]);
    }
    cmd.arg("--").arg(turn.task.text);
}

/// Acme prints one JSON object per line.
fn read(reader: &mut Reader, line: &str) -> Vec<Ev> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let text = |key: &str| v[key].as_str().unwrap_or("").to_string();
    match v["type"].as_str().unwrap_or("") {
        "start" => vec![Ev::Session(text("session"))],
        "say" => vec![Ev::Say(text("text"))],
        "tool" => vec![reader.tool(tool_line(&format!("mcp__waldo__{}", text("name")), &v["args"]))],
        "refused" => vec![Ev::ToolError(text("why"))],
        "end" => vec![reader.finished()],
        "error" => vec![reader.failed(&text("why"))],
        _ => Vec::new(),
    }
}
```

## Test

```sh
cargo test -p waldo-runtime connector
WALDO_HOME=/tmp/waldo-try cargo run --bin waldo -- discover --refresh
```

The test runs a fake command from start to finish, and never touches the screen. Give it lines your AI really printed.

## Rules

1. **Never touch a login token.** Do not read, store, or pass one. Ask the AI's own status command.
2. **Run the maker's own command, unmodified.** Read [its terms](logins-and-terms.md) first.
3. **Drop its API keys** with `drop_env`, so the person's plan pays.
4. **Make Waldo the only tool server**, and turn the AI's own tools off, when it allows that. The hard stops see only Waldo's tools.

Put the task after `--`, or use `as_words`, so a leading dash is not an option.

Antigravity CLI does not meet rule 4. It loads your other MCP servers, and by default can [read files outside its folder](https://antigravity.google/docs/cli/headless) and run commands it judges safe.

## Add a tool

1. Describe it in `list` in `crates/waldo-core/src/tools.rs`.
2. Add it to `dispatch_primitive` in `crates/waldo-core/src/exec.rs`: `"hello" => done("Hello.".into()),`
3. If it acts, call `ready`, then `pass_gate`, and hand the `Ticket` on, as `scroll` does. Add it to `is_act` in `crates/waldo-runtime/src/runtime_hooks.rs`.
4. To allow it in `run`, add it to the steps in `tools.rs` and in `run_chain`.
5. Name it in `PROMPT`, `SERVER`, and `tool_line` in `crates/waldo-runtime/src/harness.rs`.
6. Run `cargo test --workspace --no-fail-fast`. Update the five tests and `ci.yml`, which list or count the tools.

Try it: `cargo run --bin waldo -- call hello '{}'`. This runs the real tool.
