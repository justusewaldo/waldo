//! The question behind a hard stop, on Linux. The rules are the same ones the
//! Mac uses, in `waldo_core::rules`.

use crate::state;
use serde_json::json;
use std::fs;
use std::time::Duration;

pub use waldo_core::rules::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Deny,
    Once,
    /// Yes for this app or place for a few minutes.
    Minutes(u64),
    /// No, and stop every session until the person resumes.
    Stop,
}

pub const WINDOW_MINUTES: u64 = 10;

fn pending_file() -> std::path::PathBuf {
    state::dir().join("gate.pending")
}

/// True while a dialog is waiting for the person. No input may be posted
/// while this holds, so the agent can never answer its own question.
pub fn pending() -> bool {
    let path = pending_file();
    let Ok(text) = fs::read_to_string(&path) else { return false };
    let started: u64 = text.trim().parse().unwrap_or(0);
    if state::unix_seconds().saturating_sub(started) > 900 {
        let _ = fs::remove_file(&path);
        return false;
    }
    true
}

/// Asks the person and waits. No answer in time is a no.
pub fn ask(gate: Gate, summary: &str, place: Option<&str>, timeout: Duration) -> Answer {
    let _ = fs::write(pending_file(), state::unix_seconds().to_string());
    let answer = {
        crate::overlay::gate(true);
        let ans = crate::linux_desktop::ask_gate_dialog(gate, summary, place, timeout);
        crate::overlay::gate(false);
        ans
    };
    let _ = fs::remove_file(pending_file());
    let answered = match answer {
        Answer::Deny => "deny",
        Answer::Once => "once",
        Answer::Minutes(_) => "minutes",
        Answer::Stop => "stop",
    };
    // The person's yes or no: the strongest signal a trace holds.
    crate::trace::event("human.gate", json!({ "gate": gate.id(), "summary": summary, "place": place, "answer": answered }));
    state::audit(json!({
        "event": "gate",
        "gate": gate.id(),
        "summary": summary,
        "place": place,
        "answer": answered,
    }));
    if answer == Answer::Stop {
        state::stop("stopped from a gate dialog");
    }
    answer
}
