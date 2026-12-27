//! `waldo`: the command line and the MCP server in one binary.
//!
//! macOS has every subcommand. Linux has most of them, and drives its own
//! desktop. Anywhere else there is the Android bridge, and `waldo mcp` lists
//! the tools.

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod doit;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod library_cli;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "macos"))]
mod android_cli;

use std::process::ExitCode;

const HELP: &str = "\
waldo: hands for every AI on this Mac

  waldo do [TASK]           Ask Waldo to do a task. He runs on Claude Code or Antigravity,
                            with the login you already have, unless you pick another AI.
                            With no task, Waldo's box opens on screen to type it.
                            --box runs TASK in the box and keeps it for follow-ups.
                            --library opens the box on your history and workflows.
                            --with claude, gemini, opencode, codex, grok, groq, openrouter, or an ACP harness.
                            --model MODEL overrides the model for this task.
                            --thinking off|low|medium|high|xhigh overrides thinking for this task.
                            --bypass skips hard-stop confirmations for this task.
  waldo loop [FLAGS] TASK   Run TASK in a runtime loop (one primitive for watchers, batches, QA).
                            --every 5s|2m  --times N  --on-change [--app APP]  --until TEXT
                            --from FILE ({{item}}/{{i}})  --checkpoint FILE  --resume-thread
  waldo discover [--refresh] [--json]
                            Discover installed ACP harnesses, CLIs, models, and thinking levels live.
  waldo use [AI] [MODEL] [THINKING]
                            Pick the AI tasks run on: claude, gemini, opencode, codex/openai,
                            grok/xai, groq, openrouter, or any ACP harness (and model/thinking).
  waldo model [AI] [MODEL|reset]
                            View or set the model for a provider (or the active provider).
  waldo thinking [AI] [off|low|medium|high|xhigh]
                            View or set thinking effort for a provider (or the active provider).
  waldo key [AI] [-|--clear]
                            Optional: add an API key of your own (claude, gemini, openai, grok,
                            groq, openrouter). - asks for it, or reads it from stdin.
  waldo budget [MONTH] [--job N]
                            What Waldo has spent on your own Gemini key, and his limits, in US dollars.
  waldo bypass [on|off]     Turn bypass permissions mode on or off across sessions.
  waldo exhaust [on|off|clear] Show or manage learned UI exhaust (rank-0 controls, field physics).
  waldo listen              Press control-option-W anywhere to ask Waldo. Runs until ctrl-C.
  waldo mcp                 Run as an MCP server on stdio. Your agent starts this.
  waldo connect [APP]       Give Waldo to an AI app: claude, agy, or cursor. With none, prints the setup.
  waldo serve               Waldo.app runs this: MCP servers under the app's own grants.
  waldo pipe                Run a persistent JSONL tool pipe on stdin and stdout.
  waldo schema [--compact]  Print the tool schemas and contract (JSON or compact text).
  waldo status [--json] [--refresh|--cached]
                            Show grants, displays, active AI/model, and the stop switch.
  waldo grant               Ask macOS for the grants and open the right Settings panes.
  waldo pause [reason]      Pause Waldo. His tool calls wait until you press play.
  waldo steer TEXT          Steer the AI mid task. Its next step reads your note.
  waldo play                Carry on after a pause, or after a stop. Same as resume.
  waldo stop [reason]       Stop every session now. Nothing runs until play.
  waldo resume              Clear the stop switch and any pause.
  waldo corner [on|off]     Turn the top-left corner stop on or off. It starts off.
  waldo edge [on|off]       Turn the right edge stop on or off. It starts off.
  waldo history [N]         List recent tasks. show ID prints one. --json for the app.
  waldo transcript [ID]     Save a task as Markdown in its run folder in ~/.waldo.
  waldo workflow            List saved workflows. save NAME -- TASK, run NAME, delete NAME.
  waldo sessions [N]        List session folders in ~/.waldo, each with its runs.
  waldo traces [N]          List runs. on|off records each one in full: every model call, tool call,
                            and screenshot. It starts off. show ID, path, export [--since DAY] [OUT],
                            prune --days N removes the full records and keeps the rest.
  waldo usage [--days N]    Tokens, cost, time, and success rate by AI and model.
  waldo call TOOL [JSON]    Run one tool. Add --image PATH to save the screenshot.
  waldo policy              Print the gate policy in force, as JSON.
  waldo log [N]             Print the last N lines of the audit log. Default 20.
  waldo windows             List the windows on screen with their ids.

Records: what Waldo has done lives in ~/.waldo, one folder per session, run, and workflow.
Waldo keeps screenshots only after `waldo traces on`.

To stop Waldo: press esc or Pause, then Stop, or run `waldo stop`. With `waldo edge on`
or `waldo corner on`, pushing the pointer into the right edge or the top-left corner stops him too.";

fn main() -> ExitCode {
    waldo_mcp::quiet_sigpipe();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("mcp") => return waldo_mcp::mcp::main(),
        Some("pipe") => return waldo_mcp::pipe::main(),
        Some("schema") => return waldo_mcp::schema::main(&args[1..]),
        _ => {}
    }
    run(&args)
}

#[cfg(target_os = "macos")]
fn run(args: &[String]) -> ExitCode {
    mac::run(args)
}

#[cfg(target_os = "linux")]
fn run(args: &[String]) -> ExitCode {
    linux::run(args, HELP)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn run(args: &[String]) -> ExitCode {
    android_cli::run(args, HELP)
}
