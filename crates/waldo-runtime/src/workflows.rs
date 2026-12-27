//! A workflow is a task a person saved under a name, in a folder of its own
//! with its `workflow.json`, so it runs again in one click. It holds the name,
//! the task, and when it was saved. It does not hold how often it ran, or when.

use crate::{state, store};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workflow {
    pub name: String,
    pub task: String,
    /// Unix seconds when it was saved, which is the order they are listed in.
    pub saved: u64,
}

pub fn dir() -> PathBuf {
    store::dir().join("workflows")
}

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
fn dir_for_new(base: &Path, name: &str) -> PathBuf {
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
    let mut list: Vec<(PathBuf, Workflow)> = fs::read_dir(dir())
        .into_iter()
        .flatten()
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

fn same_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Every saved workflow, in the order they were saved.
pub fn all() -> Vec<Workflow> {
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
/// same name gets the new task and keeps its folder.
pub fn save(name: &str, task: &str) -> Result<Workflow, String> {
    let task = task.trim();
    if task.is_empty() {
        return Err("A workflow needs a task.".into());
    }
    let name = if name.trim().is_empty() { name_from(task) } else { name.trim().to_string() };
    let (dir, name) = match folders().into_iter().find(|(_, w)| same_name(&w.name, &name)) {
        Some((dir, w)) => (dir, w.name),
        None => (dir_for_new(&dir(), &name), name),
    };
    let w = Workflow { name, task: task.to_string(), saved: state::unix_seconds() };
    let v = serde_json::to_value(&w).map_err(|e| e.to_string())?;
    store::write_json(&dir.join("workflow.json"), &v).map_err(|e| format!("Could not save it in {}: {e}", dir.display()))?;
    Ok(w)
}

/// Removes a workflow and its folder. True if there was one by that name.
pub fn delete(name: &str) -> Result<bool, String> {
    let Some((dir, _)) = folders().into_iter().find(|(_, w)| same_name(&w.name, name)) else {
        return Ok(false);
    };
    fs::remove_dir_all(&dir).map_err(|e| format!("Could not remove {}: {e}", dir.display()))?;
    Ok(true)
}

/// A workflow by name, or by the start of its name when only one matches.
pub fn find(name: &str) -> Option<Workflow> {
    let list = all();
    if let Some(hit) = list.iter().find(|w| same_name(&w.name, name)) {
        return Some(hit.clone());
    }
    let low = name.trim().to_lowercase();
    let mut starts = list.into_iter().filter(|w| w.name.to_lowercase().starts_with(&low));
    let first = starts.next()?;
    starts.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workflow_keeps_its_name_and_task_and_no_count() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-workflows-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        std::env::remove_var("WALDO_DATA");
        assert_eq!(name_from("open notes and make a list"), "Open notes and make a list");
        assert_eq!(name_from("send the weekly report to the whole team now"), "Send the weekly report to the...");
        assert_eq!((name_from("   "), slug("!!!")), ("Workflow".into(), "workflow".into()));
        assert_eq!(slug("Morning inbox: Mail & Slack!"), "morning-inbox-mail-slack");

        save("Morning inbox", "open Mail and sum up unread").unwrap();
        // One that an older version left, with its counts.
        let file = home.join("workflows/morning-inbox/workflow.json");
        fs::write(&file, r#"{ "name": "Morning inbox", "task": "open Mail", "saved": 5, "runs": 7, "last_run": 1791784344 }"#).unwrap();
        assert_eq!(find("morning").unwrap().task, "open Mail", "it still works");
        save("morning INBOX", "open Mail and list unread").unwrap();
        assert_eq!(all().len(), 1, "the same name keeps its folder");
        let kept = store::read_json(&file).unwrap();
        assert_eq!(kept.as_object().unwrap().keys().collect::<Vec<_>>(), ["name", "saved", "task"], "{kept}");
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
        assert!(delete("Morning Inbox").unwrap() && all().is_empty());
        assert!(!home.join("workflows/morning-inbox").exists());
        let _ = fs::remove_dir_all(&home);
    }
}
