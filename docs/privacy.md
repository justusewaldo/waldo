# Privacy

Waldo sends us nothing. He has no telemetry, no analytics, and no crash reporting.

## Your history

Your history stays on this Mac, in `~/.waldo/history`. One file holds one conversation. Only your user can open it.

- **In it:** what you asked, your steering notes, Waldo's answers, how it ended, when, which AI, and the kind of each step with its app, such as "clicked in Notes".
- **Not in it:** the text he types into apps, labels, web addresses, window titles, screenshots, or token counts.

What you type into a task is kept as you typed it. A password written there stays until you clear it.

It stays for 30 days. To change that, use Settings, History in Waldo's menu, or `waldo history keep off`, `7`, `30`, or `forever`. `waldo history clear` deletes all of it.

## What else stays

In `~/Library/Application Support/Waldo`:

- Switches, such as `STOP` and `BYPASS`. Each is an empty file.
- `agent`, `providers.json`, `budget.json`, `policy.json`, and `history_keep`: your settings.
- `keys.json`: API keys you saved.
- `discovery.json`: which AIs are here, and their models.
- `gate.lock`, `gate.pending`, and other lock files: empty, or a time. They stop two questions at once.
- Helpers, only when Waldo built them himself.
- `run`: files of a running task. They go when it ends. After a crash, they go at the next start.

In `~/.waldo`: workflows you saved, and `harnesses.json`.

Files you name yourself, such as a `--checkpoint` list, stay where you put them. So does a file an AI made in `run/work`. For Antigravity, Waldo adds a permission to `~/.gemini/antigravity-cli/settings.json`. `waldo connect` adds Waldo to the settings of the app you name. Both stay until you remove them.

## What goes over the network

- **Your AI's own app**, such as `claude` or `agy`, sends your task and what Waldo sees of your screen to its company, on your login.
- **With an API key you saved**, Waldo sends the same to that provider, and asks it for its list of models.
- Waldo starts `claude` and `agy` to ask whether you are signed in. He starts another AI when you pick it, list it, or run `waldo discover --refresh`. Each may use the network.

## What others keep

- **Claude Code**, when Waldo starts it, runs with `--no-session-persistence`, so it saves no transcript. It logs which of Waldo's tools it called, in `~/Library/Caches/claude-cli-nodejs`.
- **Your own Claude Code, Cursor, or another app** that you gave Waldo to keeps its own record. It can hold your task, screen text, and screenshots.
- **Antigravity** has no such option. It keeps conversations and screenshots in `~/.gemini/antigravity-cli`. `agy conversations clean` removes them.
- **OpenCode** and others may keep their own.
- **macOS** may keep crash reports, its own log, and the permissions you gave.

## Older versions

They kept more. `waldo forget` lists it, and deletes it after you say yes.
