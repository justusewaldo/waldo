//! Waldo at work, on screen. While an agent acts, a helper app draws Waldo
//! over every display (the glove on his hose arm, as on the website) and
//! holds the person's mouse and keyboard, so a stray click or key cannot
//! land in the middle of an act. Esc pauses Waldo and hands everything back. A real click on
//! Stop, or a stop zone that is on, stops him.
//!
//! The helper is a small Swift app built from the source inside this binary,
//! like the gate panel, into a folder named for that source. A new Waldo
//! builds its own helper in the background the first time it runs.
//!
//! A session starts when the model first looks: Waldo shows up and holds
//! nothing. From his first act on, he holds the mouse and keyboard. While he
//! shows, the helper takes Waldo's screenshots itself and leaves its own
//! windows out, so the model never sees the overlay, while the person's own
//! screenshots and recordings do.
//!
//! Only the MCP server turns the overlay on. One-off `waldo call` commands
//! run without it.
//!
//! `WALDO_OVERLAY=off` turns it off. `WALDO_OVERLAY=private` keeps it out of
//! every screenshot and recording, the person's too. `WALDO_LOCK=off` shows
//! Waldo but leaves the mouse and keyboard free. `WALDO_IDLE` is how many
//! seconds without a tool call end the session on screen (default 15, 3 to 120).

use crate::geom::Rect;
use crate::state;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The helper's source (Swift on macOS, GTK3 + WebKit2 Python on Linux).
#[cfg(target_os = "macos")]
pub const SOURCE: &str = include_str!("../swift/overlay.swift");
#[cfg(target_os = "linux")]
pub const SOURCE: &str = include_str!("../linux/overlay.py");

/// The page the helper shows on every display.
pub const PAGE: &str = include_str!("../swift/overlay.html");

/// The helper's file name, and the name its windows carry.
pub const NAME: &str = "waldo-overlay";

/// How long an act waits for the hand to get there before it goes ahead.
#[cfg(target_os = "macos")]
const LANDING: Duration = Duration::from_millis(900);
#[cfg(target_os = "linux")]
const LANDING: Duration = Duration::from_millis(1200);

/// How long the first act waits for the pages to load.
const STARTUP: Duration = Duration::from_millis(2500);

/// What kind of act the hand shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Press,
    Type,
    Key,
    Scroll,
    Drag,
    App,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Press => "press",
            Kind::Type => "type",
            Kind::Key => "key",
            Kind::Scroll => "scroll",
            Kind::Drag => "drag",
            Kind::App => "app",
        }
    }
}

/// One act, as the overlay shows it. Points are global screen points.
#[derive(Clone, Debug, PartialEq)]
pub struct Aim {
    kind: Kind,
    text: String,
    at: Option<(f64, f64)>,
    size: Option<(f64, f64)>,
    to: Option<(f64, f64)>,
    ms: Option<u64>,
    dy: Option<i32>,
}

impl Aim {
    pub fn new(kind: Kind, text: impl Into<String>) -> Aim {
        Aim { kind, text: text.into(), at: None, size: None, to: None, ms: None, dy: None }
    }

    /// The point the hand goes to.
    pub fn at(mut self, x: f64, y: f64) -> Aim {
        self.at = Some((x, y));
        self
    }

    /// Where this aim points in global screen coordinates, if any.
    pub fn point(&self) -> Option<(f64, f64)> {
        self.at
    }

    /// The thing the hand goes to: its centre, with a ring around it when it
    /// is the size of a control.
    pub fn on(mut self, frame: Option<Rect>) -> Aim {
        if let Some(f) = frame {
            let (x, y) = f.center();
            self.at = Some((x, y));
            if f.w > 0.0 && f.h > 0.0 && f.w <= 900.0 && f.h <= 300.0 {
                self.size = Some((f.w, f.h));
            }
        }
        self
    }

    /// Where a drag ends.
    pub fn to(mut self, x: f64, y: f64) -> Aim {
        self.to = Some((x, y));
        self
    }

    /// How long the act takes, such as typing a long text.
    pub fn ms(mut self, ms: u64) -> Aim {
        self.ms = Some(ms);
        self
    }

    /// Which way a scroll goes.
    pub fn dy(mut self, dy: i32) -> Aim {
        self.dy = Some(dy);
        self
    }

    fn message(&self, seq: u64) -> Value {
        let mut m = json!({ "t": "act", "seq": seq, "kind": self.kind.name(), "text": self.text });
        if let Some((x, y)) = self.at {
            m["x"] = json!(x);
            m["y"] = json!(y);
        }
        if let Some((w, h)) = self.size {
            m["w"] = json!(w);
            m["h"] = json!(h);
        }
        if let Some((x, y)) = self.to {
            m["x2"] = json!(x);
            m["y2"] = json!(y);
        }
        if let Some(ms) = self.ms {
            m["ms"] = json!(ms);
        }
        if let Some(dy) = self.dy {
            m["dy"] = json!(dy);
        }
        m
    }
}

/// What the environment asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Show Waldo on screen while he acts.
    pub show: bool,
    /// Hold the person's mouse and keyboard while he acts.
    pub hold: bool,
    /// Keep the overlay out of every capture, the person's own too.
    pub private: bool,
    /// Seconds without a tool call before the session on screen ends.
    pub idle: u64,
}

pub fn settings() -> Settings {
    settings_from(|k| std::env::var(k).ok())
}

fn settings_from(get: impl Fn(&str) -> Option<String>) -> Settings {
    let off = |k: &str| {
        get(k).is_some_and(|v| matches!(v.trim().to_lowercase().as_str(), "0" | "off" | "false" | "no"))
    };
    let idle = get("WALDO_IDLE")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.clamp(3, 120))
        .unwrap_or(15);
    let private = get("WALDO_OVERLAY").is_some_and(|v| v.trim().eq_ignore_ascii_case("private"));
    Settings { show: !off("WALDO_OVERLAY"), hold: !off("WALDO_LOCK"), private, idle }
}

struct Helper {
    child: Option<Child>,
    stdin: Box<dyn Write + Send>,
    lines: Receiver<String>,
    /// Every page has loaded, so acts can wait for the hand.
    ready: bool,
    seq: u64,
}

impl Helper {
    fn send(&mut self, msg: &Value) -> bool {
        writeln!(self.stdin, "{msg}").and_then(|_| self.stdin.flush()).is_ok()
    }

    /// Waits for a line that `want` accepts, noting `ready` on the way.
    /// Ok(None) on time out, Err when the helper is gone.
    fn wait_line(&mut self, within: Duration, want: impl Fn(&str) -> bool) -> Result<Option<String>, ()> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    if line.starts_with("ready") {
                        self.ready = true;
                    }
                    if want(&line) {
                        return Ok(Some(line));
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => return Err(()),
            }
        }
    }

    fn wait_for(&mut self, within: Duration, want: impl Fn(&str) -> bool) -> Result<bool, ()> {
        self.wait_line(within, want).map(|l| l.is_some())
    }

    /// Reads what has arrived without waiting.
    fn drain(&mut self) {
        while let Ok(line) = self.lines.try_recv() {
            if line.starts_with("ready") {
                self.ready = true;
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // The hold lives in the helper, so it ends with it when we own it.
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct State {
    enabled: bool,
    settings: Settings,
    helper: Option<Helper>,
    /// Helpers that died or would not start. Three, and this process stops trying.
    failures: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    enabled: false,
    settings: Settings { show: false, hold: false, private: false, idle: 15 },
    helper: None,
    failures: 0,
});

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut st)
}

fn has_socket() -> bool {
    std::env::var_os("WALDO_OVERLAY_SOCK").is_some_and(|v| !v.is_empty())
}

/// Turns the overlay on for this process, unless the environment says no.
/// The MCP server calls it once. Builds the helper in the background when
/// this Waldo has none yet.
pub fn enable() {
    let s = settings();
    with(|st| {
        st.enabled = s.show;
        st.settings = s;
    });
    if s.show && find().is_none() {
        #[cfg(target_os = "linux")]
        let _ = build(&built_path());
        #[cfg(target_os = "macos")]
        build_in_background();
    }
}

/// Starts the helper when it is not running. False when there is none. An
/// act waits for the pages to load, so the hold and the hand are there for
/// it. A look does not.
fn ensure(st: &mut State, wait_ready: bool) -> bool {
    if !st.enabled {
        return false;
    }
    if let Some(h) = st.helper.as_mut() {
        let alive = match h.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => true,
        };
        if alive {
            return true;
        }
        st.helper = None;
        st.failures += 1;
    }
    if st.failures >= 3 {
        return false;
    }
    if let Some(sock) = std::env::var_os("WALDO_OVERLAY_SOCK").filter(|v| !v.is_empty()) {
        if let Ok(mut h) = connect_socket(Path::new(&sock)) {
            if wait_ready && !h.ready && h.wait_for(STARTUP, |l| l.starts_with("ready")).is_err() {
                st.failures += 1;
                return false;
            }
            st.helper = Some(h);
            return true;
        }
    }
    let Some(path) = find().or_else(|| {
        #[cfg(target_os = "linux")]
        {
            let dest = built_path();
            build(&dest).ok().map(|()| dest)
        }
        #[cfg(target_os = "macos")]
        {
            build_in_background();
            None
        }
    }) else {
        return false;
    };
    match spawn(&path, st.settings) {
        Ok(mut h) => {
            if wait_ready && h.wait_for(STARTUP, |l| l.starts_with("ready")).is_err() {
                st.failures += 1;
                return false;
            }
            st.helper = Some(h);
            true
        }
        Err(e) => {
            st.failures += 1;
            state::audit(json!({ "event": "overlay", "state": "could not start", "error": e }));
            false
        }
    }
}

fn read_helper_lines(reader: impl Read + Send + 'static, audit: bool) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            if audit {
                // The helper throws the switches itself when the person presses esc,
                // the bar's button, or the corner. These are the record of it. A
                // switch thrown elsewhere was recorded where it was thrown.
                if let Some(who) = line.strip_prefix("stopped ").filter(|w| *w != "elsewhere") {
                    state::audit(json!({ "event": "stop", "reason": format!("the user stopped Waldo ({who})"), "by": "overlay" }));
                } else if let Some(who) = line.strip_prefix("paused ").filter(|w| *w != "elsewhere") {
                    state::audit(json!({ "event": "pause", "reason": format!("the user paused Waldo ({who})"), "by": "overlay" }));
                } else if let Some(who) = line.strip_prefix("played ").filter(|w| *w != "elsewhere") {
                    state::audit(json!({ "event": "resume", "reason": format!("the user pressed play ({who})"), "by": "overlay" }));
                } else if let Some(who) = line.strip_prefix("bypassed on ").filter(|w| *w != "elsewhere") {
                    state::audit(json!({ "event": "bypass", "state": "on", "reason": format!("the user turned bypass on ({who})"), "by": "overlay" }));
                } else if let Some(who) = line.strip_prefix("bypassed off ").filter(|w| *w != "elsewhere") {
                    state::audit(json!({ "event": "bypass", "state": "off", "reason": format!("the user turned bypass off ({who})"), "by": "overlay" }));
                } else if line == "steered" {
                    state::audit(json!({ "event": "steer", "by": "overlay" }));
                } else if let Some(lock) = line.strip_prefix("ready ") {
                    state::audit(json!({ "event": "overlay", "state": "ready", "detail": lock }));
                } else if let Some(held) = line.strip_prefix("ended held=") {
                    let held: u64 = held.trim().parse().unwrap_or(0);
                    state::audit(json!({ "event": "overlay", "state": "let go", "held": held }));
                }
            }
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn connect_socket(sock: &Path) -> Result<Helper, String> {
    let stream = UnixStream::connect(sock).map_err(|e| format!("{e}"))?;
    let reader = stream.try_clone().map_err(|e| format!("{e}"))?;
    let rx = read_helper_lines(reader, false);
    Ok(Helper { child: None, stdin: Box::new(stream), lines: rx, ready: false, seq: 0 })
}

#[allow(clippy::disallowed_methods)] // the overlay is a separate helper process by design
fn spawn(path: &Path, s: Settings) -> Result<Helper, String> {
    let mut cmd = Command::new(path);
    cmd.arg("--home").arg(state::dir()).arg("--idle").arg(s.idle.to_string());
    if !s.hold {
        cmd.arg("--no-lock");
    }
    if s.private {
        cmd.arg("--private");
    }
    if let Ok(v) = std::env::var("WALDO_BYPASS") {
        let low = v.trim().to_lowercase();
        if matches!(low.as_str(), "1" | "on" | "true" | "yes") {
            cmd.arg("--bypass");
        } else if matches!(low.as_str(), "0" | "off" | "false" | "no") {
            cmd.arg("--no-bypass");
        }
    }
    // `waldo do` names a file where it writes what the agent says.
    if let Some(say) = std::env::var_os("WALDO_SAY").filter(|v| !v.is_empty()) {
        cmd.arg("--say").arg(say);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("{e}"))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        return Err("no pipes to the helper".into());
    };
    let rx = read_helper_lines(stdout, true);
    Ok(Helper { child: Some(child), stdin: Box::new(stdin), lines: rx, ready: false, seq: 0 })
}

/// A tool call starts. It keeps a session on screen alive, and tells the
/// page that the model has stopped thinking for now. A look starts a
/// session: Waldo shows up and watches, and holds nothing until he acts. A
/// `run` can look too, so it counts.
pub fn touch(tool: &str) {
    if matches!(tool, "see" | "run") || has_socket() {
        with(|st| {
            ensure(st, false);
        });
    }
    send_if_running(&json!({ "t": "touch", "tool": tool }));
}

/// A call is waiting while the person has Waldo paused. Waldo shows up if
/// he is not on screen yet, so the play button is there to press.
pub fn waiting() {
    with(|st| {
        ensure(st, false);
    });
    send_if_running(&json!({ "t": "waiting" }));
}

/// A tool call is done: until the next one, the model is thinking, and
/// Waldo shows it.
pub fn idle() {
    send_if_running(&json!({ "t": "idle" }));
}

fn send_if_running(msg: &Value) {
    with(|st| {
        if let Some(h) = st.helper.as_mut() {
            if !h.send(msg) {
                st.helper = None;
            }
        }
    });
}

/// Shows an act before it happens, and waits a moment for the hand to get
/// there, so what the person sees and what the app does line up. The first
/// act starts the helper. With no overlay it returns at once.
pub fn aim(aim: &Aim) {
    with(|st| {
        if !ensure(st, true) {
            return;
        }
        let Some(h) = st.helper.as_mut() else { return };
        h.drain();
        h.seq += 1;
        let seq = h.seq;
        if !h.send(&aim.message(seq)) {
            st.helper = None;
            return;
        }
        if h.ready {
            let want = format!("landed {seq}");
            if h.wait_for(LANDING, |l| l == want).is_err() {
                st.helper = None;
            }
        }
    });
}

/// A driver session starts: another app's AI drives Waldo. The bar comes up
/// as it does for a task from his own box, named for the driver. A look holds
/// nothing, and the first act holds.
pub fn drive(name: &str) {
    with(|st| {
        ensure(st, false);
    });
    send_if_running(&json!({ "t": "run", "task": "", "agent": name, "driver": true, "bypass": state::bypassed() }));
}

/// One step of a driver session, for the trail.
pub fn step(kind: &str, text: &str) {
    send_if_running(&json!({ "t": "step", "kind": kind, "text": text }));
}

/// The session on screen is over.
pub fn end() {
    send_if_running(&json!({ "t": "end" }));
}

/// How the act went: a verified act gets a check mark next to it.
pub fn result(ok: bool, verified: bool) {
    send_if_running(&json!({ "t": "result", "ok": ok, "verified": verified }));
}

/// A hard stop opens or closes. While it waits for the person, nothing is
/// held: the panel takes only their own click. If the helper does not say
/// it let go, it is ended, which lets go for certain.
pub fn gate(open: bool) {
    with(|st| {
        let Some(h) = st.helper.as_mut() else { return };
        let want = if open { "gate on" } else { "gate off" };
        let acked = h.send(&json!({ "t": "gate", "on": open }))
            && matches!(h.wait_for(Duration::from_millis(400), |l| l == want), Ok(true));
        if !acked && open {
            st.helper = None;
        }
    });
}

/// One of Waldo's own screenshots: a display, or a rect of it in that
/// display's points, as a JPEG of exactly `width` by `height` pixels.
#[derive(Clone, Debug)]
pub struct Shot {
    pub display: u32,
    pub rect: Option<Rect>,
    pub width: u32,
    pub height: u32,
    pub cursor: bool,
    pub path: PathBuf,
}

enum Plan {
    /// No overlay can be in the way: take it the usual way.
    Plain,
    /// The helper took it.
    Taken,
    /// The overlay is hidden for a moment: take it the usual way, then show it.
    Veiled,
    /// Waldo is not on screen, and he does not look unseen.
    Refused,
}

/// Takes one of Waldo's screenshots so the overlay is never in it, whatever
/// the person's own recordings show. With the helper running, it takes the
/// shot itself and leaves its windows out. If that fails, the overlay hides
/// while `usual` runs. With no helper, `usual` runs as it always did.
///
/// Under Waldo.app, any program of this user can ask for a screenshot with the
/// app's Screen Recording grant. So there Waldo is on screen, or there is none.
pub fn shoot(shot: &Shot, usual: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let lent = std::env::var_os("WALDO_BODY").is_some_and(|v| !v.is_empty());
    shoot_as(shot, lent, usual)
}

const UNSEEN: &str = "Waldo could not show himself on screen, so he took no screenshot. Work from the list of controls, \
or tell the user to quit Waldo and open him again.";

fn shoot_as(shot: &Shot, lent: bool, usual: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let plan = with(|st| {
        if st.helper.is_none() && (has_socket() || lent) {
            ensure(st, true);
        }
        if st.enabled && lent && st.helper.is_none() {
            return Plan::Refused;
        }
        if st.settings.private {
            return Plan::Plain;
        }
        let Some(h) = st.helper.as_mut() else { return Plan::Plain };
        h.seq += 1;
        let id = h.seq;
        let mut m = json!({
            "t": "capture", "id": id, "display": shot.display, "w": shot.width, "h": shot.height,
            "cursor": shot.cursor, "path": shot.path.display().to_string(),
        });
        if let Some(r) = shot.rect {
            m["rect"] = json!([r.x, r.y, r.w, r.h]);
        }
        let prefix = format!("captured {id} ");
        let answer = if h.send(&m) { h.wait_line(Duration::from_millis(3000), |l| l.starts_with(&prefix)) } else { Err(()) };
        match answer {
            Ok(Some(line)) if line.ends_with(" ok") => return Plan::Taken,
            Ok(Some(line)) => state::audit(json!({ "event": "overlay", "state": "capture failed", "detail": line })),
            Ok(None) => state::audit(json!({ "event": "overlay", "state": "capture timed out" })),
            Err(()) => {}
        }
        let veiled = h.send(&json!({ "t": "veil", "on": true }))
            && matches!(h.wait_for(Duration::from_millis(400), |l| l == "veiled"), Ok(true));
        if veiled {
            Plan::Veiled
        } else {
            // It does not answer, so it goes, and the overlay with it.
            st.helper = None;
            if lent { Plan::Refused } else { Plan::Plain }
        }
    });
    match plan {
        Plan::Taken => Ok(()),
        Plan::Plain => usual(),
        Plan::Refused => Err(UNSEEN.into()),
        Plan::Veiled => {
            let r = usual();
            with(|st| {
                if let Some(h) = st.helper.as_mut() {
                    let shown = h.send(&json!({ "t": "veil", "on": false }))
                        && matches!(h.wait_for(Duration::from_millis(400), |l| l == "unveiled"), Ok(true));
                    if !shown {
                        st.helper = None;
                    }
                }
            });
            r
        }
    }
}

/// On Linux, Portal screenshots capture the whole compositor output, so Waldo
/// briefly veils the overlay while taking a shot, unveils immediately after,
/// and triggers the cartoon camera shutter animation.
#[cfg(target_os = "linux")]
pub fn veil_capture<T>(shot_rect: Option<Rect>, usual: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let veiled = with(|st| {
        if !st.enabled {
            return false;
        }
        if st.helper.is_none() && has_socket() {
            ensure(st, true);
        }
        let Some(h) = st.helper.as_mut() else { return false };
        let ok = h.send(&json!({ "t": "veil", "on": true }))
            && matches!(h.wait_for(Duration::from_millis(500), |l| l == "veiled"), Ok(true));
        if !ok {
            st.helper = None;
        }
        ok
    });
    let res = usual();
    if veiled {
        with(|st| {
            if let Some(h) = st.helper.as_mut() {
                let shown = h.send(&json!({ "t": "veil", "on": false }))
                    && matches!(h.wait_for(Duration::from_millis(500), |l| l == "unveiled"), Ok(true));
                if !shown {
                    st.helper = None;
                    return;
                }
                if res.is_ok() {
                    let mut m = json!({ "t": "shutter" });
                    if let Some(r) = shot_rect {
                        if r.w > 0.0 && r.h > 0.0 {
                            m["x"] = json!(r.x);
                            m["y"] = json!(r.y);
                            m["w"] = json!(r.w);
                            m["h"] = json!(r.h);
                        }
                    }
                    let _ = h.send(&m);
                }
            }
        });
    }
    res
}

/// This Waldo's helper, built now if it is not yet.
fn helper_now() -> Result<PathBuf, String> {
    match find() {
        Some(p) => Ok(p),
        None => {
            let dest = built_path();
            build(&dest)?;
            Ok(dest)
        }
    }
}

/// What Waldo's box shows besides the place to type.
#[derive(Default)]
pub struct Asking<'a> {
    /// The last answer, shown above the box.
    pub answer: Option<&'a str>,
    /// The agent that wrote that answer, such as Claude Code.
    pub via: &'a str,
    /// A short summary of how the last run went, such as "Done in 12s (4 steps)".
    pub note: &'a str,
    /// The plan the next task runs on, such as Claude.
    pub plan: &'a str,
    /// Where the person's pick of AI is kept, and each AI's plan by its
    /// word. The box reads the pick again while it is open, so a new pick
    /// shows at once, and the task goes where the box says.
    pub pick: Option<PathBuf>,
    pub plans: Vec<(&'a str, &'a str)>,
    /// Open with the history and saved workflows showing.
    pub open_library: bool,
    /// The audit of the job that just ended, from [`crate::job::Report`].
    pub report: Option<&'a Value>,
}

fn ask_message(asking: &Asking) -> Value {
    let plans: serde_json::Map<String, Value> = asking.plans.iter().map(|(id, plan)| (id.to_string(), json!(plan))).collect();
    let active_agent = crate::harness::resolve_target(None, None, None)
        .ok()
        .map(|(t, _)| t.id().to_string())
        .unwrap_or_else(|| "gemini".to_string());
    json!({
        "t": "ask",
        "answer": asking.answer.unwrap_or(""),
        "via": asking.via,
        "note": asking.note,
        "plan": asking.plan,
        "pick": asking.pick.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
        "plans": plans,
        "agent": active_agent,
        "providers": crate::harness::picker_catalog(),
        "bypass": state::bypassed(),
        "library": crate::history::library(60),
        "openLibrary": asking.open_library,
        "report": asking.report,
        "spend": crate::keys::stored_key(crate::harness::Agent::Gemini).map(|_| crate::spend::load().line()).unwrap_or_default(),
    })
}

/// Answers one request from the box's history and workflows panel, and
/// shows a saved transcript in Finder.
fn library_reply(request: &str) -> Value {
    let reply = crate::history::handle(request);
    #[cfg(target_os = "macos")]
    if let Some(path) = reply.get("path").and_then(Value::as_str) {
        #[allow(clippy::disallowed_methods)] // Finder shows the file; nothing is read back
        let _ = Command::new("/usr/bin/open").arg("-R").arg(path).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
    reply
}

/// A persistent overlay session owned by `waldo do`. It stays up across
/// asking, running, and answering, and listens on a Unix socket so `waldo-mcp`
/// shares the same overlay.
pub struct Live {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    sock: PathBuf,
}

impl Live {
    pub fn start(sock: PathBuf) -> Result<Live, String> {
        Self::start_with(sock, None)
    }

    #[allow(clippy::disallowed_methods)] // the overlay is a separate helper process by design
    pub fn start_with(sock: PathBuf, bypass: Option<bool>) -> Result<Live, String> {
        let path = helper_now()?;
        let s = settings();
        let mut cmd = Command::new(&path);
        cmd.arg("--home")
            .arg(state::dir())
            .arg("--idle")
            .arg(s.idle.to_string())
            .arg("--socket")
            .arg(&sock);
        if !s.hold {
            cmd.arg("--no-lock");
        }
        if s.private {
            cmd.arg("--private");
        }
        match bypass {
            Some(true) => {
                cmd.arg("--bypass");
            }
            Some(false) => {
                cmd.arg("--no-bypass");
            }
            None => {}
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = cmd.spawn().map_err(|e| format!("Could not start Waldo's overlay: {e}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err("no pipes to the overlay".into());
        };
        crate::session::outlive_reader(&stdin);
        let lines = read_helper_lines(stdout, true);
        Ok(Live { child, stdin, lines, sock })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    fn send(&mut self, msg: &Value) -> bool {
        writeln!(self.stdin, "{msg}").and_then(|_| self.stdin.flush()).is_ok()
    }

    /// Shows the input bar (and the last answer above it, when there is one)
    /// and waits for the person to press Return or Esc.
    pub fn ask(&mut self, asking: &Asking) -> Result<Option<String>, String> {
        while self.lines.try_recv().is_ok() {}
        if !self.send(&ask_message(asking)) {
            return Err("Could not reach Waldo's box.".into());
        }
        loop {
            match self.lines.recv() {
                Ok(line) => {
                    if let Some(text) = line.strip_prefix("task ") {
                        return Ok(Some(text.trim().to_string()).filter(|t| !t.is_empty()));
                    }
                    if line == "cancel" {
                        return Ok(None);
                    }
                    if let Some(req) = line.strip_prefix("library ") {
                        let reply = library_reply(req);
                        let _ = self.send(&reply);
                    }
                }
                Err(_) => return Ok(None),
            }
        }
    }

    /// Starts a run in the persistent bar, bringing out the glove and edge glow
    /// right away.
    pub fn begin(&mut self, task: &str, agent: &str, plan: &str) {
        let _ = self.send(&json!({ "t": "run", "task": task, "agent": agent, "plan": plan, "bypass": state::bypassed() }));
    }

    /// Shows a step in the persistent bar and the live trail above it.
    pub fn step(&mut self, kind: &str, text: &str) {
        let _ = self.send(&json!({ "t": "step", "kind": kind, "text": text }));
    }

    /// Puts a card to the person in the middle of a run: questions, the goal,
    /// or a small decision. The mouse and keyboard are theirs while it is up.
    /// None when they did not answer in time, or Waldo was stopped.
    pub fn card(&mut self, card: &Value, wait: Duration) -> Option<Value> {
        while self.lines.try_recv().is_ok() {}
        let mut msg = card.clone();
        msg["t"] = json!("card");
        if !self.send(&msg) {
            return None;
        }
        let until = Instant::now() + wait;
        loop {
            match self.lines.recv_timeout(Duration::from_millis(150)) {
                Ok(line) => {
                    if let Some(said) = line.strip_prefix("card ") {
                        return serde_json::from_str(said).ok();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
            if Instant::now() >= until || state::stopped() || crate::session::asked_to_end() {
                let _ = self.send(&json!({ "t": "card-close" }));
                return None;
            }
        }
    }

    /// Retracts the glove and glow cleanly between idle loop ticks.
    pub fn end(&mut self) {
        let _ = self.send(&json!({ "t": "end" }));
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.sock);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Shows the box where the person types a task for Waldo, with the last
/// answer above it when there is one. `opened` gets the box's process id
/// as soon as it is up, so whoever ends the session can close it too.
/// Returns what they typed, or None when they closed it.
#[allow(clippy::disallowed_methods)] // the ask box is the helper in its own mode
pub fn ask(asking: &Asking, opened: impl FnOnce(u32)) -> Result<Option<String>, String> {
    let path = helper_now()?;
    let mut child = Command::new(&path)
        .arg("--home")
        .arg(state::dir())
        .arg("--ask")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not open Waldo's box: {e}"))?;
    opened(child.id());
    let request = ask_message(asking);
    let mut stdin = child.stdin.take();
    if let Some(input) = stdin.as_mut() {
        let _ = writeln!(input, "{request}");
        let _ = input.flush();
    }
    let mut typed = None;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if let Some(text) = line.strip_prefix("task ") {
                typed = Some(text.trim().to_string());
                break;
            }
            if line == "cancel" {
                break;
            }
            if let Some(req) = line.strip_prefix("library ") {
                let reply = library_reply(req);
                if let Some(input) = stdin.as_mut() {
                    let _ = writeln!(input, "{reply}");
                    let _ = input.flush();
                }
            }
        }
    }
    drop(stdin);
    let _ = child.wait();
    Ok(typed.filter(|t| !t.is_empty()))
}

/// Waits for control-option-W anywhere and runs `waldo do` for each press.
/// Returns when the person ends it.
#[cfg(target_os = "macos")]
#[allow(clippy::disallowed_methods)] // listening is the helper in its own mode
pub fn listen(waldo: &Path) -> Result<std::process::ExitStatus, String> {
    let path = helper_now()?;
    Command::new(&path).arg("--listen").arg(waldo).status().map_err(|e| format!("Could not listen: {e}"))
}

/// Ends the helper, and any hold with it. The MCP server calls this when its
/// client goes away.
pub fn shutdown() {
    with(|st| st.helper = None);
}

/// A short report for `waldo status`.
pub fn describe() -> String {
    let s = settings();
    if !s.show {
        return "off (WALDO_OVERLAY)".into();
    }
    #[cfg(target_os = "linux")]
    {
        match find() {
            Some(p) => format!(
                "on (GTK3 + WebKit2). Lets go after {}s without a tool call. Helper: {}",
                s.idle,
                p.display()
            ),
            None => format!(
                "ready (GTK3 + WebKit2). Lets go after {}s without a tool call.",
                s.idle
            ),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let seen = if s.private { " Private: left out of every recording." } else { "" };
        let hold = if s.hold { "holds the mouse and keyboard while Waldo acts" } else { "shows Waldo, input stays free (WALDO_LOCK)" };
        match find() {
            Some(p) => format!("{hold}. Lets go after {}s without a tool call.{seen} Helper: {}", s.idle, p.display()),
            None => format!("{hold}.{seen} Helper not built yet: `waldo grant` builds it."),
        }
    }
}

// ---- building the helper ---------------------------------------------

/// A name for this exact helper: FNV-1a over the source and the page.
fn fingerprint() -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in SOURCE.bytes().chain(PAGE.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn folder_name() -> String {
    format!("overlay-{}", &fingerprint()[..12])
}

/// Where this Waldo's helper lives once built.
pub fn built_path() -> PathBuf {
    state::dir().join(folder_name()).join(NAME)
}

/// The helper Waldo uses: the one next to this binary when Waldo.app built
/// and signed them together, else the one built for this source.
pub fn find() -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .map(|e| e.canonicalize().unwrap_or(e))
        .and_then(|e| e.parent().map(|d| d.join(NAME)))
        .filter(|p| p.is_file());
    beside.or_else(|| Some(built_path()).filter(|p| p.is_file()))
}

/// The page as a Swift source file: one raw string constant.
#[cfg(target_os = "macos")]
fn page_source() -> Result<String, String> {
    if PAGE.contains("\"\"\"##") {
        return Err("the overlay page holds the end of a Swift raw string".into());
    }
    Ok(format!("// Written by Waldo from overlay.html.\nlet PAGE = ##\"\"\"\n{PAGE}\n\"\"\"##\n"))
}

/// Builds the helper with swiftc into `dest`. The new helper lands in one
/// rename, so a session never starts half a file.
#[cfg(target_os = "macos")]
#[allow(clippy::disallowed_methods)] // swiftc builds the helper; only its error text is shown, never parsed
pub fn build(dest: &Path) -> Result<(), String> {
    let dir = dest.parent().ok_or("The overlay needs a folder.")?;
    fs::create_dir_all(dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    let work = dir.join(format!("src-{}", std::process::id()));
    fs::create_dir_all(&work).map_err(|e| format!("Could not make {}: {e}", work.display()))?;
    let main = work.join("main.swift");
    let page = work.join("page.swift");
    let tmp = dir.join(format!("{NAME}.building-{}", std::process::id()));
    let written = page_source().and_then(|p| {
        fs::write(&main, SOURCE)
            .and_then(|_| fs::write(&page, p))
            .map_err(|e| format!("Could not write the overlay source: {e}"))
    });
    let run = written.map(|_| Command::new("swiftc").arg("-O").arg(&main).arg(&page).arg("-o").arg(&tmp).output());
    let _ = fs::remove_dir_all(&work);
    let out = match run? {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("swiftc was not found. Install the Xcode command line tools with `xcode-select --install`, then run `waldo grant` again.".into())
        }
        Err(e) => return Err(format!("Could not run swiftc: {e}")),
    };
    if !out.status.success() {
        let _ = fs::remove_file(&tmp);
        let detail = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = detail.lines().rev().take(5).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        return Err(format!("swiftc could not build the overlay:\n{}", tail.join("\n")));
    }
    fs::rename(&tmp, dest).map_err(|e| format!("Could not move the overlay into {}: {e}", dest.display()))
}

/// Writes the Linux GTK3 + WebKit2 overlay script and `overlay.html` into
/// `dest`'s folder atomically, with executable permissions on the helper.
#[cfg(target_os = "linux")]
pub fn build(dest: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let dir = dest.parent().ok_or("The overlay needs a folder.")?;
    fs::create_dir_all(dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    let page_tmp = dir.join(format!("overlay.html.tmp-{}", std::process::id()));
    let page_dst = dir.join("overlay.html");
    fs::write(&page_tmp, PAGE).map_err(|e| format!("Could not write overlay.html: {e}"))?;
    fs::rename(&page_tmp, &page_dst).map_err(|e| format!("Could not place overlay.html: {e}"))?;

    let tmp = dir.join(format!("{NAME}.building-{}", std::process::id()));
    fs::write(&tmp, SOURCE).map_err(|e| format!("Could not write the overlay helper: {e}"))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Could not mark overlay executable: {e}"))?;
    fs::rename(&tmp, dest).map_err(|e| format!("Could not move the overlay into {}: {e}", dest.display()))?;
    if dest == built_path() {
        let _ = prune();
    }
    Ok(())
}

#[cfg(target_os = "macos")]
static BUILDING: AtomicBool = AtomicBool::new(false);

/// Builds the helper on a thread of its own, once per process.
#[cfg(target_os = "macos")]
fn build_in_background() {
    if BUILDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let dest = built_path();
        state::audit(json!({ "event": "overlay", "state": "building" }));
        match build(&dest) {
            Ok(()) => state::audit(json!({ "event": "overlay", "state": "built", "path": dest.display().to_string() })),
            Err(e) => state::audit(json!({ "event": "overlay", "state": "not built", "error": e })),
        }
    });
}

/// Removes helpers that older versions of Waldo built. `waldo grant` calls it.
pub fn prune() -> usize {
    let keep = folder_name();
    let Ok(entries) = fs::read_dir(state::dir()) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("overlay-") && name != keep && fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| owned.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone())
    }

    #[test]
    fn on_by_default_and_off_when_asked() {
        assert_eq!(settings_from(env(&[])), Settings { show: true, hold: true, private: false, idle: 15 });
        assert!(!settings_from(env(&[("WALDO_OVERLAY", "off")])).show);
        let private = settings_from(env(&[("WALDO_OVERLAY", "Private")]));
        assert!(private.show && private.private && private.hold);
        assert!(!settings_from(env(&[("WALDO_OVERLAY", "0")])).show);
        let free = settings_from(env(&[("WALDO_LOCK", "false")]));
        assert!(free.show && !free.hold);
        assert_eq!(settings_from(env(&[("WALDO_IDLE", "1")])).idle, 3);
        assert_eq!(settings_from(env(&[("WALDO_IDLE", "40")])).idle, 40);
        assert_eq!(settings_from(env(&[("WALDO_IDLE", "9999")])).idle, 120);
        assert_eq!(settings_from(env(&[("WALDO_IDLE", "soon")])).idle, 15);
    }

    #[test]
    fn a_screenshot_on_the_apps_grant_is_never_taken_unseen() {
        let shot = Shot { display: 0, rect: None, width: 1, height: 1, cursor: false, path: PathBuf::from("/nowhere") };
        // The overlay is wanted, and its helper has died three times.
        with(|st| (st.enabled, st.failures) = (true, 3));
        let mut took = 0;
        let refused = shoot_as(&shot, true, || { took += 1; Ok(()) });
        assert_eq!((refused.unwrap_err().as_str(), took), (UNSEEN, 0));
        shoot_as(&shot, false, || { took += 1; Ok(()) }).unwrap();
        assert_eq!(took, 1, "a client with its own grant still gets one");
        with(|st| (st.enabled, st.failures) = (false, 0));
        shoot_as(&shot, true, || { took += 1; Ok(()) }).unwrap();
        assert_eq!(took, 2, "and so does a person who turned the overlay off");
    }

    #[test]
    fn an_act_carries_what_the_page_draws() {
        let frame = Rect { x: 100.0, y: 200.0, w: 80.0, h: 30.0 };
        let m = Aim::new(Kind::Press, "Pressing Pay now").on(Some(frame)).message(7);
        assert_eq!(m["t"], "act");
        assert_eq!(m["seq"], 7);
        assert_eq!(m["kind"], "press");
        assert_eq!((m["x"].as_f64(), m["y"].as_f64()), (Some(140.0), Some(215.0)));
        assert_eq!((m["w"].as_f64(), m["h"].as_f64()), (Some(80.0), Some(30.0)));
        // A whole page area is no control: the hand goes there, with no ring.
        let big = Aim::new(Kind::Press, "x").on(Some(Rect { x: 0.0, y: 0.0, w: 1400.0, h: 800.0 })).message(1);
        assert!(big.get("w").is_none() && big["x"].as_f64() == Some(700.0));
        let drag = Aim::new(Kind::Drag, "Dragging").at(1.0, 2.0).to(3.0, 4.0).message(2);
        assert_eq!((drag["x2"].as_f64(), drag["y2"].as_f64()), (Some(3.0), Some(4.0)));
        let key = Aim::new(Kind::Key, "Pressing cmd+s").message(3);
        assert!(key.get("x").is_none());
    }

    #[test]
    fn the_helper_is_named_for_its_source() {
        let a = fingerprint();
        assert_eq!(a.len(), 16);
        assert_eq!(a, fingerprint());
        assert!(built_path().ends_with(format!("{}/{NAME}", folder_name())));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_page_fits_in_a_swift_raw_string() {
        let src = page_source().expect("the page embeds");
        assert!(src.starts_with("// Written by Waldo"));
        assert!(PAGE.contains("waldo.handle") || PAGE.contains("window.waldo"));
        assert!(SOURCE.contains("PAGE"));
    }

    #[test]
    fn the_page_holds_the_shared_waldo() {
        // Built from the website's src/lib/waldo by `npm run motion`. There,
        // `npm run motion:check` tells a stale or hand-edited copy.
        let start = PAGE.find("<!-- waldo-motion: start").expect("the waldo-motion block starts");
        let end = PAGE.find("<!-- waldo-motion: end sha256=").expect("the waldo-motion block ends with its hash");
        assert!(start < end);
        assert_eq!(PAGE.matches("<!-- waldo-motion: start").count(), 1);
        assert!(PAGE[start..end].contains("var WaldoMotion"));
        assert!(PAGE[end..].contains("new M.Waldo("));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_picker_says_why_an_ai_is_not_ready() {
        let rule = PAGE.lines().find(|l| l.contains("const pickerHint =")).expect("the rule is one line");
        let asked = r#"[{ready:false,readyError:"signed out",hint:"sign in"},{ready:false,readyError:null,hint:"sign in"},{ready:true,readyError:null,hint:"sign in"},undefined].map(pickerHint).join("|")"#;
        #[allow(clippy::disallowed_methods)] // runs the page's own rule in macOS's JavaScript
        let out = Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", &format!("{rule}\n{asked}")]).output().expect("osascript runs");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "signed out|sign in||", "{}", String::from_utf8_lossy(&out.stderr));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_hints_name_only_what_works() {
        let start = PAGE.find("// hints: start").expect("the hints start");
        let end = PAGE.find("// hints: end").expect("the hints end");
        let hints = &PAGE[start..end];
        let say = |set: &str| {
            let js = format!("{hints}\n{set};\n[lockedText(), freeText()].join(\"|\")");
            #[allow(clippy::disallowed_methods)] // runs the page's own rule in macOS's JavaScript
            let out = Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", &js]).output().expect("osascript runs");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        let plain = say("0");
        assert!(plain.contains("esc") && plain.contains("Pause") && plain.contains("Stop"), "{plain}");
        assert!(!plain.contains("edge") && !plain.contains("corner"), "both zones start off: {plain}");
        assert!(!say("zones.bar = false").split('|').nth(1).unwrap().contains("in the bar"), "without the grant the bar has no buttons");
        assert!(say("zones.edge = true").contains("right edge"));
        assert!(say("zones.corner = true").contains("top-left corner"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn swiftc_builds_the_helper_and_its_rules_hold() {
        let dir = std::env::temp_dir().join(format!("waldo-overlay-build-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dest = dir.join(NAME);
        build(&dest).expect("swiftc builds the overlay");
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != NAME)
            .collect();
        assert!(leftovers.is_empty(), "nothing half built is left: {leftovers:?}");
        #[allow(clippy::disallowed_methods)] // runs the helper's own rule checks
        let out = Command::new(&dest).arg("--selftest").output().expect("the helper runs");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "the hold rules pass: {text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_builds_the_helper_and_passes_selftest() {
        let dir = std::env::temp_dir().join(format!("waldo-overlay-build-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dest = dir.join(NAME);
        build(&dest).expect("linux builds the overlay");
        assert!(dir.join("overlay.html").is_file());
        #[allow(clippy::disallowed_methods)] // runs the helper's own selftest
        let out = Command::new(&dest).arg("--selftest").output().expect("the helper runs");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("selftest ok"), "selftest passes: {text}");
        let _ = fs::remove_dir_all(&dir);
    }
}
