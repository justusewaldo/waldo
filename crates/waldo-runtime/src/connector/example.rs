//! A whole connector, for a made-up AI whose command is `acme`. Copy this
//! file to add yours. `docs/connectors.md` goes through it step by step.
//!
//! It is built and run by the tests only.

use super::{Connector, Login, Turn};
use crate::harness::{instructions, mcp_config, tool_line, Ev, Reader};
use serde_json::Value;
use std::process::Command;

pub static CONNECTOR: Connector = Connector {
    id: "acme",
    names: &["acme", "acme-ai"],
    brand: "Acme",
    name: "Acme CLI",
    plan: "Acme",
    install_url: "https://acme.example/install",
    sign_in: "Sign in with acme login.",
    signed_out: "Acme CLI is installed, but signed out. Open Terminal, type acme login, press Return, and sign in.",
    command: "acme",
    path_vars: &["WALDO_ACME"],
    drop_env: &["ACME_API_KEY"],
    status_args: &["login", "--status"],
    login,
    build,
    read,
    ..Connector::BASE
};

/// `acme login --status` prints "signed in" or "signed out".
fn login(stdout: &str, _all: &str) -> Login {
    match stdout.trim() {
        "signed in" => Login::In,
        "signed out" => Login::Out(CONNECTOR.signed_out.into()),
        _ => Login::Unsure,
    }
}

/// The task goes after `--`, so one that starts with a dash is not an option.
/// Waldo is the only MCP server, and Acme's own tools are off.
fn build(cmd: &mut Command, turn: &Turn) {
    cmd.args(["run", "--json", "--no-tools"]);
    cmd.arg("--mcp-config").arg(mcp_config(turn.server.waldo, turn.server.env));
    cmd.arg("--system").arg(instructions());
    if let Some(id) = turn.task.resume {
        cmd.args(["--resume", id]);
    }
    if let Some(model) = turn.task.model {
        cmd.args(["--model", model]);
    }
    cmd.arg("--").arg(turn.task.text);
}

/// Acme prints one JSON object per line.
fn read(reader: &mut Reader, line: &str) -> Vec<Ev> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let text = |key: &str| v[key].as_str().unwrap_or("").to_string();
    match v["type"].as_str().unwrap_or("") {
        "start" => vec![Ev::Session(text("session"))],
        "say" => vec![Ev::Say(text("text"))],
        "tool" => vec![reader.tool(tool_line(&format!("mcp__waldo__{}", text("name")), &v["args"]))],
        "refused" => vec![Ev::ToolError(text("why"))],
        "end" => vec![reader.finished()],
        "error" => vec![reader.failed(&text("why"))],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{self, InterfaceKind};
    use crate::harness::{resolve_target, Backend, Server, Task};
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    /// Stands in for the maker's command. It is signed in, unless a file
    /// named `out` sits beside it. A run writes down what it was given.
    const FAKE: &str = r#"#!/bin/sh
here=$(dirname "$0")
if [ "$1" = login ]; then
    [ -e "$here/out" ] && echo "signed out" || echo "signed in"
    exit
fi
printf '%s\n' "$@" > "$here/args"
pwd -P > "$here/folder"
echo "${ACME_API_KEY:-none}" > "$here/key"
echo 'Welcome to Acme.'
echo '{"type":"start","session":"s-1"}'
echo '{"type":"say","text":"Opening Notes."}'
echo '{"type":"tool","name":"app","args":{"action":"open","name":"Notes"}}'
echo '{"type":"say","text":"Notes is open."}'
echo '{"type":"end"}'
"#;

    /// From an id the person types to the last word of the answer, on a fake
    /// command: found, asked for its login, started, and read.
    #[test]
    #[allow(clippy::disallowed_methods)] // runs the fake command
    fn a_fake_ai_runs_a_task_from_start_to_finish() {
        let _turn = crate::state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("waldo-connector-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let bin = root.join("acme");
        std::fs::write(&bin, FAKE).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A scratch home, so the look finds this AI and not the person's.
        let set = [("WALDO_HOME", root.as_os_str()), ("HOME", root.as_os_str()), ("PATH", "/usr/bin:/bin".as_ref()), ("WALDO_ACME", bin.as_os_str()), ("ACME_API_KEY", "not-a-key".as_ref())];
        let was: Vec<_> = set.iter().map(|(k, _)| (*k, std::env::var_os(k))).collect();
        for (k, v) in set {
            std::env::set_var(k, v);
        }

        // Signed out: Waldo says how to sign in, and starts nothing.
        std::fs::write(root.join("out"), "").unwrap();
        discovery::discover(true);
        assert_eq!(resolve_target(Some("acme"), None, None).unwrap_err(), CONNECTOR.signed_out);

        // Signed in: it is ready, and shown with the other AIs.
        std::fs::remove_file(root.join("out")).unwrap();
        let look = discovery::discover(true);
        let shown = discovery::extra_runnable_acp_harnesses_in(&look);
        assert!(shown.iter().any(|h| h.id == "acme" && h.brand == "Acme" && h.interface == InterfaceKind::CliStream));

        let (target, backend) = resolve_target(Some("Acme AI"), None, None).unwrap();
        let Backend::Cli { bin: found, model, thinking } = backend else { panic!("{backend:?}") };
        assert_eq!((target.name(), &found, &model), ("Acme CLI", &bin, &None));

        // The run, as `waldo do` makes it.
        let env = [("WALDO_SAY".to_string(), "/tmp/say.json".to_string())];
        let server = Server { waldo: "/bin/waldo".as_ref(), env: &env };
        let connector = target.connector().unwrap();
        let dir = (connector.prepare)(&found, &server).unwrap();
        let task = Task { text: "--open Notes", resume: Some("s-0"), model: None };
        let mut child = connector
            .run(&found, &Turn { task: &task, thinking: Some(thinking), server: &server, dir: &dir })
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = Reader::of(connector);
        let mut events = Vec::new();
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            events.extend(reader.line(&line.unwrap()));
        }
        events.extend(reader.end());
        assert!(child.wait().unwrap().success() && reader.done());

        assert_eq!(
            events,
            [
                Ev::Session("s-1".into()),
                Ev::Say("Opening Notes.".into()),
                Ev::Tool(tool_line("mcp__waldo__app", &serde_json::json!({ "action": "open", "name": "Notes" }))),
                Ev::Say("Notes is open.".into()),
                Ev::Done { ok: true, note: "Done in 0 seconds, 1 step.".into(), answer: "Notes is open.".into() },
            ]
        );
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        assert!(read("args").ends_with("--resume\ns-0\n--\n--open Notes\n"));
        assert!(read("args").contains(r#""command":"/bin/waldo""#), "Waldo is its MCP server");
        assert_eq!(read("key").trim(), "none", "its plan pays, not a key in the shell");
        assert_eq!(read("folder").trim(), dir.canonicalize().unwrap().to_str().unwrap(), "it starts in Waldo's work folder");

        for (k, v) in was {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The guide shows this file's own code.
    #[test]
    fn the_guide_shows_code_that_runs() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let guide = std::fs::read_to_string(root.join("../../docs/connectors.md")).unwrap();
        let example = std::fs::read_to_string(root.join("src/connector/example.rs")).unwrap();
        let shown = guide.split("```rust\n").nth(1).and_then(|t| t.split("```").next()).unwrap();
        assert!(shown.contains("fn build(") && shown.contains("fn read(") && example.contains(shown.trim()));
    }

    #[test]
    fn a_connector_has_all_the_words_a_person_sees() {
        let built_in = crate::harness::Agent::ALL.map(|a| a.connector());
        let mut names = std::collections::HashSet::new();
        for c in built_in.into_iter().chain(super::super::ADDED.iter().copied()) {
            for (what, word) in [("id", c.id), ("brand", c.brand), ("name", c.name), ("plan", c.plan), ("sign_in", c.sign_in), ("signed_out", c.signed_out)] {
                assert!(!word.is_empty(), "{} has no {what}", c.id);
            }
            assert!(c.install_url.starts_with("https://"), "{}: where to get it", c.id);
            assert!(c.names.contains(&c.id), "{}: its id is one of its names", c.id);
            for n in c.names {
                assert!(n.to_lowercase() == **n && names.insert(*n), "{n} is lower case, and no other AI has it");
            }
        }
    }
}
