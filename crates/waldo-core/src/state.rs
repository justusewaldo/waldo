//! Files that outlive one process: the stop switch, the bypass permissions
//! switch, and the audit log.
//!
//! Everything lives in `~/Library/Application Support/Waldo`. Set
//! `WALDO_HOME` to move it, which the tests do.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn dir() -> PathBuf {
    let base = match std::env::var_os("WALDO_HOME") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            #[cfg(target_os = "macos")]
            {
                home.join("Library/Application Support/Waldo")
            }
            #[cfg(not(target_os = "macos"))]
            {
                home.join(".waldo")
            }
        }
    };
    if !base.exists() {
        let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(&base);
    }
    base
}

pub fn tmp_dir() -> PathBuf {
    let d = dir().join("tmp");
    if !d.exists() {
        let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(&d);
    }
    d
}

fn stop_file() -> PathBuf {
    dir().join("STOP")
}

/// True when the person has hit the stop switch. Every tool checks this
/// before it does anything.
pub fn stopped() -> bool {
    stop_file().exists()
}

pub fn stop_reason() -> String {
    fs::read_to_string(stop_file()).unwrap_or_default().trim().to_string()
}

/// Writes a switch in one rename, so a reader sees all of it or none of it.
fn throw(file: &Path, reason: &str) {
    let tmp = file.with_extension("writing");
    if fs::write(&tmp, format!("{} {}\n", now(), reason)).is_ok() {
        let _ = fs::rename(&tmp, file);
    }
}

pub fn stop(reason: &str) {
    throw(&stop_file(), reason);
    audit(json!({ "event": "stop", "reason": reason }));
}

pub fn resume() -> bool {
    let was = stopped();
    let _ = fs::remove_file(stop_file());
    if was {
        audit(json!({ "event": "resume" }));
    }
    was
}

fn bypass_file() -> PathBuf {
    dir().join("BYPASS")
}

/// True when bypass permissions mode is on, from `WALDO_BYPASS` in the
/// environment or from `waldo bypass on`. Hard stops are logged and allowed
/// without asking.
pub fn bypassed() -> bool {
    bypassed_with(|k| std::env::var(k).ok(), bypass_file().exists())
}

pub fn bypassed_with(env: impl Fn(&str) -> Option<String>, file_exists: bool) -> bool {
    if let Some(v) = env("WALDO_BYPASS") {
        let v = v.trim().to_lowercase();
        if matches!(v.as_str(), "1" | "on" | "true" | "yes") {
            return true;
        }
        if matches!(v.as_str(), "0" | "off" | "false" | "no") {
            return false;
        }
    }
    file_exists
}

pub fn bypass_reason() -> String {
    if let Some(v) = std::env::var("WALDO_BYPASS").ok().filter(|v| !v.trim().is_empty()) {
        let low = v.trim().to_lowercase();
        if matches!(low.as_str(), "1" | "on" | "true" | "yes") {
            return "WALDO_BYPASS".into();
        }
    }
    fs::read_to_string(bypass_file()).unwrap_or_default().trim().to_string()
}

/// Turns bypass permissions mode on or off across sessions. Returns true if
/// the switch changed.
pub fn set_bypass(on: bool, reason: &str) -> bool {
    let was = bypass_file().exists();
    if on {
        throw(&bypass_file(), reason);
        if !was {
            audit(json!({ "event": "bypass", "state": "on", "reason": reason }));
        }
        !was
    } else {
        let _ = fs::remove_file(bypass_file());
        if was {
            audit(json!({ "event": "bypass", "state": "off", "reason": reason }));
        }
        was
    }
}

/// A pointer stop zone, switched on or off across sessions. Both start off,
/// because a hand on its way to the Apple menu or a scroll bar would end a
/// task by accident. Esc, Pause, and Stop need no switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// The top-left hot corner of the main display.
    Corner,
    /// The outer right edge of the displays.
    Edge,
}

impl Zone {
    pub fn parse(word: &str) -> Option<Zone> {
        match word.trim().to_lowercase().as_str() {
            "corner" | "hot-corner" | "hotcorner" | "top-left" | "topleft" => Some(Zone::Corner),
            "edge" | "right-edge" | "rightedge" | "right" => Some(Zone::Edge),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Zone::Corner => "corner",
            Zone::Edge => "edge",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Zone::Corner => "Top-left corner stop",
            Zone::Edge => "Right edge stop",
        }
    }

    /// The switch: a file that turns the zone on. With no file, it is off.
    fn switch(self) -> PathBuf {
        match self {
            Zone::Corner => dir().join("CORNER_ON"),
            Zone::Edge => dir().join("EDGE_ON"),
        }
    }
}

/// True when pushing the pointer into this zone stops Waldo.
pub fn zone_on(zone: Zone) -> bool {
    zone.switch().exists()
}

/// Turns a stop zone on or off across sessions. Returns true if it changed.
pub fn set_zone(zone: Zone, on: bool, reason: &str) -> bool {
    let was = zone_on(zone);
    if on {
        throw(&zone.switch(), reason);
    } else {
        let _ = fs::remove_file(zone.switch());
    }
    if was != on {
        audit(json!({
            "event": "stop-zone",
            "zone": zone.id(),
            "state": if on { "on" } else { "off" },
            "reason": reason
        }));
    }
    was != on
}

/// True for a key press that puts a character in: a letter, a space, a symbol.
fn is_character(chord: &str) -> bool {
    crate::rules::chord_name(chord).is_some_and(|c| crate::rules::enters_text(&c) && !c.contains("cmd+") && !c.contains("ctrl+"))
}

/// A list of keys with the characters left out, for a person or a file:
/// `["cmd+a", "s", "e", "tab"]` is `["cmd+a", "2 characters", "tab"]`. A
/// password can be typed one key at a time.
pub fn quiet_keys(keys: &Value) -> Value {
    let one = |v: &Value| v.as_str().is_some_and(is_character);
    let Some(list) = keys.as_array() else {
        return if one(keys) { json!("1 character") } else { keys.clone() };
    };
    let mut out: Vec<Value> = Vec::new();
    let mut run = 0;
    for k in list.iter().chain([&Value::Null]) {
        if one(k) {
            run += 1;
            continue;
        }
        if run > 0 {
            out.push(json!(if run == 1 { "1 character".to_string() } else { format!("{run} characters") }));
            run = 0;
        }
        if !k.is_null() {
            out.push(k.clone());
        }
    }
    json!(out)
}

/// A tool's arguments as the log keeps them. Any typed text may be a password,
/// and Waldo cannot always tell, so none is kept: only how long it was. This
/// holds at any depth, so the steps of a `run` are covered too.
pub fn for_the_log(args: &Value) -> Value {
    match args {
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| {
                let v = match (k.as_str(), v) {
                    ("text", Value::String(t)) => json!({ "chars": t.chars().count() }),
                    ("keys", _) => quiet_keys(v),
                    _ => for_the_log(v),
                };
                (k.clone(), v)
            })
            .collect(),
        Value::Array(items) => items.iter().map(for_the_log).collect(),
        other => other.clone(),
    }
}

pub fn audit_path() -> PathBuf {
    dir().join("audit.jsonl")
}

/// Writes a whole file that only this user can read.
pub fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut f = fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(path)?;
    // The mode counts only for a new file.
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(body)
}

/// Appends one line to the audit log. Never fails the caller.
pub fn audit(mut entry: Value) {
    if let Some(map) = entry.as_object_mut() {
        map.insert("ts".into(), json!(now()));
        map.insert("pid".into(), json!(std::process::id()));
    }
    let opened =
        fs::OpenOptions::new().create(true).append(true).mode(0o600).open(audit_path());
    if let Ok(mut f) = opened {
        let _ = writeln!(f, "{entry}");
    }
}

pub fn unix_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// UTC time as `2026-10-12T05:52:24Z`.
pub fn now() -> String {
    format_utc(unix_seconds())
}

pub fn format_utc(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil date from a day count, after Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

#[cfg(test)]
pub(crate) static TEST_HOME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_resume_bypass_and_zones_work() {
        let _turn = TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-core-state-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        resume();
        assert!(!stopped());
        stop("a test");
        assert!(stopped());
        assert!(resume());
        assert!(!stopped());
        assert!(!bypassed());
        assert!(set_bypass(true, "a test"));
        assert!(bypassed());
        assert!(!bypassed_with(|_| Some("off".into()), true));
        assert!(bypassed_with(|_| Some("1".into()), false));
        assert!(set_bypass(false, "a test"));
        assert!(!bypassed());
        for (zone, other, file) in [(Zone::Corner, Zone::Edge, "CORNER_ON"), (Zone::Edge, Zone::Corner, "EDGE_ON")] {
            assert!(!zone_on(zone), "{zone:?} starts off");
            assert!(!set_zone(zone, false, "a test"));
            assert!(set_zone(zone, true, "a test"));
            assert!(home.join(file).is_file());
            assert!(zone_on(zone) && !zone_on(other), "{zone:?} goes on alone");
            assert!(set_zone(zone, false, "a test"));
            assert!(!zone_on(zone));
        }
        assert_eq!(Zone::parse("top-left"), Some(Zone::Corner));
        assert_eq!(Zone::parse("right-edge"), Some(Zone::Edge));
        assert_eq!(Zone::parse("bottom"), None);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn no_typed_text_reaches_the_log_at_any_depth() {
        let secret = "hunter2-secret";
        let spelled: Vec<String> = "hunter2".chars().map(|c| c.to_string()).collect();
        let args = json!({
            "text": secret,
            "keys": "h",
            "steps": [
                { "tool": "type", "args": { "label": "Password", "text": secret, "enter": true } },
                { "tool": "key", "args": { "keys": spelled } },
                { "tool": "key", "args": { "keys": ["cmd+a", "shift+h", "u", "tab", "space", "cmd+v"] } },
                { "deeper": [{ "text": secret }] },
            ],
        });
        let kept = for_the_log(&args);
        assert!(!kept.to_string().contains("hunter"), "{kept}");
        assert_eq!(kept["text"], json!({ "chars": 14 }));
        assert_eq!(kept["steps"][0]["args"]["label"], "Password", "the rest of the call is kept");
        assert_eq!(kept["steps"][1]["args"]["keys"], json!(["7 characters"]));
        assert_eq!(kept["steps"][2]["args"]["keys"], json!(["cmd+a", "2 characters", "tab", "1 character", "cmd+v"]));
        assert_eq!(kept["keys"], "1 character");
    }

    #[test]
    fn utc_format_matches_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_791_784_344), "2026-10-12T05:52:24Z");
    }
}
