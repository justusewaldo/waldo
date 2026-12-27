//! Antigravity CLI (`agy`), on the person's Google AI plan.
//!
//! It keeps every conversation, with the screenshots, in its own folder, and it
//! has no option to keep none. `docs/privacy.md` says so.

use super::{as_words, home, Connector, Login, Turn};
use crate::harness::{cut, done_note, for_a_person, instructions, read_settings, thinking_capability_for, tool_line, write_if_changed, Agent, Ev, Line, Reader, Server, Thinking};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub static CONNECTOR: Connector = Connector {
    id: "gemini",
    names: &["gemini", "google", "google-ai", "antigravity", "antigravity-cli", "agy", "gemini-cli"],
    brand: "Gemini",
    name: "Antigravity CLI",
    plan: "Google AI",
    command: "agy",
    path_vars: &["WALDO_AGY"],
    install_url: "https://antigravity.google/cli",
    sign_in: "Sign in with agy login, or set a key with waldo key gemini -.",
    signed_out: "Antigravity CLI is installed, but signed out. Open Terminal, type agy login, press Return, and sign in.",
    drop_env: &["GEMINI_API_KEY", "GOOGLE_API_KEY", "GOOGLE_GENAI_USE_VERTEXAI", "GOOGLE_CLOUD_PROJECT", "AGY_ADC_AUTH"],
    status_args: &["login", "--status"],
    login: |_, all| login(all),
    trouble,
    prepare,
    build,
    read: Reader::agy,
    forgets: false,
};

/// The rule that lets a headless Antigravity CLI run use Waldo's tools.
pub const AGY_RULE: &str = "mcp(waldo/*)";

/// The default Antigravity CLI base model; thinking level is passed separately via `--effort`.
pub const AGY_MODEL: &str = "gemini-4-neon";

/// Reads `agy login --status`: "Signed in as ...", or "Error: not signed in".
pub(crate) fn login(said: &str) -> Login {
    let said = said.to_lowercase();
    if said.contains("not signed in") {
        Login::Out(CONNECTOR.signed_out.into())
    } else if said.contains("signed in as") {
        Login::In
    } else {
        Login::Unsure
    }
}

fn trouble(said: &str) -> Option<&'static str> {
    let low = said.to_lowercase();
    (low.contains("not signed in") || low.contains("agy login")).then_some(CONNECTOR.signed_out)
}

fn run_folder() -> PathBuf {
    crate::state::run_dir().join("agy")
}

/// Removes what [`prepare`] made. The instructions hold the session's mark.
pub(crate) fn clear() {
    let dir = run_folder();
    let _ = std::fs::remove_file(dir.join(".agents/mcp_config.json"));
    let _ = std::fs::remove_file(dir.join("AGENTS.md"));
    let _ = std::fs::remove_dir(dir.join(".agents"));
    let _ = std::fs::remove_dir(dir);
}

/// It reads its MCP servers and its standing instructions from the folder it
/// starts in, so it gets a folder of Waldo's own, and its settings must allow
/// Waldo's tools.
fn prepare(_: &Path, server: &Server) -> Result<PathBuf, String> {
    let dir = run_folder();
    let config = dir.join(".agents");
    std::fs::create_dir_all(&config).map_err(|e| format!("Could not make {}: {e}", config.display()))?;
    write_if_changed(&config.join("mcp_config.json"), &agy_mcp_config(server.waldo))?;
    write_if_changed(&dir.join("AGENTS.md"), &instructions())?;
    let settings = home().join(".gemini/antigravity-cli/settings.json");
    let text = read_settings(&settings)?;
    if let Some(new) = agy_settings(&text)? {
        if let Some(parent) = settings.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not make {}: {e}", parent.display()))?;
        }
        write_if_changed(&settings, &new)?;
    }
    Ok(dir)
}

fn build(cmd: &mut Command, turn: &Turn) {
    let Turn { task, thinking, server, .. } = *turn;
    // Waldo as its MCP server, and what it is told up front, are in
    // `dir`. It hands its own environment on to Waldo.
    let model = task.model.unwrap_or(AGY_MODEL);
    let cap = thinking_capability_for(Agent::Gemini, model, false);
    let requested = thinking.unwrap_or(Thinking::Low);
    // `-p` takes the next word as its value, unless that word is an option
    // by itself, such as `--help`.
    let lone = task.text.trim_start().starts_with("--") || !task.text.trim().contains(' ');
    cmd.arg("-p").arg(if lone { as_words(task.text) } else { task.text.to_string() });
    cmd.args(["--output-format", "stream-json", "--disable-slash-commands"]);
    if let Some(effort) = cap.resolve_effort(requested).filter(|e| e != "off") {
        cmd.args(["--effort", &effort]);
    }
    if let Some(id) = task.resume {
        cmd.args(["--conversation", id]);
    }
    cmd.args(["--model", model]);
    for (k, v) in server.env {
        cmd.env(k, v);
    }
}

/// Antigravity CLI's MCP config for its run folder: Waldo, and nothing else
/// the folder adds. A paused tool call has fifteen minutes. Waldo's
/// environment comes from the run's own.
pub fn agy_mcp_config(waldo: &Path) -> String {
    let v = json!({ "mcpServers": { "waldo": { "command": waldo, "args": ["mcp"], "timeoutSeconds": 900 } } });
    format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default())
}

/// Allows Waldo's tools in Antigravity CLI's settings, and keeps the rest
/// as it was. A headless run cannot ask the person, so it refuses any tool
/// its settings do not allow. Returns the new text, or None when the rule
/// is there already. Refuses settings that bill a Gemini API key.
pub fn agy_settings(text: &str) -> Result<Option<String>, String> {
    let mut v: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).map_err(|e| {
            format!("Antigravity CLI's settings.json is not plain JSON ({e}). Add \"{AGY_RULE}\" to permissions.allow in it.")
        })?
    };
    if v.get("modelProvider").and_then(Value::as_str) == Some("gemini") {
        return Err("Antigravity CLI is set to bill a Gemini API key: modelProvider is gemini in \
~/.gemini/antigravity-cli/settings.json. Waldo runs on your Google AI plan. Remove modelProvider, then ask again."
            .into());
    }
    let denied = v["permissions"]["deny"]
        .as_array()
        .is_some_and(|list| list.iter().any(|r| r == AGY_RULE || r == "mcp(*)" || r.as_str().is_some_and(|r| r.starts_with("mcp(waldo/"))));
    if denied {
        return Err("Antigravity CLI's settings deny Waldo's tools. Take the waldo rule out of permissions.deny in \
~/.gemini/antigravity-cli/settings.json, or pick another AI with waldo use."
            .into());
    }
    let not_object = "Antigravity CLI's settings.json is not laid out as Waldo expects. Add \"mcp(waldo/*)\" to permissions.allow in it.";
    let root = v.as_object_mut().ok_or(not_object)?;
    let perms = root.entry("permissions").or_insert_with(|| json!({})).as_object_mut().ok_or(not_object)?;
    let allow = perms.entry("allow").or_insert_with(|| json!([])).as_array_mut().ok_or(not_object)?;
    if allow.iter().any(|r| r == AGY_RULE || r == "mcp(*)") {
        return Ok(None);
    }
    allow.push(json!(AGY_RULE));
    let pretty = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    Ok(Some(format!("{pretty}\n")))
}

/// Antigravity CLI reads a tool's schema from a file before it calls the
/// tool, and keeps the screenshot a tool returns in a file it then opens.
/// Neither is a step of its own.
fn plumbing(name: &str, params: &Value) -> bool {
    let path = params["Path"].as_str().or_else(|| params["DirectoryPath"].as_str()).unwrap_or("");
    let file = path.rsplit('/').next().unwrap_or("");
    matches!(name, "read_file" | "view_file" | "list_dir")
        && (path.contains("/antigravity-cli/mcp/") || (path.contains("/.system_generated/steps/") && file.starts_with("media_")))
}

/// One short line for an Antigravity CLI tool call. Waldo's tools arrive
/// through its one tool for MCP servers.
fn agy_tool_line(name: &str, params: &Value) -> Line {
    if name == "call_mcp_tool" {
        let server = params["ServerName"].as_str().unwrap_or("");
        let tool = params["ToolName"].as_str().unwrap_or("tool");
        return tool_line(&format!("mcp__{server}__{tool}"), &params["Arguments"]);
    }
    let path = params["Path"].as_str().or_else(|| params["AbsolutePath"].as_str()).or_else(|| params["DirectoryPath"].as_str());
    if let Some(c) = params["CommandLine"].as_str().or_else(|| params["Command"].as_str()) {
        Line::own(format!("$ {}", cut(c, 100)))
    } else if let Some(p) = path {
        Line::own(format!("{} {}", name.replace('_', " "), p.rsplit('/').next().unwrap_or(p)))
    } else {
        tool_line(name, params)
    }
}

impl Reader {
    /// Antigravity CLI's `--output-format stream-json`.
    pub(crate) fn agy(&mut self, line: &str) -> Vec<Ev> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let mut out = Vec::new();
        match v["event"].as_str().unwrap_or("") {
            "init" => {
                if let Some(id) = v["conversation_id"].as_str().filter(|id| !id.is_empty()) {
                    out.push(Ev::Session(id.to_string()));
                }
            }
            "step_update" => {
                let s = &v["step_update"];
                let step = s["step_index"].as_u64();
                let state = s["state"].as_str().unwrap_or("");
                match s["step_type"].as_str().unwrap_or("") {
                    "agent_response" => {
                        if self.step != step {
                            self.flush(&mut out);
                            self.step = step;
                        }
                        if let Some(t) = s["text_delta"].as_str() {
                            self.words.push_str(t);
                        }
                        if state != "ACTIVE" {
                            self.flush(&mut out);
                        }
                    }
                    "tool" => {
                        self.flush(&mut out);
                        let info = &s["tool_info"];
                        let name = info["name"].as_str().or_else(|| s["tool_name"].as_str()).unwrap_or("tool");
                        let params = &info["parameters"];
                        if plumbing(name, params) {
                            return out;
                        }
                        if let Some(i) = step {
                            if self.told.insert(i) {
                                self.steps += 1;
                                out.push(Ev::Tool(agy_tool_line(name, params)));
                            }
                        }
                        if state == "ERROR" {
                            let why = info["error"]["message"].as_str().unwrap_or("The tool failed.");
                            let first = why.lines().next().unwrap_or(why);
                            out.push(Ev::ToolError(cut(&for_a_person(first), 220)));
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                self.flush(&mut out);
                let r = &v["result"];
                let status = r["status"].as_str().unwrap_or("");
                let refused: Vec<&str> = r["denied_actions"]
                    .as_array()
                    .map(|list| list.iter().filter_map(|d| d["action"].as_str()).collect())
                    .unwrap_or_default();
                // Its tools were refused and it said nothing: a success in name only.
                let barred = !refused.is_empty() && r["response"].as_str().is_none_or(|t| t.trim().is_empty());
                let ok = status == "SUCCESS" && !barred;
                let answer = r["response"]
                    .as_str()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| self.last.clone());
                let secs = r["duration_seconds"].as_f64().unwrap_or_else(|| self.started.elapsed().as_secs_f64());
                let mut note = if ok {
                    done_note(secs, self.steps)
                } else if status == "SUCCESS" {
                    "The task is not finished.".to_string()
                } else {
                    let why = r["error"]
                        .as_str()
                        .or_else(|| r["error"]["message"].as_str())
                        .unwrap_or(if status.is_empty() { "it failed" } else { status });
                    format!("The run ended early: {}", cut(why, 200))
                };
                if !refused.is_empty() {
                    note.push_str(&format!(" Antigravity CLI refused: {}.", refused.join(", ")));
                }
                // A run that never began has an empty id, which is no thread to carry on.
                if let Some(id) = r["conversation_id"].as_str().filter(|id| !id.is_empty()) {
                    out.push(Ev::Session(id.to_string()));
                }
                out.push(Ev::Done { ok, note, answer });
            }
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Task;

    #[test]
    fn a_task_is_not_an_option() {
        let words = |text: &str| {
            let server = Server { waldo: Path::new("/bin/waldo"), env: &[] };
            let task = Task { text, resume: None, model: None };
            let cmd = CONNECTOR.run(Path::new("/bin/agy"), &Turn { task: &task, thinking: None, server: &server, dir: Path::new("/w") });
            let word = cmd.get_args().nth(1).unwrap().to_string_lossy().to_string();
            word
        };
        assert_eq!(words("open Notes"), "open Notes");
        assert_eq!(words("--help"), "Task: --help");
        assert_eq!(words("-h"), "Task: -h");
        assert_eq!(words("--mode auto then open Notes"), "Task: --mode auto then open Notes");
    }
}
