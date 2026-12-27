# Architecture

Waldo gives an AI hands on a Mac. The AI is not in this repository. Waldo starts the one you already have, hands it ten tools, and checks each act before it happens.

## What each folder holds

| Folder | What it holds |
|---|---|
| `crates/waldo-core` | The tools, the hard stops, and the input. It reads the accessibility tree, takes screenshots, and presses, types, scrolls, and drags. `swift/ask.swift` is the panel behind each hard stop. |
| `crates/waldo-runtime` | What Waldo adds around the tools: the overlay, pause and steer, the connectors to each AI, traces, history, and jobs. `swift/` holds the overlay. |
| `crates/waldo` | The command line and the MCP server. The package is `waldo-mcp`. It builds two programs, `waldo` and `waldo-mcp`. |
| `app` | Waldo.app: the menu bar app, the welcome page, and the scripts that build, sign, and package it. |
| `crates/waldo-bar` | An older bar, from before the app. It is not part of the app. `make bar` builds it. |
| `tests`, `demo`, `docker`, `docs` | Live checks on a real desktop, a demo recorder, a Linux image for MCP directories, and pictures. |

Each layer uses only the one below it: the app runs the `waldo` command, the command uses `waldo-runtime`, and `waldo-runtime` uses `waldo-core`.

Two parts are experimental. The Linux backend is in `crates/waldo-runtime/linux` and in the `*_linux.rs` and `linux_*.rs` files. The Android bridge is `android.rs`. The Android app it talks to is not in this repository.

## How a task flows, from the box to a click

1. You press control-option-W. Waldo.app starts `waldo do` (`crates/waldo/src/doit.rs`), which opens the box.
2. You type a task. `harness.rs` picks the AI: the one you chose, or the first one that is signed in.
3. `waldo do` starts that AI's own command, such as `claude` or `agy`, with your own login. It gives the run Waldo as an MCP server, and drops that AI's API keys from the run's environment.
4. The AI starts `waldo mcp` and calls a tool, such as `click`.
5. `waldo-runtime` checks for a pause, and shows Waldo's hand on its way.
6. `waldo-core` finds the control, runs the gate, presses the control, and looks at what changed.
7. The answer goes back to the AI. Its words show beside Waldo. The run is kept in `~/.waldo`.

With an API key of your own in place of a login, `direct.rs` calls the AI's web API and runs the tools itself, so steps 3 and 4 fall away.

Another app, such as Cursor, can start `waldo mcp` too. Then the flow begins at step 4.

## Where the hard stops sit

They are in `crates/waldo-core/src/gate.rs`, below every AI and every connector.

- `evaluate` compares an act with the rules: the app, the web address, the label, and the key.
- When a rule matches, `ask` shows the panel and waits for you. No answer is a no.
- `admit` returns a `Ticket` when the act may go ahead. Only `admit` can make one. Every function that presses, types, scrolls, drags, or changes a control takes a `Ticket`, so code that skips the gate does not compile.
- Opening an app, a file, or an address takes no `Ticket` today.
- `waldo bypass on` lets every act through without asking.

Linux has its own copy of the rules, in `crates/waldo-runtime/src/gate_linux.rs`. Change both.

The gate stops mistakes. It is not a jail. See Limits in the README.

## How the pieces talk

**MCP.** The AI and Waldo talk MCP, one JSON message per line, over stdin and stdout. The server is `crates/waldo/src/mcp.rs`.

**Two sockets.** Both are files that only you can open.

- `waldo.sock`: Waldo.app runs `waldo serve`, which listens here. A `waldo mcp` that another app started hands its session over, so the app's grants cover it. With no Waldo.app, it serves by itself.
- `tmp/ov-<pid>.sock`: `waldo do` keeps one overlay on screen, and the MCP server under it draws on the same one.

**The overlay and the panel.** Both are small Swift programs of their own. The overlay reads one message per line on stdin. The panel answers with its exit code.

**Files.** Programs that did not start each other share switches as files, in `~/Library/Application Support/Waldo`. `WALDO_HOME` moves the folder.

| File | What it says |
|---|---|
| `STOP`, `PAUSE`, `BYPASS` | The switch is on while the file is there |
| `STEER` | Notes you typed for the AI, not read yet |
| `CORNER_ON`, `EDGE_OFF`, `TRACE_OFF` | Settings that are not as they started |
| `task.lock`, `task.json` | The one task that runs now, and its processes |
| `agent`, `providers.json` | The AI you picked, and the model for each |
| `keys.json` | API keys you added, if any |
| `policy.json` | Your own rules for the hard stops, if any |
| `audit.jsonl` | One line for each tool call and each answer |

Finished work is in `~/.waldo`: a folder for each session and run. `store.rs` lists what is inside. `WALDO_DATA` moves it.

## Add a tool

The tools are in `waldo-core`.

1. Describe it in `list` in `crates/waldo-core/src/tools.rs`.
2. Write it in `crates/waldo-core/src/exec.rs`, and add its name to `dispatch_primitive`. If it acts, call `ready` and then `pass_gate`, and hand the `Ticket` on.
3. To allow it inside `run`, add its name to the list of steps, in `tools.rs` and again in `run_chain`.
4. Name it in the prompts and in `tool_line`, in `crates/waldo-runtime/src/harness.rs`. If it acts, add it to `is_act` in `runtime_hooks.rs`, so a pause holds it.
5. Two tests list the tools by name, one in each `tools.rs`. CI counts ten of them in `.github/workflows/ci.yml`.

The Linux backend and the Android bridge need their own version. Without one, they answer that there is no such tool.

## Add a connector

**An AI that speaks ACP needs no code.** ACP is the Agent Client Protocol. Add the AI to `~/.waldo/harnesses.json`:

```json
[{ "id": "mine", "brand": "Mine", "bin": "my-agent", "args": ["acp"] }]
```

Then run `waldo discover --refresh` and `waldo use mine`. A program on your `PATH` whose name ends in `-acp` is found with no file at all.

**An AI with only a command line needs code,** in `crates/waldo-runtime/src`:

1. Add it to `Agent` in `harness.rs`, and fill in each `match` the compiler points at: its name, its command, and the API keys to drop.
2. In the same file, `prepare` readies its folder and settings, `command_with_thinking` builds the command for one run, and `Reader` turns its output into events.
3. In `discovery.rs`, add a probe that asks the command whether it is signed in. Waldo asks the command. He never reads the login itself.
4. `keys.rs` holds its models and thinking levels.

The tests in `harness.rs` show the pattern. They check the command line, and feed the reader lines the real program printed.

## Waldo's looks

The hand, the arm, and the camera are drawn by code that Waldo's website shares. It is built there, from `src/lib/waldo`, and written between the `waldo-motion` marks in `crates/waldo-runtime/swift/overlay.html` and `app/welcome.html`. The website is not in this repository. Change that block there, not here. A test checks that the block is in the page. The rest of both pages is edited here.
