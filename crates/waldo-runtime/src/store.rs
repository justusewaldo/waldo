//! Where Waldo keeps what he has done: `~/.waldo`, one folder per thing, the
//! way Claude Code keeps `~/.claude` and Antigravity CLI keeps
//! `~/.gemini/antigravity-cli`.
//!
//! ```text
//! ~/.waldo/
//!   README.md            what lives where
//!   history.jsonl        every task, one line each, oldest first
//!   usage.jsonl          tokens, cost, time, and outcome of every run
//!   sessions/<id>/       one folder per session, from the box opening to closing
//!     session.json       when it ran, how it started, and each run in it
//!     runs/<id>/         one folder per run
//!       run.json         the task, the answer, every step, usage, and outcome
//!       transcript.md    the run, written out to read
//!       events.jsonl     the full trace, only with `waldo traces on`
//!       shots/           the screenshots the model saw, only with `waldo traces on`
//!   workflows/<name>/    one folder per saved workflow
//!     workflow.json      its name and task
//!     runs.jsonl         every time it ran
//!   exports/             trace exports for training
//!   imported/            files moved here from older versions of Waldo
//! ```
//!
//! `WALDO_DATA` moves it. With `WALDO_HOME` set, as in tests, the records
//! live in that folder. Switches, keys, and the activity log stay in the
//! state folder.

use crate::state;
use crate::trace;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// The layout this code writes. A store marked with it is up to date.
const LAYOUT: &str = "1";

const README: &str = "# Waldo

Everything Waldo has done lives here, one folder per thing.

- `history.jsonl`: every task, one line each, oldest first.
- `usage.jsonl`: tokens, cost, time, and outcome of every run.
- `sessions/`: one folder per session. A session runs from the moment Waldo's box opens until it closes.
  - `session.json`: when it ran, how it started, and each run in it.
  - `runs/`: one folder per run.
    - `run.json`: the task, the answer, every step, steering, usage, and how it ended.
    - `transcript.md`: the run, written out to read.
    - `events.jsonl`: the full trace. Every model call, every tool call, and every time you stepped in.
    - `shots/`: the screenshots the model saw.

      Waldo keeps these last two only after you run `waldo traces on`. `waldo traces off` stops it.
- `workflows/`: one folder per saved workflow.
  - `workflow.json`: its name and task.
  - `runs.jsonl`: every time it ran.
- `exports/`: trace exports for training, from `waldo traces export`.
- `imported/`: files moved here from older versions of Waldo.

API keys and private keys are scrubbed from every trace. Text typed into a password field is masked.

Switches, keys, and the activity log stay in Waldo's state folder.
";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn mkdir(p: &Path) {
    if !p.exists() {
        let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(p);
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

// ---- where -------------------------------------------------------------------

fn base() -> PathBuf {
    if let Some(p) = std::env::var_os("WALDO_DATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("WALDO_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".waldo")
}

/// The store has its folders, its README, and the records older versions
/// of Waldo left elsewhere, once per process for each place it lives.
static ENSURED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// `~/.waldo`, ready to use.
pub fn dir() -> PathBuf {
    let base = base();
    let mut transcripts = Vec::new();
    {
        let mut done = lock(&ENSURED);
        if done.as_deref() == Some(base.as_path()) {
            return base;
        }
        mkdir(&base.join("sessions"));
        mkdir(&base.join("workflows"));
        let readme = base.join("README.md");
        if !readme.exists() {
            let _ = fs::write(&readme, README);
        }
        if let Some(moved) = migrate(&base) {
            transcripts = moved;
        }
        *done = Some(base.clone());
    }
    // Transcripts read the store back, so they are written once it is marked ready.
    for run in transcripts {
        crate::history::write_transcript_for(&run);
    }
    base
}

pub fn sessions_dir() -> PathBuf {
    dir().join("sessions")
}

pub fn workflows_dir() -> PathBuf {
    dir().join("workflows")
}

pub fn exports_dir() -> PathBuf {
    let d = dir().join("exports");
    mkdir(&d);
    d
}

/// Every task, one line each.
pub fn history_path() -> PathBuf {
    dir().join("history.jsonl")
}

/// One line per run: tokens, cost, time, and outcome.
pub fn usage_path() -> PathBuf {
    dir().join("usage.jsonl")
}

/// An id that sorts by time: the UTC start and a short hash, as
/// `20261210-000510-3fa2c1`.
pub fn new_id(secs: u64, salt: &str) -> String {
    let mut seed = salt.as_bytes().to_vec();
    seed.extend(secs.to_le_bytes());
    seed.extend(std::process::id().to_le_bytes());
    format!("{}-{:06x}", trace::compact(secs), fnv(&seed) & 0xff_ffff)
}

fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A run's folder, wherever its session is.
pub fn find_run(id: &str) -> Option<PathBuf> {
    let id = id.trim();
    if !plain_id(id) {
        return None;
    }
    let sessions = fs::read_dir(sessions_dir()).ok()?;
    sessions.flatten().map(|s| s.path().join("runs").join(id)).find(|p| p.is_dir())
}

/// A run's folder from its session's id, or found when the session is unknown.
pub fn run_dir_in(session: &str, id: &str) -> Option<PathBuf> {
    if plain_id(session) && plain_id(id) {
        let p = sessions_dir().join(session).join("runs").join(id);
        if p.is_dir() {
            return Some(p);
        }
    }
    find_run(id)
}

/// Every run's id, newest first.
pub fn run_ids() -> Vec<String> {
    let Ok(sessions) = fs::read_dir(sessions_dir()) else { return Vec::new() };
    let mut ids: Vec<String> = sessions
        .flatten()
        .filter_map(|s| fs::read_dir(s.path().join("runs")).ok())
        .flat_map(|runs| runs.flatten().filter(|r| r.path().is_dir()).map(|r| r.file_name().to_string_lossy().to_string()).collect::<Vec<_>>())
        .collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.dedup();
    ids
}

/// Every session's id, newest first.
pub fn session_ids() -> Vec<String> {
    let Ok(sessions) = fs::read_dir(sessions_dir()) else { return Vec::new() };
    let mut ids: Vec<String> = sessions.flatten().filter(|s| s.path().is_dir()).map(|s| s.file_name().to_string_lossy().to_string()).collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids
}

// ---- JSON files ----------------------------------------------------------------

/// Writes JSON in one rename, readable by this user only.
pub fn write_json(path: &Path, v: &Value) {
    let tmp = path.with_extension(format!("writing-{}", std::process::id()));
    let text = serde_json::to_string_pretty(v).unwrap_or_default() + "\n";
    let wrote = fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&tmp).and_then(|mut f| f.write_all(text.as_bytes()));
    if wrote.is_ok() {
        let _ = fs::rename(&tmp, path);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// Adds fields to a JSON object on disk, keeping the rest.
pub fn merge_json(path: &Path, fields: &Value) {
    let mut v = read_json(path).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if let (Some(obj), Some(add)) = (v.as_object_mut(), fields.as_object()) {
        for (k, val) in add {
            obj.insert(k.clone(), val.clone());
        }
    }
    write_json(path, &v);
}

/// Appends one line, readable by this user only.
pub fn append_line(path: &Path, line: &str) {
    let opened = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path);
    if let Ok(mut f) = opened {
        let _ = f.write_all(format!("{}\n", line.trim_end()).as_bytes());
    }
}

// ---- sessions ------------------------------------------------------------------

/// One session's folder. It is made with the session's first run, so a box
/// opened and closed with no task leaves nothing behind.
pub struct SessionFolder {
    pub id: String,
    kind: String,
    meta: Value,
    started_ms: u64,
    made: bool,
    closed: bool,
}

impl SessionFolder {
    /// `kind` says how the session started: box, command, loop, or mcp.
    pub fn new(kind: &str, meta: Value) -> SessionFolder {
        let secs = state::unix_seconds();
        SessionFolder {
            id: new_id(secs, &format!("session {kind}")),
            kind: kind.to_string(),
            meta,
            started_ms: trace::now_ms(),
            made: false,
            closed: false,
        }
    }

    pub fn dir(&self) -> PathBuf {
        sessions_dir().join(&self.id)
    }

    fn json_path(&self) -> PathBuf {
        self.dir().join("session.json")
    }

    /// A run's folder in this session, made now.
    pub fn run_dir(&mut self, run_id: &str) -> PathBuf {
        let dir = self.dir();
        if !self.made {
            mkdir(&dir.join("runs"));
            let mut v = json!({
                "id": self.id,
                "kind": self.kind,
                "started": trace::iso_ms(self.started_ms),
                "ended": null,
                "pid": std::process::id(),
                "waldo": env!("CARGO_PKG_VERSION"),
                "os": std::env::consts::OS,
                "runs": [],
            });
            if let (Some(obj), Some(meta)) = (v.as_object_mut(), self.meta.as_object()) {
                for (k, val) in meta {
                    obj.entry(k.clone()).or_insert(val.clone());
                }
            }
            write_json(&self.json_path(), &v);
            self.made = true;
        }
        let run = dir.join("runs").join(run_id);
        mkdir(&run);
        run
    }

    /// Records one run in `session.json`, or updates it when it is there.
    pub fn add_run(&self, run: Value) {
        if !self.made {
            return;
        }
        let path = self.json_path();
        let mut v = read_json(&path).filter(Value::is_object).unwrap_or_else(|| json!({ "id": self.id, "runs": [] }));
        if !v["runs"].is_array() {
            v["runs"] = json!([]);
        }
        if let Some(list) = v["runs"].as_array_mut() {
            match list.iter_mut().find(|r| r["id"] == run["id"]) {
                Some(existing) => *existing = run,
                None => list.push(run),
            }
        }
        write_json(&path, &v);
    }

    /// The session is over.
    pub fn close(&mut self) {
        if self.made && !self.closed {
            merge_json(&self.json_path(), &json!({ "ended": trace::iso_ms(trace::now_ms()) }));
            self.closed = true;
        }
    }
}

impl Drop for SessionFolder {
    fn drop(&mut self) {
        self.close();
    }
}

/// What `session.json` lists for one run.
pub fn run_entry(run_id: &str, run: &Value) -> Value {
    // A traced run says how it went under outcome. An untraced one says it at the top.
    let said = |k: &str| if run["outcome"][k].is_null() { run[k].clone() } else { run["outcome"][k].clone() };
    json!({
        "id": run_id,
        "task": crate::harness::cut(run["task"].as_str().unwrap_or(""), 200),
        "started": run["started"],
        "agent": run["agent"],
        "runner": if run["runner"].is_null() { run["via"].clone() } else { run["runner"].clone() },
        "model": run["model"],
        "ok": said("ok"),
        "stopped": said("stopped"),
        "steered": said("steered"),
        "thread": run["thread"],
        "trigger": run["trigger"],
    })
}

// ---- moving in the records older versions left elsewhere ---------------------------

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}
const LOCK_EX: i32 = 2;
const LOCK_UN: i32 = 8;

/// Moves a file or folder, across disks too. False when it could not.
fn move_path(from: &Path, to: &Path) -> bool {
    if let Some(parent) = to.parent() {
        mkdir(parent);
    }
    if fs::rename(from, to).is_ok() {
        return true;
    }
    if copy_all(from, to).is_ok() {
        return if from.is_dir() { fs::remove_dir_all(from).is_ok() } else { fs::remove_file(from).is_ok() };
    }
    false
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

fn first_event(dir: &Path) -> Value {
    fs::read_to_string(dir.join("events.jsonl"))
        .ok()
        .and_then(|t| t.lines().next().and_then(|l| serde_json::from_str::<Value>(l).ok()))
        .unwrap_or(Value::Null)
}

/// True when an older version of Waldo left records where it used to keep them.
fn legacy_records(base: &Path, old: &Path, custom: bool) -> bool {
    let docs = !custom && home_documents_transcripts().is_dir();
    old.join("traces").is_dir()
        || (old != base && old.join("history.jsonl").is_file())
        || old.join("workflows.json").is_file()
        || docs
}

fn home_documents_transcripts() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Documents/Waldo Transcripts")
}

/// Moves what older versions of Waldo kept in the state folder into this
/// store: traces become run folders inside session folders, and the
/// history, usage ledger, workflows, and exported transcripts follow. The
/// old files go to `imported/`, so nothing is lost. It runs whenever such
/// records turn up, because an older Waldo still running can leave more, and
/// it leaves alone any trace a running Waldo is still writing. Returns the
/// runs whose transcripts are to be written once the store is ready.
fn migrate(base: &Path) -> Option<Vec<PathBuf>> {
    let marker = base.join(".layout");
    if !marker.exists() {
        let _ = fs::write(&marker, format!("{LAYOUT}\n"));
    }
    let old = state::dir();
    let custom = std::env::var_os("WALDO_DATA").is_some() || std::env::var_os("WALDO_HOME").is_some();
    if !legacy_records(base, &old, custom) {
        return None;
    }
    let lock_file = fs::OpenOptions::new().create(true).write(true).truncate(false).mode(0o600).open(base.join(".lock")).ok()?;
    let fd = lock_file.as_raw_fd();
    unsafe { flock(fd, LOCK_EX) };
    let moved = migrate_locked(base, &old, custom);
    unsafe { flock(fd, LOCK_UN) };
    Some(moved)
}

/// Trace folders a running Waldo is writing now: the ones its pointer files
/// name, while the process that wrote the pointer is alive.
fn live_traces() -> Vec<PathBuf> {
    let mut live = Vec::new();
    for e in fs::read_dir(state::tmp_dir()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(pid) = name.strip_prefix("trace-").and_then(|r| r.strip_suffix(".json")).and_then(|p| p.parse::<i32>().ok()) else { continue };
        if !crate::session::alive(pid) {
            continue;
        }
        if let Some(dir) = read_json(&e.path()).and_then(|v| v["dir"].as_str().map(PathBuf::from)) {
            live.push(dir);
        }
    }
    live
}

/// A run's folder in the store at `base`, and its session's id.
fn find_run_in(base: &Path, id: &str) -> Option<(String, PathBuf)> {
    if !plain_id(id) {
        return None;
    }
    fs::read_dir(base.join("sessions")).ok()?.flatten().find_map(|s| {
        let p = s.path().join("runs").join(id);
        p.is_dir().then(|| (s.file_name().to_string_lossy().to_string(), p))
    })
}

/// The imported session that already holds runs of this process, from an
/// earlier import, when its runs started within a day of `t_ms`.
fn imported_session_for(base: &Path, pid: i64, t_ms: u64) -> Option<(String, PathBuf)> {
    fs::read_dir(base.join("sessions")).ok()?.flatten().find_map(|s| {
        let v = read_json(&s.path().join("session.json"))?;
        let started = v["started_ms"].as_u64()?;
        let near = started.abs_diff(t_ms) < 86_400_000;
        (v["imported"] == true && v["pid"].as_i64() == Some(pid) && near).then(|| (s.file_name().to_string_lossy().to_string(), s.path()))
    })
}

/// Adds runs to a `session.json`, or updates the ones it lists.
fn add_runs(path: &Path, runs: Vec<Value>) {
    let mut v = read_json(path).filter(Value::is_object).unwrap_or_else(|| json!({ "runs": [] }));
    if !v["runs"].is_array() {
        v["runs"] = json!([]);
    }
    if let Some(list) = v["runs"].as_array_mut() {
        for run in runs {
            match list.iter_mut().find(|r| r["id"] == run["id"]) {
                Some(existing) => *existing = run,
                None => list.push(run),
            }
        }
    }
    write_json(path, &v);
}

fn migrate_locked(base: &Path, old: &Path, custom: bool) -> Vec<PathBuf> {
    let same = old == base;
    let stamp = trace::compact(state::unix_seconds());
    let imported = base.join("imported").join(&stamp);
    let sessions = base.join("sessions");
    let mut transcripts: Vec<PathBuf> = Vec::new();

    // 1. Traces: one folder per run, grouped into sessions by the process
    //    that ran them. A trace a running Waldo still writes stays for now.
    let traces = old.join("traces");
    if traces.is_dir() {
        let live = live_traces();
        let mut runs: Vec<(String, i64, u64, PathBuf)> = Vec::new();
        for e in fs::read_dir(&traces).into_iter().flatten().flatten() {
            let path = e.path();
            let id = e.file_name().to_string_lossy().to_string();
            if !path.is_dir() || live.iter().any(|l| l == &path) {
                continue;
            }
            // A session another app started was its own trace, named for its process.
            if let Some(pid) = id.strip_prefix("mcp-").and_then(|r| r.rsplit('-').next()).and_then(|p| p.parse::<i32>().ok()) {
                if crate::session::alive(pid) {
                    continue;
                }
            }
            let first = first_event(&path);
            let pid = first["pid"].as_i64().unwrap_or(0);
            let t = first["t"].as_u64().or_else(|| first["ms"].as_u64()).unwrap_or(0);
            runs.push((id, pid, t, path));
        }
        let mut groups: BTreeMap<String, Vec<(String, i64, u64, PathBuf)>> = BTreeMap::new();
        for r in runs {
            let key = if r.0.starts_with("mcp-") { r.0.clone() } else { format!("pid-{}", r.1) };
            groups.entry(key).or_default().push(r);
        }
        let mut moved_ids: BTreeMap<String, String> = BTreeMap::new();
        for (key, mut list) in groups {
            list.sort_by_key(|r| r.2);
            let (first_t, pid) = (list[0].2, list[0].1);
            let kind: String = if key.starts_with("mcp-") {
                "mcp".into()
            } else {
                first_event(&list[0].3)["origin"].as_str().unwrap_or("box").to_string()
            };
            let reuse = if key.starts_with("pid-") { imported_session_for(base, pid, first_t) } else { None };
            let (sid, sdir) = reuse.clone().unwrap_or_else(|| {
                let sid = new_id(first_t / 1000, &format!("imported {key}"));
                let sdir = sessions.join(&sid);
                (sid, sdir)
            });
            mkdir(&sdir.join("runs"));
            let mut entries = Vec::new();
            for (old_id, _, t, path) in &list {
                // A session another app started had one run: it takes an id like the others.
                let rid = if old_id.starts_with("mcp-") { new_id(t / 1000, old_id) } else { old_id.clone() };
                let dest = sdir.join("runs").join(&rid);
                if !move_path(path, &dest) {
                    continue;
                }
                let summary = dest.join("summary.json");
                let run_json = dest.join("run.json");
                if summary.is_file() {
                    let _ = fs::rename(&summary, &run_json);
                }
                merge_json(&run_json, &json!({ "id": rid, "session": sid }));
                entries.push(run_entry(&rid, &read_json(&run_json).unwrap_or_default()));
                moved_ids.insert(old_id.clone(), sid.clone());
            }
            if reuse.is_some() {
                add_runs(&sdir.join("session.json"), entries);
            } else {
                write_json(
                    &sdir.join("session.json"),
                    &json!({
                        "id": sid,
                        "kind": kind,
                        "started": trace::iso_ms(first_t),
                        "started_ms": first_t,
                        "ended": null,
                        "pid": pid,
                        "imported": true,
                        "runs": entries,
                    }),
                );
            }
        }
        let old_usage = traces.join("usage.jsonl");
        if old_usage.is_file() {
            let text = fs::read_to_string(&old_usage).unwrap_or_default();
            for line in text.lines() {
                let Ok(mut v) = serde_json::from_str::<Value>(line) else { continue };
                let sid = v["id"].as_str().and_then(|id| moved_ids.get(id).cloned().or_else(|| find_run_in(base, id).map(|(s, _)| s)));
                if let Some(sid) = sid {
                    v["session"] = json!(sid);
                }
                append_line(&base.join("usage.jsonl"), &v.to_string());
            }
            move_path(&old_usage, &imported.join("usage.jsonl"));
        }
        // The old traces folder goes once it is empty. A live trace keeps it for now.
        let _ = fs::remove_dir(&traces);
    }

    // 2. The task history: every task gets a run folder of its own.
    let old_history = old.join("history.jsonl");
    if old_history.is_file() && !same {
        let text = fs::read_to_string(&old_history).unwrap_or_default();
        let mut import_session: Option<(String, PathBuf, Vec<Value>)> = None;
        let mut lines = Vec::new();
        for line in text.lines() {
            let Ok(mut e) = serde_json::from_str::<Value>(line) else { continue };
            let id = e["id"].as_str().unwrap_or("").to_string();
            let started = e["started"].as_u64().unwrap_or(0);
            let (sid, run_dir) = match find_run_in(base, &id) {
                Some(found) => found,
                None => {
                    // A task from before traces: a session of imported tasks holds it.
                    let rid = new_id(started, e["task"].as_str().unwrap_or(""));
                    e["id"] = json!(rid);
                    let (sid, sdir, _) = import_session.get_or_insert_with(|| {
                        let sid = new_id(started, "imported tasks");
                        let sdir = sessions.join(&sid);
                        (sid, sdir, Vec::new())
                    });
                    let run_dir = sdir.join("runs").join(&rid);
                    mkdir(&run_dir);
                    (sid.clone(), run_dir)
                }
            };
            e["session"] = json!(sid);
            let step_count = e["steps"].as_array().map(|l| l.iter().filter(|s| s["kind"] == "tool").count()).unwrap_or(0);
            e["step_count"] = json!(step_count);
            let mut fields = e.clone();
            if let Some(obj) = fields.as_object_mut() {
                obj.insert("started_unix".into(), json!(started));
                obj.remove("started");
            }
            let run_json = run_dir.join("run.json");
            merge_json(&run_json, &fields);
            if read_json(&run_json).is_some_and(|v| v["started"].is_null()) {
                merge_json(&run_json, &json!({ "started": trace::iso_ms(started * 1000) }));
            }
            if let Some((_, _, entries)) = import_session.as_mut().filter(|s| s.0 == sid) {
                entries.push(run_entry(e["id"].as_str().unwrap_or(""), &read_json(&run_json).unwrap_or_default()));
            }
            transcripts.push(run_dir);
            // The history line keeps the count. The run's folder keeps the steps.
            if let Some(obj) = e.as_object_mut() {
                obj.remove("steps");
            }
            lines.push(e.to_string());
        }
        if let Some((sid, sdir, entries)) = import_session {
            let started = entries.first().and_then(|r| r["started"].as_str()).unwrap_or("").to_string();
            write_json(
                &sdir.join("session.json"),
                &json!({ "id": sid, "kind": "import", "started": started, "ended": null, "imported": true, "runs": entries }),
            );
        }
        let history = base.join("history.jsonl");
        for l in lines {
            append_line(&history, &l);
        }
        move_path(&old_history, &imported.join("history.jsonl"));
    }

    // 3. Saved workflows: one folder each.
    let old_flows = old.join("workflows.json");
    if old_flows.is_file() {
        let list: Vec<Value> = read_json(&old_flows).and_then(|v| v.as_array().cloned()).unwrap_or_default();
        for w in list {
            let name = w["name"].as_str().unwrap_or("Workflow");
            let dir = crate::history::workflow_dir_for_new(&base.join("workflows"), name);
            mkdir(&dir);
            write_json(&dir.join("workflow.json"), &w);
        }
        move_path(&old_flows, &imported.join("workflows.json"));
    }

    // 4. Transcripts exported to Documents: every run now keeps its own.
    if !custom {
        let docs = home_documents_transcripts();
        if docs.is_dir() {
            for e in fs::read_dir(&docs).into_iter().flatten().flatten() {
                if e.path().extension().is_some_and(|x| x == "md") {
                    move_path(&e.path(), &imported.join("transcripts").join(e.file_name()));
                }
            }
            // Only when it is empty: anything else in it is the person's own.
            let _ = fs::remove_dir(&docs);
        }
    }

    if imported.exists() {
        state::audit(json!({ "event": "store", "state": "imported", "from": old.display().to_string(), "to": base.display().to_string() }));
    }
    transcripts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_hold_runs_and_ids_sort_by_time() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        std::env::remove_var("WALDO_DATA");
        assert_eq!(dir(), home);
        assert!(home.join("README.md").is_file() && home.join("sessions").is_dir() && home.join("workflows").is_dir());
        assert!(home.join(".layout").is_file());

        let mut s = SessionFolder::new("box", json!({ "agent": "claude" }));
        assert!(!s.dir().exists(), "no folder until the first run");
        let run = s.run_dir("20261210-000001-aaaaaa");
        assert!(run.is_dir());
        s.add_run(json!({ "id": "20261210-000001-aaaaaa", "task": "one" }));
        s.add_run(json!({ "id": "20261210-000001-aaaaaa", "task": "one, again" }));
        s.run_dir("20261210-000002-bbbbbb");
        s.add_run(json!({ "id": "20261210-000002-bbbbbb", "task": "two" }));
        let sj = read_json(&s.dir().join("session.json")).unwrap();
        assert_eq!(sj["kind"], "box");
        assert_eq!(sj["agent"], "claude");
        assert_eq!(sj["runs"].as_array().unwrap().len(), 2, "a run updates in place");
        assert_eq!(sj["runs"][0]["task"], "one, again");
        let sdir = s.dir();
        drop(s);
        assert!(read_json(&sdir.join("session.json")).unwrap()["ended"].is_string());

        assert_eq!(find_run("20261210-000002-bbbbbb"), Some(sdir.join("runs/20261210-000002-bbbbbb")));
        assert_eq!(find_run("../etc"), None);
        assert_eq!(run_ids(), vec!["20261210-000002-bbbbbb".to_string(), "20261210-000001-aaaaaa".to_string()]);
        let id = new_id(1_791_784_344, "x");
        assert!(id.starts_with("20261012-055224-") && id.len() == 22, "{id}");

        merge_json(&run.join("run.json"), &json!({ "a": 1 }));
        merge_json(&run.join("run.json"), &json!({ "b": 2 }));
        let v = read_json(&run.join("run.json")).unwrap();
        assert_eq!((v["a"].as_i64(), v["b"].as_i64()), (Some(1), Some(2)));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn older_records_move_into_folders_and_live_traces_wait() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("waldo-store-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (old, new) = (root.join("old"), root.join("new"));
        fs::create_dir_all(old.join("traces")).unwrap();
        std::env::set_var("WALDO_HOME", &old);
        std::env::set_var("WALDO_DATA", &new);
        // Two finished runs of one process, and one run a live process is still writing.
        let gone_pid = 999_999;
        for (id, t) in [("20261209-100000-aaaaaa", 1_765_274_400_000u64), ("20261209-100100-bbbbbb", 1_765_274_460_000)] {
            let d = old.join("traces").join(id);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("events.jsonl"), format!("{}\n", json!({ "kind": "run.start", "pid": gone_pid, "t": t, "origin": "box" }))).unwrap();
            write_json(&d.join("summary.json"), &json!({ "id": id, "task": "count", "outcome": { "ok": true } }));
        }
        let live = old.join("traces").join("20261209-100200-cccccc");
        fs::create_dir_all(&live).unwrap();
        fs::write(live.join("events.jsonl"), format!("{}\n", json!({ "kind": "run.start", "pid": std::process::id(), "t": 1_765_274_520_000u64 }))).unwrap();
        fs::write(state::tmp_dir().join(format!("trace-{}.json", std::process::id())), json!({ "id": "x", "dir": live.display().to_string() }).to_string()).unwrap();
        fs::write(old.join("traces/usage.jsonl"), format!("{}\n", json!({ "id": "20261209-100000-aaaaaa", "input": 5 }))).unwrap();
        let entries = [
            json!({ "id": "20261209-100000-aaaaaa", "started": 1_765_274_400u64, "task": "count", "ok": true, "steps": [{ "kind": "tool", "text": "see" }] }),
            json!({ "id": "6b19dd80-0c7744", "started": 1_765_270_000u64, "task": "an older task", "ok": true }),
        ];
        fs::write(old.join("history.jsonl"), entries.iter().map(|e| e.to_string() + "\n").collect::<String>()).unwrap();
        fs::write(old.join("workflows.json"), json!([{ "name": "Morning inbox", "task": "open Mail", "saved": 1 }]).to_string()).unwrap();

        assert_eq!(dir(), new);
        let sid = find_run_in(&new, "20261209-100000-aaaaaa").map(|(s, _)| s).expect("a finished run moved into a session");
        assert_eq!(find_run_in(&new, "20261209-100100-bbbbbb").map(|(s, _)| s), Some(sid.clone()), "runs of one process share a session");
        let run = new.join("sessions").join(&sid).join("runs/20261209-100000-aaaaaa");
        let rj = read_json(&run.join("run.json")).unwrap();
        assert_eq!((rj["session"].as_str(), rj["steps"].as_array().map(Vec::len)), (Some(sid.as_str()), Some(1)));
        assert!(run.join("transcript.md").is_file(), "each moved task gets its transcript");
        assert!(live.is_dir(), "a trace a live process writes stays where it is");
        assert!(new.join("workflows/morning-inbox/workflow.json").is_file());
        let history = fs::read_to_string(new.join("history.jsonl")).unwrap();
        assert_eq!(history.lines().count(), 2);
        assert!(!history.contains("6b19dd80") && !history.contains("\"steps\""), "old ids and steps stay out of the history lines");
        assert!(fs::read_to_string(new.join("usage.jsonl")).unwrap().contains(&sid));
        assert!(!old.join("history.jsonl").exists() && !old.join("workflows.json").exists());
        assert_eq!(fs::read_dir(new.join("imported")).unwrap().count(), 1, "the old files are kept, not deleted");

        // The live process finishes. The next import puts its run in a session too.
        fs::remove_file(state::tmp_dir().join(format!("trace-{}.json", std::process::id()))).unwrap();
        *lock(&ENSURED) = None;
        dir();
        assert!(find_run_in(&new, "20261209-100200-cccccc").is_some());
        assert!(!old.join("traces").exists(), "the old traces folder goes once it is empty");

        std::env::remove_var("WALDO_DATA");
        let _ = fs::remove_dir_all(&root);
    }
}
