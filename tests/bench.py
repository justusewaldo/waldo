#!/usr/bin/env python3
"""Head-to-head performance harness for Claude vs Gemini in Waldo.

Runs an identical desktop task in the background (with WALDO_OVERLAY=off,
WALDO_LOCK=off, and an isolated WALDO_HOME) across any combination of
providers, models, and reasoning effort levels. It parses the live stream
events and WALDO_HOME/audit.jsonl to measure:
  - Total wall-clock time (s)
  - Time to first Waldo tool call (s)
  - Assistant turns vs Waldo tool calls (action batching ratio)
  - Plumbing overhead calls (e.g. Antigravity CLI read_file on schemas/images)
  - Tool execution time vs model reasoning/network latency
  - Task accuracy (verifies Calculator's display state after the run)

Examples:
  python3 tests/bench.py
  python3 tests/bench.py --runs claude:sonnet:low gemini:gemini-4-argon-low:low gemini:gemini-3.8-flash-low:low
  python3 tests/bench.py --scenario calc-chain --runs claude:haiku:off gemini:gemini-4-argon-low:low
  python3 tests/bench.py --task "List the running apps and tell me how many there are."
"""
import argparse
from datetime import datetime
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_WALDO = os.path.join(ROOT, "target", "debug", "waldo")
if not os.path.exists(DEFAULT_WALDO):
    DEFAULT_WALDO = os.path.expanduser("~/.local/bin/waldo")


SCENARIOS = {
    "calc-multi": {
        "description": "Multi-phase 22-call stateful workflow with 3 visual checkpoints (37 -> 1000 -> 1500)",
        "init_buttons": ["3", "7"],
        "task": (
            "Calculator is open in the background (do not bring it to the front) and already holds a starting number N. "
            "Complete all three phases in the background using screenshot: false on see:\n"
            "Phase 1: Call see on Calculator (screenshot: false) to read the current starting number N on the display, and call app with action list to check running apps.\n"
            "Phase 2: Without clearing N, multiply it by 19, add 297, and press Equals (press Multiply, 1, 9, Add, 2, 9, 7, Equals). Then call see (screenshot: false) to read the intermediate result M.\n"
            "Phase 3: Without clearing M, divide it by 8, multiply by 13, subtract 125, and press Equals (press Divide, 8, Multiply, 1, 3, Subtract, 1, 2, 5, Equals). Then call see (screenshot: false) to read the final result F.\n"
            "Batch the button clicks within each phase into a single turn. End by replying with N, M, and F."
        ),
        "expected_display": "1500",
        "expected_tokens": ["37", "1000", "1500"],
    },
    "calc-chain": {
        "description": "Background multi-step Calculator chain: (17 * 23) + 9 = 400",
        "init_buttons": [],
        "task": (
            "Calculator is already open and cleared to 0 in the background (do not bring it to the front). "
            "Compute 17 * 23 + 9 by pressing its buttons (1, 7, Multiply, 2, 3, Add, 9, Equals), "
            "verify the result with screenshot: false, and reply with only the final number."
        ),
        "expected_display": "400",
        "expected_tokens": ["400"],
    },
    "calc-short": {
        "description": "Short background Calculator check: 6 * 7 = 42",
        "init_buttons": [],
        "task": (
            "Calculator is already open and cleared to 0 in the background (do not bring it to the front). "
            "Press 6, Multiply, 7, Equals, check the display with screenshot: false, "
            "and reply with only the number."
        ),
        "expected_display": "42",
        "expected_tokens": ["42"],
    },
    "apps": {
        "description": "Fast single-tool check: list running apps",
        "init_buttons": [],
        "task": "Use the waldo app tool with action list and reply with whether Calculator is running.",
        "expected_display": None,
        "expected_tokens": ["calculator"],
    },
}

DEFAULT_RUNS = [
    "claude:claude-opus-5-5:low",
    "claude:claude-opus-5-5:high",
    "gemini:gemini-4-argon-low:low",
    "gemini:gemini-3.8-flash-low:low",
]


def call_waldo(waldo_bin, env, tool, **kwargs):
    r = subprocess.run(
        [waldo_bin, "call", tool, json.dumps(kwargs)],
        env=env,
        capture_output=True,
        text=True,
    )
    return r.stdout.strip(), r.returncode != 0


def calc_display(waldo_bin, env):
    text, _ = call_waldo(waldo_bin, env, "see", app="Calculator", screenshot=False)
    lines = [l for l in text.splitlines() if " text " in l]
    return lines[-1].split('"')[1].replace(",", "") if lines else ""


def prepare_calculator(waldo_bin, env, init_buttons=None):
    call_waldo(waldo_bin, env, "app", action="open", name="Calculator", background=True)
    for _ in range(2):
        if calc_display(waldo_bin, env) == "0":
            break
        call_waldo(waldo_bin, env, "click", label="Clear", role="button", app="Calculator")
    for btn in init_buttons or []:
        call_waldo(waldo_bin, env, "click", label=btn, role="button", app="Calculator")
    audit_path = os.path.join(env.get("WALDO_HOME", ""), "audit.jsonl")
    if os.path.exists(audit_path):
        os.remove(audit_path)


def find_cli(agent):
    home = os.path.expanduser("~")
    cmd = "claude" if agent == "claude" else "agy"
    candidates = [
        os.path.join(home, ".local", "bin", cmd),
        os.path.join(home, ".claude", "local", cmd),
        f"/opt/homebrew/bin/{cmd}",
        f"/usr/local/bin/{cmd}",
    ]
    for c in candidates:
        if os.path.isfile(c):
            return c
    return shutil.which(cmd)


def run_single(waldo_bin, spec, task_text, expected_display, expected_tokens, init_buttons, timeout_s):
    parts = spec.split(":")
    agent = parts[0].strip().lower()
    model = parts[1].strip() if len(parts) > 1 and parts[1].strip() else None
    effort = parts[2].strip().lower() if len(parts) > 2 and parts[2].strip() else "low"

    raw_gemini_key = os.environ.get("GEMINI_API_KEY") or os.environ.get("WALDO_BENCH_GEMINI_KEY")
    home_dir = tempfile.mkdtemp(prefix=f"waldo-bench-{agent}-")
    env = dict(
        os.environ,
        WALDO_HOME=home_dir,
        WALDO_OVERLAY="off",
        WALDO_LOCK="off",
        WALDO_BYPASS="1",
        WALDO_GATE_TIMEOUT="5",
    )
    for k in [
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "GOOGLE_CLOUD_PROJECT",
        "AGY_ADC_AUTH",
    ]:
        env.pop(k, None)

    if expected_display is not None:
        prepare_calculator(waldo_bin, env, init_buttons)

    if agent == "gemini-api":
        if not raw_gemini_key:
            shutil.rmtree(home_dir, ignore_errors=True)
            return {"spec": spec, "ok": False, "error": "GEMINI_API_KEY not set for gemini-api"}
        env["GEMINI_API_KEY"] = raw_gemini_key
        cmd = [
            waldo_bin,
            "do",
            "--with",
            "gemini",
            "--model",
            model or "gemini-4-argon",
            "--thinking",
            effort or "low",
            "--bypass",
            task_text,
        ]
        cwd = os.path.expanduser("~")
    else:
        cli_bin = find_cli(agent)
        if not cli_bin:
            shutil.rmtree(home_dir, ignore_errors=True)
            return {
                "spec": spec,
                "ok": False,
                "error": f"CLI for {agent} not found",
            }

        # Build the exact command that waldo's harness runs so we can inspect raw stream-json
        if agent == "claude":
            mcp_cfg = json.dumps(
                {
                    "mcpServers": {
                        "waldo": {
                            "command": waldo_bin,
                            "args": ["mcp"],
                            "env": {
                                "WALDO_HOME": home_dir,
                                "WALDO_OVERLAY": "off",
                                "WALDO_LOCK": "off",
                                "WALDO_BYPASS": "1",
                            },
                        }
                    }
                }
            )
            prompt = (
                "You were started from Waldo on the user's Mac. The user typed this task into Waldo "
                "and watches Waldo do it on screen. Strictly use only Waldo's MCP tools (see, click, type, key, scroll, drag, app, "
                "and confirm) for every step. Never run shell or terminal commands (such as run_command, Bash, or osascript), never "
                "search or read local files to find apps or user data, and never open a browser of your own. To see what apps are "
                "running or to open an app, use the waldo app tool and the waldo see tool. Batch chained sequences of actions in a "
                "single turn (for example, multiple clicks, or click then type then key, or type with id/label/x,y and enter: true) "
                "instead of calling see after every single action. Short plain sentences you write appear next to Waldo, so do not "
                "use Markdown. Only write a short status sentence when starting a major phase, not before every single click. End "
                "with a few plain sentences: what you did and what you saw, not how you did it."
            )
            cmd = [
                cli_bin,
                "-p",
                task_text,
                "--output-format",
                "stream-json",
                "--verbose",
                "--mcp-config",
                mcp_cfg,
                "--strict-mcp-config",
                "--allowedTools",
                "mcp__waldo",
                "--disallowedTools",
                "Bash",
                "--append-system-prompt",
                prompt,
            ]
            if model:
                cmd.extend(["--model", model])
            if effort and effort != "off":
                cmd.extend(["--effort", effort])
            cwd = os.path.expanduser("~")
        elif agent == "gemini":
            agy_dir = os.path.join(home_dir, "agy")
            agents_sub = os.path.join(agy_dir, ".agents")
            os.makedirs(agents_sub, exist_ok=True)
            with open(os.path.join(agents_sub, "mcp_config.json"), "w") as f:
                json.dump(
                    {
                        "mcpServers": {
                            "waldo": {
                                "command": waldo_bin,
                                "args": ["mcp"],
                                "timeoutSeconds": 900,
                            }
                        }
                    },
                    f,
                    indent=2,
                )
            with open(os.path.join(agy_dir, "AGENTS.md"), "w") as f:
                f.write(build_agy_instructions())
            cli_effort = "low" if effort in ("off", "low") else effort
            cmd = [
                cli_bin,
                "-p",
                task_text,
                "--output-format",
                "stream-json",
                "--disable-slash-commands",
                "--effort",
                cli_effort,
                "--model",
                model or "gemini-4-argon-low",
            ]
            cwd = agy_dir
        else:
            shutil.rmtree(home_dir, ignore_errors=True)
            return {"spec": spec, "ok": False, "error": f"Unsupported agent {agent}"}

    t0 = time.monotonic()
    recorded_at = datetime.now().astimezone().isoformat(timespec="seconds")
    first_waldo_t = None
    turns = 0
    claude_turn_ids = set()
    waldo_calls = 0
    plumbing_calls = 0
    tool_sequence = []
    answer = ""

    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )

    try:
        for line in proc.stdout:
            now = time.monotonic() - t0
            raw_line = line.rstrip("\n")
            line = raw_line.strip()
            if not line:
                continue
            if agent == "gemini-api":
                if (
                    not raw_line.startswith("  · ")
                    and not raw_line.startswith("  ! ")
                    and not line.startswith("Done in ")
                    and not line.startswith("Waldo runs this on ")
                    and not line.startswith("> ")
                    and line not in task_text
                ):
                    answer += " " + line
                continue
            try:
                v = json.loads(line)
            except Exception:
                continue

            if agent == "claude":
                msg_type = v.get("type", "")
                if msg_type == "assistant":
                    msg_obj = v.get("message", {})
                    msg_id = msg_obj.get("id")
                    content = msg_obj.get("content", [])
                    turn_tools = [
                        c for c in content if c.get("type") == "tool_use" and c.get("name") != "ToolSearch"
                    ]
                    if turn_tools:
                        if msg_id:
                            claude_turn_ids.add(msg_id)
                            turns = len(claude_turn_ids)
                        else:
                            turns += 1
                        for c in turn_tools:
                            waldo_calls += 1
                            if first_waldo_t is None:
                                first_waldo_t = now
                            tname = c.get("name", "").replace("mcp__waldo__", "")
                            tool_sequence.append(tname)
                    for c in content:
                        if c.get("type") == "text" and c.get("text", "").strip():
                            answer = c["text"].strip()
                elif msg_type == "result":
                    if v.get("result"):
                        answer = str(v["result"]).strip()
            elif agent == "gemini":
                ev = v.get("event", "")
                if ev == "step_update":
                    s = v.get("step_update", {})
                    if s.get("step_type") == "tool" and s.get("state") == "ACTIVE":
                        info = s.get("tool_info", {})
                        name = info.get("name") or s.get("tool_name") or ""
                        params = info.get("parameters") or {}
                        path = params.get("Path") or params.get("DirectoryPath") or ""
                        if name in ("read_file", "view_file", "list_dir") and (
                            "/antigravity-cli/mcp/" in path or "media_" in path
                        ):
                            plumbing_calls += 1
                        elif name == "call_mcp_tool":
                            waldo_calls += 1
                            if first_waldo_t is None:
                                first_waldo_t = now
                            tname = params.get("ToolName", "tool")
                            tool_sequence.append(tname)
                    elif s.get("step_type") == "agent_response":
                        delta = s.get("text_delta", "")
                        if delta:
                            answer += delta
                elif ev == "result":
                    r = v.get("result", {})
                    if r.get("response"):
                        answer = str(r["response"]).strip()
                    # Count distinct model turns in the agy transcript if available
                    conv_id = r.get("conversation_id")
                    if conv_id:
                        tpath = os.path.expanduser(
                            f"~/.gemini/antigravity-cli/brain/{conv_id}/.system_generated/logs/transcript.jsonl"
                        )
                        if os.path.exists(tpath):
                            with open(tpath) as tf:
                                for tline in tf:
                                    try:
                                        tv = json.loads(tline)
                                        if tv.get("type") == "PLANNER_RESPONSE" and tv.get("tool_calls"):
                                            turns += 1
                                    except Exception:
                                        pass
        proc.wait(timeout=timeout_s)
    except subprocess.TimeoutExpired:
        proc.kill()
        shutil.rmtree(home_dir, ignore_errors=True)
        return {"spec": spec, "ok": False, "error": f"Timed out after {timeout_s}s"}

    total_s = time.monotonic() - t0

    # Read audit.jsonl to sum actual tool execution time (and turns/calls for direct API runs)
    audit_path = os.path.join(home_dir, "audit.jsonl")
    tool_ms = 0
    if os.path.exists(audit_path):
        with open(audit_path) as af:
            for aline in af:
                try:
                    av = json.loads(aline)
                    if av.get("event") == "turn" and agent == "gemini-api":
                        turns += 1
                        if first_waldo_t is None:
                            first_waldo_t = int(av.get("ms", 0)) / 1000.0
                    elif av.get("event") == "tool":
                        tool_ms += int(av.get("ms", 0))
                        if agent == "gemini-api":
                            waldo_calls += 1
                            tool_sequence.append(av.get("tool", "tool"))
                except Exception:
                    pass

    if turns == 0 and waldo_calls > 0:
        turns = waldo_calls

    actual_display = calc_display(waldo_bin, env) if expected_display is not None else None
    shutil.rmtree(home_dir, ignore_errors=True)

    norm_ans = answer.lower().replace(",", "")
    disp_ok = expected_display is None or actual_display == expected_display
    ans_ok = not expected_tokens or all(tok.lower() in norm_ans for tok in expected_tokens)
    ok = disp_ok and ans_ok

    ttft_s = first_waldo_t or total_s
    exec_s = max(0.0, total_s - ttft_s)
    tool_s = tool_ms / 1000.0
    llm_s = max(0.0, total_s - tool_s)
    m_per_turn_s = (llm_s / turns) if turns > 0 else 0.0
    batch_ratio = (waldo_calls / turns) if turns > 0 else 0.0

    return {
        "spec": spec,
        "recorded_at": recorded_at,
        "ok": ok,
        "total_s": total_s,
        "ttft_s": ttft_s,
        "exec_s": exec_s,
        "tool_s": tool_s,
        "llm_s": llm_s,
        "m_per_turn_s": m_per_turn_s,
        "turns": turns,
        "waldo_calls": waldo_calls,
        "plumbing_calls": plumbing_calls,
        "batch_ratio": batch_ratio,
        "actual_display": actual_display,
        "answer": " ".join(answer.split())[:100],
        "sequence": " -> ".join(tool_sequence),
    }


def build_agy_instructions():
    return """You were started from Waldo on the user's Mac. The user typed this task into Waldo and watches Waldo do it on screen. Strictly use only Waldo's MCP tools (see, click, type, key, scroll, drag, app, and confirm) for every step. Never run shell or terminal commands (such as run_command, Bash, or osascript), never search or read local files to find apps or user data, and never open a browser of your own. To see what apps are running or to open an app, use the waldo app tool and the waldo see tool. Batch chained sequences of actions in a single turn (for example, passing ids or labels to click to press several buttons in one call, or click then type then key, or type with id/label/x,y and enter: true) instead of calling see after every single action. Short plain sentences you write appear next to Waldo, so do not use Markdown. Only write a short status sentence when starting a major phase, not before every single click. End with a few plain sentences: what you did and what you saw, not how you did it.

Waldo's tools are on the MCP server named waldo: see, click, type, key, scroll, drag, app, and confirm. Strictly use only these Waldo tools to see and drive the Mac. Never call run_command, Bash, or any shell tool, never use file search or directory tools to inspect the Mac, and do not open a browser of your own.

Fast calling rules for call_mcp_tool (ServerName: "waldo"):
- The full schemas for all 8 Waldo tools are given below. Call call_mcp_tool directly right away. Do NOT call read_file on ~/.gemini/antigravity-cli/mcp/waldo/*.json before calling a tool.
- When see returns a numbered element list that already contains the target button, field, or text, act on its id or label immediately. Only call read_file on an offloaded media_N.jpg screenshot when you need visual layout or coordinates not present in the element list.
- When checking controls or values in an accessibility-friendly window, pass "screenshot": false to see so no image is captured or offloaded.
- When clicking multiple buttons or controls in sequence in the same window, pass "ids": [id1, id2, ...] or "labels": ["label1", "label2", ...] in a SINGLE click call so all of them execute in one tool call.
- Emit chained sequences of call_mcp_tool calls in a single turn whenever the steps are predictable.

Tool arguments for call_mcp_tool (ServerName: "waldo"):
- see: { app?: string, filter?: string, max?: integer, elements?: boolean, screenshot?: boolean, menubar?: boolean, display?: integer, zoom?: [x,y,w,h] }
- click: { id?: integer, ids?: [integer], label?: string, labels?: [string], role?: string, x?: number, y?: number, app?: string, button?: "left"|"right"|"middle", count?: integer, modifiers?: ["cmd"|"shift"|"alt"|"ctrl"], mouse?: boolean }
- type: { text: string, id?: integer, label?: string, role?: string, x?: number, y?: number, app?: string, clear?: boolean, enter?: boolean, set?: boolean }
- key: { keys: string | [string], app?: string, repeat?: integer }
- scroll: { dy?: integer, dx?: integer, id?: integer, label?: string, role?: string, x?: number, y?: number, app?: string }
- drag: { from: { id?: integer, label?: string, x?: number, y?: number }, to: { id?: integer, label?: string, x?: number, y?: number } }
- app: { action: "list"|"open"|"activate"|"hide"|"quit", name?: string, target?: string, background?: boolean }
- confirm: { gate: "money"|"sending"|"passwords"|"destructive", summary: string }

These tools let you see and drive the user's Mac: every app, every window.

How to work
- Strictly use only these Waldo tools (see, click, type, key, scroll, drag, app, confirm) to do the task.
- Batch predictable actions in a single turn. When you can already see the controls or steps needed, emit the chained sequence of tool calls in one turn instead of calling see after every single step.
- To click several buttons or controls in sequence in the same window, pass ids: [id1, id2, ...] or labels: ["label1", "label2", ...] to click so all of them are pressed in order in a single tool call.
- Use type's built-in flags to collapse steps into one call: pass id, label, or x and y to focus the field first, clear: true to replace existing text, and enter: true to press Return after typing.
- Pass screenshot: false to see when the numbered control list is enough, so you do not wait on image capture.
"""


def main():
    parser = argparse.ArgumentParser(description="Benchmark Claude vs Gemini in Waldo.")
    parser.add_argument("--waldo", default=DEFAULT_WALDO, help="Path to waldo binary")
    parser.add_argument(
        "--scenario",
        choices=list(SCENARIOS.keys()),
        default="calc-multi",
        help="Built-in benchmark scenario",
    )
    parser.add_argument("--task", help="Custom task string (overrides --scenario)")
    parser.add_argument(
        "--runs",
        nargs="+",
        default=DEFAULT_RUNS,
        help="List of agent:model:effort specs to compare",
    )
    parser.add_argument("--timeout", type=int, default=240, help="Per-run timeout in seconds")
    parser.add_argument("--json", action="store_true", help="Also print raw JSON results")
    args = parser.parse_args()

    if args.task:
        task_text = args.task
        expected_display = None
        expected_tokens = []
        init_buttons = []
        desc = f"Custom task: {task_text}"
    else:
        sc = SCENARIOS[args.scenario]
        task_text = sc["task"]
        expected_display = sc["expected_display"]
        expected_tokens = sc.get("expected_tokens", [])
        init_buttons = sc.get("init_buttons", [])
        desc = f"{args.scenario}: {sc['description']}"

    print(f"Benchmark: {desc}")
    print(f"Waldo bin: {args.waldo}")
    print(f"Started:   {datetime.now().astimezone().isoformat(timespec='seconds')}\n")

    header = (
        f"{'Run (agent:model:effort)':<34} "
        f"{'Status':<6} "
        f"{'Total':>7} "
        f"{'TTFT':>6} "
        f"{'Exec':>7} "
        f"{'Model':>7} "
        f"{'M/Turn':>7} "
        f"{'Tool':>6} "
        f"{'Turns':>5} "
        f"{'Calls':>5} "
        f"{'Calls/T':>7} "
        f"{'Plumb':>5}"
    )
    print(header)
    print("-" * len(header))

    results = []
    for spec in args.runs:
        r = run_single(
            args.waldo,
            spec,
            task_text,
            expected_display,
            expected_tokens,
            init_buttons,
            args.timeout,
        )
        results.append(r)
        if "error" in r:
            print(f"{spec:<34} {'ERR':<6} {r['error']}")
            continue
        status = "PASS" if r["ok"] else "FAIL"
        print(
            f"{spec:<34} "
            f"{status:<6} "
            f"{r['total_s']:>6.1f}s "
            f"{r['ttft_s']:>5.1f}s "
            f"{r['exec_s']:>6.1f}s "
            f"{r['llm_s']:>6.1f}s "
            f"{r['m_per_turn_s']:>6.1f}s "
            f"{r['tool_s']:>5.1f}s "
            f"{r['turns']:>5d} "
            f"{r['waldo_calls']:>5d} "
            f"{r['batch_ratio']:>6.1f}x "
            f"{r['plumbing_calls']:>5d}"
        )
        print(f"  time:   {r['recorded_at']}")
        print(f"  trace:  {r['sequence']}")
        print(f"  answer: {r['answer']}\n")

    if args.json:
        print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
