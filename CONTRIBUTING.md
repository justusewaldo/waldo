# Contributing

Replies may be slow. Open an issue before a big change.

1. Build and test with [AGENTS.md](AGENTS.md#contribute). `make test` touches nothing on screen.
2. Make the change. See [ARCHITECTURE.md](ARCHITECTURE.md) and [docs/connectors.md](docs/connectors.md).
3. Open a pull request. Say what you ran and what you did not.

What a change needs:

- **A hard stop:** a test in `rules.rs` for what must ask, and one for what must not.
- **A tool or a hard stop:** `make live` on your Mac.
- **Anything people see:** a screenshot with made-up data.
- **Anything people notice:** a line in `CHANGELOG.md`.

Rules:

- No personal data in code, tests, pictures, or commits. Use a `noreply` address.
- Never read, store, or pass a login token.
- One idea per commit. AI tools do not sign: `scripts/check-commits.sh origin/main..HEAD`.

## Your work stays yours

<!-- FOR A LAWYER: these terms for contributors. -->

You keep the copyright in what you send. You license it to us and to everyone under [Apache 2.0](licenses/Apache-2.0.txt), so we may also sell it as part of Waldo. If your employer owns your work, get their yes first.

Way past a hard stop? [SECURITY.md](SECURITY.md), not an issue. Be kind: [code of conduct](CODE_OF_CONDUCT.md).
