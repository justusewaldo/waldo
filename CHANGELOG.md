# Changelog

## 1.0.1, 2026-12-28

- ChatGPT: Waldo now asks Codex which models your plan has, so GPT-6.3 Astra and every other current model shows up, with or without `codex-acp`. New ones appear without a new Waldo. `--model astra` picks the newest Astra.
- ChatGPT: Low and Extra thinking now reach Codex. Before, Low was left out, and Extra ran as High.
- A model that Codex does not have, saved from the old list, gives way to Codex's default.

## 1.0.0, 2026-12-28

- Waldo.app: type a task and watch him work, on the Claude Code or Antigravity you have. Anyone can read all of the source.
- **The license changed**, from Apache 2.0 to [PolyForm Noncommercial 1.0.0](LICENSE). Personal use is free. Business use needs a [paid license](COMMERCIAL-LICENSE.md) for each machine. Payments are coming soon, and a version release will announce them. Waldo is now source available, not open source. 0.4.0 and older stay under Apache 2.0.
- One file adds an AI. An AI that speaks the Agent Client Protocol needs no code.
- **From 0.4.0:** the top-left corner no longer stops Waldo. Use esc, Stop, or `waldo stop`. `waldo corner on` brings it back.
- **From 0.4.0:** he shows on screen, and holds your mouse and keyboard while he acts. `WALDO_OVERLAY=off` stops both.
- **From 0.4.0:** an unknown name in `policy.json` now stops every act, and a list you leave out keeps its default. `waldo status` says what is wrong.
- New tools: `wait`, and `run` for up to 20 steps in one call.
- Pause, steer, history, workflows, and `waldo connect`.
- Hard stops: terminals ask and show the command, Waldo looks again before each click, and a yes counts for one app and one site. The AI cannot act on Waldo himself. Bypass mode turns the questions off. It starts off.
- No tracking, no logs, and no saved screenshots. A small history stays on your Mac for 30 days, and you can clear it or turn it off. See [privacy](docs/privacy.md). `waldo forget` removes what older versions kept.
- **From 0.4.0:** `waldo log` and `audit.jsonl` are gone.

## Before 1.0.0, under Apache 2.0

- [0.4.0](https://github.com/justusewaldo/waldo/releases/tag/v0.4.0): install from crates.io.
- 0.3.0: OS Control became Waldo.
- [0.2.0](https://github.com/Veso-AI-Open-Source/os-control/releases/tag/v0.2.0): acts check their result. Code that skips the gate does not compile.
- [0.1.0](https://github.com/Veso-AI-Open-Source/os-control/tree/v0.1.0): first public release, as OS Control.
