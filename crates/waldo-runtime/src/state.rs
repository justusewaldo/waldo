//! The runtime's state, on top of `waldo_core::state`: pause and play, and the
//! person's steering notes on their way to the AI.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub use waldo_core::state::{
    alive, bypassed, bypassed_with, dir, format_utc, make_private_dir, quiet_keys, run_dir, set_bypass, set_switch, set_zone, stopped, sweep,
    throw, unix_seconds, write_private, zone_on, Zone,
};

fn stop_file() -> PathBuf {
    dir().join("STOP")
}

fn pause_file() -> PathBuf {
    dir().join("PAUSE")
}

/// Stops Waldo. A stop ends the task, so it also ends any pause: there is
/// nothing left to wait for. The stop is in place before the pause goes.
pub fn stop() {
    waldo_core::state::stop();
    let _ = fs::remove_file(pause_file());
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
pub fn pause() -> bool {
    if stopped() {
        return false;
    }
    throw(&pause_file());
    true
}

/// Play: clears the pause and the stop switch both. True if either was set. A
/// new task typed into Waldo's box plays too: asking him for a task is asking
/// him to work.
pub fn play() -> bool {
    let was = stopped() || paused();
    let _ = fs::remove_file(stop_file());
    let _ = fs::remove_file(pause_file());
    was
}

// ---- steering: notes the person types while Waldo works -------------------

/// The process that leads this session: `waldo do`, which names itself to the
/// servers under it in `WALDO_OWNER`, or an MCP server that another app started.
fn leader() -> i32 {
    std::env::var("WALDO_OWNER").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(std::process::id() as i32)
}

/// Notes wait here for a moment, from the box or the terminal to the AI. The
/// file has the session's process in its name, so it goes with the session.
fn steer_file(session: i32) -> PathBuf {
    run_dir().join(format!("steer-{session}"))
}

/// Queues a steering note for the session that `leads` it. The next tool result
/// the AI reads carries it. Returns false for an empty note.
pub fn push_steer(text: &str, leads: i32) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let queued = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(steer_file(leads));
    queued.and_then(|mut f| writeln!(f, "{}", json!({ "text": text }))).is_ok()
}

/// True when this MCP server runs under `waldo do`, which hands steering to
/// the agent as a real user turn. Then the tool results leave it alone.
pub fn steer_by_owner() -> bool {
    std::env::var("WALDO_STEER").is_ok_and(|v| v.trim() == "owner")
}

/// True while a steering note waits for the AI.
pub fn steer_waiting() -> bool {
    fs::metadata(steer_file(leader())).map(|m| m.len() > 0).unwrap_or(false)
}

/// The notes this process has taken for the AI, for the history.
static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Takes every queued steering note, oldest first, and empties the queue.
/// The queue moves aside in one rename, so a note typed at the same moment
/// lands in a fresh queue and is never lost or read twice.
pub fn take_steers() -> Vec<String> {
    let taking = run_dir().join(format!("steer-{}.taking", std::process::id()));
    if fs::rename(steer_file(leader()), &taking).is_err() {
        return Vec::new();
    }
    let text = fs::read_to_string(&taking).unwrap_or_default();
    let _ = fs::remove_file(&taking);
    let notes = parse_steers(&text);
    HEARD.lock().unwrap_or_else(|e| e.into_inner()).extend(notes.iter().cloned());
    notes
}

/// The notes taken in this run so far.
pub fn steers_so_far() -> Vec<String> {
    HEARD.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The same, and the next run starts with none.
pub fn steers_heard() -> Vec<String> {
    std::mem::take(&mut *HEARD.lock().unwrap_or_else(|e| e.into_inner()))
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

/// The secret mark on every steering note. Waldo's instructions name it, so a
/// note that carries it came from the person through Waldo, and text on screen
/// cannot fake one. It is made new for each session and lives in memory only:
/// `waldo do` hands it to the servers under it in `WALDO_MARK`.
pub fn steer_token() -> String {
    static MARK: OnceLock<String> = OnceLock::new();
    let given = || std::env::var("WALDO_MARK").ok().filter(|m| m.len() >= 16);
    MARK.get_or_init(|| given().unwrap_or_else(new_mark)).clone()
}

fn new_mark() -> String {
    let mut bytes = [0u8; 12];
    let random = fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if random.is_err() {
        let seed = (unix_seconds() << 20) ^ u64::from(std::process::id());
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (seed.rotate_left(i as u32 * 5) & 0xff) as u8;
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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

    static HOME: &Mutex<()> = &TEST_HOME;

    #[test]
    fn play_clears_a_pause_and_a_stop() {
        let _turn = HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-runtime-state-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        play();
        assert!(!paused() && !stopped());
        assert_eq!(paused_for(), None);
        pause();
        assert!(paused() && !stopped());
        assert!(paused_for().is_some_and(|t| t < PAUSE_LIMIT));
        assert_eq!(fs::read(home.join("PAUSE")).unwrap(), b"", "a switch is an empty file");
        assert!(play());
        assert!(!paused());
        assert!(pause());
        stop();
        assert!(stopped() && !paused(), "a stop ends the pause it found");
        assert!(!pause(), "a stopped Waldo is not paused on top");
        assert!(stopped() && !paused());
        assert!(play());
        assert!(!paused() && !stopped());
        assert!(!play(), "nothing to clear the second time");
        assert!(!bypassed());
        assert!(set_bypass(true));
        assert!(bypassed());
        assert!(!set_bypass(true), "already on");
        assert!(!bypassed_with(|_| Some("off".into()), true), "env off overrides the file");
        assert!(bypassed_with(|_| Some("1".into()), false), "env on overrides the file");
        assert!(set_bypass(false));
        assert!(!bypassed());
        assert!(!set_bypass(false), "already off");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn stop_zones_and_steering_round_trip() {
        let _turn = HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-runtime-zones-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        assert!(!zone_on(Zone::Corner) && !zone_on(Zone::Edge), "both start off");
        assert!(!set_zone(Zone::Corner, false), "already off");
        assert!(set_zone(Zone::Corner, true));
        assert!(zone_on(Zone::Corner) && !zone_on(Zone::Edge), "the corner goes on alone");
        assert!(set_zone(Zone::Corner, false));
        assert!(!zone_on(Zone::Corner));
        assert_eq!(Zone::parse("Top-Left"), Some(Zone::Corner));
        assert_eq!(Zone::parse("right-edge"), Some(Zone::Edge));
        assert_eq!(Zone::parse("bottom"), None);

        let me = leader();
        let _ = (take_steers(), steers_heard());
        assert!(!push_steer("   ", me));
        assert!(!steer_waiting());
        assert!(push_steer("use the blue folder", me));
        assert!(push_steer("skip the cover page", me));
        assert!(steer_waiting());
        let both = vec!["use the blue folder".to_string(), "skip the cover page".to_string()];
        assert_eq!(take_steers(), both);
        assert!(take_steers().is_empty(), "a note is read once");
        assert!(!steer_waiting());
        assert_eq!(steers_heard(), both, "the history hears of them once");
        assert!(steers_heard().is_empty());
        assert_eq!(fs::read_dir(run_dir()).unwrap().count(), 0, "and no file has them");
        assert_eq!(parse_steers("plain line\n\n{\"text\":\" json \"}\n"), vec!["plain line".to_string(), "json".to_string()]);
        let msg = steer_message(&["a".into(), "b".into()]);
        assert!(msg.contains("STEERING FROM THE USER") && msg.ends_with("- a\n- b") && msg.contains(&steer_mark()));
        assert_eq!((steer_token().len(), steer_token()), (24, steer_token()), "one mark for the whole session");
        assert_ne!(new_mark(), new_mark(), "and another for the next");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn utc_format_matches_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_791_784_344), "2026-10-12T05:52:24Z");
    }
}
