//! Files that outlive one process: the switches. A switch is an empty file. It
//! says that it is on, and not when, why, or by whom.
//!
//! Everything lives in `~/Library/Application Support/Waldo`. Set
//! `WALDO_HOME` to move it, which the tests do. Files a task needs while it
//! runs are in `run`, inside it. See [`run_dir`].

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}
const EPERM: i32 = 1;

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
    make_private_dir(&base);
    base
}

/// Makes a folder that only this user can open, if it is not there.
pub fn make_private_dir(d: &Path) {
    if !d.exists() {
        let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(d);
    }
}

/// Where the files of a running task go: sockets, a screenshot on its way, and
/// what the overlay reads. Each name has the process that made it, as in
/// `shot-4242-0-out.jpg`. That process removes its files. [`sweep`] removes what
/// a crash left.
pub fn run_dir() -> PathBuf {
    let d = dir().join("run");
    make_private_dir(&d);
    d
}

/// True while a process with this id exists.
pub fn alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let there = unsafe { kill(pid, 0) } == 0;
    there || std::io::Error::last_os_error().raw_os_error() == Some(EPERM)
}

/// The process a file in the run folder belongs to, from its name.
fn owner_of(name: &str) -> Option<i32> {
    name.split_once('-')?.1.split(['-', '.']).next()?.parse().ok()
}

/// Removes the files of processes that are gone. Every start of Waldo runs it.
pub fn sweep() {
    for e in fs::read_dir(run_dir()).into_iter().flatten().flatten() {
        if owner_of(&e.file_name().to_string_lossy()).is_some_and(|pid| !alive(pid)) {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn stop_file() -> PathBuf {
    dir().join("STOP")
}

/// True when the person has hit the stop switch. Every tool checks this
/// before it does anything.
pub fn stopped() -> bool {
    stop_file().exists()
}

/// Turns a switch on: an empty file. One from an older version is left as it is.
pub fn throw(file: &Path) {
    let _ = fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(file);
}

pub fn stop() {
    throw(&stop_file());
}

pub fn resume() -> bool {
    let was = stopped();
    let _ = fs::remove_file(stop_file());
    was
}

fn bypass_file() -> PathBuf {
    dir().join("BYPASS")
}

/// True when bypass permissions mode is on, from `WALDO_BYPASS` in the
/// environment or from `waldo bypass on`. Hard stops are allowed without asking.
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

/// Turns bypass permissions mode on or off across sessions. Returns true if
/// the switch changed.
pub fn set_bypass(on: bool) -> bool {
    set_switch(&bypass_file(), on)
}

/// Puts a switch where it should be. Returns true if it changed.
pub fn set_switch(file: &Path, on: bool) -> bool {
    let was = file.exists();
    if on {
        throw(file);
    } else {
        let _ = fs::remove_file(file);
    }
    was != on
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
pub fn set_zone(zone: Zone, on: bool) -> bool {
    set_switch(&zone.switch(), on)
}

/// True for a key press that puts a character in: a letter, a space, a symbol.
fn is_character(chord: &str) -> bool {
    crate::rules::chord_name(chord).is_some_and(|c| crate::rules::enters_text(&c) && !c.contains("cmd+") && !c.contains("ctrl+"))
}

/// A list of keys with the characters left out, for the trail on screen:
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

/// Writes a whole file that only this user can read.
pub fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut f = fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(path)?;
    // The mode counts only for a new file.
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(body)
}

pub fn unix_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// UTC time as `2026-10-12T05:52:24Z`.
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
        stop();
        assert!(stopped());
        assert!(resume());
        assert!(!stopped());
        assert!(!bypassed());
        assert!(set_bypass(true));
        assert!(bypassed());
        assert!(!bypassed_with(|_| Some("off".into()), true));
        assert!(bypassed_with(|_| Some("1".into()), false));
        assert!(set_bypass(false));
        assert!(!bypassed());
        for (zone, other, file) in [(Zone::Corner, Zone::Edge, "CORNER_ON"), (Zone::Edge, Zone::Corner, "EDGE_ON")] {
            assert!(!zone_on(zone), "{zone:?} starts off");
            assert!(!set_zone(zone, false));
            assert!(set_zone(zone, true));
            assert!(home.join(file).is_file());
            assert!(zone_on(zone) && !zone_on(other), "{zone:?} goes on alone");
            assert!(set_zone(zone, false));
            assert!(!zone_on(zone));
        }
        assert_eq!(Zone::parse("top-left"), Some(Zone::Corner));
        assert_eq!(Zone::parse("right-edge"), Some(Zone::Edge));
        assert_eq!(Zone::parse("bottom"), None);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_switch_is_an_empty_file() {
        let _turn = TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-core-switch-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        stop();
        set_bypass(true);
        set_zone(Zone::Corner, true);
        for name in ["STOP", "BYPASS", "CORNER_ON"] {
            assert_eq!(fs::read(home.join(name)).unwrap(), b"", "{name} says nothing but that it is on");
        }
        assert_eq!(fs::read_dir(&home).unwrap().count(), 3, "and nothing else is written");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn what_a_crash_left_goes_at_the_next_start() {
        let _turn = TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-core-sweep-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        let mine = format!("shot-{}-0-out.jpg", std::process::id());
        for name in ["shot-999999-0-raw.jpg", "say-999999.json", "ov-999999.sock", "task-999999.writing", &mine] {
            fs::write(run_dir().join(name), "x").unwrap();
        }
        sweep();
        let left: Vec<String> = fs::read_dir(run_dir()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left, [mine], "only what a live process still needs");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn keys_pressed_one_at_a_time_are_counted_not_named() {
        let quiet = |v: Value| quiet_keys(&v);
        assert_eq!(quiet(json!(["h", "u", "n", "t", "e", "r", "2"])), json!(["7 characters"]));
        assert_eq!(quiet(json!(["cmd+a", "shift+h", "u", "tab", "space", "cmd+v"])), json!(["cmd+a", "2 characters", "tab", "1 character", "cmd+v"]));
        assert_eq!(quiet(json!("h")), "1 character");
    }

    #[test]
    fn utc_format_matches_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_791_784_344), "2026-10-12T05:52:24Z");
    }
}
