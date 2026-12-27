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
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::ptr::null;
use std::time::{Duration, UNIX_EPOCH};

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

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}
const LOCK_SH: i32 = 1;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

/// Locked while a question is up. The kernel lets go when the process that
/// asked and its panel are both gone, however they end. The file is empty, and
/// it stays: with a new one in its place, two processes could each hold a lock.
fn lock_file() -> std::path::PathBuf {
    state::dir().join("gate.lock")
}

/// Marks a question as open, until the lock is dropped. Two processes that ask
/// at once take turns. The time is for a Waldo from before the lock, and the
/// plus, which it reads as part of the number, says that a lock goes with it.
/// The system alert cannot hold the lock, so it gets no plus.
fn open_question(panel: bool) -> Option<fs::File> {
    let file = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(lock_file()).ok();
    let lock = file.filter(|f| unsafe { flock(f.as_raw_fd(), LOCK_EX) } == 0);
    let _ = fs::write(pending_file(), format!("{}{}", if panel && lock.is_some() { "+" } else { "" }, state::unix_seconds()));
    lock
}

/// True while a dialog is waiting for the person. No input may be posted
/// while this holds, so the agent can never answer its own question.
pub fn pending() -> bool {
    let mut free = false;
    if let Ok(f) = fs::File::open(lock_file()) {
        free = unsafe { flock(f.as_raw_fd(), LOCK_SH | LOCK_NB) } == 0;
        if !free && io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock {
            return true;
        }
    }
    let path = pending_file();
    let Ok(text) = fs::read_to_string(&path) else { return false };
    if free && text.starts_with('+') {
        return false;
    }
    // No lock to go by: an older Waldo asked, or this disk has no locks. A file
    // caught half written has no time in it yet, so its own time counts.
    let written = || fs::metadata(&path).and_then(|m| m.modified()).ok()?.duration_since(UNIX_EPOCH).ok();
    let started: u64 = text.trim().parse().ok().or_else(|| written().map(|d| d.as_secs())).unwrap_or(0);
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
    lock: Option<fs::File>,
) -> Answer {
    let mut cmd = std::process::Command::new(helper);
    cmd.arg("--title").arg(gate.title());
    cmd.arg("--body").arg(format!("Waldo wants to do this on your Mac:\n\n{summary}"));
    cmd.arg("--timeout").arg(timeout.as_secs().to_string());
    if place.is_some() {
        cmd.arg("--minutes").arg(WINDOW_MINUTES.to_string());
    }
    // The panel prints nothing. It gets the lock as its output, so the question
    // stays open for as long as the panel is up, even when this process dies.
    cmd.stdout(lock.map_or_else(std::process::Stdio::null, Into::into)).stderr(std::process::Stdio::null());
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
    let panel = helper();
    let lock = open_question(panel.is_some());
    hooks.on_gate(GateEvent::Opening);
    let answer = match panel {
        Some(h) => {
            let held = lock.as_ref().and_then(|f| f.try_clone().ok());
            ask_with_panel(&h, gate, &body, place, timeout, held)
        }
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
        fn kill(pid: i32, sig: i32) -> i32;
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

    #[test]
    fn a_panel_still_up_blocks_after_who_asked_is_gone() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = home("orphan");
        let mut asker = asker();
        soon("the panel opens", || panels(&home).len() == 1);
        unsafe { kill(asker.id() as i32, SIGKILL) };
        asker.wait().unwrap();
        assert!(pending(), "the panel is still on screen");
        unsafe { kill(panels(&home)[0], SIGKILL) };
        soon("the panel is gone", || !pending());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn two_that_ask_at_once_take_turns() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = home("two");
        let mut first = asker();
        soon("the first panel opens", || panels(&home).len() == 1);
        let mut second = asker();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(panels(&home).len(), 1, "one question at a time");
        fs::remove_file(pending_file()).unwrap();
        assert!(pending(), "the lock counts, whoever removes the file");
        unsafe { killpg(first.id() as i32, SIGKILL) };
        first.wait().unwrap();
        soon("the second panel opens", || panels(&home).len() == 2);
        assert!(pending(), "the end of one question does not hide the other");
        fs::write(home.join("answer"), "").unwrap();
        assert!(second.wait().unwrap().success());
        assert!(!pending() && !pending_file().exists());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_file_with_no_question_behind_it_blocks_only_when_it_may_be_real() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = home("marks");
        let now = state::unix_seconds();
        let blocks = |mark: String| {
            fs::write(pending_file(), mark).unwrap();
            pending()
        };
        assert!(!pending(), "no files at all");
        assert!(blocks(now.to_string()), "an older Waldo holds no lock, so its question counts");
        assert!(!blocks((now - 901).to_string()), "for 15 minutes");
        assert!(blocks(String::new()), "half written");
        assert!(blocks(format!("+{now}")), "a lock that cannot be looked at proves nothing");
        fs::write(lock_file(), "").unwrap();
        assert!(!blocks(format!("+{now}")), "who asked died, before the panel or after");
        assert!(blocks(now.to_string()) && blocks(String::new()), "the older ones still count");
        assert_eq!(format!("+{now}").parse(), Ok(now), "an older Waldo reads the time in a new file");
        let _ = fs::remove_dir_all(&home);
    }
}
