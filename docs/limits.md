# Known limits

Do not use Waldo for work you cannot undo, for data you may not share, or on a Mac that may have malware.

## What gets past the hard stops

- **Words.** The rules read English labels. A button in another language, or a name such as Approve, does not ask.
- **Places.** Banks, chats, and password apps are a list. Yours may be missing.
- **No names.** Icons with no name pass, outside those places. So do apps that draw their own controls, such as games.
- **Some terminals.** A terminal inside another app asks only if it says what it is. Zed's does not.
- **Talking.** A fooled AI can type what it saw into a page, or put a short secret in a short web address.
- **Bypass.** `waldo bypass on` stops all questions until `waldo bypass off`.

When the AI asks first, the panel shows its own sentence. It is a claim.

`waldo policy` prints the rules. To change a list, copy it into `policy.json`, in `~/Library/Application Support/Waldo`, and edit it. Lists you leave out keep their defaults.

## The AI's own tools

**Antigravity can read your files and run commands of its own during a Waldo task.** Waldo tells it not to, and cannot stop it. Claude Code's own tools are off.

Another app's agent keeps its shell. Waldo tells it to use the shell only when necessary, and to follow the permission mode of its session. That is an instruction, not a lock.

The hard stops cover neither.

## Malware

A program that already runs as you can turn on bypass, change the rules, read the records, or use Waldo's eyes and hands with no macOS prompt. Nothing here stops that.

## What is kept

- `~/.waldo` has each task as you typed it, its steps, and the answer.
- `audit.jsonl`, beside `policy.json`, has every tool call and the start of each reply, with text from your screen. Typed text is never logged, only its length.
- Waldo keeps screenshots only after `waldo traces on`. Your AI's own app may keep its own record. Antigravity keeps the screenshots it gets.

## An API key

A key is optional, and its company bills you. For Gemini keys, by his own count, Waldo stops at US$10 a month and asks at US$1 a job. `waldo budget` changes both. Other keys have no money limit here.

## In use

- He holds your mouse and keyboard while he acts. Esc pauses him, except in a password field, where macOS hides keys. `waldo stop` stops every session, until `waldo play`.
- He keeps the Mac unlocked during a task. A pause of ten minutes ends it.
- "Done" means that the AI stopped. Check the work.

## Never tested

- macOS older than 26.5.
- Intel Macs, and free or small AI plans.
- By an outside auditor. Before 1.0.0, an AI agent attacked the code.

Linux and Android are experiments with weaker checks.
