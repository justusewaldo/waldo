//! Persistent JSONL tool pipe over stdin and stdout.
//!
//! Keeps one [`Executor`] alive across lines, so element ids from `see`,
//! woken browser trees, and gate approvals persist without MCP JSON-RPC
//! framing. Send one JSON object per line:
//!
//! ```json
//! {"tool":"see","args":{"app":"Safari","screenshot":false}}
//! ```
//!
//! Optional `"id"` is echoed back in the reply. Each reply is one JSON line:
//!
//! ```json
//! {"ok":true,"is_error":false,"text":"...","image":"<optional base64 jpeg>"}
//! ```

use base64::Engine;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::process::ExitCode;
use waldo_runtime::exec::{Executor, Output};

fn format_reply(id: Option<Value>, out: Output) -> Value {
    let mut obj = serde_json::Map::new();
    if let Some(id) = id {
        obj.insert("id".into(), id);
    }
    obj.insert("ok".into(), json!(!out.is_error));
    obj.insert("is_error".into(), json!(out.is_error));
    obj.insert("text".into(), json!(out.text));
    if let Some(jpeg) = out.image {
        obj.insert(
            "image".into(),
            json!(base64::engine::general_purpose::STANDARD.encode(jpeg)),
        );
        obj.insert("mimeType".into(), json!("image/jpeg"));
    }
    Value::Object(obj)
}

/// Handles one parsed JSON request line against `exec`.
pub fn handle(exec: &mut Executor, msg: &Value) -> Value {
    let id = msg.get("id").cloned();
    let Some(tool) = msg.get("tool").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    else {
        return format_reply(
            id,
            Output {
                text: "request is missing \"tool\" (a tool name such as \"see\" or \"run\")".into(),
                image: None,
                is_error: true,
            },
        );
    };
    let args = match msg.get("args") {
        None | Some(Value::Null) => json!({}),
        Some(v) if v.is_object() => v.clone(),
        Some(_) => {
            return format_reply(
                id,
                Output { text: "\"args\" must be a JSON object".into(), image: None, is_error: true },
            );
        }
    };
    format_reply(id, exec.call(tool, &args))
}

/// Runs the JSONL pipe until stdin closes.
pub fn main() -> ExitCode {
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("waldo pipe: {e}");
            ExitCode::from(1)
        }
    }
}

pub fn serve() -> io::Result<()> {
    let mut exec = Executor::new();
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&mut exec, &msg),
            Err(e) => format_reply(
                None,
                Output { text: format!("parse error: {e}"), image: None, is_error: true },
            ),
        };
        writeln!(stdout, "{reply}")?;
        stdout.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec() -> Executor {
        std::env::set_var("WALDO_HOME", std::env::temp_dir().join("waldo-test-pipe"));
        Executor::new()
    }

    #[test]
    fn missing_tool_and_bad_args_return_clean_errors_with_id() {
        let mut e = exec();
        let r = handle(&mut e, &json!({ "id": 7 }));
        assert_eq!(r["id"], 7);
        assert_eq!(r["ok"], false);
        assert_eq!(r["is_error"], true);
        assert!(r["text"].as_str().unwrap().contains("missing \"tool\""));

        let r = handle(&mut e, &json!({ "id": "req-2", "tool": "see", "args": [1, 2] }));
        assert_eq!(r["id"], "req-2");
        assert_eq!(r["ok"], false);
        assert!(r["text"].as_str().unwrap().contains("JSON object"));
    }

    #[test]
    fn unknown_tool_reports_tool_error() {
        let mut e = exec();
        let r = handle(&mut e, &json!({ "id": 9, "tool": "nope", "args": {} }));
        assert_eq!(r["id"], 9);
        assert_eq!(r["ok"], false);
        assert_eq!(r["is_error"], true);
    }
}
