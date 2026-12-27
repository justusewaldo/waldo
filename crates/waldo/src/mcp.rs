//! A Model Context Protocol server over stdio: one JSON message per line.

use base64::Engine;
use waldo_runtime::exec::{Executor, Output};
use waldo_runtime::{session, tools};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::process::ExitCode;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// A reply. `told_in_words` says a failure in its first word, and not with the
/// error mark. See [`tools::FAILED`].
fn content(out: Output, told_in_words: bool) -> Value {
    let in_words = out.is_error && told_in_words;
    let text = if in_words { format!("{}{}", tools::FAILED, out.text) } else { out.text };
    let mut items = vec![json!({ "type": "text", "text": text })];
    if let Some(jpeg) = out.image {
        items.push(json!({
            "type": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(jpeg),
            "mimeType": "image/jpeg",
        }));
    }
    json!({ "content": items, "isError": out.is_error && !in_words })
}

/// One client's session.
pub struct Server {
    exec: Executor,
    /// The client has said who it is, with `initialize`.
    greeted: bool,
    /// It is Claude Code, which writes the whole text of a failed call to its
    /// own log. So it hears of a failure in words.
    claude_code: bool,
}

impl Server {
    pub fn new(exec: Executor) -> Server {
        Server { exec, greeted: false, claude_code: false }
    }
}

/// Answers one message. Returns None for notifications, which get no reply.
pub fn handle(server: &mut Server, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = if VERSIONS.contains(&asked) { asked } else { VERSIONS[0] };
            #[cfg(target_os = "macos")]
            if !cfg!(test) {
                waldo_runtime::driver::enlist(params.get("clientInfo").unwrap_or(&Value::Null));
            }
            server.greeted = true;
            server.claude_code = params["clientInfo"]["name"] == "claude-code";
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "waldo", "version": env!("CARGO_PKG_VERSION") },
                "instructions": tools::server_instructions(),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools::list() })),
        // Waldo on screen, and the lock that keeps tasks to one at a time, start
        // from `initialize`. A client that skips it would look and act unseen.
        "tools/call" if !server.greeted => Err((-32002, "call initialize first".into())),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            Ok(content(server.exec.call(name, &args), server.claude_code))
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    // A message with no id is a notification. It never gets a reply.
    let id = id?;
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

/// Runs the server until stdin closes. Both binaries start it here.
pub fn main() -> ExitCode {
    // With Waldo.app up, it runs the server, under its own grants.
    #[cfg(target_os = "macos")]
    if crate::body::relay() {
        return ExitCode::SUCCESS;
    }
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("waldo mcp: {e}");
            ExitCode::from(1)
        }
    }
}

/// The server goes when the agent that started it goes, and when the Waldo
/// session it serves ends, even in the middle of a tool call, so nothing of
/// Waldo's keeps acting for an agent that is gone. `WALDO_OWNER` names the
/// session's process. Waldo on screen and the gate panel go with the server.
fn watch_owner() {
    let owner: Option<i32> = std::env::var("WALDO_OWNER").ok().and_then(|v| v.trim().parse().ok());
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if owner.is_some_and(|pid| !session::alive(pid)) {
            // The session died without ending its run. It started the agent at
            // the head of a group, so the group goes now: the agent, this
            // server, and Waldo on screen.
            session::leave();
            if session::parent_leads_my_group() {
                session::end_my_group();
            }
            std::process::exit(0);
        }
        if session::orphaned() {
            session::leave();
            std::process::exit(0);
        }
    });
}

pub fn serve() -> io::Result<()> {
    crate::outlive_helpers();
    watch_owner();
    session::tidy();
    let mut server = Server::new(Executor::new());
    // Show Waldo on screen while the agent acts. One-off commands do not.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    waldo_runtime::overlay::enable();
    let served = serve_lines(&mut server);
    #[cfg(target_os = "macos")]
    waldo_runtime::driver::close();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    waldo_runtime::overlay::shutdown();
    served
}

fn serve_lines(server: &mut Server) -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(server, &msg),
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": format!("parse error: {e}") },
            })),
        };
        if let Some(r) = reply {
            writeln!(stdout, "{r}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec() -> Server {
        std::env::set_var("WALDO_HOME", std::env::temp_dir().join("waldo-test-mcp"));
        Server::new(Executor::new())
    }

    #[test]
    fn no_tool_runs_before_initialize() {
        let mut e = exec();
        let call = json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"nope","arguments":{}}});
        let r = handle(&mut e, &call).unwrap();
        assert_eq!(r["error"]["code"], -32002, "{r}");
        handle(&mut e, &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).unwrap();
        assert!(handle(&mut e, &call).unwrap().get("result").is_some());
    }

    #[test]
    fn initialize_echoes_a_known_version_and_carries_the_contract() {
        let mut e = exec();
        let r = handle(&mut e, &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert!(r["result"]["instructions"].as_str().unwrap().contains("Hard stops"));
        let r = handle(&mut e, &json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], VERSIONS[0]);
    }

    #[test]
    fn notifications_get_no_reply() {
        let mut e = exec();
        assert!(handle(&mut e, &json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
    }

    #[test]
    fn tools_list_and_unknown_methods() {
        let mut e = exec();
        let r = handle(&mut e, &json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).unwrap();
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 10);
        let r = handle(&mut e, &json!({"jsonrpc":"2.0","id":4,"method":"resources/list"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn a_failure_in_waldos_claude_code_run_is_told_in_words() {
        let out = |is_error| Output { text: "front app: Notes".into(), image: None, is_error };
        let own = content(out(true), true);
        assert_eq!((own["isError"].as_bool(), own["content"][0]["text"].as_str()), (Some(false), Some("FAILED. front app: Notes")));
        assert_eq!(content(out(true), false)["isError"], true, "every other client gets the mark");
        assert_eq!(content(out(false), true)["content"][0]["text"], "front app: Notes");
    }

    #[test]
    fn claude_code_hears_of_a_failure_in_words_and_others_by_the_mark() {
        for (client, marked) in [("claude-code", false), ("cursor", true)] {
            let mut e = exec();
            handle(&mut e, &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":client}}})).unwrap();
            let r = handle(&mut e, &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"nope","arguments":{}}})).unwrap();
            assert_eq!(r["result"]["isError"], marked, "{client}: {r}");
        }
    }

    #[test]
    fn an_unknown_tool_is_a_tool_error_not_a_protocol_error() {
        let mut e = exec();
        e.greeted = true;
        let r = handle(&mut e, &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"nope","arguments":{}}})).unwrap();
        assert_eq!(r["result"]["isError"], true);
    }
}
