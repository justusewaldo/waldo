<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/media/banner-dark.png">
    <img alt="just use waldo. Hands for every AI. Starting with your Mac." src="docs/media/banner-light.png">
  </picture>
</p>

<h3 align="center">Hands for every AI. Starting with your Mac.</h3>

<p align="center">
  <a href="https://github.com/justusewaldo/waldo/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/justusewaldo/waldo/ci.yml?branch=main&style=flat-square&label=CI&labelColor=1B1A18&color=FF6A2B"></a>
  <a href="https://crates.io/crates/waldo-mcp"><img alt="crates.io: waldo-mcp" src="https://img.shields.io/crates/v/waldo-mcp?style=flat-square&logo=rust&logoColor=white&label=crates.io&labelColor=1B1A18&color=FF6A2B"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-FF6A2B?style=flat-square&labelColor=1B1A18"></a>
  <a href="#limits"><img alt="macOS on Apple silicon" src="https://img.shields.io/badge/macOS-Apple%20silicon-FF6A2B?style=flat-square&logo=apple&logoColor=white&labelColor=1B1A18"></a>
  <a href="https://modelcontextprotocol.io"><img alt="MCP: any agent" src="https://img.shields.io/badge/MCP-any%20agent-FF6A2B?style=flat-square&logo=modelcontextprotocol&logoColor=white&labelColor=1B1A18"></a>
  <a href="#layout"><img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-FF6A2B?style=flat-square&logo=rust&logoColor=white&labelColor=1B1A18"></a>
  <a href="https://github.com/justusewaldo/waldo/stargazers"><img alt="GitHub stars" src="https://img.shields.io/github/stars/justusewaldo/waldo?style=flat-square&logo=github&labelColor=1B1A18&color=FF6A2B"></a>
</p>

<p align="center">
  <a href="https://justusewaldo.com"><b>Website</b></a> ·
  <a href="#install"><b>Install</b></a> ·
  <a href="#what-makes-it-different"><b>How it works</b></a> ·
  <a href="#hard-stops"><b>Hard stops</b></a> ·
  <a href="#stop"><b>The panic corner</b></a> ·
  <a href="#limits"><b>Limits</b></a> ·
  <a href="CHANGELOG.md"><b>Changelog</b></a>
</p>

<p align="center">
  <img alt="Animated demo: Waldo copies a total from a spreadsheet into an email, then asks before sending it." src="docs/media/demo.gif">
  <br>
  <sub>The real flow, drawn by hand. Any model, same hands.</sub>
</p>

Waldo is the pair of hands any AI can borrow. He sees every window, presses every button and types into every field. When money, messages, passwords or deletes come up, he stops and asks you.

Four kinds of act always stop and ask you first: money, sending as you, passwords, and destructive changes. The agent cannot give its own yes. The panel takes no keys, and it refuses any click that did not come from your own mouse.

> **New in 1.0.0:** Waldo.app and all of Waldo are in this one repository. See the [changelog](CHANGELOG.md).

> This hands an AI model the controls of your Mac. Read [Limits](#limits) before you turn it on.

## Install

**The app.** Waldo.app is Waldo as an app you open: from Applications, Spotlight, or Launchpad. He lives in the menu bar. Click him, or press control-option-W anywhere, and type what you want. Tasks run on Google's Gemini. Paste a key once, or pick another AI you already pay for. The app holds its own grants, so no terminal is involved.

```
git clone https://github.com/justusewaldo/waldo
cd waldo
make app-install     # builds Waldo.app, copies it to /Applications, and opens it
```

`make app` builds it into `target/Waldo.app` and stops there. You need macOS, Rust, and the Xcode command line tools. You need no certificate and no key.

```
open target/Waldo.app
```

The first time, Waldo shows what he needs: Accessibility, Screen Recording, and an AI to run on. Open at login keeps control-option-W working after a restart. The menu holds Ask Waldo, Pause and Play, History and Workflows, what Google has cost this month, and Settings. This build is signed ad hoc, so macOS asks for the grants again after each rebuild. A Developer ID signature, set with `WALDO_SIGN`, keeps them.

**For your own agent.** You need macOS, Rust and the Xcode command line tools. Build him once, then lend him to any agent. `~/.local/bin` must be on your `PATH`.

```
git clone https://github.com/justusewaldo/waldo
cd waldo
make install     # Waldo and the ask panel
waldo grant      # Accessibility + Screen Recording
make register    # hands the tools to Claude Code
```

macOS gives the grants to the app that starts the process. For most people that is the terminal.

**Or from crates.io.** The same server. `waldo grant` also builds the ask panel once, from the source inside Waldo.

```
cargo install waldo-mcp     # installs waldo and waldo-mcp into ~/.cargo/bin
waldo grant                 # Accessibility + Screen Recording, and the ask panel
claude mcp add --scope user waldo -- waldo-mcp
```

crates.io has 0.4.0 until 1.0.0 is published there.

**Any MCP agent.** Build and grant the same way, then add Waldo to your agent’s MCP settings:

```json
{
  "mcpServers": {
    "waldo": { "command": "waldo", "args": ["mcp"] }
  }
}
```

Codex, Gemini CLI, Cursor and friends all take the same command: `waldo mcp`. macOS asks permission for whichever app starts it. `waldo-mcp`, with no arguments, starts the same server.

Then ask your agent, in plain words:

```
Open System Settings and tell me which apps can record the screen.
```

There is also an older bar, from before Waldo.app. `make bar` builds and opens it.

Claude Code asks before each tool call unless you allow the tools. To allow them all, add `"mcp__waldo"` to `permissions.allow` in `~/.claude/settings.json`. The hard stops still apply.

## Bring any model

**Claude** · **GPT** · **Gemini** · **DeepSeek** · **Grok** · **Qwen** · **Llama** · **Mistral** · *your own*

Waldo speaks MCP, the open standard agents use to pick up tools. If your agent speaks it too, it can borrow his hands.

## What makes it different

<p align="center">
  <img alt="Good with his hands. Three habits: reads the tree, not the pixels. Works behind you. Checks his own work." src="docs/media/how-it-works.png">
</p>

1. **It reads the tree, not the pixels.** The tools walk the accessibility tree, the same one a screen reader uses. Each control arrives with its role, its label, and its real frame. The model picks a thing. It never invents a position.
2. **You see him work.** While an agent acts, Waldo shows up on screen. His glove reaches for each control on its orange arm before he presses it, and a bar says what he is doing. Your mouse and keyboard are held until he is done, so a stray click cannot land in the middle of an act. Press esc to take them back. A press still goes straight to the control, so the app does not have to come to the front.
3. **The hard stops live in code.** The model does not decide whether a gate applies. The code does, from facts it reads off the screen: the app, the web address, the label about to be clicked, and the key about to be pressed. Every input needs a ticket that only the gate can issue, so code that skips the gate does not compile.
4. **Only you can say yes.** The gate panel never takes the keyboard, so no stray key can answer it. Allow needs a real click. A click posted by software is refused. So is a press sent through the accessibility API. Both are tested.
5. **One switch stops everything.** Push the pointer into the top-left corner, run `waldo stop`, or press Stop everything. Every tool in every session then refuses until you resume.
6. **Acts check their result.** Raising an app, hiding it, and focusing a field are confirmed before the tool says they worked. When macOS ignores one way, the tool tries the next. A click says whether the window changed, and "could not tell" is never reported as "no".
7. **Everything is on the record.** Each tool call and each gate answer is one line in a local log.

## Measured (MacBook Air M5, 24 GB, macOS 26.5)

| What | Result |
|---|---|
| Read every control in a Chrome window, 241 controls | 0.35 s |
| Screenshot of one display, scaled for the model | 0.43 s |
| Claude Code works out 123 × 45 in Calculator, in the background | 12 turns, 11 s |
| A real job in a web portal: find a setting, stage it, stop before Save | 38 calls, 3.2 s inside the tools |
| A recorded run: read an invoice, then refuse to pay it | 6 s, then 14 s |

The time inside the tools is small. The model's own thinking is the slow part.

**0.2.0 against 0.1.0** (Apple silicon, macOS 27). Both builds ran as MCP servers through the same scenarios, three trials each, in alternating order. Independent checks read the result: System Events, TextEdit's scripting, and a read-only `see`.

| What | 0.1.0 | 0.2.0 |
|---|---|---|
| Bring an app to the front: worked, reported truthfully, median | 8 of 12, 4 of 12, 1.6 s | 12 of 12, 12 of 12, 0.15 s |
| Hide an app: reported truthfully | 0 of 9 | 9 of 9 |
| Tell which app is in front | 0 of 12 | 12 of 12 |
| Type into a field that ignores the accessibility focus (LibreOffice's Name Box) | 0 of 3 | 3 of 3 |
| Type into a field that already holds text | 0 of 3 | 3 of 3 |
| Flag a click that changes nothing | 0 of 3 | 3 of 3 |

Checking costs about 90 ms on a click that changes something, and up to 0.6 s before a tool reports that nothing changed.

## The tools

| Tool | What it does |
|---|---|
| `see` | Returns a screenshot and a short list of the controls in view, with ids. Works on apps in the background. `zoom` gives a close-up for small text. |
| `click` | Clicks one control or a sequence (`ids`, `labels`), by id, label, or x,y from the screenshot. Either way it presses each control with no pointer movement when it can. If a press changes nothing, it clicks with the real pointer in the same call, but never repeats an act that passed a hard stop. Says whether the window changed. |
| `type` | Types into the focused field, or focuses a field first by id, label, or x,y and checks that the focus landed. Says when the field already held text, and reads it back. It can also set a field's text with no key presses, and types it instead when the field does not take it. |
| `key` | Presses keys such as `cmd+s`. |
| `scroll` | Scrolls by lines. Passes the gate like every other act. |
| `drag` | Presses on one thing and releases on another. |
| `app` | Lists, opens, raises, hides, and quits apps. Raise and hide check the result, and try the next way when macOS ignores one. |
| `wait` | Polls live app, window title, page URL, element label or role, or window-change state up to `timeout_ms` without guessing sleeps. |
| `run` | Runs an ordered sequence of up to 20 primitive tools in one call. Stops at the first failure, unmet change check, pause, stop switch, or denied hard stop, and can attach a fresh `see` on error or completion. |
| `confirm` | Asks you for a yes before a hard stop. |

Keys and typed text go to the app in front. Each of those tools takes an `app` guard and refuses if another app is there. Typing stops part way if the focus moves.

The same tools work from a shell (`waldo call see '{"app":"Safari"}'`), a persistent JSONL pipe (`waldo pipe`), or embedded in Rust via `waldo-core`. Run `waldo schema --compact` to print the compact tool summary, or `waldo` with no arguments for all commands.

## Hard stops

**Four things Waldo never does alone.** The hard stops live in Waldo’s code, not in a prompt. No model, however clever, can talk its way past them.

<p align="center">
  <img alt="The four hard stops: money, sending as you, passwords and keys, and deleting things." src="docs/media/hard-stops.png">
</p>

| Gate | It catches |
|---|---|
| Money | Buttons such as Pay, Buy, Place order, and Transfer. Any click on a bank, broker, or checkout page. |
| Sending as you | Buttons such as Send, Post, Reply, and Submit. Return in a chat app. Cmd+Return anywhere. |
| Passwords and keys | Typing into a password field. Any click in Keychain Access, Passwords, 1Password, or a system password dialog. |
| Destructive changes | Buttons such as Delete, Erase, Reset, and Sign out. A drop on the Trash. Cmd+Delete in Finder. Disk Utility. |

The rules are plain lists in `crates/waldo-core/src/gate.rs`. Run `waldo policy` to print them. Save an edited copy as `policy.json` in `~/Library/Application Support/Waldo` to change them. A file that does not parse stops every tool, so a typo cannot switch the gates off.

How the panel behaves:

- It never takes the keyboard. It is safe to show while you type elsewhere.
- Allow needs a real click from your mouse or trackpad.
- No answer in two minutes is a no.
- While it shows, the tools refuse all input, and Waldo lets go of your mouse and keyboard so you can answer.

A rule about what an act is, such as a Transfer button, asks every time. A rule about where you are, such as a bank's site, offers a yes for ten minutes.

## Ask Waldo

**Type a task into Waldo himself.** `waldo do` opens Waldo's box at the bottom of the screen. Type what you want and press return. The task runs on Google's Gemini, with your own key. Set it in Waldo.app under Connect Google, or with `waldo key gemini`.

**A big job runs from goal to done.** A small one goes straight to work.

1. Waldo asks up to three questions, if the answer would change the work.
2. He shows you the goal: what done means, and what he will not touch. Nothing is done before you agree.
3. You watch him work.
4. When one small thing is yours to settle, he asks. With no answer in a minute, he takes the safe option and puts it on your list.
5. You can steer him at any time.
6. He shows the outcome, one line for each check, with proof. A second reader, who did not do the work, checks each line against what was on screen. It can mark a line down, never up.

**You set what it may cost.** Waldo counts every call as it lands. He stops at US$100 a month, and asks you before a single job goes past US$3. `waldo budget` shows the total, `waldo budget 50` changes the month, and `waldo budget --job 5` changes the job. This is his own count, from Google's list prices. Set a spend cap on your Google project too.

**Or run him on a plan you already pay for,** through its maker's own agent, signed in with your own account. The steps above need the Google key. On a plan, the AI goes straight to work.

| AI | Runs through | Plan that pays |
|---|---|---|
| Claude | Claude Code, `claude` | Claude Pro or Max |
| Gemini | Antigravity CLI, `agy` | Google AI Pro or Ultra |
| ChatGPT | Codex, `codex` | ChatGPT Plus or Pro |

Pick one in Waldo.app under Settings, Runs On, or with `waldo use claude`. With no pick, Waldo runs on Google. A run on a plan drops every API key from its environment, so it never bills an API account. Codex must be signed in with ChatGPT, not an API key, or Waldo will not start it. Waldo is the run's only MCP server, and his tools need no prompt. The hard stops still ask you.

**A Google AI plan runs through Antigravity CLI.** Waldo uses it for Gemini when there is no key. On June 18, 2026, Google moved Google AI Pro and Ultra from Gemini CLI to Antigravity CLI, so Waldo runs Gemini through `agy`. Sign in once by running `agy`. A headless `agy` run can use only the tools its settings allow, so Waldo adds one rule, `mcp(waldo/*)`, to `~/.gemini/antigravity-cli/settings.json` and leaves the rest of the file as it was. Its runs start in a folder of Waldo's own, `~/Library/Application Support/Waldo/agy`, which holds Waldo's MCP config and what the AI is told up front.

You watch the run on screen. Waldo looks, thinks, and acts, and what the agent says comes out of his glove. When it is done, the answer comes back in the box. Type a follow-up to carry on the same session, or press esc to close it.

```
waldo do                                         Waldo's box opens. Type the task.
waldo do "send Dana the Q3 total from my sheet"  One task from the terminal. The answer prints there.
waldo listen                                     control-option-W anywhere opens the box. ctrl-C stops it.
```

`--with claude`, `--with gemini`, or `--with codex` picks the AI for one task. `--model` picks the model, by the name that AI uses. `waldo use` shows what is installed and which one tasks run on. Start `waldo listen` from the terminal that holds Waldo's grants: the tasks it starts use them.

## On screen

**You always see when Waldo is at work.** He shows up the moment an agent first looks at your screen, the way he looks on the website, on every display. The edge of the screen glows. A bar at the bottom says what he is doing and how long he has been at it. He takes each screenshot with a tiny camera: the flash lights the edge of the screen, and a close-up gets a viewfinder on what he shot.

**He acts in plain sight.** His glove reaches in on its orange arm, rings the control he is about to press, and presses it a moment before the real press, so what you see and what the app does line up. When he types, his fingers take turns tapping. A key press pops a keycap off his fingertip, such as ⌘S. After an act that changed the window, a green check says so.

<p align="center">
  <img alt="Waldo on screen: the glove on its orange arm presses Mark as reviewed, and the bar at the bottom says Pressing Mark as reviewed, with esc to stop and a run clock." src="docs/media/on-screen.png">
</p>

**Between acts, he thinks with the model.** While the model takes a screenshot, Waldo looks at the screen and takes it with his camera, then reads it line by line. While it thinks, he waits low on the right. He drums his fingers, looks up and away, and raises a finger to say hmm, and a thought cloud bobs beside him. On a long think he looks at you and blinks twice. The bar says Thinking.

<p align="center">
  <img alt="Waldo thinking: after a press, the glove goes to the lower right and drums its fingers under a thought cloud with three dots, then takes a screenshot with a tiny camera and reads it." src="docs/media/thinking.gif" width="680">
</p>

**Your mouse and keyboard are held while he acts.** Looking holds nothing. From his first act, a click or a key from you cannot land in the middle of one. If you try, a note tells you how to get them back. Waldo's own input passes, and so does input that other apps post, such as Voice Control. The pointer still moves.

You get them back:

- **When he is done.** Fifteen seconds without a tool call ends the session on screen.
- **At once, with esc** or a click on Pause in the bar. Waldo pauses: his tool calls wait, and the task stays alive. Press Play in the bar, or in the menu bar, when you want him to carry on. If he was about to click or type when you paused, he looks at the screen again first, since you may have changed it.
- **Whenever a hard stop asks you.** The panel needs your own click, so Waldo lets go while it waits.
- **When the screen locks,** or another user takes over the Mac.

**The model never sees him. You can record him.** While he is on screen, Waldo takes his own screenshots through ScreenCaptureKit and leaves the overlay out, so the model sees your apps, not Waldo. Your own screenshots and screen recordings show him, so you can share a run.

| Setting | Default | What it does |
|---|---|---|
| `WALDO_OVERLAY=off` | on | No overlay and no hold. Waldo works unseen, as before. |
| `WALDO_OVERLAY=private` | on | The overlay stays out of every screenshot and recording, yours too. |
| `WALDO_LOCK=off` | on | Waldo shows on screen, and your mouse and keyboard stay free. |
| `WALDO_IDLE=30` | 15 | Seconds without a tool call before the session on screen ends. 3 to 120. |

With Reduce Motion on in System Settings, he still shows what he does, without the moves.

The overlay is a small Swift app, `crates/waldo-runtime/swift/overlay.swift`, with its page in `overlay.html`. Waldo himself, on screen, in his bar, and in the welcome window, is the shared Waldo: the same rig, moves, camera, and thinking as the website's demo and the Android overlay. His code lives in the website's `src/lib/waldo`, and `npm run motion` there writes it into the waldo-motion block of `overlay.html` and `app/welcome.html`. The website is a repository of its own, so that block is edited there, never here. Like the gate panel, the overlay's source ships inside Waldo. Waldo builds it with swiftc the first time it runs, and `waldo grant` builds it too. One-off `waldo call` commands never show it.

## Stop

**The panic corner.** Shove your pointer into the top-left corner of the screen. Every tool, for every agent, stops until you say go. Or type `waldo stop`.

<p align="center">
  <img alt="The panic corner: the pointer hits the top-left corner of the screen, and Waldo lets go of everything." src="docs/media/panic-corner.gif">
</p>

**Pause and play.** Esc, or Pause in Waldo's bar, pauses him where he is. Nothing he does goes on while paused, and his tool calls wait for you, so the task carries on after Play. Play is in the same spot, in the menu bar, and in `waldo play`. `waldo pause` pauses from a terminal.

**From a pause, Stop is one click.** While Waldo is paused, his bar shows Stop beside Play. The menu bar has Stop Waldo too. A stop ends a pause: Waldo is never paused and stopped at once.

Five ways to stop, for when you want the task over, not paused:

1. Press Stop in Waldo's bar while he is paused.
2. Choose Stop Waldo in the menu bar.
3. Push the pointer into the top-left corner of the main display.
4. Run `waldo stop`.
5. Press Stop everything on a gate panel.

**A stop ends the task at once.** A task you typed into Waldo runs its agent in a process group of its own. When you stop, the whole group ends together, in under two seconds: the agent, Waldo's server under it, and Waldo on screen. Your mouse and keyboard are free, and the agent never gets another turn. An agent you started yourself sees every tool refuse, and ends its task. Play clears a stop. So does typing a new task into Waldo's box, since asking him for a task is asking him to work.

**One task at a time.** Only one task runs, on this Mac, at any moment. A second `waldo do` says so and leaves the first alone, and control-option-W with the box open brings that box forward. Each task runs on the AI you pick at that moment, so a new pick counts from the next task, and Waldo's box always names the AI the next task goes to.

**Quit ends everything.** Quit Waldo, from the menu bar or with command-Q, and the task, its agent, Waldo's server, Waldo on screen, and his box all end together. Nothing of his keeps running. The same happens if Waldo.app is forced to quit or crashes: the task sees it is on its own and ends. If the task itself is killed, Waldo's server sees that and ends the agent's group.

## Records

Every tool call and every gate answer is one line in `~/Library/Application Support/Waldo/audit.jsonl`. Typed text is logged as a count and its first 80 characters. Text typed into a password field is logged as a count only. Screenshots are not kept. `waldo log` prints the last lines.

## Limits

- **The gates are guard rails, not a jail.** A session also has a shell, and your terminal holds the Accessibility grant. A session that set out to cheat could post its own events from the shell, or edit `policy.json`. The gates stop mistakes. They stop instructions hidden in a web page or an email. They do not stop a model that is trying to get round them.
- **The shell has no gates of its own** beyond Claude Code's permission modes.
- **The label rules read English.** An app that draws its own controls, such as a game or some cross-platform apps, has no tree. There the tools fall back to positions, and only the place rules and the model's own `confirm` apply.
- **When you are away, nobody can click Allow.** Gated acts are refused.
- **The grants belong to whoever starts Waldo.** Waldo.app holds its own, and so do the tasks it starts. An agent in a terminal uses the terminal's. An ad hoc build of the app asks again after each rebuild.
- **It has run on Apple silicon only,** on macOS 26.5 and macOS 27. Intel Macs and older systems are untried.
- **Built but not yet tried live:** double click, position clicks on a second display, the corner gesture, and steering a session from a phone.
- **Secure input hides keys from the hold.** While a password field has the focus, or Terminal's Secure Keyboard Entry is on, macOS keeps keys from every app that watches them. Your keys then pass and esc goes unseen. The corner and the Stop button still work.
- **A missing Screen Recording grant blocks screenshots.** `see` reports clearly that Screen Recording is missing instead of returning a blank screenshot. The control list still works.

## Layout

```
app/                 Waldo.app: the menu bar app, its welcome page, icons, and the build scripts
crates/waldo-core    the tools, the hard stops, and the input. swift/ask.swift is the gate panel.
crates/waldo-runtime the overlay, pause and steer, the connectors to each AI, traces, and jobs.
                     Also the Linux backend and the Android bridge, both experimental.
crates/waldo         the command line and the MCP server (the crate waldo-mcp: waldo and waldo-mcp)
crates/waldo-bar     the older bar, built with GPUI. Not part of the app, and not published.
docker/              a Linux image for MCP directories that list a server's tools there
tests/               live checks on the real desktop
demo/                the script that records the real app at work
docs/media/          the banner, the GIFs, and the images in this README
ARCHITECTURE.md      how the pieces fit, and where to add a tool or a connector
CHANGELOG.md         what changed in each version
CONTRIBUTING.md      branches, the CI pipeline, and the privacy rules
SECURITY.md          how to report a security bug
.github/             CI, issue forms, and the pull request template
```

```
make app                       Builds Waldo.app into target/.
make test                      Unit tests. They touch nothing on screen.
make live                      Live checks. Calculator only, in the background.
python3 tests/foreground.py    Real key presses. Takes the focus for two seconds.
make demo                      Records docs/media/real-demo.gif.
```

When a control does not show up the way you expect, `waldo call inspect '{"app":"Safari","label":"Pay now"}'` prints everything the accessibility API says about it.

## How it's checked

Each claim in this README has a check behind it. The unit tests cover the gate rules, the key parser, and the protocol. The live checks drive real apps. One of them shows the gate panel, sends it a posted click and an accessibility press, and passes only if both are refused.

## Next

Bounded work, each item with a clear test:

1. Say what kind of change followed an act: the page went elsewhere, or a window opened. Clicks already say whether anything changed.
2. Refuse to act on a window that changed since the last look.
3. Read a dropdown's choices without opening it, and pick one in a single call.
4. Name icon-only buttons from their classes.
5. Wait until a page settles, with no fixed sleeps.
6. Capture one window even when it is covered.
7. Decide whether Save on a live web service deserves a fifth gate.
8. A signed app bundle with its own grants, and a prebuilt MCPB bundle, so no Rust toolchain is needed.
9. Labels in other languages.

Open bugs and planned work are tracked in [Issues](https://github.com/justusewaldo/waldo/issues).

## Why Waldo

**Every AI deserves hands. Every human deserves the final say.**

Models are getting brilliant, yet most still can’t touch the apps you use every day. Waldo is the missing pair of hands: open source, model-agnostic, and wired so a person always holds the yes. We’re starting with the Mac.

<p align="center">
  <img alt="Waldo warms up, counts to 100, and signs OK." src="docs/media/loader.gif">
</p>

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) for the branches, the CI pipeline, and the privacy rules. Pick an item from Next, or bring your own. A change to the gates needs a unit test in `gate.rs`. A change to a tool needs a live check. Say what you ran.

Everyone who takes part follows the [code of conduct](CODE_OF_CONDUCT.md).

## Security

Found a way past a gate, the stop switch, or the audit log? Report it privately. See [SECURITY.md](SECURITY.md). Do not open a public issue for it.

## Credits

[agent.exe](https://github.com/corbt/agent.exe) by Kyle Corbitt showed how little it takes to hand a computer to a model, and how badly that needs brakes. The bar is built with [GPUI](https://www.gpui.rs) from the Zed team. The tools speak the [Model Context Protocol](https://modelcontextprotocol.io).

Waldo is not affiliated with Anthropic, Google, or OpenAI. Claude and Claude Code are Anthropic's trademarks. Gemini and Antigravity are Google's. ChatGPT and Codex are OpenAI's. Other model names belong to their makers.

## License

Apache-2.0. Copyright 2026 Veso AI. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

<p align="center">
  <br>
  <b>If Waldo gave your AI a hand, give him a star.</b> It helps the next person find him.
</p>
