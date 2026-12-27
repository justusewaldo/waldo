//! What older versions of Waldo left on this computer: `waldo forget` lists it,
//! and deletes it after a clear yes. Nothing else in Waldo reads, moves, or
//! deletes these files.
//!
//! It never lists what this version keeps: the history, workflows, switches,
//! settings, and keys. Where an old version wrote something of its own into one
//! of those, such as a time in a switch, only that part goes.

use crate::{session, state, store};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// In the state folder.
const STATE: &[(&str, &str)] = &[
    ("audit.jsonl", "the log of every tool call"),
    ("steers.jsonl", "every steering note"),
    ("exhaust.json", "labels of controls Waldo used"),
    ("spend.json", "what your Gemini key cost, by month"),
    ("spend.lock", "an empty lock"),
    ("app.json", "when the app last checked its grants"),
    ("TRACE_ON", "a switch this version has no use for"),
    ("CORNER_OFF", "a switch this version has no use for"),
    ("EDGE_OFF", "a switch this version has no use for"),
    ("steer.key", "an old mark for steering notes"),
    ("STEER", "steering notes that were never read"),
    ("task.json", "a task that is over"),
    ("gate.pending", "a question that is over"),
    ("waldo.sock", "a socket no one listens to"),
    ("workflows.json", "workflows saved by a very old version"),
    ("traces", "full records of runs, with screenshots"),
    ("tmp", "files of runs that are over"),
    ("agy", "the old run folder for Antigravity"),
    ("work", "the old run folder for the other AIs"),
];

/// In `~/.waldo`, or in the state folder of a version before it.
const DATA: &[(&str, &str)] = &[
    ("history.jsonl", "every task and answer"),
    ("usage.jsonl", "tokens, cost, and time of every run"),
    ("sessions", "every run, with its steps and transcript"),
    ("exports", "exported records"),
    ("imported", "records of still older versions"),
    ("README.md", "a note on the old folders"),
    (".layout", "a mark on the old folders"),
    (".lock", "an empty lock"),
];

/// In the home folder. macOS made the last ones for the app and its overlay.
const HOME: &[(&str, &str)] = &[
    ("Library/Logs/Waldo", "tasks and answers, as the app ran them"),
    ("Documents/Waldo Transcripts", "transcripts"),
    ("Library/Caches/com.justusewaldo.waldo", "macOS's cache for the app"),
    ("Library/Caches/waldo-overlay", "macOS's cache for the overlay"),
    ("Library/WebKit/com.justusewaldo.waldo", "macOS's web storage for the app"),
    ("Library/WebKit/waldo-overlay", "macOS's web storage for the overlay"),
    ("Library/HTTPStorages/com.justusewaldo.waldo", "macOS's web storage for the app"),
    ("Library/HTTPStorages/waldo-overlay", "macOS's web storage for the overlay"),
    ("Library/Preferences/com.justusewaldo.waldo.plist", "macOS's settings for the app's windows"),
    ("Library/Preferences/waldo-overlay.plist", "macOS's settings for the overlay's windows"),
    ("Library/Saved Application State/com.justusewaldo.waldo.savedState", "the app's windows, as macOS saved them"),
    ("Library/Saved Application State/waldo-overlay.savedState", "the overlay's windows, as macOS saved them"),
];

/// Switches an older version wrote a time and a reason into.
const SWITCHES: &[&str] = &["STOP", "PAUSE", "BYPASS", "CORNER_ON", "EDGE_ON", "NO_EXHAUST"];

/// How one thing goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    Delete,
    /// The file stays, and is empty.
    Empty,
    /// The workflow stays, without its counts.
    DropCounts,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Old {
    pub path: PathBuf,
    pub what: &'static str,
    pub bytes: u64,
    how: How,
}

/// A file's size, or a folder's with all in it. A link counts as itself.
fn size(p: &Path) -> u64 {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::read_dir(p).into_iter().flatten().flatten().map(|e| size(&e.path())).sum(),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// Everything an older version left. With `WALDO_HOME` or `WALDO_DATA` set, as in
/// tests, it looks in those folders only.
pub fn list() -> Vec<Old> {
    let mut out: Vec<Old> = Vec::new();
    let mut add = |path: PathBuf, what: &'static str, how: How| {
        if fs::symlink_metadata(&path).is_ok() && !out.iter().any(|o| o.path == path) {
            out.push(Old { bytes: size(&path), path, what, how });
        }
    };
    let (state, data) = (state::dir(), store::dir());
    for (name, what) in STATE {
        add(state.join(name), what, How::Delete);
    }
    for (name, what) in DATA {
        add(data.join(name), what, How::Delete);
        // The very first versions kept these two in the state folder.
        if matches!(*name, "history.jsonl" | "usage.jsonl") {
            add(state.join(name), what, How::Delete);
        }
    }
    for name in SWITCHES {
        let p = state.join(name);
        if fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && m.len() > 0) {
            add(p, "the time and reason in a switch. The switch stays as it is", How::Empty);
        }
    }
    for e in fs::read_dir(data.join("workflows")).into_iter().flatten().flatten() {
        add(e.path().join("runs.jsonl"), "every time a workflow ran. The workflow stays", How::Delete);
        let file = e.path().join("workflow.json");
        if store::read_json(&file).is_some_and(|v| v.get("runs").is_some() || v.get("last_run").is_some()) {
            add(file, "how often a workflow ran. The workflow stays", How::DropCounts);
        }
    }
    let custom = ["WALDO_HOME", "WALDO_DATA"].iter().any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from).filter(|h| !custom && !h.as_os_str().is_empty()) {
        for (name, what) in HOME {
            add(home.join(name), what, How::Delete);
        }
    }
    out
}

/// Why this is not the moment: a Waldo that runs may still write.
pub fn busy() -> Option<&'static str> {
    let serving = [state::run_dir().join("waldo.sock"), state::dir().join("waldo.sock")].iter().any(|s| UnixStream::connect(s).is_ok());
    (serving || session::current().is_some()).then_some("Waldo is running, and an older one may still write. Quit him first, then run this again.")
}

/// Removes one thing. A link goes, and what it points to stays.
pub fn remove(old: &Old) -> Result<(), String> {
    let done = match old.how {
        How::Empty => fs::write(&old.path, b""),
        How::DropCounts => {
            let mut v = store::read_json(&old.path).unwrap_or(Value::Null);
            let Some(w) = v.as_object_mut() else { return Ok(()) };
            w.retain(|k, _| matches!(k.as_str(), "name" | "task" | "saved"));
            store::write_json(&old.path, &json!(w))
        }
        How::Delete if fs::symlink_metadata(&old.path).is_ok_and(|m| m.is_dir()) => fs::remove_dir_all(&old.path),
        How::Delete => fs::remove_file(&old.path),
    };
    done.map_err(|e| format!("{}: {e}", old.path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_lists_what_is_old_and_leaves_what_is_kept() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-forget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        std::env::remove_var("WALDO_DATA");
        for d in ["sessions/s/runs/r/shots", "workflows/mail", "history", "elsewhere"] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        let w = |name: &str, text: &str| fs::write(home.join(name), text).unwrap();
        w("audit.jsonl", "{}\n");
        w("sessions/s/runs/r/shots/a.jpg", "12345");
        w("history.jsonl", "{}\n");
        w("workflows/mail/runs.jsonl", "{}\n");
        w("workflows/mail/workflow.json", r#"{"name":"Mail","task":"open Mail","saved":5,"runs":2,"last_run":9}"#);
        w("BYPASS", "2026-12-27T00:00:00Z a reason\n");
        w("CORNER_ON", "");
        w("elsewhere/precious", "x");
        std::os::unix::fs::symlink(home.join("elsewhere"), home.join("exports")).unwrap();
        let keep = ["keys.json", "policy.json", "providers.json", "agent", "harnesses.json", "budget.json", "history_keep", "ais.json"];
        for name in keep {
            w(name, "{}");
        }
        w(&format!("history/{}.json", "a".repeat(32)), "{}");

        let old = list();
        let names: Vec<String> = old.iter().map(|o| o.path.strip_prefix(&home).unwrap().display().to_string()).collect();
        assert_eq!(names, ["audit.jsonl", "history.jsonl", "sessions", "exports", "BYPASS", "workflows/mail/runs.jsonl", "workflows/mail/workflow.json"]);
        assert_eq!(old[2].bytes, 5, "a folder's size is what is in it");
        for o in &old {
            remove(o).unwrap();
        }
        assert!(list().is_empty(), "{:?}", list());
        assert_eq!(fs::read(home.join("BYPASS")).unwrap(), b"", "the switch is still on, and says nothing else");
        assert_eq!(store::read_json(&home.join("workflows/mail/workflow.json")).unwrap(), json!({ "name": "Mail", "task": "open Mail", "saved": 5 }));
        assert!(home.join("elsewhere/precious").exists(), "a link goes, and not what it points to");
        assert!(keep.iter().all(|n| home.join(n).exists()) && home.join("history").read_dir().unwrap().count() == 1);
        let _ = fs::remove_dir_all(&home);
    }
}
