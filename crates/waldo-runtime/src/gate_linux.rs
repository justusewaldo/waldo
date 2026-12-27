//! The question behind a hard stop, on Linux. The rules are the same ones the
//! Mac uses, in `waldo_core::rules`.

use crate::state;
use serde_json::json;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, UNIX_EPOCH};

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

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}
const LOCK_SH: i32 = 1;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

/// Locked while a question is up. The kernel lets go when the process that
/// asked is gone, however it ends. The dialog sees that and closes. The file is
/// empty, and it stays: with a new one in its place, two processes could each
/// hold a lock.
fn lock_file() -> std::path::PathBuf {
    state::dir().join("gate.lock")
}

/// Marks a question as open, until the lock is dropped. Two processes that ask
/// at once take turns. The time is for a Waldo from before the lock, and the
/// plus, which it reads as part of the number, says that a lock goes with it.
fn open_question() -> Option<fs::File> {
    let file = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(lock_file()).ok();
    let lock = file.filter(|f| unsafe { flock(f.as_raw_fd(), LOCK_EX) } == 0);
    let _ = fs::write(pending_file(), format!("{}{}", if lock.is_some() { "+" } else { "" }, state::unix_seconds()));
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

/// Asks the person and waits. No answer in time is a no.
pub fn ask(gate: Gate, summary: &str, place: Option<&str>, timeout: Duration) -> Answer {
    let _lock = open_question();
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
        let home = std::env::temp_dir().join(format!("waldo-runtime-gate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let panel = home.join("python3");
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
        // The stand-in for python3 comes first, so no real dialog shows.
        let path = std::env::var("PATH").unwrap();
        std::env::set_var("PATH", format!("{}:{path}", state::dir().display()));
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
