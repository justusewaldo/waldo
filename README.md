<img src="docs/media/waldo.gif" width="100%" alt="Animation, not a recording: Waldo's hand copies a total from a spreadsheet into an email, then a panel asks before it is sent.">

**Waldo lets the Claude Code or Antigravity you already have use the apps on your Mac.** He asks you before he pays, sends, uses a password, or deletes.

**Free for personal use. Business use is [US$99 a year](COMMERCIAL-LICENSE.md) for each machine, on trust, after a 30 day trial.** Source available, not open source.

## Install

[Download Waldo.dmg](https://github.com/justusewaldo/waldo/releases/latest/download/Waldo.dmg), signed and notarized. Drag him to Applications.

Or build it. Paste this into your coding agent:

> Install Waldo from https://github.com/justusewaldo/waldo and follow AGENTS.md.

Or yourself:

```sh
git clone https://github.com/justusewaldo/waldo
cd waldo
make app-install
```

Needs Apple silicon, macOS 14 or newer, and Claude Code or Antigravity, signed in. To build, also Rust and the Xcode command line tools. macOS asks you to allow Accessibility and Screen Recording.

## Try

Press control-option-W and type:

1. Open Calculator and work out 123 times 45.
2. List my open apps in a new TextEdit document. Do not save it.
3. In Calculator, type 12, then press the Delete button. *He should stop and ask. Press Deny.*

## Hack it

[Add your own AI or tool](docs/connectors.md).

## Before you trust it

- The hard stops are a list of rules, and [they miss things](docs/limits.md).
- Your AI sees your screen. Waldo sends us [nothing](docs/privacy.md).
- Anthropic has not settled whether apps like this may run on a Claude plan. [Your account could be affected](docs/logins-and-terms.md).
- Got past a hard stop? [Report it in private](SECURITY.md).

[Which license you need](docs/licensing.md). Not affiliated with Anthropic or Google.
