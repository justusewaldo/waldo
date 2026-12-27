//! Where the things a person chose to keep live: `~/.waldo`.
//!
//! ```text
//! ~/.waldo/
//!   history/<name>.json              one conversation each. See [`crate::history`]
//!   workflows/<name>/workflow.json   a task saved under a name
//!   harnesses.json                   AIs the person added
//! ```
//!
//! `WALDO_DATA` moves it. With `WALDO_HOME` set, as in tests, it is that
//! folder. Switches, settings, and keys are in the state folder.
//!
//! Older versions kept more here. This one never reads, moves, or deletes it by
//! itself. `waldo forget` lists it. See [`crate::forget`].

use crate::state;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The folder's path. Nothing is made until there is something to put in it.
pub fn dir() -> PathBuf {
    for var in ["WALDO_DATA", "WALDO_HOME"] {
        if let Some(p) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            return PathBuf::from(p);
        }
    }
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".waldo")
}

/// Writes JSON that only this user can read, in one rename, so a reader sees all
/// of it or none of it. The file on its way has this process in its name, so
/// that [`leftover`] can tell what a crash left.
pub fn write_json(path: &Path, v: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        state::make_private_dir(parent);
    }
    let tmp = path.with_extension(format!("{}.writing", std::process::id()));
    let text = serde_json::to_string_pretty(v)? + "\n";
    let _ = fs::remove_file(&tmp);
    let wrote = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&tmp, path));
    if wrote.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    wrote
}

/// True for a file that [`write_json`] began and a process now gone never ended.
pub fn leftover(name: &str) -> bool {
    let Some(rest) = name.strip_suffix(".writing") else { return false };
    let pid = rest.rsplit('.').next().and_then(|p| p.parse().ok());
    pid.is_none_or(|pid| !state::alive(pid))
}

pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}
