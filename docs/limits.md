# Known limits

Do not use Waldo for work you cannot undo, for data you may not share, or on a Mac that may have malware.

## What gets past the hard stops

- **Words.** The rules read English labels. A button in another language, or one with a harmless name that pays, does not ask.
- **Places.** Banks, chats, and password apps are a list. Yours may be missing.
- **Icons with no name,** outside those places.
- **Apps that draw their own controls,** such as games. Waldo has only the picture there.
- **A page that moves** between look and click. <!-- check: KF hole 10 -->
- **Talking and reading.** A fooled AI can type what it saw into another page.
- **The AI's own sentence.** When the AI asks first, the panel shows its words. They are a claim. <!-- check: KF hole 9 -->
- **Bypass.** `waldo bypass on` stops all questions until `waldo bypass off`.

`waldo policy` prints the rules. To change a list, copy it from there into `policy.json`, in `~/Library/Application Support/Waldo`, and edit it. Lists you leave out keep their defaults.

## An agent's own shell

A task you type into Waldo uses his tools only. Claude Code's own tools are off. Antigravity keeps its own, and is only told not to use them.

Another app's agent keeps its shell. Waldo tells it to use the shell only when necessary, and to follow the permission mode of its session. That is an instruction, not a lock. The hard stops do not cover that shell. <!-- check: KF shell rule -->

## Malware

A program that already runs as you can turn on bypass, change the rules, read the records, or use Waldo's eyes and hands with no macOS prompt. Nothing here stops that. <!-- check: KF hole 5 -->

## What stays on your Mac

- `~/.waldo` has each task, its steps, and the answer.
- `audit.jsonl`, beside `policy.json`, has every tool call and the start of each reply, which can hold text from your screen. Typed text is counted, not kept.
- Screenshots are kept only after `waldo traces on`.

## In use

- While Waldo acts, he holds your mouse and keyboard. Esc pauses him and gives them back. `waldo stop` stops every session, until `waldo play`.
- In a password field macOS hides keys, so esc does not reach him. Use the menu or `waldo stop`.
- He keeps the display on, so the Mac stays unlocked during a task.
- "Done" means that the AI stopped. Check the work.
- A pause of ten minutes ends the task.
- No answer to a hard stop in two minutes is a no.

## Never tested

- macOS older than 26.5, though the build targets 14.
- Intel Macs.
- Free and small AI plans.
- By an outside auditor. Before 1.0.0, an AI agent attacked the code.

There is no signed download. Linux and Android are experiments, and the Android app is not here.
