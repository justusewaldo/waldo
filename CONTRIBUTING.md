# Contributing

This is a small project. Replies may be slow, and there is no one to one help with setup. Open an issue before a big change.

1. Build and test with the commands in [AGENTS.md](AGENTS.md#contribute). `make test` touches nothing on screen.
2. Make the change. [ARCHITECTURE.md](ARCHITECTURE.md) shows where things are. [docs/connectors.md](docs/connectors.md) adds an AI or a tool.
3. Open a pull request. Say what you ran, and what you did not test.

What a change needs:

- **A hard stop:** a test in `rules.rs` for what must ask, and one for what must not.
- **A tool or a hard stop:** `make live` on your Mac. CI cannot run it.
- **Anything people see:** a screenshot, with made-up data.
- **Anything people notice:** a line in `CHANGELOG.md`.

Rules:

- No personal data in code, tests, pictures, or commit messages: no home paths, emails, names, or keys. Commit with your GitHub `noreply` address. CI looks for keys.
- Never read, store, or pass a login token.
- One idea per commit. People can be co-authors. AI tools do not sign: `scripts/check-commits.sh origin/main..HEAD`.

Way past a hard stop? [SECURITY.md](SECURITY.md), not an issue. Everyone follows the [code of conduct](CODE_OF_CONDUCT.md).
