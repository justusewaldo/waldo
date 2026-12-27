//! One task is one headless Claude Code run. This file starts it, reads its
//! event stream, and turns each event into a line the bar can show. It knows
//! nothing about gpui.

use futures::channel::mpsc;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use waldo_runtime::harness::{self, cut, parse_line};

pub use waldo_runtime::harness::Ev as Said;

/// Added to Claude Code's own prompt for runs started from the bar.
const BAR_PROMPT: &str = "You were started from the Waldo bar on the user's Mac. \
Strictly use only Waldo's MCP tools (see, click, type, key, scroll, drag, app, and confirm) for every step. \
Never run shell or terminal commands (such as Bash or osascript). \
The user sees your text in a small window that shows plain text only, so do not use Markdown. \
Keep replies to a few plain sentences. Say what you did and what you saw, not how you did it.";

#[derive(Debug, PartialEq)]
pub enum Ev {
    /// The id to pass to the next run, so it carries on the same session.
    Session(String),
    Say(String),
    Tool(String),
    ToolError(String),
    Done { ok: bool, note: String },
    /// The process ended. The text is empty on a clean exit.
    Exit(String),
}

impl From<Said> for Ev {
    fn from(e: Said) -> Ev {
        match e {
            Said::Session(id) => Ev::Session(id),
            Said::Say(t) => Ev::Say(t),
            Said::Tool(t) => Ev::Tool(t),
            Said::ToolError(t) => Ev::ToolError(t),
            Said::Report(r) => Ev::Say(r["headline"].as_str().unwrap_or("").to_string()),
            Said::Done { ok, note, .. } => Ev::Done { ok, note },
        }
    }
}

/// The `claude` command, found as Waldo finds it.
pub fn find_claude() -> Option<PathBuf> {
    harness::find_claude()
}

/// Starts a run and returns its process id. Events arrive on `tx` until an
/// `Exit`. `resume` carries on an earlier session.
pub fn start(
    task: &str,
    resume: Option<&str>,
    tx: mpsc::UnboundedSender<Ev>,
) -> Result<u32, String> {
    let claude = find_claude().ok_or("The claude command was not found. Install Claude Code first.")?;
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
    let mut cmd = Command::new(claude);
    cmd.arg("-p").arg(task);
    cmd.args(["--output-format", "stream-json", "--verbose"]);
    cmd.args(["--append-system-prompt", BAR_PROMPT]);
    if let Some(id) = resume {
        cmd.args(["--resume", id]);
    }
    if let Ok(model) = std::env::var("WALDO_BAR_MODEL") {
        cmd.args(["--model", &model]);
    }
    for key in harness::API_KEYS {
        cmd.env_remove(key);
    }
    waldo_runtime::env::sanitize_command(&mut cmd);
    // Its own process group, so Stop can end the run and all it started.
    cmd.current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start claude: {e}"))?;
    let pid = child.id();
    let stdout = child.stdout.take().ok_or("no output pipe")?;
    let stderr = child.stderr.take();

    let errors = Arc::new(Mutex::new(String::new()));
    let sink = errors.clone();
    let err_thread = thread::spawn(move || {
        if let Some(mut e) = stderr {
            let mut text = String::new();
            let _ = e.read_to_string(&mut text);
            *sink.lock().unwrap() = text;
        }
    });
    thread::spawn(move || {
        let mut finished = false;
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            for said in parse_line(&line) {
                let ev = Ev::from(said);
                finished |= matches!(ev, Ev::Done { .. });
                let _ = tx.unbounded_send(ev);
            }
        }
        let status = child.wait();
        let _ = err_thread.join();
        let clean = finished || status.map(|s| s.success()).unwrap_or(false);
        let text = if clean { String::new() } else { cut(&errors.lock().unwrap(), 300) };
        let text = if !clean && text.is_empty() { "The run was stopped.".to_string() } else { text };
        let _ = tx.unbounded_send(Ev::Exit(text));
    });
    Ok(pid)
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Ends a run and every process it started.
pub fn stop(pid: u32) {
    const SIGTERM: i32 = 15;
    unsafe { kill(-(pid as i32), SIGTERM) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_parser_feeds_the_bar() {
        let end = r#"{"type":"result","subtype":"success","is_error":false,"result":"5535","session_id":"abc","num_turns":12,"duration_ms":10785}"#;
        let evs: Vec<Ev> = parse_line(end).into_iter().map(Ev::from).collect();
        assert_eq!(evs, vec![Ev::Session("abc".into()), Ev::Done { ok: true, note: "Done in 11 seconds, 12 turns.".into() }]);
        assert_eq!(cut("a  b\nc", 10), "a b c");
    }
}
