//! Resident Linux desktop bridge (`desktop.py`) and gate dialog (`ask.py`).
//!
//! Embeds both helpers into the Waldo binary via `include_str!` so `waldo`
//! stays a single self-contained executable. One `DesktopClient` keeps a single
//! `python3` AT-SPI2/Portal/Gio process warm for the duration of a session.

use crate::gate::{Answer, Gate, Ticket, WINDOW_MINUTES};
use crate::geom::Rect;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

const DESKTOP_PY: &str = include_str!("../linux/desktop.py");
const ASK_PY: &str = include_str!("../linux/ask.py");

#[derive(Clone, Debug)]
pub struct Display {
    pub index: usize,
    pub name: String,
    pub bounds: Rect,
    pub native: f64,
    pub phys_w: u32,
    pub phys_h: u32,
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub title: String,
    pub active: bool,
    pub frame: Rect,
}

#[derive(Clone, Debug)]
pub struct AppInfo {
    pub pid: i32,
    pub name: String,
    pub raw: String,
    pub bundle: String,
    pub active: bool,
    pub windows: Vec<WindowInfo>,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub hid: u64,
    pub role: String,
    pub short: String,
    pub label: String,
    pub value: Option<String>,
    pub frame: Rect,
    pub enabled: bool,
    pub focused: bool,
    pub selected: bool,
    pub actionable: bool,
    pub actions: Vec<String>,
    pub pid: i32,
    pub app_name: String,
    pub app_bundle: String,
}

#[derive(Clone, Debug)]
pub struct WalkResult {
    pub app: AppInfo,
    pub win_title: String,
    pub win_frame: Rect,
    pub url: Option<String>,
    pub visited: usize,
    pub truncated: bool,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug)]
pub struct FocusedInfo {
    pub hid: u64,
    pub short: String,
    pub label: String,
    pub value: Option<String>,
    pub chars: usize,
    pub frame: Rect,
    pub app_name: String,
    pub app_bundle: String,
    pub pid: i32,
}

pub struct DesktopClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl DesktopClient {
    #[allow(clippy::disallowed_methods)] // persistent AT-SPI2 / Portal helper by design
    pub fn start() -> Result<DesktopClient, String> {
        let mut child = Command::new("python3")
            .args(["-u", "-c", DESKTOP_PY])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start Linux desktop helper (python3 + PyGObject Atspi): {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin to Linux desktop helper")?;
        let stdout = child.stdout.take().ok_or("no stdout from Linux desktop helper")?;
        Ok(DesktopClient { child, stdin, stdout: BufReader::new(stdout) })
    }

    fn rpc(&mut self, payload: &Value) -> Result<Value, String> {
        let mut line = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("Linux desktop helper write failed: {e}"))?;
        let mut reply = String::new();
        let n = self
            .stdout
            .read_line(&mut reply)
            .map_err(|e| format!("Linux desktop helper read failed: {e}"))?;
        if n == 0 {
            return Err("Linux desktop helper exited unexpectedly".into());
        }
        let v: Value = serde_json::from_str(&reply)
            .map_err(|e| format!("Linux desktop helper returned bad JSON: {e}"))?;
        if v.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(v["error"].as_str().unwrap_or("Linux desktop error").to_string());
        }
        Ok(v)
    }

    pub fn ping(&mut self) -> Result<bool, String> {
        let v = self.rpc(&json!({ "cmd": "ping" }))?;
        Ok(v["atspi"].as_bool().unwrap_or(false))
    }

    pub fn displays(&mut self) -> Result<Vec<Display>, String> {
        let v = self.rpc(&json!({ "cmd": "displays" }))?;
        let arr = v["displays"].as_array().cloned().unwrap_or_default();
        Ok(arr
            .into_iter()
            .enumerate()
            .map(|(i, d)| Display {
                index: d["index"].as_u64().unwrap_or((i + 1) as u64) as usize,
                name: d["name"].as_str().unwrap_or("default").to_string(),
                bounds: Rect {
                    x: d["x"].as_f64().unwrap_or(0.0),
                    y: d["y"].as_f64().unwrap_or(0.0),
                    w: d["w"].as_f64().unwrap_or(1920.0),
                    h: d["h"].as_f64().unwrap_or(1080.0),
                },
                native: d["native"].as_f64().unwrap_or(1.0).max(1.0),
                phys_w: d["phys_w"].as_u64().unwrap_or(1920) as u32,
                phys_h: d["phys_h"].as_u64().unwrap_or(1080) as u32,
            })
            .collect())
    }

    pub fn screenshot(
        &mut self,
        path: &Path,
        w: u32,
        h: u32,
        crop: Option<[f64; 4]>,
    ) -> Result<(u32, u32), String> {
        let mut req = json!({
            "cmd": "screenshot",
            "path": path.display().to_string(),
            "w": w,
            "h": h,
        });
        if let Some(c) = crop {
            req["crop"] = json!(c);
        }
        let v = self.rpc(&req)?;
        Ok((v["w"].as_u64().unwrap_or(w as u64) as u32, v["h"].as_u64().unwrap_or(h as u64) as u32))
    }

    pub fn apps(&mut self) -> Result<(Vec<AppInfo>, Option<AppInfo>), String> {
        let v = self.rpc(&json!({ "cmd": "apps" }))?;
        let parse_app = |a: &Value| -> AppInfo {
            let wins = a["windows"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .map(|w| WindowInfo {
                            title: w["title"].as_str().unwrap_or("").to_string(),
                            active: w["active"].as_bool().unwrap_or(false),
                            frame: Rect {
                                x: w["x"].as_f64().unwrap_or(0.0),
                                y: w["y"].as_f64().unwrap_or(0.0),
                                w: w["w"].as_f64().unwrap_or(0.0),
                                h: w["h"].as_f64().unwrap_or(0.0),
                            },
                        })
                        .collect()
                })
                .unwrap_or_default();
            AppInfo {
                pid: a["pid"].as_i64().unwrap_or(0) as i32,
                name: a["name"].as_str().unwrap_or("").to_string(),
                raw: a["raw"].as_str().unwrap_or("").to_string(),
                bundle: a["bundle"].as_str().unwrap_or("").to_string(),
                active: a["active"].as_bool().unwrap_or(false),
                windows: wins,
            }
        };
        let list = v["apps"]
            .as_array()
            .map(|arr| arr.iter().map(parse_app).collect())
            .unwrap_or_default();
        let front = v.get("front").filter(|f| f.is_object()).map(parse_app);
        Ok((list, front))
    }

    pub fn walk(&mut self, app: Option<&str>, pid: Option<i32>) -> Result<WalkResult, String> {
        let mut req = json!({ "cmd": "walk" });
        if let Some(a) = app {
            req["app"] = json!(a);
        }
        if let Some(p) = pid {
            req["pid"] = json!(p);
        }
        let v = self.rpc(&req)?;
        let a = &v["app"];
        let app_pid = a["pid"].as_i64().unwrap_or(0) as i32;
        let app_name = a["name"].as_str().unwrap_or("").to_string();
        let app_raw = a["raw"].as_str().unwrap_or("").to_string();
        let app_bundle = a["bundle"].as_str().unwrap_or("").to_string();
        let w = &v["window"];
        let win_title = w["title"].as_str().unwrap_or("").to_string();
        let win_frame = Rect {
            x: w["x"].as_f64().unwrap_or(0.0),
            y: w["y"].as_f64().unwrap_or(0.0),
            w: w["w"].as_f64().unwrap_or(0.0),
            h: w["h"].as_f64().unwrap_or(0.0),
        };
        let nodes = v["nodes"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|n| Node {
                        hid: n["hid"].as_u64().unwrap_or(0),
                        role: n["role"].as_str().unwrap_or("").to_string(),
                        short: n["short"].as_str().unwrap_or("other").to_string(),
                        label: n["label"].as_str().unwrap_or("").to_string(),
                        value: n.get("value").and_then(Value::as_str).map(str::to_string),
                        frame: Rect {
                            x: n["x"].as_f64().unwrap_or(0.0),
                            y: n["y"].as_f64().unwrap_or(0.0),
                            w: n["w"].as_f64().unwrap_or(0.0),
                            h: n["h"].as_f64().unwrap_or(0.0),
                        },
                        enabled: n["enabled"].as_bool().unwrap_or(true),
                        focused: n["focused"].as_bool().unwrap_or(false),
                        selected: n["selected"].as_bool().unwrap_or(false),
                        actionable: n["actionable"].as_bool().unwrap_or(false),
                        actions: n["actions"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                            .unwrap_or_default(),
                        pid: app_pid,
                        app_name: app_name.clone(),
                        app_bundle: app_bundle.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(WalkResult {
            app: AppInfo {
                pid: app_pid,
                name: app_name,
                raw: app_raw,
                bundle: app_bundle,
                active: w["active"].as_bool().unwrap_or(false),
                windows: vec![WindowInfo {
                    title: win_title.clone(),
                    active: w["active"].as_bool().unwrap_or(false),
                    frame: win_frame,
                }],
            },
            win_title,
            win_frame,
            url: v.get("url").and_then(Value::as_str).filter(|u| !u.is_empty()).map(str::to_string),
            visited: v["visited"].as_u64().unwrap_or(0) as usize,
            truncated: v["truncated"].as_bool().unwrap_or(false),
            nodes,
        })
    }

    pub fn do_action(&mut self, _t: &Ticket, hid: u64) -> Result<String, String> {
        let v = self.rpc(&json!({ "cmd": "do_action", "hid": hid }))?;
        Ok(v["action"].as_str().unwrap_or("click").to_string())
    }

    pub fn set_text(&mut self, _t: &Ticket, hid: u64, text: &str) -> Result<Option<String>, String> {
        let v = self.rpc(&json!({ "cmd": "set_text", "hid": hid, "text": text }))?;
        Ok(v.get("value").and_then(Value::as_str).map(str::to_string))
    }

    pub fn read_value(&mut self, hid: u64) -> Option<String> {
        self.rpc(&json!({ "cmd": "read_value", "hid": hid }))
            .ok()
            .and_then(|v| v.get("value").and_then(Value::as_str).map(str::to_string))
    }

    pub fn focus(&mut self, _t: &Ticket, hid: u64) -> Result<bool, String> {
        let v = self.rpc(&json!({ "cmd": "focus", "hid": hid }))?;
        Ok(v["focused"].as_bool().unwrap_or(false))
    }

    pub fn focused(&mut self) -> Result<(Option<FocusedInfo>, Option<(i32, String, String)>), String> {
        let v = self.rpc(&json!({ "cmd": "focused" }))?;
        let app = v.get("app").filter(|a| a.is_object()).map(|a| {
            (
                a["pid"].as_i64().unwrap_or(0) as i32,
                a["name"].as_str().unwrap_or("").to_string(),
                a["bundle"].as_str().unwrap_or("").to_string(),
            )
        });
        let foc = v.get("focused").filter(|f| f.is_object()).map(|f| FocusedInfo {
            hid: f["hid"].as_u64().unwrap_or(0),
            short: f["short"].as_str().unwrap_or("").to_string(),
            label: f["label"].as_str().unwrap_or("").to_string(),
            value: f.get("value").and_then(Value::as_str).map(str::to_string),
            chars: f["chars"].as_u64().unwrap_or(0) as usize,
            frame: Rect {
                x: f["x"].as_f64().unwrap_or(0.0),
                y: f["y"].as_f64().unwrap_or(0.0),
                w: f["w"].as_f64().unwrap_or(0.0),
                h: f["h"].as_f64().unwrap_or(0.0),
            },
            app_name: f["app"].as_str().unwrap_or("").to_string(),
            app_bundle: f["bundle"].as_str().unwrap_or("").to_string(),
            pid: f["pid"].as_i64().unwrap_or(0) as i32,
        });
        Ok((foc, app))
    }

    pub fn digest(&mut self, pid: Option<i32>, app: Option<&str>, hid: Option<u64>) -> u64 {
        let mut req = json!({ "cmd": "digest" });
        if let Some(p) = pid {
            req["pid"] = json!(p);
        }
        if let Some(a) = app {
            req["app"] = json!(a);
        }
        if let Some(h) = hid {
            req["hid"] = json!(h);
        }
        self.rpc(&req).ok().and_then(|v| v["digest"].as_u64()).unwrap_or(0)
    }

    pub fn label_chain(&mut self, hid: u64) -> (Vec<String>, bool) {
        match self.rpc(&json!({ "cmd": "label_chain", "hid": hid })) {
            Ok(v) => {
                let labels = v["labels"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let control = v["control"].as_bool().unwrap_or(false);
                (labels, control)
            }
            Err(_) => (Vec::new(), false),
        }
    }

    pub fn inspect(&mut self, hid: u64) -> Result<String, String> {
        let v = self.rpc(&json!({ "cmd": "inspect", "hid": hid }))?;
        Ok(v["text"].as_str().unwrap_or("").to_string())
    }

    pub fn open(&mut self, name: Option<&str>, target: Option<&str>) -> Result<String, String> {
        let mut req = json!({ "cmd": "open" });
        if let Some(n) = name {
            req["name"] = json!(n);
        }
        if let Some(t) = target {
            req["target"] = json!(t);
        }
        let v = self.rpc(&req)?;
        Ok(v["opened"].as_str().unwrap_or("app").to_string())
    }

    pub fn activate(&mut self, _t: &Ticket, app: Option<&str>, pid: Option<i32>) -> Result<String, String> {
        let mut req = json!({ "cmd": "activate" });
        if let Some(a) = app {
            req["app"] = json!(a);
        }
        if let Some(p) = pid {
            req["pid"] = json!(p);
        }
        let v = self.rpc(&req)?;
        Ok(v["name"].as_str().unwrap_or("app").to_string())
    }

    pub fn hide(&mut self, _t: &Ticket, app: Option<&str>, pid: Option<i32>) -> Result<String, String> {
        let mut req = json!({ "cmd": "hide" });
        if let Some(a) = app {
            req["app"] = json!(a);
        }
        if let Some(p) = pid {
            req["pid"] = json!(p);
        }
        let v = self.rpc(&req)?;
        Ok(v["name"].as_str().unwrap_or("app").to_string())
    }

    pub fn quit(&mut self, _t: &Ticket, app: Option<&str>, pid: Option<i32>) -> Result<String, String> {
        let mut req = json!({ "cmd": "quit" });
        if let Some(a) = app {
            req["app"] = json!(a);
        }
        if let Some(p) = pid {
            req["pid"] = json!(p);
        }
        let v = self.rpc(&req)?;
        Ok(v["name"].as_str().unwrap_or("app").to_string())
    }
}

impl Drop for DesktopClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Shows the Linux GTK 4 hard-stop confirmation dialog (or zenity fallback).
#[allow(clippy::disallowed_methods)] // the gate dialog is a separate process by design
pub fn ask_gate_dialog(
    gate: Gate,
    summary: &str,
    place: Option<&str>,
    timeout: Duration,
) -> Answer {
    let mut cmd = Command::new("python3");
    cmd.args(["-c", ASK_PY]);
    cmd.arg("--title").arg(gate.title());
    cmd.arg("--body").arg(format!("Waldo wants to do this on your computer:\n\n{summary}"));
    cmd.arg("--timeout").arg(timeout.as_secs().to_string());
    if place.is_some() {
        cmd.arg("--minutes").arg(WINDOW_MINUTES.to_string());
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.status().ok().and_then(|s| s.code()) {
        Some(10) if place.is_none() => Answer::Once,
        Some(11) if place.is_some() => Answer::Minutes(WINDOW_MINUTES),
        Some(12) => Answer::Stop,
        _ => Answer::Deny,
    }
}
