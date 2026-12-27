//! The question behind a hard stop. `rules.rs` decides when one applies. Then
//! this file shows a dialog that only the person can answer.
// The constants keep the names Apple gives them.
#![allow(non_upper_case_globals)]

use crate::cf::Cf;
use crate::ffi::*;
use crate::hooks::{GateEvent, Hooks, NoopHooks};
use crate::state;
use serde_json::json;
use std::fs;
use std::ptr::null;
use std::time::Duration;

pub use crate::rules::*;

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

/// The panel helper: next to this binary, or the one `waldo grant` built.
fn helper() -> Option<std::path::PathBuf> {
    crate::panel::find()
}

/// Shows the panel: it never takes the keyboard, and Allow takes only a
/// real click. Any exit code it does not define is a no.
#[allow(clippy::disallowed_methods)] // the gate panel is a separate helper process by design
fn ask_with_panel(
    helper: &std::path::Path,
    gate: Gate,
    summary: &str,
    place: Option<&str>,
    timeout: Duration,
) -> Answer {
    let mut cmd = std::process::Command::new(helper);
    cmd.arg("--title").arg(gate.title());
    cmd.arg("--body").arg(format!("Waldo wants to do this on your Mac:\n\n{summary}"));
    cmd.arg("--timeout").arg(timeout.as_secs().to_string());
    if place.is_some() {
        cmd.arg("--minutes").arg(WINDOW_MINUTES.to_string());
    }
    cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    match cmd.status().ok().and_then(|s| s.code()) {
        Some(10) if place.is_none() => Answer::Once,
        Some(11) if place.is_some() => Answer::Minutes(WINDOW_MINUTES),
        Some(12) => Answer::Stop,
        _ => Answer::Deny,
    }
}

/// The fallback when the panel helper is missing: a system alert. Return
/// and Escape both land on a no, so a stray key can never allow.
fn ask_with_alert(gate: Gate, summary: &str, place: Option<&str>, timeout: Duration) -> Answer {
    let header = Cf::string(&format!("Waldo: {}", gate.title()));
    let body = Cf::string(&format!(
        "Waldo wants to do this on your Mac:\n\n{summary}\n\nNo answer in {} seconds counts as no.",
        timeout.as_secs()
    ));
    let deny = Cf::string("Deny");
    let stop = Cf::string("Stop everything");
    let allow = Cf::string(&match place {
        Some(_) => format!("Allow for {WINDOW_MINUTES} minutes"),
        None => "Allow once".to_string(),
    });
    let mut response: CFOptionFlags = kCFUserNotificationCancelResponse;
    let rc = unsafe {
        CFUserNotificationDisplayAlert(
            timeout.as_secs_f64(),
            kCFUserNotificationCautionAlertLevel,
            null(),
            null(),
            null(),
            header.as_ptr(),
            body.as_ptr(),
            deny.as_ptr(),
            stop.as_ptr(),
            allow.as_ptr(),
            &mut response,
        )
    };
    if rc != 0 {
        return Answer::Deny;
    }
    match response & 0x3 {
        kCFUserNotificationOtherResponse if place.is_some() => Answer::Minutes(WINDOW_MINUTES),
        kCFUserNotificationOtherResponse => Answer::Once,
        kCFUserNotificationAlternateResponse => Answer::Stop,
        _ => Answer::Deny,
    }
}

/// Asks the person and waits. No answer in time is a no.
pub fn ask(gate: Gate, summary: &str, place: Option<&str>, timeout: Duration) -> Answer {
    let mut noop = NoopHooks;
    ask_with_hooks(gate, summary, place, timeout, &mut noop)
}

/// Asks the person and notifies `hooks` before and after the gate dialog.
pub fn ask_with_hooks(
    gate: Gate,
    summary: &str,
    place: Option<&str>,
    timeout: Duration,
    hooks: &mut dyn Hooks,
) -> Answer {
    ask_showing(gate, summary, "", place, timeout, hooks)
}

/// The same, with words the person sees and no file keeps, such as the command
/// about to go into a terminal. It may hold a password.
pub fn ask_showing(
    gate: Gate,
    summary: &str,
    shown: &str,
    place: Option<&str>,
    timeout: Duration,
    hooks: &mut dyn Hooks,
) -> Answer {
    let body = if shown.is_empty() { summary.to_string() } else { format!("{shown}\n\n{summary}") };
    let _ = fs::write(pending_file(), state::unix_seconds().to_string());
    hooks.on_gate(GateEvent::Opening);
    let answer = match helper() {
        Some(h) => ask_with_panel(&h, gate, &body, place, timeout),
        None => ask_with_alert(gate, &body, place, timeout),
    };
    hooks.on_gate(GateEvent::Closing);
    let _ = fs::remove_file(pending_file());
    let answered = match answer {
        Answer::Deny => "deny",
        Answer::Once => "once",
        Answer::Minutes(_) => "minutes",
        Answer::Stop => "stop",
    };
    hooks.on_gate(GateEvent::Answered { gate: gate.id(), summary, place, answer: answered });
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    extern "C" {
        fn killpg(pgrp: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;

    /// A state folder with a panel that shows nothing. It waits for a file
    /// named `answer`, and gives up after 20 seconds.
    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("waldo-core-gate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let panel = home.join(crate::panel::NAME);
        fs::write(
            &panel,
            "#!/bin/sh\ncd \"$WALDO_HOME\"\necho $$ >> panels\nn=0\nwhile [ ! -e answer ] && [ $n -lt 400 ]; do sleep 0.05; n=$((n+1)); done\n",
        )
        .unwrap();
        fs::set_permissions(&panel, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("WALDO_HOME", &home);
        home
    }

    /// Not a test of its own. It is the other process in the tests below.
    #[test]
    fn asks_when_told_to() {
        if std::env::var_os("WALDO_TEST_ASK").is_none() {
            return;
        }
        // With no panel found, a real alert would show.
        assert_eq!(helper(), Some(state::dir().join(crate::panel::NAME)));
        ask(Gate::Money, "a test", None, Duration::from_secs(20));
    }

    /// Another process that asks, at the head of a group, as an agent is.
    #[allow(clippy::disallowed_methods)] // this test binary again, as a second process
    fn asker() -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "gate::tests::asks_when_told_to"])
            .env("WALDO_TEST_ASK", "1")
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    fn panels(home: &Path) -> Vec<i32> {
        let text = fs::read_to_string(home.join("panels")).unwrap_or_default();
        text.lines().filter_map(|l| l.parse().ok()).collect()
    }

    fn soon(what: &str, mut holds: impl FnMut() -> bool) {
        let start = Instant::now();
        while !holds() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_question_ends_with_the_process_that_asked() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = home("ends");
        let mut asker = asker();
        soon("the panel opens", || panels(&home).len() == 1);
        assert!(pending(), "a question in another process blocks this one");
        // Stop, steer, and quit all end the group.
        unsafe { killpg(asker.id() as i32, SIGKILL) };
        asker.wait().unwrap();
        soon("the question is gone, so nothing is pending", || !pending());
        let _ = fs::remove_dir_all(&home);
    }
}
