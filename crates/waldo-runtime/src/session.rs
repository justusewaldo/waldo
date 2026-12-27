//! One task at a time, and an end that takes everything with it.
//!
//! A task typed into Waldo is one session: the `waldo do` process, the
//! agent it runs, Waldo's MCP server under that agent, and Waldo on screen.
//! Only one session exists at a time. The kernel holds the lock, so two
//! starts at the same moment cannot both win, and a session that crashes
//! lets go of it at once.
//!
//! The agent runs in a process group of its own. Ending that group ends the
//! agent and everything it started, in one call. `task.json` says which
//! group it is, so Waldo.app can end it too when it quits.

use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn killpg(pgrp: i32, sig: i32) -> i32;
    fn getpid() -> i32;
    fn getppid() -> i32;
    fn getpgrp() -> i32;
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn flock(fd: i32, operation: i32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
}

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;
const SIGUSR1: i32 = 30;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;
const EPERM: i32 = 1;

/// This process.
pub fn me() -> i32 {
    unsafe { getpid() }
}

pub use crate::state::alive;

/// True while any process in this group exists.
pub fn group_alive(pgid: i32) -> bool {
    if pgid <= 1 {
        return false;
    }
    let there = unsafe { killpg(pgid, 0) } == 0;
    there || std::io::Error::last_os_error().raw_os_error() == Some(EPERM)
}

/// A write to this pipe, once nothing reads it, is an error here rather than
/// the end of this process. The rest of the process keeps the usual rule, so
/// `waldo do ... | head` still ends quietly. macOS only: Linux has no such
/// switch for one pipe.
pub fn outlive_reader(pipe: &impl AsRawFd) {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_SETNOSIGPIPE: i32 = 73;
        unsafe { fcntl(pipe.as_raw_fd(), F_SETNOSIGPIPE, 1i32) };
    }
    #[cfg(not(target_os = "macos"))]
    let _ = pipe;
}

/// True once the process that started this one is gone. An orphan is
/// handed to launchd, which is process 1.
pub fn orphaned() -> bool {
    unsafe { getppid() == 1 }
}

/// True when this process's parent leads its process group, as an agent
/// does when a Waldo session starts it.
pub fn parent_leads_my_group() -> bool {
    unsafe { getpgrp() == getppid() }
}

/// Ends this process's whole group, this process with it.
pub fn end_my_group() {
    unsafe { killpg(getpgrp(), SIGTERM) };
}

/// Ends a process group: asks first, then insists after `grace`. Returns
/// once the group is gone or the grace is spent twice over.
pub fn end_group(pgid: i32, grace: Duration) {
    if pgid <= 1 || pgid == unsafe { getpgrp() } {
        return;
    }
    unsafe { killpg(pgid, SIGTERM) };
    let asked = Instant::now();
    while group_alive(pgid) && asked.elapsed() < grace {
        std::thread::sleep(Duration::from_millis(25));
    }
    if group_alive(pgid) {
        unsafe { killpg(pgid, SIGKILL) };
    }
}

/// Cleanly terminates a child process that leads its own process group
/// (`process_group(0)`), reaping the direct child and guaranteeing that every
/// descendant in `pgid` is terminated before returning.
///
/// 1. Waits up to `eof_grace` for a clean exit (for example after closing stdin).
/// 2. Sends `SIGTERM` to the entire process group `pgid`, polling both
///    `child.try_wait()` (so a zombie leader does not keep `group_alive` true)
///    and `group_alive(pgid)` for up to `term_grace`.
/// 3. Escalates to `SIGKILL` for the entire process group and direct child if
///    anything remains, polling up to 250 ms so teardown stays bounded.
pub fn terminate_child_group(child: &mut Child, pgid: i32, eof_grace: Duration, term_grace: Duration) {
    let mut reaped = matches!(child.try_wait(), Ok(Some(_)));
    let safe_group = pgid > 1 && pgid != unsafe { getpgrp() };

    if !eof_grace.is_zero() {
        let start = Instant::now();
        while start.elapsed() < eof_grace {
            if !reaped {
                reaped = matches!(child.try_wait(), Ok(Some(_)));
            }
            if reaped && (!safe_group || !group_alive(pgid)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    if reaped && (!safe_group || !group_alive(pgid)) {
        return;
    }

    if safe_group {
        unsafe { killpg(pgid, SIGTERM) };
    } else if !reaped {
        unsafe { kill(child.id() as i32, SIGTERM) };
    }

    if !term_grace.is_zero() {
        let start = Instant::now();
        while start.elapsed() < term_grace {
            if !reaped {
                reaped = matches!(child.try_wait(), Ok(Some(_)));
            }
            if reaped && (!safe_group || !group_alive(pgid)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    if safe_group {
        unsafe { killpg(pgid, SIGKILL) };
    }
    if !reaped {
        let _ = child.kill();
    }

    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(250) {
        if !reaped {
            reaped = matches!(child.try_wait(), Ok(Some(_)));
        }
        if reaped && (!safe_group || !group_alive(pgid)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct PipeBuffer {
    bytes: Vec<u8>,
    done: bool,
}

/// Memory-bounded, non-deadlocking background pipe reader.
///
/// Drains the entire pipe so the child never stalls on a full OS buffer, keeps
/// at most `max_bytes` in memory, and exposes [`collect`] with a hard wait
/// timeout instead of an unbounded `JoinHandle::join()`.
pub struct PipeCapture {
    inner: Arc<(Mutex<PipeBuffer>, Condvar)>,
}

impl PipeCapture {
    pub fn spawn(mut reader: impl Read + Send + 'static, max_bytes: usize) -> Self {
        let inner = Arc::new((
            Mutex::new(PipeBuffer {
                bytes: Vec::new(),
                done: false,
            }),
            Condvar::new(),
        ));
        let bg = Arc::clone(&inner);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut guard = bg.0.lock().unwrap_or_else(|e| e.into_inner());
                        let remaining = max_bytes.saturating_sub(guard.bytes.len());
                        if remaining > 0 {
                            let take = n.min(remaining);
                            guard.bytes.extend_from_slice(&chunk[..take]);
                        }
                    }
                }
            }
            let mut guard = bg.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.done = true;
            bg.1.notify_all();
        });
        Self { inner }
    }

    /// Waits up to `wait` for EOF on the pipe, then returns all captured bytes.
    pub fn collect(&self, wait: Duration) -> Vec<u8> {
        let (lock, cvar) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + wait;
        while !guard.done {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let (g, res) = cvar.wait_timeout(guard, left).unwrap_or_else(|e| e.into_inner());
            guard = g;
            if res.timed_out() {
                break;
            }
        }
        guard.bytes.clone()
    }

    /// Waits up to `wait` for EOF on the pipe, then returns lossy UTF-8 text.
    pub fn collect_string(&self, wait: Duration) -> String {
        String::from_utf8_lossy(&self.collect(wait)).into_owned()
    }
}

/// Advisory exclusive file lock backed by `flock(2)`. Automatically released on
/// drop or process termination.
pub struct FileLock {
    _file: File,
}

impl FileLock {
    /// Tries to acquire an exclusive lock without blocking.
    pub fn try_exclusive(path: &Path) -> Option<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
            return None;
        }
        Some(Self { _file: file })
    }

    /// Polls for an exclusive lock up to `timeout`.
    pub fn exclusive_timeout(path: &Path, timeout: Duration) -> Option<Self> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(lock) = Self::try_exclusive(path) {
                return Some(lock);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// Asks Waldo's open box to come forward, with the keyboard.
pub fn bring_forward(box_pid: i32) {
    if box_pid > 1 {
        unsafe { kill(box_pid, SIGUSR1) };
    }
}

/// Ends one process, the way [`end_group`] ends a group.
pub fn end_process(pid: i32, grace: Duration) {
    if pid <= 1 || pid == me() {
        return;
    }
    unsafe { kill(pid, SIGTERM) };
    let asked = Instant::now();
    while alive(pid) && asked.elapsed() < grace {
        std::thread::sleep(Duration::from_millis(25));
    }
    if alive(pid) {
        unsafe { kill(pid, SIGKILL) };
    }
}

/// Puts this process at the head of a group of its own, so whoever started
/// it can end it and all it starts in one call. Not from a terminal: there
/// the shell has given the job its group already, and ctrl-C must reach it.
pub fn lead_group() {
    unsafe {
        if getpgrp() != getpid() && !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            setpgid(0, 0);
        }
    }
}

/// Set by SIGINT, SIGTERM, or SIGHUP once [`catch_ends`] has run.
static ASKED_TO_END: AtomicBool = AtomicBool::new(false);

extern "C" fn note_end(_sig: i32) {
    ASKED_TO_END.store(true, Ordering::SeqCst);
}

/// From now on, ctrl-C, a quit, or a closed terminal only sets a flag, and
/// [`asked_to_end`] reports it. The session ends its agent before it goes.
pub fn catch_ends() {
    let handler = note_end as extern "C" fn(i32) as usize;
    unsafe {
        signal(SIGINT, handler);
        signal(SIGTERM, handler);
        signal(SIGHUP, handler);
    }
}

pub fn asked_to_end() -> bool {
    ASKED_TO_END.load(Ordering::SeqCst)
}

/// What Waldo.app reads to know whether a task is running, and how to end it. It
/// is there while a session is, and has nothing of the task in it.
pub fn task_path() -> PathBuf {
    crate::state::run_dir().join("task.json")
}

/// What Waldo.app wrote about itself, while it is open: what macOS lets it do.
pub fn app_now() -> Option<Value> {
    for e in std::fs::read_dir(crate::state::run_dir()).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let pid = name.strip_prefix("app-").and_then(|r| r.strip_suffix(".json")).and_then(|p| p.parse().ok());
        if pid.is_some_and(alive) {
            return serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok();
        }
    }
    None
}

/// Removes every file this process has in the run folder, and what a crash
/// left there. For a process that is about to go without its `Drop`s.
pub fn leave() {
    let mine = |name: &str| name.split_once('-').and_then(|(_, r)| r.split(['-', '.']).next()?.parse().ok()) == Some(me());
    for e in std::fs::read_dir(crate::state::run_dir()).into_iter().flatten().flatten() {
        if mine(&e.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    if current().is_some_and(|t| t["pid"].as_i64() == Some(i64::from(me()))) {
        let _ = std::fs::remove_file(task_path());
    }
    crate::state::sweep();
}

/// Clears the run folder of what a session that crashed left. When a session is
/// going on, only the files of dead processes go.
pub fn tidy() {
    crate::state::sweep();
    drop(Session::take());
}

/// The one session. Dropping it, or the process ending any way at all,
/// lets the next one start.
pub struct Session {
    _lock: File,
    task: PathBuf,
}

impl Session {
    /// Takes the lock, or returns None while another session holds it. What a
    /// session that crashed told is cleared.
    pub fn take() -> Option<Session> {
        let s = Session::take_in(&crate::state::dir(), &crate::state::run_dir())?;
        s.clear();
        crate::state::sweep();
        Some(s)
    }

    fn take_in(dir: &Path, run: &Path) -> Option<Session> {
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("task.lock")).ok()?;
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
            return None;
        }
        Some(Session { _lock: file, task: run.join("task.json") })
    }

    /// Says what the session is doing now, in one rename, so a reader never
    /// sees half of it. `group` is the agent's process group while a run is
    /// in flight. `box_pid` is Waldo's box while it is open.
    pub fn tell(&self, state: &str, agent: &str, group: Option<i32>, box_pid: Option<i32>) {
        self.write(&json!({
            "pid": me(),
            "group": group,
            "box": box_pid,
            "state": state,
            "agent": agent,
            "bypass": forced_bypass(),
        }));
    }

    /// Says another app's AI drives this session, over MCP. `driver` is its
    /// name for the person. Its processes are its own: nobody ends them.
    pub fn tell_driver(&self, agent: &str, driver: &str) {
        self.write(&json!({ "pid": me(), "group": null, "box": null, "state": "running", "agent": agent, "driver": driver, "bypass": forced_bypass() }));
    }

    fn write(&self, v: &Value) {
        let tmp = self.task.with_file_name(format!("task-{}.writing", me()));
        if std::fs::write(&tmp, format!("{v}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, &self.task);
        }
    }

    /// Clears what the session told, before it goes.
    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.task);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Bypass is on for this session alone, from `--bypass` or `WALDO_BYPASS`. No
/// switch file says so, and Waldo.app has to know, to show it.
fn forced_bypass() -> bool {
    crate::state::bypassed_with(|k| std::env::var(k).ok(), false)
}

/// The session running now, as `task.json` has it, if its process is alive.
pub fn current() -> Option<Value> {
    current_in(&task_path())
}

fn current_in(task: &Path) -> Option<Value> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(task).ok()?).ok()?;
    let pid = v["pid"].as_i64()? as i32;
    alive(pid).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    #[allow(clippy::disallowed_methods)] // a child that quits at once, for its pipe
    fn a_dead_reader_is_an_error_not_a_signal() {
        use std::io::Write;
        extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_GETNOSIGPIPE: i32 = 74;
        let mut child = std::process::Command::new("/usr/bin/true").stdin(std::process::Stdio::piped()).spawn().unwrap();
        let mut pipe = child.stdin.take().unwrap();
        let _ = child.wait();
        assert_eq!(unsafe { fcntl(pipe.as_raw_fd(), F_GETNOSIGPIPE) }, 0);
        outlive_reader(&pipe);
        assert_eq!(unsafe { fcntl(pipe.as_raw_fd(), F_GETNOSIGPIPE) }, 1);
        assert_eq!(pipe.write_all(b"x").unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn only_one_session_holds_the_lock() {
        let home = std::env::temp_dir().join(format!("waldo-session-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let first = Session::take_in(&home, &home).expect("the first session starts");
        // A second open of the same file is a second lock, as another process's would be.
        assert!(Session::take_in(&home, &home).is_none(), "a second session waits its turn");
        first.tell("running", "gemini", Some(4242), None);
        let v = current_in(&home.join("task.json")).expect("this process is alive");
        assert_eq!((v["state"].as_str(), v["agent"].as_str(), v["group"].as_i64()), (Some("running"), Some("gemini"), Some(4242)));
        drop(first);
        assert!(!home.join("task.json").exists(), "the end of a session clears what it told");
        // A process another test starts at this moment shares the lock until
        // it runs its own program, which closes it. Give that a moment.
        let next = (0..100).find_map(|_| Session::take_in(&home, &home).or_else(|| {
            std::thread::sleep(Duration::from_millis(10));
            None
        }));
        assert!(next.is_some(), "and the next one can start");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn processes_are_seen_for_what_they_are() {
        assert!(alive(me()));
        assert!(!alive(0) && !alive(-3) && !group_alive(1));
        assert!(group_alive(unsafe { getpgrp() }));
        assert!(!orphaned(), "the test runner is still here");
        // Ending this process's own group is never done by mistake.
        end_group(unsafe { getpgrp() }, Duration::from_millis(1));
        assert!(alive(me()));
    }
}
