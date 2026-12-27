//! One body for every driver. Waldo.app runs `waldo serve`, which listens on
//! a socket only this user can open. An MCP client starts `waldo mcp` as it
//! always has, and that process hands its stdin and stdout to the body, which
//! runs the real server as its own child. macOS then counts Waldo.app as
//! responsible for it, so the grants given to Waldo.app once serve every AI
//! app. The wire is plain MCP, one JSON message per line, so the server
//! itself does not know the difference.
//!
//! With no Waldo.app, `waldo mcp` serves in its own process, as before.
//! `WALDO_MCP=direct` asks for that outright.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;
use waldo_runtime::harness::{self, Agent};
use waldo_runtime::{apps, history, session, state};

const APP: &str = "/Applications/Waldo.app";
const BUNDLE: &str = "com.justusewaldo.waldo";

extern "C" {
    fn getpeereid(fd: i32, uid: *mut u32, gid: *mut u32) -> i32;
    fn getuid() -> u32;
}

pub fn sock_path() -> PathBuf {
    state::run_dir().join("waldo.sock")
}

/// True when the other end of `stream` is a process of this user.
fn mine(stream: &UnixStream) -> bool {
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    unsafe { getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == getuid() }
}

/// `waldo serve`: one MCP server per connection, each a child of this
/// process. It goes when whoever started it goes.
pub fn serve() -> ExitCode {
    let path = sock_path();
    if UnixStream::connect(&path).is_ok() {
        eprintln!("Waldo is serving already.");
        return ExitCode::SUCCESS;
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Could not listen on {}: {e}", path.display());
            return ExitCode::from(1);
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let Ok(waldo) = std::env::current_exe() else { return ExitCode::from(1) };
    session::tidy();
    history::tidy_daily();
    session::catch_ends();
    let gone = path.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        if session::orphaned() || session::asked_to_end() {
            let _ = std::fs::remove_file(&gone);
            session::leave();
            std::process::exit(0);
        }
    });
    for stream in listener.incoming().flatten() {
        if !mine(&stream) {
            continue;
        }
        let Ok(input) = stream.try_clone() else { continue };
        let child = Command::new(&waldo)
            .arg("mcp")
            .env("WALDO_BODY", "1")
            .stdin(Stdio::from(OwnedFd::from(input)))
            .stdout(Stdio::from(OwnedFd::from(stream)))
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(mut c) => {
                std::thread::spawn(move || {
                    let _ = c.wait();
                });
            }
            Err(e) => eprintln!("Could not start a server: {e}"),
        }
    }
    ExitCode::SUCCESS
}

/// The body's socket, waking Waldo.app when it is installed and not open.
fn reach() -> Option<UnixStream> {
    let path = sock_path();
    if let Ok(s) = UnixStream::connect(&path) {
        return Some(s);
    }
    // An app that is open and not serving is an older one. Do not wait on it.
    if !Path::new(APP).is_dir() || apps::running().iter().any(|a| a.bundle == BUNDLE) {
        return None;
    }
    let _ = Command::new("/usr/bin/open").args(["-g", "-a", APP, "--args", "--no-box"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    (0..40).find_map(|_| {
        std::thread::sleep(Duration::from_millis(100));
        UnixStream::connect(&path).ok()
    })
}

/// Serves this MCP session through the body. False when there is no body,
/// or this process is the body's own server, or a Waldo session's.
pub fn relay() -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("WALDO_BODY") || set("WALDO_OWNER") || set("WALDO_HOME") || std::env::var("WALDO_MCP").is_ok_and(|v| v.trim() == "direct") {
        return false;
    }
    let Some(mut down) = reach() else { return false };
    let Ok(mut up) = down.try_clone() else { return false };
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut up);
        // The client is gone. The server sees the end of its input and goes.
        let _ = up.shutdown(std::net::Shutdown::Write);
    });
    let mut out = std::io::stdout().lock();
    let mut buf = [0u8; 16384];
    loop {
        match down.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.write_all(&buf[..n]).and_then(|()| out.flush()).is_err() {
                    break;
                }
            }
        }
    }
    true
}

// ---- `waldo connect`: Waldo in another app's MCP settings ------------------

fn entry(waldo: &Path) -> Value {
    json!({ "command": waldo, "args": ["mcp"] })
}

/// Waldo for Antigravity, which counts a tool call out unless it is told how
/// long to wait. A paused call has fifteen minutes, as in Waldo's own runs.
fn agy_entry(waldo: &Path) -> Value {
    let mut e = entry(waldo);
    e["timeoutSeconds"] = json!(900);
    e
}

/// Adds Waldo to a JSON file of MCP servers, and keeps the rest as it was.
fn merge(text: &str, waldo: Value) -> Result<String, String> {
    let mut v: Value = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text).map_err(|e| format!("it is not plain JSON ({e})"))? };
    let root = v.as_object_mut().ok_or("it is not a JSON object")?;
    let servers = root.entry("mcpServers").or_insert_with(|| json!({})).as_object_mut().ok_or("mcpServers is not an object")?;
    servers.insert("waldo".into(), waldo);
    serde_json::to_string_pretty(&v).map(|s| s + "\n").map_err(|e| e.to_string())
}

/// Adds Waldo to the MCP settings of `app`, in `file`. A file Waldo cannot
/// read whole is left alone.
fn add_to(app: &str, file: &Path, waldo: Value) -> Result<(), String> {
    let new = harness::read_settings(file).and_then(|text| merge(&text, waldo)).map_err(|e| format!("{app}'s {} was left alone: {e}.", file.display()))?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    }
    harness::write_whole(file, &new)
}

/// Another app keeps the path it is given, so it has to be one that lasts.
/// A disk image goes when it is ejected, and macOS runs a freshly downloaded
/// app from a random folder until it is moved.
fn lasting(waldo: &Path) -> Result<(), String> {
    let path = waldo.to_string_lossy();
    if path.starts_with("/Volumes/") || path.contains("/AppTranslocation/") {
        return Err("Waldo is not in your Applications folder yet. Quit Waldo, drag him into Applications, open him from there, and connect again.".into());
    }
    Ok(())
}

/// `waldo connect [claude|agy|cursor]`: gives Waldo to an AI app. With no
/// app, prints what to paste into any MCP client.
pub fn connect(args: &[String]) -> ExitCode {
    let Ok(waldo) = std::env::current_exe().map(|p| p.canonicalize().unwrap_or(p)) else { return ExitCode::from(1) };
    if let Err(why) = lasting(&waldo) {
        eprintln!("{why}");
        return ExitCode::from(1);
    }
    let home = || std::env::var_os("HOME").map(PathBuf::from).ok_or("There is no home folder.");
    let done = |r: Result<String, String>| match r {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("{why}");
            ExitCode::from(1)
        }
    };
    match args.first().map(|s| s.trim().to_lowercase()).as_deref() {
        Some("claude" | "claude-code") => done((|| {
            let claude = harness::find_claude().ok_or("Claude Code is not installed.")?;
            let run = |a: &[&str]| {
                let mut cmd = Command::new(&claude);
                waldo_runtime::env::sanitize_command(&mut cmd);
                cmd.args(a).stdin(Stdio::null()).output()
            };
            let _ = run(&["mcp", "remove", "--scope", "user", "waldo"]);
            let out = run(&["mcp", "add", "--scope", "user", "waldo", "--", &waldo.to_string_lossy(), "mcp"]).map_err(|e| format!("Could not run claude: {e}"))?;
            if out.status.success() {
                Ok("Claude Code has Waldo now. Start a new Claude Code session to use him.".into())
            } else {
                Err(format!("Claude Code did not take it: {}", harness::cut(&String::from_utf8_lossy(&out.stderr), 200)))
            }
        })()),
        Some("cursor") => done((|| {
            add_to("Cursor", &home()?.join(".cursor/mcp.json"), entry(&waldo))?;
            Ok("Cursor has Waldo now. Restart Cursor to use him.".into())
        })()),
        // The Antigravity app and its CLI read the same user-wide file.
        // Waldo does not allow his own tools there: that is the person's to give.
        Some("agy" | "antigravity" | "antigravity-cli") => done((|| {
            if Agent::Gemini.find().is_none() && !Path::new("/Applications/Antigravity.app").is_dir() {
                return Err(format!("Antigravity is not installed. Get it at {}.", Agent::Gemini.install_url()));
            }
            add_to("Antigravity", &home()?.join(".gemini/config/mcp_config.json"), agy_entry(&waldo))?;
            Ok("Antigravity has Waldo now. Start a new conversation to use him. Antigravity may ask before it uses each of his tools, until you allow them.".into())
        })()),
        Some(other) => {
            eprintln!("Waldo cannot set up {other} by himself. Run `waldo connect` and paste what it prints into that app's MCP settings.");
            ExitCode::from(2)
        }
        None => {
            println!("{}", serde_json::to_string_pretty(&json!({ "mcpServers": { "waldo": entry(&waldo) } })).unwrap_or_default());
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_adds_waldo_and_keeps_the_rest() {
        let waldo = || entry(Path::new("/bin/waldo"));
        let new = merge(r#"{"mcpServers":{"other":{"command":"x"}},"theme":"dark"}"#, waldo()).unwrap();
        let v: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"]["waldo"]["command"], "/bin/waldo");
        assert_eq!(v["mcpServers"]["waldo"]["args"][0], "mcp");
        assert_eq!(v["theme"], "dark");
        assert!(merge("", waldo()).unwrap().contains("\"waldo\""));
        assert!(merge("// a comment\n{}", waldo()).is_err(), "a file Waldo cannot read whole is left alone");
    }

    #[test]
    fn antigravity_gets_waldo_in_its_own_file() {
        let home = std::env::temp_dir().join(format!("waldo-connect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let file = home.join(".gemini/config/mcp_config.json");
        let waldo = Path::new("/Applications/Waldo.app/Contents/Helpers/waldo");
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();

        add_to("Antigravity", &file, agy_entry(waldo)).unwrap();
        assert_eq!(read(), json!({ "mcpServers": { "waldo": { "command": waldo, "args": ["mcp"], "timeoutSeconds": 900 } } }));

        let theirs = json!({ "mcpServers": { "figma": { "serverUrl": "https://x.test/mcp", "disabled": true }, "waldo": { "command": "/old/waldo" } }, "more": [1] });
        std::fs::write(&file, theirs.to_string()).unwrap();
        add_to("Antigravity", &file, agy_entry(waldo)).unwrap();
        let v = read();
        assert_eq!(v["mcpServers"]["figma"], theirs["mcpServers"]["figma"]);
        assert_eq!(v["more"], json!([1]));
        assert_eq!(v["mcpServers"]["waldo"], agy_entry(waldo), "an old path is replaced");

        let odd = "{ \"mcpServers\": {}, } // mine";
        std::fs::write(&file, odd).unwrap();
        assert!(add_to("Antigravity", &file, agy_entry(waldo)).unwrap_err().contains("left alone"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), odd);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn another_app_gets_a_path_that_lasts() {
        assert!(lasting(Path::new("/Applications/Waldo.app/Contents/Helpers/waldo")).is_ok());
        assert!(lasting(Path::new("/Users/me/.local/bin/waldo")).is_ok());
        assert!(lasting(Path::new("/Volumes/Waldo/Waldo.app/Contents/Helpers/waldo")).unwrap_err().contains("Applications"));
        assert!(lasting(Path::new("/private/var/folders/ab/cd/T/AppTranslocation/1F2E/d/Waldo.app/Contents/Helpers/waldo")).is_err());
    }
}
