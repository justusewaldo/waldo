# Changelog

Notable changes to Waldo, newest first. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [SemVer](https://semver.org/).

## [Unreleased]

### Added

- **One Waldo, whoever drives.** When another AI app drives Waldo over MCP, you get the same Waldo as from his own box. He shows, the bar is up with Pause, Steer, and Stop, and your mouse and keyboard are held while he acts. The bar and the menu name the app that is driving. Only one task runs at a time, so a second driver is told Waldo is busy. A pause hands back to the driver's chat after twenty seconds, so its tool call never times out. The session lands in History. The thread stays with the driver.
- **Grants once.** Waldo.app now serves other AI apps. `waldo mcp` hands its session to the app, which runs the server under its own grants. With no app, it serves by itself as before. `waldo connect claude` and `waldo connect cursor` set Waldo up in those apps, and Settings has Connect an AI App.
- **Google by default.** Tasks run on Gemini 4 Neon with a Google key, and one file, `google.rs`, holds everything about it: the model, the request, the stream, the errors, and the price. Gemini Helium, Carbon, and Hydrogen are in the picker. The other AIs are still there, under Settings.
- **From goal to done.** A big job starts with up to three questions and a goal you agree to. Nothing is touched before that. Along the way Waldo asks when one small thing is yours to settle. He ends with an audit: each check, with proof. A second reader, who did not do the work, goes over it, and can only mark a line down. An audited job saved as a workflow runs again without the questions. This works on the Google key.
- **A budget.** Waldo counts what each Google call costs as it lands. He stops at US$100 a month, and asks before one job goes past US$3. `waldo budget` shows and sets both. The menu shows the month so far.
- **Pause and play.** Esc, or Pause in Waldo's bar, pauses him where he is, and hands you the mouse and keyboard. His tool calls wait for Play rather than fail, so the agent's task carries on after. An act that was about to happen when you paused is not done: the agent is told to look again first. Play is in the bar, in the menu bar, and in `waldo play`. `waldo pause` pauses from a terminal. The panic corner still stops everything, and Play clears that too.
- **One task at a time, and a clean end.** Only one task runs on this Mac at any moment, under a lock the kernel holds, so two can never start together. A second `waldo do` says so, and control-option-W with the box open brings that box forward. Each task runs on the AI picked at that moment, and Waldo's box names that AI live, so a new pick shows in an open box and counts from the next task. Stop ends a task at once: its agent runs in a process group of its own, and the whole group ends together, so the agent never gets another turn. While Waldo is paused, his bar shows Stop beside Play, and the menu bar has Stop Waldo. A stop ends a pause. Quitting Waldo.app ends the task, its agent, Waldo's server, Waldo on screen, and the box, all together, and so does the app crashing. The box is solid now, so the app behind it no longer shows through.
- **Your Gemini or ChatGPT plan, as well as Claude.** A task can run on Claude Code with a Claude plan, on Antigravity CLI with a Google AI plan such as Ultra, or on Codex with a ChatGPT plan. Pick one in Waldo.app under Runs On, in the welcome window, or with `waldo use`. `waldo do --with gemini` picks one for a single task. Every run drops the API keys for its AI, so none bills an API account, and Codex runs only when it is signed in with ChatGPT. Gemini runs through Antigravity CLI because Google moved personal plans there from Gemini CLI on June 18, 2026. Waldo allows his own tools in its settings with one rule, `mcp(waldo/*)`, and gives its runs a folder of his own. The box says which AI and which plan a task runs on.
- **Waldo.app.** Waldo as an app you open from Applications, Spotlight, or Launchpad. He lives in the menu bar: a click, control-option-W anywhere, or opening the app again brings up his box. A welcome window shows what he needs (Accessibility, Screen Recording, and an AI to run on) and lets him open at login. The menu holds Ask Waldo, Pause and Play, Runs On, Permissions, and the activity log. The app holds its own grants, and every task it starts uses them, with no terminal. `app/build.sh install` builds it, signs it, and puts it in Applications.
- **Ask Waldo.** `waldo do` opens Waldo's box on screen: type a task and press return. It runs on the AI plan you pay for, never an API key, and Waldo is the run's only MCP server. What the agent says comes out of his glove, and the answer comes back in the box, where a follow-up carries on the same session. `waldo do "task"` runs one task from the terminal. `waldo listen` opens the box with control-option-W from anywhere.
- **Waldo on screen.** He shows up the moment an agent first looks at your screen, drawn as on the website, on every display. The edge of the screen glows, and he takes each screenshot with a tiny camera, whose flash lights the edge. His glove reaches in on its orange arm, rings the control, and presses it a moment before the real press, so what you see and what the app does line up. A bar at the bottom says what he is doing, with a run clock. A green check marks an act that changed the window.
- **He thinks with the model.** Between tool calls, while the model thinks, Waldo waits in view. He drums his fingers, looks up and away, raises a finger to say hmm, and a thought cloud bobs beside him. While the model takes a screenshot he looks at the screen and takes it with his camera, then reads it line by line. On a long think he looks at you and blinks twice. The bar says Thinking.
- **Your mouse and keyboard are held while he acts.** Looking holds nothing. From his first act, clicks, keys, drags, and scrolls from your own devices wait until the session ends, fifteen seconds after the last tool call. Waldo's input passes, and so does input other apps post, such as Voice Control. The pointer still moves. Esc, or a click on Stop in the bar, hands everything back and stops Waldo, as the panic corner does. A hard stop lets go while it waits for your click. So does a locked screen.
- **The model never sees him, and you can record him.** While he shows, Waldo takes his own screenshots through ScreenCaptureKit and leaves the overlay out. Your own screenshots and recordings show him. If a capture through ScreenCaptureKit fails, the overlay hides for that one screenshot.
- **A camera for screenshots.** For each screenshot, Waldo holds up a tiny camera and pushes its shutter. The flash lights the edge of the screen, he winces at it, and the lens glints. A close-up of part of the screen gets a viewfinder on that part. It runs while the model thinks, so it never slows a screenshot down.
- **Typing and keys you can read.** When he types, his fingers take turns tapping, with a small mark off each tap. A key press is a jab of his pointing finger, and a keycap pops off his fingertip with the keys on it, such as ⌘S or ↩. Both land as fast as before.
- **Settings.** `WALDO_OVERLAY=off` turns the overlay and the hold off. `WALDO_OVERLAY=private` keeps the overlay out of every capture, yours too. `WALDO_LOCK=off` keeps the overlay and leaves your input free. `WALDO_IDLE` sets the quiet spell that ends a session, 3 to 120 seconds. Reduce Motion keeps everything still.
- **The overlay builds itself.** Its Swift source and page ship inside Waldo. The MCP server builds it with swiftc in the background the first time it runs, into a folder named for that source, so an upgrade builds a fresh one. `waldo grant` builds it too and clears out old ones. `waldo status` reports it. One-off `waldo call` commands never show it.

### Changed

- **One repository.** All of Waldo is here now, under Apache 2.0: the tools, the overlay, the connectors, the command line, and Waldo.app. `make app` builds the app with no certificate and no key. The overlay and the connectors live in the new crate `waldo-runtime`.
- **Every build has the hardened runtime,** so another program cannot load its own code into Waldo and use his grants.
- **`make install` no longer installs the bar.** It is older than Waldo.app. `make bar` builds and opens it.
- **MCP clients get the screen-only contract.** It tells the agent to use only Waldo's tools. Set `WALDO_CONTRACT=hybrid` for the one that also lets it use its shell. When Waldo.app is installed it serves the session with its own settings, so set `WALDO_MCP=direct` as well.
- **The top-left corner stop is off by default.** It ended tasks by accident. Turn it on in Settings, or with `waldo corner on`. The right edge stop stays on. Esc, Pause, and Stop work as before.
- **A run that did not finish says so.** A run on an API key that used up its turns used to say Done. Now it says it stopped, and that the job is not finished. An agreed job gets up to 400 turns.
- **A shorter menu.** What you set once and leave alone moved into Settings.
- **One Waldo on every screen.** Waldo on screen, in his bar, and in the welcome window now run the same code as the website's demo and the Android overlay. It lives in the website's `src/lib/waldo`, and `npm run motion` there writes it into `overlay.html` and `app/welcome.html`. A test checks the block is there. The bar's glove and the welcome window's glove are live: they wave with real fingers and blink.
- **The bar runs on your plan too.** Its runs drop `ANTHROPIC_API_KEY`, and it reads them with the same parser as `waldo do`, now in `waldo-runtime` as `harness`.

## [0.5.0] - 2026-12-10: standalone tools, chaining, and host hooks

### Added

- **`wait` tool.** Polls live app, window title, page URL, element label or role, or window-change state up to `timeout_ms` (default 3000 ms, maximum 15000 ms) without guessing sleeps or moving the pointer.
- **`run` tool.** Runs an ordered sequence of up to 20 primitive tools inside one call (30 s budget), stopping immediately on the first error, unmet `expect_change`, stop switch, or denied hard stop. Remaining steps are skipped, and `see_on_error` (default `elements`) or `see_on_end` can attach a fresh `see` in the same reply.
- **`click` batching and `type` coordinates.** `click` accepts `ids` and `labels` arrays to press multiple controls in order in one call. `type` accepts `x` and `y` image pixels so focus, `clear`, text, and `enter` collapse into one call.
- **`waldo_core::hooks::Hooks` and `tools::ContractMode`.** Embeds `waldo-core` inside richer hosts (overlays, pause and play, tracers, or custom capture) without forking the OS core. `ContractMode::Hybrid` keeps shell+GUI guidance as the default, while `ContractMode::ScreenOnly` supports GUI-only hosts.
- **`waldo pipe` and `waldo schema`.** `waldo pipe` exposes a persistent JSONL stdin/stdout pipe that keeps `Executor` element ids and woken browser state alive across calls without MCP framing. `waldo schema [--compact|--json] [--hybrid|--screen-only]` prints the tool schemas and contract for agent instruction files.
- **Configurable stop zones (`state::Zone`).** The top-left corner and outer right edge stop zones can now be toggled independently via `CORNER_OFF` and `EDGE_OFF`.
- **Exhaust learning and bypass permissions mode.** Learned control ranking, automatic `AXValue` promotion, chunked Unicode typing for long text, bypass mode (`waldo bypass`), and the outer right-edge stop zone.

### Changed

- **Point, then press.** A click at x,y presses the control under that point through accessibility when it can: buttons, links, menus, checkboxes, and tabs. The pointer stays put and the app can stay in the background. Text fields, steppers, rows, and cells still take a real click.
- **One call, not two.** When a press changes nothing, `click` clicks with the real pointer in the same call. It never does this after a hard stop, so an approved act is never done twice. When a field does not take a direct `set`, `type` types the text instead.
- **A lean `see`.** It lists up to 40 controls and text in view. `max` lists more, including what is scrolled away, and `filter` finds one thing.

### Fixed

- **`click` and `type` with `id` now enforce the `app` guard.** Passing `app` refuses if the cached element belongs to another app.
- **Destructive `"format"` rule no longer catches benign Format menu items.** Replaced bare `"format"` with `"format disk"`, `"format drive"`, `"format volume"`, `"format card"`, `"format partition"`, and `"reformat"` (Disk Utility remains gated app-wide).
- **`see` checks Screen Recording access explicitly.** Missing permission now returns a clear grant message instead of a silent blank screenshot.
- **Removed app-specific draft heuristic from `exec.rs`.**

### Measured

The same task in Safari, through Claude Code on a claude.ai subscription, one run each: read a receipt that exists only as pixels, pick the vendor from a menu, type the total, and press an icon-only button.

| | Before | After |
|---|---|---|
| With the element list | 12 calls, 126 s, 4,736 output tokens | 9 calls, 59 s, 1,902 output tokens |
| By pixels only | 0 of 4 clicks without the pointer | 3 of 4 clicks without the pointer |

## [0.4.0] - 2026-10-20: install from crates.io

### Added

- **`cargo install waldo-mcp`.** Waldo is on crates.io as `waldo-mcp` (the command line and the MCP server) and `waldo-core` (the tools). The Makefile install works as before, and it is still the one that builds the bar.
- **`waldo-mcp`, a second binary.** It starts the MCP server with no arguments, the same as `waldo mcp`. MCP registries and clients start servers by the package name, so `{"command": "waldo-mcp"}` is enough.
- **`waldo grant` builds the ask panel.** The panel's Swift source is now inside Waldo. When no panel sits next to the `waldo` binary, `waldo grant` builds one with swiftc into the Waldo folder (`~/Library/Application Support/Waldo/waldo-ask`), and the gates use it. Until a panel exists, a hard stop shows a plain system alert instead. `waldo status` says which panel is in use.
- **A Linux build for MCP directories.** Directories such as Glama start a server on Linux to list its tools. Waldo now builds there and lists the same tools, and every tool answers that Waldo runs on macOS only. `docker/Dockerfile` is the image, and CI checks it on every push. Nothing changes on a Mac.

### Changed

- **The gate panel's source moved** from `helpers/ask.swift` to `crates/waldo-core/swift/ask.swift`, so it ships with the crate.
- **`make install`** also puts `waldo-mcp` in `~/.local/bin`.

## [0.3.0] - 2026-10-20: OS Control is now Waldo

OS Control has a new name and a new home: Waldo, at [justusewaldo/waldo](https://github.com/justusewaldo/waldo). The tools, the gates, the stop switch, and the checks work as before. These are the changes you will notice.

### Changed

- **The command is `waldo`.** It was `osctl`. Every subcommand stays: `waldo mcp`, `waldo status`, `waldo grant`, `waldo stop`, `waldo resume`, `waldo call`, `waldo policy`, `waldo log`, and `waldo windows`.
- **The gate panel is `waldo-ask`.** It was `osctl-ask`. Its title says Waldo, and it reads "Waldo wants to do this on your Mac:".
- **The bar is `waldo-bar`.** It was `os-bar`.
- **The MCP server is `waldo`.** It was `os`. The tools appear as `mcp__waldo__*`. To allow them all, put `"mcp__waldo"` in `permissions.allow` in place of `"mcp__os"`.
- **Data lives in `~/Library/Application Support/Waldo`.** It was `~/Library/Application Support/OS Control`. That folder holds `policy.json`, the stop switch, and `audit.jsonl`. `WALDO_HOME` moves it. It was `OSCTL_HOME`.
- **The crates are `waldo`, `waldo-core`, and `waldo-bar`.** They were `osctl`, `os-core`, and `os-bar`.
- **Any MCP agent.** The install steps and the docs cover Codex, Gemini CLI, Cursor, and any other agent that speaks MCP, as well as Claude Code.

### Upgrade

Install Waldo from the new home, then point your agent at it:

```
git clone https://github.com/justusewaldo/waldo
cd waldo
make install
make register
```

Then clean up the old names:

1. Remove the old `os` server from your agent. In Claude Code: `claude mcp remove os --scope user`.
2. Delete `osctl`, `osctl-ask`, and `os-bar` from `~/.local/bin`.
3. To keep your edited policy and your log, move `~/Library/Application Support/OS Control` to `~/Library/Application Support/Waldo`.
4. Restart your agent sessions. A running session keeps the old binary until it restarts.

The versions below shipped as OS Control, from [Veso-AI-Open-Source/os-control](https://github.com/Veso-AI-Open-Source/os-control). Their entries keep the names of the time.

## [0.2.0] - 2026-10-20: the verified core

The app layer used to trust two kinds of unverified signal: the text output of `lsappinfo`, and success codes from calls that macOS can accept and then ignore. 0.2.0 moves that trust into types, so the compiler enforces it. It also makes each act that macOS can ignore check what it changed. The full story, with numbers, is in [WORKLOG.md](https://github.com/Veso-AI-Open-Source/os-control/blob/main/WORKLOG.md) (2026-10-16) and [#1](https://github.com/Veso-AI-Open-Source/os-control/pull/1).

### Added

- **Acts check their result.** A ladder tries each way to cause an effect and checks after each one. A way that returns OK but changes nothing does not count.
  - `app` activate: accessibility, then AppKit, then LaunchServices.
  - `app` hide: accessibility, then AppKit, then cmd+h.
  - `type` with a target: the accessibility focus, then a real click. No key is typed until the focus is confirmed.
- **`click` says whether anything changed:** "Verified: the window changed." or "No change was seen within half a second."
- **`type` reports text that was already in the field**, and reads the field back.
- **A gate `Ticket`.** Every mouse and keyboard event, and every press or edit through the accessibility API, needs one, and only the gate can make one. Code that skips the gate does not compile.
- **`Seen<T>`** (yes, no, unknown), so "could not tell" is never read as "no".
- **`clippy.toml`** bans `Command::new` outside six marked sites, each with its reason, so OS state cannot be read by parsing program output.
- **CI** on every pull request and every push to `main`: build every crate, test target and example; run the tests; run the lint; build the gate panel; and, on pull requests, check that no home paths or personal email addresses were added.
- **`CONTRIBUTING.md`** and a pull request template: `ui/`, `core/`, `docs/` and `ci/` branches, a draft pull request early, CI, then a rebase merge.

### Changed

- App identity comes from the kernel's process list (`proc_listallpids`) resolved through `NSRunningApplication`, with on-screen window owners as a second witness.
- The front app comes from the accessibility API's focused app, then the app NSWorkspace marks active.
- `scroll` passes the gate like every other act.
- When the app list cannot be read, the error says so ("could not list the running apps"). It no longer says that no app matches.

### Fixed

- An app opened through the Gatekeeper "Open" prompt could not be found, because `lsappinfo` printed its pid only inside `token=[…]`.
- `app activate` timed out when macOS ignored the accessibility "frontmost" flag. Before: it worked 8 times in 12, the report was true 4 times in 12, and the median was 1.6 s. Now it works 12 times in 12, every report is true, and the median is 0.15 s.
- `app hide` reported "could not hide" after hiding the app. Now 9 of 9 reports are truthful, up from 0.
- The front app could not be told on macOS 27. Now 12 of 12, up from 0.
- `type` with a target typed into the wrong field when an app ignored the accessibility focus, as LibreOffice's Name Box does. Now 3 of 3, up from 0.
- `type` into a field that already held text: 3 of 3 now pass, up from 0.

### Removed

- The `lsappinfo` text parser.

### For contributors

- `AppInfo` can only be made inside `apps.rs`. Use `apps::resolve`, `apps::find` or `apps::front`.
- Input functions, `Element::{perform, set_flag, set_text}`, and the raise, hide and quit functions in `apps` take a `&Ticket`. Only `gate::admit` makes one. Inside the executor, `pass_gate` calls it for every act.
- To make an act check its result, give `verify::ladder` the ways to cause the effect and a check that returns `Seen<()>`.
- `apps::find` returns `Result<Vec<AppInfo>, String>`.

### Known issues

- [#4](https://github.com/Veso-AI-Open-Source/os-control/issues/4) `click` with an id ignores the `app` argument.
- [#5](https://github.com/Veso-AI-Open-Source/os-control/issues/5) The gate fires on body text that contains a gated word.
- [#6](https://github.com/Veso-AI-Open-Source/os-control/issues/6) The destructive rule `format` catches app menus.
- [#7](https://github.com/Veso-AI-Open-Source/os-control/issues/7) System permission prompts, such as Gatekeeper's Open and a privacy Allow, are not gated yet.
- [#8](https://github.com/Veso-AI-Open-Source/os-control/issues/8) `see` returns a black screenshot without saying that Screen Recording is missing.
- [#9](https://github.com/Veso-AI-Open-Source/os-control/issues/9) The app list needs a soak test in a long-lived server.

### Upgrade

```
git pull && make install
```

Then restart your Claude Code sessions. A running session keeps the old binary until it restarts.

## [0.1.0] - 2026-10-12: first public release

- `osctl`: an MCP server and command line with 8 tools (`see`, `click`, `type`, `key`, `scroll`, `drag`, `app`, `confirm`) that read the accessibility tree and act on controls in the background.
- `osctl-ask`: the gate panel. It never takes the keyboard, and it accepts only a real click.
- `os-bar`: a small native window that runs Claude Code tasks.
- Four hard stops: money, sending as you, passwords and keys, and destructive changes. A stop switch, and a local audit log.

[Unreleased]: https://github.com/justusewaldo/waldo/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/justusewaldo/waldo/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/justusewaldo/waldo/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/justusewaldo/waldo/releases/tag/v0.3.0
[0.2.0]: https://github.com/Veso-AI-Open-Source/os-control/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Veso-AI-Open-Source/os-control/tree/v0.1.0
