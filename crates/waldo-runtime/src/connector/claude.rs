//! Claude Code, on the person's Claude plan.

use super::{as_words, Connector, Login, Turn};
use crate::harness::{chosen_model_for, cut, dynamic_default_model, for_a_person, result_text, thinking_capability_for, tool_line, Agent, Ev, Server, Thinking, PROMPT};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub static CONNECTOR: Connector = Connector {
    id: "claude",
    names: &["claude", "claude-code", "anthropic"],
    brand: "Claude",
    name: "Claude Code",
    plan: "Claude",
    command: "claude",
    path_vars: &["WALDO_CLAUDE"],
    install_url: "https://code.claude.com/docs/en/setup",
    sign_in: "Sign in with claude auth login, or set a key with waldo key claude -.",
    signed_out: "Claude Code is installed, but signed out. Open Terminal, type claude auth login, press Return, and sign in.",
    drop_env: API_KEYS,
    status_args: &["auth", "status"],
    login: |out, _| login(out),
    trouble,
    prepare,
    build,
    read: |_, line| parse_line(line),
    forgets: true,
};

/// Environment variables that would send a Claude Code run to a paid API
/// account instead of the person's plan.
pub const API_KEYS: &[&str] = &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

/// Reads `claude auth status`, which prints JSON.
pub(crate) fn login(said: &str) -> Login {
    let start = said.find('{').unwrap_or(0);
    match serde_json::from_str::<Value>(&said[start..]).ok().and_then(|v| v["loggedIn"].as_bool()) {
        Some(true) => Login::In,
        Some(false) => Login::Out(CONNECTOR.signed_out.into()),
        None => Login::Unsure,
    }
}

const TOO_OLD: &str = "This Claude Code is too old for Waldo. Open Terminal, type claude update, press Return, and ask again.";

/// Claude Code says "Please run /login", which means nothing in Waldo's box.
/// One from before a flag Waldo needs stops at it, and nothing runs.
fn trouble(said: &str) -> Option<&'static str> {
    if ["--tools", "--no-session-persistence"].iter().any(|f| said.contains(&format!("unknown option '{f}'"))) {
        return Some(TOO_OLD);
    }
    said.to_lowercase().contains("run /login").then_some(CONNECTOR.signed_out)
}

/// It starts in Waldo's own folder, away from the person's files.
fn prepare(_: &Path, _: &Server) -> Result<PathBuf, String> {
    Ok(super::work_dir())
}

/// The MCP config that gives a Claude Code run exactly one server: this Waldo.
pub fn mcp_config(waldo: &Path, env: &[(String, String)]) -> String {
    let env: serde_json::Map<String, Value> = env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    json!({ "mcpServers": { "waldo": { "command": waldo, "args": ["mcp"], "env": env } } }).to_string()
}

fn build(cmd: &mut Command, turn: &Turn) {
    let Turn { task, thinking, server, .. } = *turn;
    // `-p` takes no value here, so a task that starts with a dash would be
    // an option.
    cmd.arg("-p").arg(as_words(task.text));
    cmd.args(["--output-format", "stream-json", "--verbose"]);
    cmd.arg("--mcp-config").arg(mcp_config(server.waldo, server.env)).arg("--strict-mcp-config");
    cmd.args(["--allowedTools", "mcp__waldo"]);
    // None of its own tools: a planted instruction could have it read a
    // private file, and Waldo's tools could then send that out.
    cmd.args(["--tools", ""]);
    cmd.args(["--disallowedTools", "Bash"]);
    cmd.args(["--append-system-prompt", PROMPT]);
    // It keeps no transcript of the run and no screenshot. So there is no
    // session to resume, and Waldo hands over the earlier words himself.
    cmd.arg("--no-session-persistence");
    if let Some(model) = task.model {
        cmd.args(["--model", model]);
    }
    if let Some(t) = thinking.filter(|t| *t != Thinking::Off) {
        let eff_model = task
            .model
            .map(str::to_string)
            .or_else(|| chosen_model_for(Agent::Claude))
            .unwrap_or_else(|| dynamic_default_model(Agent::Claude, false));
        let cap = thinking_capability_for(Agent::Claude, &eff_model, false);
        if let Some(effort) = cap.resolve_effort(t).filter(|e| e != "off") {
            cmd.args(["--effort", &effort]);
        }
    }
}

/// Turns one line of Claude Code's `--output-format stream-json` into events.
pub fn parse_line(line: &str) -> Vec<Ev> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let mut out = Vec::new();
    let content = || v["message"]["content"].as_array().cloned().unwrap_or_default();
    match v["type"].as_str().unwrap_or("") {
        "system" if v["subtype"] == "init" => {
            if let Some(id) = v["session_id"].as_str() {
                out.push(Ev::Session(id.to_string()));
            }
        }
        // Claude Code tries again for up to three minutes. The first two tries
        // pass in a moment. From the third on, the person hears of it.
        "system" if v["subtype"] == "api_retry" => {
            let (n, of) = (v["attempt"].as_u64().unwrap_or(0), v["max_retries"].as_u64().unwrap_or(0));
            if n >= 3 {
                let what = match v["error_status"].as_u64() {
                    None => "Claude Code cannot reach Anthropic. Check your internet connection.".to_string(),
                    Some(429 | 500..) => "Anthropic is busy.".to_string(),
                    Some(code) => format!("Anthropic answered with error {code}."),
                };
                out.push(Ev::Say(format!("{what} Trying again, {n} of {of}.")));
            }
        }
        "assistant" => {
            for item in content() {
                match item["type"].as_str().unwrap_or("") {
                    "text" => {
                        let t = item["text"].as_str().unwrap_or("").trim();
                        if !t.is_empty() {
                            out.push(Ev::Say(t.to_string()));
                        }
                    }
                    // ToolSearch is Claude Code loading a tool. It is not a step.
                    "tool_use" if item["name"] == "ToolSearch" => {}
                    "tool_use" => out.push(Ev::Tool(tool_line(
                        item["name"].as_str().unwrap_or("tool"),
                        &item["input"],
                    ))),
                    _ => {}
                }
            }
        }
        "user" => {
            for item in content() {
                let said = result_text(&item);
                let failed = said.strip_prefix(crate::tools::FAILED);
                if item["type"] == "tool_result" && (item["is_error"] == true || failed.is_some()) {
                    out.push(Ev::ToolError(cut(&for_a_person(failed.unwrap_or(&said)), 220)));
                }
            }
        }
        "result" => {
            let ok = v["is_error"] != true && v["subtype"] == "success";
            let secs = v["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0;
            let turns = v["num_turns"].as_u64().unwrap_or(0);
            let answer = v["result"].as_str().unwrap_or("").trim().to_string();
            let note = if ok {
                format!("Done in {secs:.0} seconds, {turns} turns.")
            } else {
                let why = v["result"].as_str().or(v["subtype"].as_str()).unwrap_or("it failed");
                format!("The run ended early: {}", cut(why, 200))
            };
            if let Some(id) = v["session_id"].as_str() {
                out.push(Ev::Session(id.to_string()));
            }
            out.push(Ev::Done { ok, note, answer });
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Task;

    fn args(text: &str) -> Vec<String> {
        let server = Server { waldo: Path::new("/bin/waldo"), env: &[] };
        let task = Task { text, resume: None, model: None };
        let cmd = CONNECTOR.run(Path::new("/bin/claude"), &Turn { task: &task, thinking: None, server: &server, dir: Path::new("/w") });
        cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect()
    }

    #[test]
    fn a_run_has_no_tools_but_waldos() {
        let args = args("open Notes");
        assert!(args.windows(2).any(|w| w == ["--tools", ""]), "its own tools are off: {args:?}");
        assert!(args.windows(2).any(|w| w == ["--allowedTools", "mcp__waldo"]));
        assert!(args.iter().any(|a| a == "--strict-mcp-config"));
    }

    #[test]
    fn a_run_leaves_no_session_to_resume() {
        let server = Server { waldo: Path::new("/bin/waldo"), env: &[] };
        let task = Task { text: "open Notes", resume: Some("abc"), model: None };
        let cmd = CONNECTOR.run(Path::new("/bin/claude"), &Turn { task: &task, thinking: None, server: &server, dir: Path::new("/w") });
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        assert!(CONNECTOR.forgets && args.iter().any(|a| a == "--no-session-persistence") && !args.iter().any(|a| a == "--resume"));
    }

    /// Waldo's server words a failure this way for a run of his own.
    #[test]
    fn a_failure_told_in_words_still_reads_as_one() {
        let line = json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "content": [{ "type": "text", "text": format!("{}The user said no. Do not retry it.", crate::tools::FAILED) }] }] } });
        assert_eq!(parse_line(&line.to_string()), vec![Ev::ToolError("You said no.".into())]);
    }

    #[test]
    fn a_task_is_not_an_option() {
        assert_eq!(args("open Notes")[1], "open Notes");
        for text in ["--dangerously-skip-permissions", "-c", " --help me"] {
            assert_eq!(args(text)[1], format!("Task: {text}"));
        }
    }

    #[test]
    fn it_starts_in_waldos_folder() {
        let _turn = crate::state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let server = Server { waldo: Path::new("/bin/waldo"), env: &[] };
        let dir = (CONNECTOR.prepare)(Path::new("/bin/claude"), &server).unwrap();
        assert!(dir.starts_with(crate::state::dir()) && dir.ends_with("work"), "{}", dir.display());
        crate::connector::clear_run_folders();
        assert!(!dir.exists(), "and it goes when the session ends");
        (CONNECTOR.prepare)(Path::new("/bin/claude"), &server).unwrap();
        std::fs::write(dir.join("report.csv"), "a").unwrap();
        crate::connector::clear_run_folders();
        assert!(dir.join("report.csv").exists(), "a file someone asked for stays");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The line is as Claude Code prints it for a flag it does not know.
    #[test]
    fn an_old_one_says_to_update() {
        assert_eq!(trouble("The run failed: error: unknown option '--tools'"), Some(TOO_OLD));
        assert_eq!(trouble("error: unknown option '--no-session-persistence'"), Some(TOO_OLD));
        assert_eq!(trouble("usage limit reached"), None);
    }
}
