//! A driver session: another app's AI drives Waldo over MCP, and the person
//! gets the same Waldo they get from his own box. He shows, the bar is up
//! with Pause, Steer, and Stop, the input is held while he acts, and only
//! one task runs at a time. The thread stays with the driver: no box, no
//! answer card.
//!
//! MCP has no word for "the task is over", so a session starts with the
//! driver's first tool call and ends after a quiet spell, a stop, or the
//! driver going away.

use crate::exec::Output;
use crate::history::{self, Entry, Step};
use crate::session::Session;
use crate::{harness, overlay, state};
use serde_json::Value;
use std::sync::{Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

/// How long the bar stays after the driver's last call.
const QUIET: Duration = Duration::from_secs(120);

/// How long a driver's call waits on a pause before it hands back to the
/// driver's own chat. Most MCP clients give a tool call about a minute.
pub const PAUSE_WAIT: Duration = Duration::from_secs(20);

pub const PAUSED_HANDBACK: &str = "The user paused Waldo. Nothing was done. Do not call Waldo's tools again \
until the user tells you, in this chat, to carry on. Tell them you are waiting.";

const BUSY: &str = "Waldo is busy with another task, and he does one at a time. Nothing was done. \
Tell the user, and try again when that task is over.";

struct Live {
    session: Session,
    began: u64,
    clock: Instant,
    last: Instant,
    busy: bool,
    stopped: bool,
    steps: Vec<Step>,
}

struct Driver {
    id: String,
    name: String,
    live: Option<Live>,
}

static DRIVER: Mutex<Option<Driver>> = Mutex::new(None);
static WATCH: Once = Once::new();

fn lock() -> MutexGuard<'static, Option<Driver>> {
    DRIVER.lock().unwrap_or_else(|e| e.into_inner())
}

/// The app on the other end, as the bar and the menu name it.
fn name_of(info: &Value) -> (String, String) {
    let id = info["name"].as_str().unwrap_or("").trim().to_lowercase();
    let known = [("claude-code", "Claude Code"), ("claude", "Claude"), ("cursor", "Cursor"), ("zed", "Zed"), ("antigravity", "Antigravity"), ("codex", "Codex"), ("opencode", "OpenCode"), ("gemini", "Gemini")];
    let name = known
        .iter()
        .find(|(k, _)| id.starts_with(k))
        .map(|(_, n)| n.to_string())
        .or_else(|| info["title"].as_str().or(info["name"].as_str()).map(|s| harness::cut(s, 40)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Another app".into());
    (if id.is_empty() { "mcp".into() } else { id }, name)
}

/// This MCP server serves another app's AI. A server that a Waldo session
/// started (`WALDO_OWNER`) is that session's, not a driver.
pub fn enlist(info: &Value) {
    if std::env::var_os("WALDO_OWNER").is_some() {
        return;
    }
    let (id, name) = name_of(info);
    let mut g = lock();
    match g.as_mut() {
        Some(d) => (d.id, d.name) = (id, name),
        None => *g = Some(Driver { id, name, live: None }),
    }
    drop(g);
    WATCH.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(1));
            let mut g = lock();
            let Some(d) = g.as_mut() else { continue };
            let over = d.live.as_ref().is_some_and(|l| !l.busy && (state::stopped() || (l.last.elapsed() > QUIET && !state::paused())));
            if over {
                finish(d);
            }
        });
    });
}

/// True when another app's AI drives this process.
pub fn active() -> bool {
    lock().is_some()
}

/// A call arrives while Waldo is stopped: he shows, with Play to hand.
pub fn call_arrives() {
    if active() && state::stopped() {
        overlay::waiting();
    }
}

/// A tool is about to run. The first one starts the session: the lock, the
/// word to Waldo.app, and Waldo on screen.
pub fn call_starts(tool: &str, args: &Value) -> Result<(), String> {
    let mut g = lock();
    let Some(d) = g.as_mut() else { return Ok(()) };
    if d.live.is_none() {
        let Some(session) = Session::take() else { return Err(BUSY.into()) };
        session.tell_driver(&d.id, &d.name);
        // A note typed for a task that is over would land in the wrong one.
        let _ = state::take_steers();
        overlay::drive(&d.name);
        let now = Instant::now();
        d.live = Some(Live { session, began: state::unix_seconds(), clock: now, last: now, busy: false, stopped: false, steps: Vec::new() });
    }
    let Some(live) = d.live.as_mut() else { return Ok(()) };
    live.busy = true;
    let line = step_line(tool, args);
    overlay::step("tool", &line);
    keep(live, "tool", &line);
    Ok(())
}

/// One call as the trail and the history show it. Characters typed one key at a
/// time are counted, not named: together they can spell a password.
fn step_line(tool: &str, args: &Value) -> String {
    let mut args = args.clone();
    if let Some(keys) = args.get_mut("keys") {
        *keys = state::quiet_keys(keys);
    }
    harness::tool_line(&format!("mcp__waldo__{tool}"), &args)
}

fn keep(live: &mut Live, kind: &str, text: &str) {
    if live.steps.len() < 400 {
        live.steps.push(Step { kind: kind.into(), text: harness::cut(text, 400) });
    }
}

/// A top-level call is over.
pub fn call_ends(out: &mut Output) {
    let mut g = lock();
    let Some(d) = g.as_mut() else { return };
    if out.text.starts_with("Stopped by the user") {
        // A driver's person has Waldo's bar, not a terminal.
        out.text = out.text.replace("They resume with `waldo resume`.", "They resume with Play in Waldo's bar or menu.");
    }
    let Some(live) = d.live.as_mut() else { return };
    live.busy = false;
    live.last = Instant::now();
    if out.text.starts_with("Stopped by the user") {
        live.stopped = true;
    } else if out.is_error && out.text != PAUSED_HANDBACK {
        let said = harness::cut(&harness::for_a_person(&out.text), 220);
        overlay::step("error", &said);
        keep(live, "error", &said);
    }
}

/// The driver is gone: its session ends with it.
pub fn close() {
    if let Some(d) = lock().as_mut() {
        finish(d);
    }
}

fn finish(d: &mut Driver) {
    let Some(live) = d.live.take() else { return };
    let stopped = live.stopped || state::stopped();
    if !stopped {
        overlay::end();
    }
    let steers: Vec<String> = state::steers_since(live.began).into_iter().map(|(_, t)| t).collect();
    let _ = state::take_steers();
    let task = format!("{} drove Waldo", d.name);
    let mut steps = live.steps;
    steps.extend(steers.iter().map(|n| Step { kind: "steer".into(), text: n.clone() }));
    let count = steps.iter().filter(|s| s.kind == "tool").count();
    history::record(&Entry {
        id: history::new_id(live.began, &task),
        started: live.began,
        ms: live.clock.elapsed().as_millis() as u64,
        task,
        agent: d.id.clone(),
        via: d.name.clone(),
        ok: !stopped,
        stopped,
        note: if stopped { "Stopped.".into() } else { format!("{count} steps. The thread is in {}.", d.name) },
        steps,
        steers,
        ..Entry::default()
    });
    // Dropping the session clears task.json and frees the lock.
    drop(live.session);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_history_names_no_typed_character() {
        let line = step_line("key", &json!({ "keys": ["h", "u", "n", "tab"], "app": "Safari" }));
        assert_eq!(line, "key 3 characters, tab in Safari");
        assert_eq!(step_line("type", &json!({ "text": "hunter2" })), "type 7 characters");
    }

    #[test]
    fn a_driver_is_named_for_the_person() {
        assert_eq!(name_of(&json!({ "name": "claude-code", "version": "2" })), ("claude-code".into(), "Claude Code".into()));
        assert_eq!(name_of(&json!({ "name": "Zed" })).1, "Zed");
        assert_eq!(name_of(&json!({ "name": "acme-ide", "title": "Acme IDE" })).1, "Acme IDE");
        assert_eq!(name_of(&Value::Null), ("mcp".into(), "Another app".into()));
        assert!(!PAUSED_HANDBACK.contains('\u{2014}') && !BUSY.contains('\u{2014}'));
    }
}
