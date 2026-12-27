//! Codex, on the person's ChatGPT plan.

use super::{home, Connector, Login, Turn};
use crate::harness::{api_key, cut, done_note, for_a_person, instructions, result_text, tool_line, Agent, Ev, Reader, Server, Thinking};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub static CONNECTOR: Connector = Connector {
    id: "codex",
    names: &["codex", "chatgpt", "openai", "gpt"],
    brand: "ChatGPT",
    name: "Codex",
    plan: "ChatGPT",
    command: "codex",
    path_vars: &["WALDO_CODEX"],
    install_url: "https://developers.openai.com/codex/cli",
    sign_in: "Sign in with codex login, or set a key with waldo key openai <KEY>.",
    signed_out: "Codex is installed, but signed out. Open Terminal, type codex login, press Return, and choose Sign in with ChatGPT.",
    drop_env: &["OPENAI_API_KEY", "CODEX_API_KEY"],
    status_args: &["login", "status"],
    login: |_, all| codex_signed_in(all).map_or_else(Login::Out, |()| Login::In),
    trouble: |_| None,
    prepare,
    build,
    read: Reader::codex,
};

/// Codex must be signed in with ChatGPT, not an API key.
#[allow(clippy::disallowed_methods)] // asks codex how it is signed in: no typed API for that
fn prepare(bin: &Path, _: &Server) -> Result<PathBuf, String> {
    if api_key(Agent::Codex).is_some() {
        return Ok(home());
    }
    let mut cmd = Command::new(bin);
    cmd.args(["login", "status"]).stdin(std::process::Stdio::null());
    crate::env::sanitize_command(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("Could not ask Codex how it is signed in: {e}"))?;
    let said = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    codex_signed_in(&said)?;
    Ok(home())
}

fn build(cmd: &mut Command, turn: &Turn) {
    let Turn { task, thinking, server, .. } = *turn;
    cmd.args(["exec", "--json", "--skip-git-repo-check"]);
    // Waldo replaces every MCP server the person set up, for this run only.
    cmd.arg("-c").arg(format!("mcp_servers={{waldo={}}}", codex_server(server)));
    cmd.arg("-c").arg(format!("developer_instructions={}", toml_string(&instructions())));
    if let Some(t) = thinking.filter(|t| *t != Thinking::Off && *t != Thinking::Low) {
        let effort = match t {
            Thinking::XHigh => "high",
            other => other.cli_effort(),
        };
        cmd.arg("-c").arg(format!("model_reasoning_effort={}", toml_string(effort)));
    }
    if let Some(model) = task.model {
        cmd.args(["--model", model]);
    }
    if let Some(id) = task.resume {
        cmd.args(["resume", id]);
    }
    cmd.arg("--").arg(task.text);
}

/// What `codex login status` printed, read for the plan: a run goes ahead
/// only when Codex is signed in with ChatGPT.
pub fn codex_signed_in(status: &str) -> Result<(), String> {
    if status.contains("Logged in using ChatGPT") {
        Ok(())
    } else if status.contains("API key") {
        Err("Codex is signed in with an API key, which bills per use. Waldo runs on your ChatGPT plan: \
run codex logout, then codex login, and choose Sign in with ChatGPT."
            .into())
    } else if status.contains("Not logged in") {
        Err("Codex is not signed in. Run codex login and choose Sign in with ChatGPT.".into())
    } else {
        let said = cut(status, 120);
        Err(format!("Codex is not signed in with ChatGPT{}. Run codex login and choose Sign in with ChatGPT.", if said.is_empty() { String::new() } else { format!(" ({said})") }))
    }
}

/// A TOML string, for Codex's `-c` settings. A JSON string is one.
fn toml_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// Waldo as Codex's MCP server, as one TOML inline table. Its tools need
/// no approval, a paused tool call has fifteen minutes, and the run fails
/// if Waldo does not start. Codex hands an MCP server only the environment
/// it is given here.
fn codex_server(server: &Server) -> String {
    let env: Vec<String> = server.env.iter().map(|(k, v)| format!("{}={}", toml_string(k), toml_string(v))).collect();
    format!(
        "{{command={},args=[\"mcp\"],env={{{}}},required=true,tool_timeout_sec=900.0,default_tools_approval_mode=\"approve\"}}",
        toml_string(&server.waldo.to_string_lossy()),
        env.join(",")
    )
}

impl Reader {
    /// Codex's `exec --json`.
    pub(crate) fn codex(&mut self, line: &str) -> Vec<Ev> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let mut out = Vec::new();
        let item = &v["item"];
        match v["type"].as_str().unwrap_or("") {
            "thread.started" => {
                if let Some(id) = v["thread_id"].as_str() {
                    out.push(Ev::Session(id.to_string()));
                }
            }
            "item.started" => match item["type"].as_str().unwrap_or("") {
                "mcp_tool_call" => {
                    self.steps += 1;
                    let server = item["server"].as_str().unwrap_or("");
                    let tool = item["tool"].as_str().unwrap_or("tool");
                    out.push(Ev::Tool(tool_line(&format!("mcp__{server}__{tool}"), &item["arguments"])));
                }
                "command_execution" => {
                    self.steps += 1;
                    out.push(Ev::Tool(tool_line("Bash", &json!({ "command": item["command"] }))));
                }
                "web_search" => {
                    self.steps += 1;
                    out.push(Ev::Tool(format!("search {}", cut(item["query"].as_str().unwrap_or(""), 80)).trim().to_string()));
                }
                _ => {}
            },
            "item.completed" => match item["type"].as_str().unwrap_or("") {
                "agent_message" => {
                    let t = item["text"].as_str().unwrap_or("").trim();
                    if !t.is_empty() {
                        out.push(Ev::Say(t.to_string()));
                    }
                }
                // A tool that said no comes back failed, with its words as the result.
                "mcp_tool_call" if item["status"] == "failed" || item["error"].is_object() => {
                    let why = item["error"]["message"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| result_text(&item["result"]));
                    let why = if why.trim().is_empty() { "The tool failed.".to_string() } else { why };
                    out.push(Ev::ToolError(cut(&for_a_person(&why), 220)));
                }
                "error" => self.error = item["message"].as_str().map(str::to_string),
                _ => {}
            },
            "turn.completed" => out.push(Ev::Done {
                ok: true,
                note: done_note(self.started.elapsed().as_secs_f64(), self.steps),
                answer: self.last.clone(),
            }),
            "turn.failed" => {
                let why = v["error"]["message"].as_str().unwrap_or("it failed");
                out.push(Ev::Done { ok: false, note: format!("The run ended early: {}", cut(why, 200)), answer: self.last.clone() });
            }
            "error" => self.error = v["message"].as_str().map(str::to_string),
            _ => {}
        }
        out
    }
}
