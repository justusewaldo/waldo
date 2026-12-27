//! Waldo on screen is a helper process. When it dies, the server that drives
//! it has to live on and answer the AI. This runs the real server beside a
//! helper that quits at once. Nothing shows on screen.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn the_server_outlives_its_helper() {
    let dir = std::env::temp_dir().join(format!("waldo-dead-helper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The server takes the helper beside its own binary first.
    let server = dir.join("waldo-mcp");
    std::fs::copy(env!("CARGO_BIN_EXE_waldo-mcp"), &server).unwrap();
    let helper = dir.join("waldo-overlay");
    std::fs::write(&helper, "#!/bin/sh\necho 'ready lock=off'\nexec 0<&-\nsleep 5\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut child = Command::new(&server)
        .env("WALDO_HOME", dir.join("home"))
        .env("WALDO_MCP", "direct")
        .env("WALDO_TRACE", "off")
        .env_remove("WALDO_OVERLAY")
        .env_remove("WALDO_OVERLAY_SOCK")
        .env_remove("WALDO_OWNER")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut to = child.stdin.take().unwrap();
    let mut from = BufReader::new(child.stdout.take().unwrap()).lines();
    let look = |id: u32| {
        format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"see","arguments":{{"app":"no-such-app-for-waldo"}}}}}}"#)
    };
    // A client that has not said who it is gets no tool.
    writeln!(to, "{}", look(90)).unwrap();
    let reply = from.next().unwrap().unwrap();
    assert!(reply.contains("-32002"), "{reply}");
    writeln!(to, r#"{{"jsonrpc":"2.0","id":91,"method":"initialize","params":{{"clientInfo":{{"name":"test"}}}}}}"#).unwrap();
    assert!(from.next().unwrap().unwrap().contains("serverInfo"));
    // A look at an app that is not there starts the helper, and takes no picture.
    for id in 1..=4 {
        writeln!(to, "{}", look(id)).unwrap_or_else(|e| panic!("the server is gone before call {id}: {e}"));
        let reply = from.next().unwrap_or_else(|| panic!("the server died in call {id}")).unwrap();
        assert!(reply.contains(&format!("\"id\":{id}")) && reply.contains("\"isError\":true"), "{reply}");
        std::thread::sleep(Duration::from_millis(150));
    }
    drop(to);
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
}
