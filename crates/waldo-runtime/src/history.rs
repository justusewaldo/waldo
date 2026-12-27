//! Task history, saved workflows, and transcripts, kept in the store
//! (`~/.waldo`, see [`crate::store`]).
//!
//! `history.jsonl` lists every task, one line each, the way Claude Code and
//! Antigravity CLI list theirs. A task's full record lives in its run's
//! folder: `run.json` with every step, and `transcript.md` to read. A
//! workflow is a task saved under a name, in a folder of its own with
//! `workflow.json` and `runs.jsonl`, so it runs again in one click.

use crate::{state, store, trace};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// One step of a task, as the trail showed it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// tool, say, error, or steer.
    pub kind: String,
    pub text: String,
}

/// One task, start to finish.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    /// The session whose folder holds this task's run.
    pub session: String,
    /// Unix seconds when it started.
    pub started: u64,
    pub ms: u64,
    pub task: String,
    /// The AI's id, such as claude.
    pub agent: String,
    /// The runner, such as Claude Code.
    pub via: String,
    pub ok: bool,
    pub stopped: bool,
    pub note: String,
    pub answer: String,
    /// Every step. The run's folder keeps them. The history line keeps the count.
    pub steps: Vec<Step>,
    pub step_count: u64,
    pub steers: Vec<String>,
    /// The task with its agreed goal written in, for an audited job.
    pub again: String,
}

impl Entry {
    /// How many tool calls the task made.
    pub fn tool_steps(&self) -> u64 {
        if self.steps.is_empty() {
            self.step_count
        } else {
            self.steps.iter().filter(|x| x.kind == "tool").count() as u64
        }
    }
}

/// A task saved under a name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workflow {
    pub name: String,
    pub task: String,
    /// Unix seconds when it was saved.
    pub saved: u64,
    pub runs: u64,
    pub last_run: u64,
}

pub fn history_path() -> PathBuf {
    store::history_path()
}

/// A task's id, which is also its run's folder: the start time in UTC and a
/// hash of the task, as `20261210-000510-3fa2c1`, so ids sort by time and
/// two tasks never share one.
pub fn new_id(started: u64, task: &str) -> String {
    store::new_id(started, task)
}

// ---- history ------------------------------------------------------------

/// Adds one task to the history: a line in `history.jsonl`, its full record
/// in its run's folder, and its transcript beside it. Never fails the caller.
pub fn record(entry: &Entry) {
    let mut line = entry.clone();
    line.step_count = entry.tool_steps();
    line.steps.clear();
    if let Ok(text) = serde_json::to_string(&line) {
        store::append_line(&history_path(), &text);
    }
    if let Some(dir) = store::run_dir_in(&entry.session, &entry.id) {
        let run_json = dir.join("run.json");
        let existing = store::read_json(&run_json).unwrap_or_default();
        store::merge_json(&run_json, &entry_fields(entry, &existing));
        write_transcript(&dir, entry);
    }
    workflow_ran(entry);
}

/// A task's fields as `run.json` keeps them. A traced run already holds its
/// start time to the millisecond, so that one stays.
fn entry_fields(e: &Entry, existing: &Value) -> Value {
    let mut v = serde_json::to_value(e).unwrap_or_else(|_| json!({}));
    v["step_count"] = json!(e.tool_steps());
    v["started_unix"] = json!(e.started);
    v["started"] = if existing["started"].is_string() { existing["started"].clone() } else { json!(trace::iso_ms(e.started * 1000)) };
    v
}

/// A task from its run's `run.json`.
pub fn entry_from_run(v: &Value) -> Option<Entry> {
    let mut v = v.clone();
    let started = v["started_unix"].as_u64().unwrap_or(0);
    v["started"] = json!(started);
    serde_json::from_value(v).ok().filter(|e: &Entry| !e.id.is_empty())
}

fn write_transcript(dir: &Path, e: &Entry) {
    let _ = state::write_private(&dir.join("transcript.md"), transcript(e).as_bytes());
}

/// Writes a run's transcript from its `run.json`.
pub fn write_transcript_for(run_dir: &Path) {
    if let Some(e) = store::read_json(&run_dir.join("run.json")).as_ref().and_then(entry_from_run) {
        write_transcript(run_dir, &e);
    }
}

/// Every task in the history, newest first, as `history.jsonl` lists them.
pub fn all() -> Vec<Entry> {
    let text = fs::read_to_string(history_path()).unwrap_or_default();
    let mut list: Vec<Entry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    list.reverse();
    list
}

/// The newest `n` tasks, newest first.
pub fn recent(n: usize) -> Vec<Entry> {
    all().into_iter().take(n).collect()
}

/// One task by its id, or by the start of its id. "last" is the newest. The
/// full record, every step included, comes from the run's folder.
pub fn find(id: &str) -> Option<Entry> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let list = all();
    let hit = if id == "last" || id == "latest" {
        list.into_iter().next()
    } else if let Some(e) = list.iter().find(|e| e.id == id) {
        Some(e.clone())
    } else {
        let mut starts = list.into_iter().filter(|e| e.id.starts_with(id));
        let first = starts.next();
        if starts.next().is_some() {
            None
        } else {
            first
        }
    }?;
    let full = store::run_dir_in(&hit.session, &hit.id)
        .and_then(|d| store::read_json(&d.join("run.json")))
        .as_ref()
        .and_then(entry_from_run);
    Some(match full {
        Some(mut f) => {
            if f.session.is_empty() {
                f.session = hit.session.clone();
            }
            f
        }
        None => hit,
    })
}

/// A task's run folder.
pub fn run_dir(e: &Entry) -> Option<PathBuf> {
    store::run_dir_in(&e.session, &e.id)
}

// ---- workflows: one folder each ---------------------------------------------

/// A folder name from a workflow's name: lower case, words joined by hyphens.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s: String = s.trim_end_matches('-').chars().take(60).collect();
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() {
        "workflow".into()
    } else {
        s
    }
}

/// A new workflow's folder in `base`, named for it and not taken yet.
pub fn workflow_dir_for_new(base: &Path, name: &str) -> PathBuf {
    let s = slug(name);
    let mut dir = base.join(&s);
    let mut n = 2;
    while dir.exists() {
        dir = base.join(format!("{s}-{n}"));
        n += 1;
    }
    dir
}

/// Every workflow folder with its workflow, in the order they were saved.
fn folders() -> Vec<(PathBuf, Workflow)> {
    let Ok(entries) = fs::read_dir(store::workflows_dir()) else { return Vec::new() };
    let mut list: Vec<(PathBuf, Workflow)> = entries
        .flatten()
        .filter_map(|e| {
            let dir = e.path();
            let w: Workflow = serde_json::from_value(store::read_json(&dir.join("workflow.json"))?).ok()?;
            (!w.task.trim().is_empty()).then_some((dir, w))
        })
        .collect();
    list.sort_by(|a, b| a.1.saved.cmp(&b.1.saved).then_with(|| a.1.name.cmp(&b.1.name)));
    list
}

fn write_workflow(dir: &Path, w: &Workflow) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    store::write_json(&dir.join("workflow.json"), &serde_json::to_value(w).map_err(|e| e.to_string())?);
    Ok(())
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Every saved workflow, in the order they were saved.
pub fn workflows() -> Vec<Workflow> {
    folders().into_iter().map(|(_, w)| w).collect()
}

/// A name for a workflow from its task: the first few words.
pub fn name_from(task: &str) -> String {
    let words: Vec<&str> = task.split_whitespace().take(6).collect();
    let mut name = words.join(" ");
    if task.split_whitespace().count() > 6 {
        name.push_str("...");
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Workflow".into(),
    }
}

/// Saves a task under a name, in a folder of its own. A workflow with the
/// same name gets the new task and keeps its folder and its runs.
pub fn save_workflow(name: &str, task: &str) -> Result<Workflow, String> {
    let task = task.trim();
    if task.is_empty() {
        return Err("A workflow needs a task.".into());
    }
    let name = if name.trim().is_empty() { name_from(task) } else { name.trim().to_string() };
    let now = state::unix_seconds();
    let (dir, w) = match folders().into_iter().find(|(_, w)| same_name(&w.name, &name)) {
        Some((dir, mut w)) => {
            w.task = task.to_string();
            w.saved = now;
            (dir, w)
        }
        None => (
            workflow_dir_for_new(&store::workflows_dir(), &name),
            Workflow { name: name.clone(), task: task.to_string(), saved: now, runs: 0, last_run: 0 },
        ),
    };
    write_workflow(&dir, &w)?;
    state::audit(json!({ "event": "workflow", "action": "save", "name": name, "folder": dir.display().to_string() }));
    Ok(w)
}

/// Removes a workflow and its folder. True if there was one by that name.
pub fn delete_workflow(name: &str) -> Result<bool, String> {
    let Some((dir, w)) = folders().into_iter().find(|(_, w)| same_name(&w.name, name)) else {
        return Ok(false);
    };
    fs::remove_dir_all(&dir).map_err(|e| format!("Could not remove {}: {e}", dir.display()))?;
    state::audit(json!({ "event": "workflow", "action": "delete", "name": w.name }));
    Ok(true)
}

/// A workflow by name, or by the start of its name when only one matches.
pub fn find_workflow(name: &str) -> Option<Workflow> {
    find_workflow_folder(name).map(|(_, w)| w)
}

/// A workflow and its folder, by name or by the start of its name.
pub fn find_workflow_folder(name: &str) -> Option<(PathBuf, Workflow)> {
    let list = folders();
    if let Some(hit) = list.iter().find(|(_, w)| same_name(&w.name, name)) {
        return Some(hit.clone());
    }
    let low = name.trim().to_lowercase();
    let mut starts = list.into_iter().filter(|(_, w)| w.name.to_lowercase().starts_with(&low));
    let first = starts.next()?;
    starts.next().is_none().then_some(first)
}

/// A task that is a saved workflow's ran: its folder counts the run and
/// lists it in `runs.jsonl`.
fn workflow_ran(e: &Entry) {
    for (dir, mut w) in folders().into_iter().filter(|(_, w)| w.task.trim() == e.task.trim()) {
        w.runs += 1;
        w.last_run = e.started;
        let _ = write_workflow(&dir, &w);
        let run = json!({
            "id": e.id,
            "session": e.session,
            "started": trace::iso_ms(e.started * 1000),
            "ok": e.ok,
            "stopped": e.stopped,
        });
        store::append_line(&dir.join("runs.jsonl"), &run.to_string());
    }
}

// ---- transcripts --------------------------------------------------------

/// One task as Markdown.
pub fn transcript(e: &Entry) -> String {
    let mut s = String::new();
    s.push_str(&format!("# {}\n\n", e.task.trim()));
    let how = if e.stopped {
        "Stopped"
    } else if e.ok {
        "Done"
    } else {
        "Did not finish"
    };
    s.push_str(&format!("- When: {}\n", state::format_utc(e.started)));
    if !e.via.is_empty() {
        s.push_str(&format!("- Ran on: {}\n", e.via));
    }
    s.push_str(&format!("- Took: {}\n", took(e.ms)));
    s.push_str(&format!("- Outcome: {how}\n"));
    s.push_str(&format!("- Steps: {}\n", e.tool_steps()));
    s.push_str(&format!("- Id: {}\n", e.id));
    if let Some(sum) = crate::trace::summary_of(&e.id) {
        let u = &sum["usage"];
        let tokens = u["input"].as_u64().unwrap_or(0) + u["output"].as_u64().unwrap_or(0) + u["cache_read"].as_u64().unwrap_or(0);
        if tokens > 0 {
            let mut line = format!(
                "- Tokens: {} in, {} out, {} from cache",
                u["input"].as_u64().unwrap_or(0),
                u["output"].as_u64().unwrap_or(0),
                u["cache_read"].as_u64().unwrap_or(0)
            );
            if let Some(cost) = u["cost_usd"].as_f64() {
                line.push_str(&format!(", ${cost:.4}"));
            }
            s.push_str(&line);
            s.push('\n');
        }
    }
    if let Some(dir) = run_dir(e) {
        s.push_str(&format!("- Folder: {}\n", dir.display()));
    }
    if !e.steers.is_empty() {
        s.push_str("\n## Steering\n\n");
        for n in &e.steers {
            s.push_str(&format!("- {n}\n"));
        }
    }
    if !e.steps.is_empty() {
        s.push_str("\n## Steps\n\n");
        let mut i = 0;
        for st in &e.steps {
            match st.kind.as_str() {
                "tool" => {
                    i += 1;
                    s.push_str(&format!("{i}. `{}`\n", st.text.replace('`', "'")));
                }
                "say" => s.push_str(&format!("   > {}\n", st.text.replace('\n', " "))),
                "steer" => s.push_str(&format!("   **You:** {}\n", st.text.replace('\n', " "))),
                "error" => s.push_str(&format!("   **Error:** {}\n", st.text.replace('\n', " "))),
                _ => s.push_str(&format!("   {}\n", st.text)),
            }
        }
    }
    s.push_str("\n## Answer\n\n");
    let answer = if e.answer.trim().is_empty() { e.note.trim() } else { e.answer.trim() };
    s.push_str(if answer.is_empty() { "(none)" } else { answer });
    s.push('\n');
    if !e.note.trim().is_empty() && !e.answer.trim().is_empty() {
        s.push_str(&format!("\n_{}_\n", e.note.trim()));
    }
    s
}

fn took(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// A file name safe on every disk: the date, then the task's first words.
fn file_name(e: &Entry) -> String {
    let day = state::format_utc(e.started).replace(':', "-").replace('T', " ").trim_end_matches('Z').to_string();
    let mut words: String = e
        .task
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .take(8)
        .collect::<Vec<_>>()
        .join(" ");
    if words.is_empty() {
        words = "Task".into();
    }
    format!("{day} {words}.md")
}

/// Writes one task's transcript. With no path it goes in the task's run
/// folder as `transcript.md`. Returns where it went.
pub fn export(e: &Entry, to: Option<&Path>) -> Result<PathBuf, String> {
    let dest = match to {
        Some(p) if p.is_dir() => p.join(file_name(e)),
        Some(p) => p.to_path_buf(),
        None => match run_dir(e) {
            Some(dir) => dir.join("transcript.md"),
            None => store::exports_dir().join(file_name(e)),
        },
    };
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("Could not make {}: {err}", parent.display()))?;
    }
    state::write_private(&dest, transcript(e).as_bytes()).map_err(|err| format!("Could not write {}: {err}", dest.display()))?;
    state::audit(json!({ "event": "transcript", "id": e.id, "path": dest.display().to_string() }));
    Ok(dest)
}

// ---- what Waldo's box shows ----------------------------------------------

/// The history and workflows as the box lists them: newest tasks first, and
/// only what a row needs.
pub fn library(n: usize) -> Value {
    let history: Vec<Value> = recent(n)
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id,
                "task": e.task,
                "started": e.started,
                "ms": e.ms,
                "via": e.via,
                "ok": e.ok,
                "stopped": e.stopped,
                "steps": e.tool_steps(),
                "steers": e.steers.len(),
                "again": e.again,
                "answer": crate::harness::cut(if e.answer.is_empty() { &e.note } else { &e.answer }, 240),
            })
        })
        .collect();
    let workflows: Vec<Value> = workflows()
        .into_iter()
        .map(|w| json!({ "name": w.name, "task": w.task, "saved": w.saved, "runs": w.runs, "lastRun": w.last_run }))
        .collect();
    json!({ "history": history, "workflows": workflows })
}

/// One request from the box's library panel, as the helper prints it:
/// `library {"do":"save","name":..,"task":..}`. Returns the message the
/// page gets back: the lists as they are now, and a line to show.
pub fn handle(request: &str) -> Value {
    let req: Value = serde_json::from_str(request.trim()).unwrap_or(Value::Null);
    let text = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (notice, path): (String, Option<String>) = match text("do").as_str() {
        "save" => match save_workflow(&text("name"), &text("task")) {
            Ok(w) => (format!("Saved \"{}\".", w.name), None),
            Err(e) => (e, None),
        },
        "delete" => match delete_workflow(&text("name")) {
            Ok(true) => (format!("Removed \"{}\".", text("name").trim()), None),
            Ok(false) => ("That workflow was already gone.".into(), None),
            Err(e) => (e, None),
        },
        "export" => match find(&text("id")) {
            Some(e) => match export(&e, None) {
                Ok(p) => (format!("Transcript saved to {}.", p.display()), Some(p.display().to_string())),
                Err(err) => (err, None),
            },
            None => ("That task is no longer in the history.".into(), None),
        },
        _ => (String::new(), None),
    };
    let mut m = library(60);
    m["t"] = json!("library");
    m["notice"] = json!(notice);
    if let Some(p) = path {
        m["path"] = json!(p);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_ids_and_transcripts_read_well() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-history-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        assert_eq!(name_from("open notes and make a list"), "Open notes and make a list");
        assert_eq!(name_from("send the weekly report to the whole team now"), "Send the weekly report to the...");
        assert_eq!(name_from("   "), "Workflow");
        assert_eq!(slug("Morning inbox: Mail & Slack!"), "morning-inbox-mail-slack");
        assert_eq!(slug("!!!"), "workflow");
        let a = new_id(1_791_784_344, "x");
        assert!(a.starts_with("20261012-055224-") && a.len() == 22, "{a}");
        assert_ne!(new_id(100, "x"), new_id(100, "y"));

        let e = Entry {
            id: "abc".into(),
            started: 1_791_784_344,
            ms: 75_000,
            task: "Rename: the files/now?".into(),
            via: "Claude Code".into(),
            ok: true,
            answer: "Renamed 4 files.".into(),
            note: "Done in 75s".into(),
            steps: vec![
                Step { kind: "tool".into(), text: "see".into() },
                Step { kind: "steer".into(), text: "only the PDFs".into() },
                Step { kind: "say".into(), text: "On it.".into() },
                Step { kind: "tool".into(), text: "click `Rename`".into() },
            ],
            steers: vec!["only the PDFs".into()],
            ..Entry::default()
        };
        let md = transcript(&e);
        assert!(md.starts_with("# Rename: the files/now?\n"));
        assert!(md.contains("- Took: 1m 15s") && md.contains("- Outcome: Done") && md.contains("- Steps: 2"));
        assert!(md.contains("## Steering\n\n- only the PDFs"));
        assert!(md.contains("1. `see`") && md.contains("2. `click 'Rename'`") && md.contains("**You:** only the PDFs"));
        assert!(md.contains("## Answer\n\nRenamed 4 files."));
        assert_eq!(file_name(&e), "2026-10-12 05-52-24 Rename the files now.md");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn tasks_and_workflows_live_in_folders() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-history-folders-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);

        let w = save_workflow("Morning inbox", "open Mail and sum up unread").unwrap();
        let (dir, _) = find_workflow_folder("morning").unwrap();
        assert_eq!(dir, home.join("workflows/morning-inbox"));
        assert_eq!(w.runs, 0);
        save_workflow("morning INBOX", "open Mail and list unread").unwrap();
        assert_eq!(workflows().len(), 1, "the same name keeps its folder");
        assert_eq!(workflows()[0].task, "open Mail and list unread");

        let mut session = store::SessionFolder::new("box", json!({}));
        let id = new_id(state::unix_seconds(), "open Mail and list unread");
        let run = session.run_dir(&id);
        let e = Entry {
            id: id.clone(),
            session: session.id.clone(),
            started: state::unix_seconds(),
            ms: 2000,
            task: "open Mail and list unread".into(),
            via: "Claude Code".into(),
            ok: true,
            answer: "3 unread.".into(),
            steps: vec![Step { kind: "tool".into(), text: "see".into() }, Step { kind: "tool".into(), text: "click".into() }],
            ..Entry::default()
        };
        record(&e);
        let line = fs::read_to_string(history_path()).unwrap();
        assert!(!line.contains("\"steps\":[{"), "the history line keeps the count, not the steps");
        assert!(line.contains("\"step_count\":2"));
        let rj = store::read_json(&run.join("run.json")).unwrap();
        assert_eq!(rj["steps"].as_array().unwrap().len(), 2, "the run's folder keeps every step");
        assert!(rj["started"].is_string() && rj["started_unix"].is_u64());
        assert!(fs::read_to_string(run.join("transcript.md")).unwrap().contains("3 unread."));
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(run.join("transcript.md")).unwrap().permissions()) & 0o777, 0o600);
        let full = find(&id).unwrap();
        assert_eq!(full.steps.len(), 2, "find reads the full record back");
        assert_eq!(full.session, session.id);
        assert_eq!(library(5)["history"][0]["steps"], 2);

        let flows = workflows();
        assert_eq!((flows[0].runs, flows[0].last_run), (1, e.started));
        let runs = fs::read_to_string(dir.join("runs.jsonl")).unwrap();
        assert!(runs.contains(&id) && runs.contains(&session.id));
        assert_eq!(export(&full, None).unwrap(), run.join("transcript.md"));
        assert!(delete_workflow("Morning Inbox").unwrap());
        assert!(!dir.exists());
        drop(session);
        let _ = fs::remove_dir_all(&home);
    }
}
