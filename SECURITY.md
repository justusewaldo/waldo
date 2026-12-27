# Security

Please try to break the hard stops, on your own Mac and your own accounts.

**Report in private:** [open a report](https://github.com/justusewaldo/waldo/security/advisories/new), or write to info@justusewaldo.com. Say what you ran, on which macOS, and what happened.

A hole is any of these:

- Waldo pays, sends, uses a password, or deletes without asking, where a rule should have caught it.
- The panel takes a yes that was not a click from your own mouse or trackpad.
- The AI turns on bypass, or changes the rules, with Waldo's own tools.
- A tool acts after Stop.
- Text that Waldo types into an app lands in his history.
- Another user, a sandboxed app, or a web page reaches Waldo.

These are [known limits](docs/limits.md), and not holes: malware that runs as you, an agent's own shell, labels in other languages, and anything done with bypass on.

Start with `waldo policy`, which prints the rules, and `crates/waldo-core/src/rules.rs`, which holds them.

We promise no bounty and no reply time. We credit you in the advisory, unless you ask us not to. Only the latest release gets fixes.
