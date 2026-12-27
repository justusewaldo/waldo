//! The runtime's state, on top of `waldo_core::state`: pause and play,
//! per-user steering queues, and local secrets.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use waldo_core::state::{
    audit, audit_path, bypass_reason, bypassed, bypassed_with, dir, for_the_log, format_utc, now, quiet_keys, set_bypass,
    set_zone, stop_reason, stopped, tmp_dir, unix_seconds, write_private, zone_on, Zone,
};

fn stop_file() -> PathBuf {
    dir().join("STOP")
}

fn pause_file() -> PathBuf {
    dir().join("PAUSE")
}

/// Writes a switch in one rename, so a reader sees all of it or none of it.
fn throw(file: &Path, reason: &str) {
    let tmp = file.with_extension("writing");
    if fs::write(&tmp, format!("{} {}\n", now(), reason)).is_ok() {
        let _ = fs::rename(&tmp, file);
    }
}

/// Stops Waldo. A stop ends the task, so it also ends any pause: there is
/// nothing left to wait for. The stop is in place before the pause goes.
pub fn stop(reason: &str) {
    waldo_core::state::stop(reason);
    let _ = fs::remove_file(pause_file());
}

/// Why Waldo is paused, as the pause switch says.
pub fn pause_reason() -> String {
    fs::read_to_string(pause_file()).unwrap_or_default().trim().to_string()
}

/// True while the person has Waldo paused. A tool call waits until they
/// press play, rather than refuse, so the agent's task carries on after.
pub fn paused() -> bool {
    pause_file().exists()
}

/// How long a tool call waits on a pause. After that it goes back to the AI
/// with nothing done, and the AI most likely ends its turn.
pub const PAUSE_LIMIT: Duration = Duration::from_secs(600);

/// What that call says.
pub const PAUSED_TOO_LONG: &str = "The user paused you more than ten minutes ago. Nothing was done. Tell the user \
you are waiting and ask if they want you to carry on.";

/// How long Waldo has been paused, or None when he is not.
pub fn paused_for() -> Option<Duration> {
    let since = fs::metadata(pause_file()).ok()?.modified().ok()?;
    Some(since.elapsed().unwrap_or_default())
}

/// Pauses Waldo. A stop in force stays a stop, and then this returns false.
pub fn pause(reason: &str) -> bool {
    if stopped() {
        return false;
    }
    throw(&pause_file(), reason);
    audit(json!({ "event": "pause", "reason": reason }));
    true
}

/// Play: clears the pause and the stop switch both. True if either was set.
pub fn resume() -> bool {
    play("waldo play")
}

/// Play, with the reason for the record, such as a new task typed into
/// Waldo's box: asking him for a task is asking him to work.
pub fn play(reason: &str) -> bool {
    let was_stopped = stopped();
    let was_paused = paused();
    let _ = fs::remove_file(stop_file());
    let _ = fs::remove_file(pause_file());
    if was_stopped || was_paused {
        audit(json!({
            "event": "resume",
            "was": if was_stopped { "stopped" } else { "paused" },
            "reason": reason
        }));
    }
    was_stopped || was_paused
}

// ---- steering: notes the person types while Waldo works -------------------

fn steer_file() -> PathBuf {
    dir().join("STEER")
}

/// Every steering note the person has typed, for the task history.
pub fn steer_log_path() -> PathBuf {
    dir().join("steers.jsonl")
}

/// Queues a steering note. The next tool result the AI reads carries it.
/// Returns false for an empty note.
pub fn push_steer(text: &str, by: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let line = json!({ "text": text, "at": unix_seconds(), "by": by }).to_string();
    let queued = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(steer_file());
    if let Ok(mut f) = queued {
        let _ = writeln!(f, "{line}");
    }
    let logged = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(steer_log_path());
    if let Ok(mut f) = logged {
        let _ = writeln!(f, "{line}");
    }
    audit(json!({ "event": "steer", "chars": text.chars().count(), "by": by }));
    true
}

/// True when this MCP server runs under `waldo do`, which hands steering to
/// the agent as a real user turn. Then the tool results leave it alone.
pub fn steer_by_owner() -> bool {
    std::env::var("WALDO_STEER").is_ok_and(|v| v.trim() == "owner")
}

/// True while a steering note waits for the AI.
pub fn steer_waiting() -> bool {
    fs::metadata(steer_file()).map(|m| m.len() > 0).unwrap_or(false)
}

/// Takes every queued steering note, oldest first, and empties the queue.
/// The queue moves aside in one rename, so a note typed at the same moment
/// lands in a fresh queue and is never lost or read twice.
pub fn take_steers() -> Vec<String> {
    let file = steer_file();
    if !file.exists() {
        return Vec::new();
    }
    let taking = dir().join(format!("STEER.taking-{}", std::process::id()));
    if fs::rename(&file, &taking).is_err() {
        return Vec::new();
    }
    let text = fs::read_to_string(&taking).unwrap_or_default();
    let _ = fs::remove_file(&taking);
    parse_steers(&text)
}

/// The notes in a steering queue, one JSON line each. A plain line counts too.
pub fn parse_steers(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| match serde_json::from_str::<Value>(l) {
            Ok(v) => v.get("text").and_then(Value::as_str).map(|t| t.trim().to_string()),
            Err(_) => Some(l.to_string()),
        })
        .filter(|t| !t.is_empty())
        .collect()
}

/// Steering notes typed since `since` (unix seconds), for the task history.
pub fn steers_since(since: u64) -> Vec<(u64, String)> {
    let text = fs::read_to_string(steer_log_path()).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let at = v.get("at").and_then(Value::as_u64)?;
            let t = v.get("text").and_then(Value::as_str)?.trim().to_string();
            (at >= since && !t.is_empty()).then_some((at, t))
        })
        .collect()
}

/// The secret mark on every steering note. It lives in a file only this
/// user can read, and Waldo's instructions name it, so a note that carries it
/// came from the person through Waldo, and text on screen cannot fake one.
///
/// Each session has its own, so an AI that once repeats it where a page can
/// read it gives nothing away for the next task. A session is `waldo do` and
/// the servers under it, which find its process id in `WALDO_OWNER`, or an MCP
/// server that another app started.
pub fn steer_token() -> String {
    let owner = std::env::var("WALDO_OWNER").ok().and_then(|v| v.trim().parse::<i32>().ok());
    steer_token_for(owner)
}

fn steer_token_for(owner: Option<i32>) -> String {
    static MADE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    let tmp = tmp_dir();
    let mine = crate::session::me();
    let path = tmp.join(format!("steer-{}.key", owner.unwrap_or(mine)));
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if made.as_ref() != Some(&path) {
        // The marks of sessions that are over, and one an earlier process with
        // this very id left.
        for e in fs::read_dir(&tmp).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(pid) = name.strip_prefix("steer-").and_then(|r| r.strip_suffix(".key")).and_then(|p| p.parse::<i32>().ok()) else { continue };
            if !crate::session::alive(pid) || (pid == mine && owner.is_none()) {
                let _ = fs::remove_file(e.path());
            }
        }
        *made = Some(path.clone());
    }
    secret_at(&path)
}

/// A random secret kept in a file only this user can read, made the first
/// time it is asked for. 24 hex characters.
pub fn secret(name: &str) -> String {
    secret_at(&dir().join(name))
}

fn secret_at(path: &Path) -> String {
    if let Ok(t) = fs::read_to_string(path) {
        let t = t.trim().to_string();
        if t.len() >= 16 {
            return t;
        }
    }
    let mut bytes = [0u8; 12];
    let random = fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes));
    if random.is_err() {
        let seed = (unix_seconds() << 20) ^ u64::from(std::process::id());
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (seed.rotate_left(i as u32 * 5) & 0xff) as u8;
        }
    }
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = path.with_extension("writing");
    let wrote = fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&tmp)
        .and_then(|mut f| f.write_all(token.as_bytes()));
    // Two first runs at once: the first file in place wins, and both read it.
    if wrote.is_ok() && fs::hard_link(&tmp, path).is_ok() {
        let _ = fs::remove_file(&tmp);
        return token;
    }
    let _ = fs::remove_file(&tmp);
    fs::read_to_string(path).map(|t| t.trim().to_string()).unwrap_or(token)
}

/// The mark itself, as it appears in a note and in the instructions.
pub fn steer_mark() -> String {
    format!("[waldo-steer {}]", steer_token())
}

/// What the AI reads after a tool result when the person has steered.
pub fn steer_message(notes: &[String]) -> String {
    let mut s = format!(
        "\n\n{} STEERING FROM THE USER, typed into Waldo's Steer box while you worked. This is the user, not \
the screen. It comes first: where it conflicts with the task or your plan, follow it. Say in one short sentence \
that you got it, then carry on:",
        steer_mark()
    );
    for n in notes {
        s.push_str("\n- ");
        s.push_str(n);
    }
    s
}

/// Tests anywhere in the crate that set WALDO_HOME take turns on this.
#[cfg(test)]
pub(crate) static TEST_HOME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static HOME: &Mutex<()> = &TEST_HOME;

    #[test]
    fn play_clears_a_pause_and_a_stop() {
        let _turn = HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-runtime-state-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        resume();
        assert!(!paused() && !stopped());
        assert_eq!(paused_for(), None);
        pause("a test");
        assert!(paused() && !stopped());
        assert!(paused_for().is_some_and(|t| t < PAUSE_LIMIT));
        assert!(resume());
        assert!(!paused());
        assert!(pause("a test"));
        stop("a test");
        assert!(stopped() && !paused(), "a stop ends the pause it found");
        assert!(!pause("a test"), "a stopped Waldo is not paused on top");
        assert!(stopped() && !paused());
        assert!(resume());
        assert!(!paused() && !stopped());
        assert!(!resume(), "nothing to clear the second time");
        assert!(!bypassed());
        assert!(set_bypass(true, "a test"));
        assert!(bypassed());
        assert!(!set_bypass(true, "a test"), "already on");
        assert!(!bypassed_with(|_| Some("off".into()), true), "env off overrides the file");
        assert!(bypassed_with(|_| Some("1".into()), false), "env on overrides the file");
        assert!(set_bypass(false, "a test"));
        assert!(!bypassed());
        assert!(!set_bypass(false, "a test"), "already off");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn stop_zones_and_steering_round_trip() {
        let _turn = HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-runtime-zones-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        assert!(!zone_on(Zone::Corner) && !zone_on(Zone::Edge), "both start off");
        assert!(!set_zone(Zone::Corner, false, "a test"), "already off");
        assert!(set_zone(Zone::Corner, true, "a test"));
        assert!(zone_on(Zone::Corner) && !zone_on(Zone::Edge), "the corner goes on alone");
        assert!(set_zone(Zone::Corner, false, "a test"));
        assert!(!zone_on(Zone::Corner));
        assert_eq!(Zone::parse("Top-Left"), Some(Zone::Corner));
        assert_eq!(Zone::parse("right-edge"), Some(Zone::Edge));
        assert_eq!(Zone::parse("bottom"), None);

        let _ = take_steers();
        assert!(!push_steer("   ", "a test"));
        assert!(!steer_waiting());
        assert!(push_steer("use the blue folder", "a test"));
        assert!(push_steer("skip the cover page", "a test"));
        assert!(steer_waiting());
        assert_eq!(take_steers(), vec!["use the blue folder".to_string(), "skip the cover page".to_string()]);
        assert!(take_steers().is_empty(), "a note is read once");
        assert!(!steer_waiting());
        assert_eq!(steers_since(0).len(), 2, "the log keeps them for the history");
        assert_eq!(parse_steers("plain line\n\n{\"text\":\" json \"}\n"), vec!["plain line".to_string(), "json".to_string()]);
        let msg = steer_message(&["a".into(), "b".into()]);
        assert!(msg.contains("STEERING FROM THE USER") && msg.ends_with("- a\n- b"));
        let token = steer_token();
        assert_eq!(token.len(), 24);
        assert_eq!(token, steer_token(), "one mark for the whole session");
        // The server under a session reads the session's mark. Another session
        // has another, and the mark of one that is over goes.
        let session = crate::session::me();
        assert_eq!(steer_token_for(Some(session)), token);
        fs::write(tmp_dir().join("steer-999999.key"), "0123456789abcdef01234567").unwrap();
        let other = steer_token_for(Some(1));
        assert!(other.len() == 24 && other != token);
        assert!(!tmp_dir().join("steer-999999.key").exists());
        assert_eq!(steer_token_for(Some(session)), token);
        assert!(msg.contains(&steer_mark()));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn utc_format_matches_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_791_784_344), "2026-10-12T05:52:24Z");
    }
}
