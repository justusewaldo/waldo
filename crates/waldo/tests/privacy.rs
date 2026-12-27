//! The guard on what Waldo keeps. A fake Claude Code runs a whole task through
//! the real command, in scratch folders, with marker words in every place that
//! matters. Then every file is read. It fails when a word is where it may not be,
//! and when a file is there that is not on the list.
//!
//! A new crate fails too, until someone adds it here with a reason. A new host
//! does not: read docs/privacy.md, and check it by eye.

#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TASK: &str = "MARKTASK";
const ANSWER: &str = "MARKANSWER";
/// Typed text, a label, screen text, a window title, and a web address.
const NEVER: [&str; 5] = ["MARKTYPED", "MARKLABEL", "MARKSCREEN", "MARKTITLE", "MARKADDRESS"];

const FAKE: &str = r#"#!/bin/sh
[ "$1" = auth ] && { echo '{"loggedIn":true,"email":"MARKEMAIL@example.com","planTier":"MARKPLAN"}'; exit; }
[ "$1" = --version ] && { echo '1.0.0 (fake)'; exit; }
echo '{"type":"system","subtype":"init","session_id":"MARKSESSION"}'
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__waldo__type","input":{"text":"MARKTYPED","label":"MARKLABEL","app":"MARKTITLE"}},{"type":"tool_use","name":"mcp__waldo__app","input":{"action":"open","target":"https://MARKADDRESS.example"}}]}}'
echo '{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":[{"type":"text","text":"MARKSCREEN"}]}]}}'
[ -e "$0.slow" ] && sleep 30
echo '{"type":"result","subtype":"success","result":"MARKANSWER","session_id":"MARKSESSION","num_turns":1,"duration_ms":5}'
"#;

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("waldo-privacy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        for bin in ["claude", "agy"] {
            std::fs::write(root.join(bin), if bin == "agy" { "#!/bin/sh\necho 'not signed in'\n" } else { FAKE }).unwrap();
            std::fs::set_permissions(root.join(bin), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Home(root)
    }

    fn waldo(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_waldo"));
        c.args(args).env_clear().env("PATH", "/usr/bin:/bin").env("HOME", self.0.join("home")).env("TMPDIR", self.0.join("tmp"));
        c.env("WALDO_OVERLAY", "off").env("WALDO_CLAUDE", self.0.join("claude")).env("WALDO_AGY", self.0.join("agy"));
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c
    }

    fn files(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(d: &Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                if e.path().is_dir() { walk(&e.path(), out) } else { out.push(e.path()) }
            }
        }
        let mut all = Vec::new();
        walk(&self.0.join("home"), &mut all);
        walk(&self.0.join("tmp"), &mut all);
        all.iter().map(|p| (p.strip_prefix(&self.0).unwrap().display().to_string(), std::fs::read(p).unwrap_or_default())).collect()
    }

    /// Every file is one that may stay, and holds only what it may.
    fn check(&self, history: bool) {
        for (name, body) in self.files() {
            let entry = name.starts_with("home/.waldo/history/");
            let state = ["task.lock", "discovery.json", "discovery.lock", "history_keep", "STOP"].iter().any(|f| name == format!("home/Library/Application Support/Waldo/{f}"));
            assert!(entry && history || state, "Waldo left a file that is not on the list: {name}");
            let mut marks = vec!["MARKSESSION", "MARKEMAIL", "MARKPLAN"];
            marks.extend(NEVER);
            if !entry {
                marks.extend([TASK, ANSWER]);
            }
            for m in marks {
                assert!(!holds(&body, m) && !name.contains(m), "{m} is in {name}");
            }
        }
    }
}

/// A word as it is, as two-byte text, or in base64 at any of its three starts.
fn holds(body: &[u8], word: &str) -> bool {
    let has = |w: &[u8]| body.windows(w.len()).any(|b| b == w);
    let wide: Vec<u8> = word.encode_utf16().flat_map(u16::to_le_bytes).collect();
    use base64::Engine;
    let b64 = |skip: usize| {
        let raw = [vec![0; skip], word.as_bytes().to_vec()].concat();
        let t = base64::engine::general_purpose::STANDARD.encode(&raw);
        t[[0, 2, 3][skip]..raw.len() / 3 * 4].as_bytes().to_vec()
    };
    has(word.as_bytes()) || has(&wide) || (0..3).any(|s| has(&b64(s)))
}

fn history_of(h: &Home) -> Vec<u8> {
    h.files().into_iter().filter(|(n, _)| n.contains("/history/")).flat_map(|(_, b)| b).collect()
}

#[test]
fn a_task_that_ends_is_in_the_history_and_nowhere_else() {
    let h = Home::new("ends");
    assert!(h.waldo(&["do", TASK, "now"]).status().unwrap().success());
    let kept = history_of(&h);
    assert!(holds(&kept, TASK) && holds(&kept, ANSWER), "the history has the words");
    h.check(true);
    assert!(h.waldo(&["history", "clear", "--yes"]).status().unwrap().success());
    h.check(false);
    let _ = std::fs::remove_dir_all(&h.0);
}

#[test]
fn with_the_history_off_nothing_is_kept() {
    let h = Home::new("off");
    h.waldo(&["history", "keep", "off"]).status().unwrap();
    assert!(h.waldo(&["do", TASK]).status().unwrap().success());
    h.check(false);
    let _ = std::fs::remove_dir_all(&h.0);
}

#[test]
fn a_task_that_is_stopped_or_killed_leaves_no_more() {
    for how in ["stop", "kill"] {
        let h = Home::new(how);
        std::fs::write(h.0.join("claude.slow"), "").unwrap();
        let mut run = h.waldo(&["do", TASK]).spawn().unwrap();
        let task = h.0.join("home/Library/Application Support/Waldo/run/task.json");
        let t0 = Instant::now();
        while !std::fs::read_to_string(&task).unwrap_or_default().contains("running") && t0.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(400));
        if how == "stop" {
            h.waldo(&["stop"]).status().unwrap();
        } else {
            run.kill().unwrap();
        }
        run.wait().unwrap();
        // What a crash left goes at the next start.
        h.waldo(&["play"]).status().unwrap();
        let _ = std::fs::remove_file(h.0.join("claude.slow"));
        assert!(h.waldo(&["do", "again"]).status().unwrap().success());
        h.check(true);
        let _ = std::fs::remove_dir_all(&h.0);
    }
}

#[test]
fn no_new_crate_comes_in_unseen() {
    let lock = include_str!("../../../Cargo.lock");
    let names: Vec<&str> = lock.lines().filter_map(|l| l.strip_prefix("name = \"")?.strip_suffix('"')).collect();
    assert_eq!(names, ["base64", "itoa", "memchr", "proc-macro2", "quote", "serde", "serde_core", "serde_derive", "serde_json", "syn", "unicode-ident", "waldo-core", "waldo-mcp", "waldo-runtime", "zmij"]);
}
