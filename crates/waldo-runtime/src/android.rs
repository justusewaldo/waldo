//! Android target support for `waldo-runtime`.
//!
//! Connects `waldo-runtime` (`Executor`, `direct`, `mcp`, and `waldo do`) to the
//! native `Waldo.apk` AccessibilityService bridge running on `127.0.0.1:17420`
//! (or a custom `WALDO_ANDROID_ADDR`).
//!
//! When running directly on the Android tablet (inside Termux) or from a Mac
//! with `adb forward tcp:17420 tcp:17420` and `WALDO_ANDROID=1`, every tool
//! call (`see`, `click`, `type`, `key`, `scroll`, `drag`, `app`, `confirm`)
//! executes against the in-memory Android AccessibilityService at 90Hz while
//! sharing `waldo-runtime`'s deterministic UI exhaust (`exhaust.json`), stop/pause/
//! bypass switches, and audit log (`audit.jsonl`).

use crate::exhaust::{self, Exhaust};
use crate::state;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

pub const DEFAULT_BRIDGE_ADDR: &str = "127.0.0.1:17420";

/// Output matching [`crate::exec::Output`].
pub struct AndroidOutput {
    pub text: String,
    pub image: Option<Vec<u8>>,
    pub is_error: bool,
}

/// True when `WALDO_ANDROID` is enabled in the environment (`1`, `on`, `true`, `yes`, or a host:port).
pub fn env_enabled() -> bool {
    if cfg!(target_os = "android") {
        return true;
    }
    match std::env::var("WALDO_ANDROID") {
        Ok(v) => {
            let v = v.trim().to_lowercase();
            !v.is_empty() && !matches!(v.as_str(), "0" | "off" | "false" | "no")
        }
        Err(_) => false,
    }
}

/// Resolves the TCP address for the native `Waldo.apk` AccessibilityService bridge.
pub fn bridge_addr() -> String {
    if let Ok(addr) = std::env::var("WALDO_ANDROID_ADDR") {
        let t = addr.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(v) = std::env::var("WALDO_ANDROID") {
        let t = v.trim();
        if t.contains(':') {
            return t.to_string();
        }
    }
    DEFAULT_BRIDGE_ADDR.to_string()
}

fn b64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = if chunk[2] == b'=' { 0 } else { val(chunk[2])? };
        let d = if chunk[3] == b'=' { 0 } else { val(chunk[3])? };
        let triple = ((a as u32) << 18) | ((b as u32) << 12) | ((c as u32) << 6) | (d as u32);
        out.push(((triple >> 16) & 0xFF) as u8);
        if chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if chunk[3] != b'=' {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Sends one JSON command line to the native `Waldo.apk` bridge and reads one JSON response line.
pub fn rpc_call(payload: &Value, timeout: Duration) -> Result<Value, String> {
    let addr_str = bridge_addr();
    let sock_addr: SocketAddr = addr_str
        .parse()
        .map_err(|e| format!("Invalid WALDO_ANDROID_ADDR '{addr_str}': {e}"))?;

    let mut stream = TcpStream::connect_timeout(&sock_addr, Duration::from_millis(1500)).map_err(|e| {
        format!(
            "Could not connect to native Waldo Android service at {addr_str} ({e}). \
             Make sure Waldo Accessibility Service is enabled on the tablet \
             (or run `adb forward tcp:17420 tcp:17420` if calling from a Mac)."
        )
    })?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut line = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("Failed writing to Waldo Android bridge: {e}"))?;
    let _ = stream.flush();

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("Failed reading from Waldo Android bridge: {e}"))?;
    if resp_line.trim().is_empty() {
        return Err("Empty response from Waldo Android bridge.".into());
    }
    serde_json::from_str(&resp_line)
        .map_err(|e| format!("Invalid JSON from Waldo Android bridge: {e}"))
}

/// Stateful Android Executor matching the [`crate::exec::Executor`] contract.
pub struct AndroidExecutor {
    exhaust: Exhaust,
    last_app: String,
}

impl Default for AndroidExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl AndroidExecutor {
    pub fn new() -> Self {
        Self {
            exhaust: Exhaust::load(),
            last_app: String::new(),
        }
    }

    pub fn call(&mut self, tool: &str, args: &Value) -> AndroidOutput {
        let started = Instant::now();

        if state::stopped() {
            return AndroidOutput {
                text: "Stopped by the user. Nothing was done. Do not retry and do not look for another way. Tell the user you have stopped and wait. They resume with `waldo resume`.".into(),
                image: None,
                is_error: true,
            };
        }

        // Send tool call + current bypass/exhaust context to native Waldo.apk AccessibilityService
        let req = json!({
            "cmd": "tool",
            "tool": tool,
            "args": args,
            "bypass": state::bypassed(),
            "exhaust_enabled": exhaust::enabled(),
        });

        let timeout = if tool == "confirm" {
            Duration::from_secs(125)
        } else {
            Duration::from_secs(20)
        };

        let out = match rpc_call(&req, timeout) {
            Ok(resp) => {
                if resp.get("stopped").and_then(Value::as_bool).unwrap_or(false) {
                    state::stop("stopped from Android overlay");
                }
                if let Some(app_name) = resp.get("app_name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.last_app = app_name.to_string();
                    self.exhaust.record_app(app_name);
                }
                if let Some(hit) = resp.get("exhaust_hit") {
                    let app = hit.get("app").and_then(Value::as_str).unwrap_or(&self.last_app);
                    let role = hit.get("role").and_then(Value::as_str).unwrap_or("button");
                    let label = hit.get("label").and_then(Value::as_str).unwrap_or("");
                    if !app.is_empty() && !label.is_empty() {
                        self.exhaust.record_control(app, "*", role, label);
                    }
                }
                let text = resp
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let is_error = resp.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                let image = resp
                    .get("image_b64")
                    .and_then(Value::as_str)
                    .and_then(b64_decode);
                AndroidOutput { text, image, is_error }
            }
            Err(err) => AndroidOutput {
                text: err,
                image: None,
                is_error: true,
            },
        };

        state::audit(json!({
            "tool": tool,
            "target": "android",
            "args": state::for_the_log(args),
            "ok": !out.is_error,
            "ms": started.elapsed().as_millis() as u64,
            "result": crate::harness::cut(&out.text, 240),
        }));

        out
    }
}
