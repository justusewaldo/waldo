//! `waldo do` and `waldo listen`: Waldo as the place you type a task.
//!
//! A task runs on an agent you already have, with its own login (Claude Code,
//! Antigravity CLI, or Codex), or directly in-process with your own API key
//! (`waldo key`). `waldo use`, `waldo model`, and `waldo thinking` configure
//! the provider, model, and thinking level per provider. You watch Waldo work,
//! the agent's words come from his glove, and the answer comes back where you
//! typed.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use waldo_runtime::acp::{self, AcpRun, AcpSpec};
use waldo_runtime::connector::{self, Connector, Turn};
use waldo_runtime::discovery;
use waldo_runtime::exec::Executor;
use waldo_runtime::harness::{self, Agent, Backend, Ev, Reader, Server, Target, Task, Thinking};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use waldo_runtime::overlay::{self, Asking};
use waldo_runtime::history::{self, Entry, Step};
use waldo_runtime::session::{self, Session};
use waldo_runtime::direct::{self, Heard};
use waldo_runtime::{state, store, trace};

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[allow(dead_code)]
mod overlay {
    use std::path::PathBuf;

    pub struct Settings {
        pub show: bool,
    }

    pub fn settings() -> Settings {
        Settings { show: false }
    }

    #[derive(Default)]
    pub struct Asking<'a> {
        pub answer: Option<&'a str>,
        pub via: &'a str,
        pub note: &'a str,
        pub plan: &'a str,
        pub pick: Option<PathBuf>,
        pub plans: Vec<(&'a str, &'a str)>,
        pub open_library: bool,
        pub report: Option<&'a serde_json::Value>,
    }

    pub struct Live;

    impl Live {
        pub fn start_with(_sock: PathBuf, _bypass: Option<bool>) -> Result<Live, String> {
            Err("Overlay is not supported on this platform; using terminal prompt.".into())
        }
        pub fn pid(&self) -> u32 {
            0
        }
        pub fn ask(&mut self, _asking: &Asking) -> Result<Option<String>, String> {
            Ok(None)
        }
        pub fn begin(&mut self, _task: &str, _agent: &str, _plan: &str) {}
        pub fn step(&mut self, _kind: &str, _text: &str) {}
        pub fn card(&mut self, _card: &serde_json::Value, _wait: std::time::Duration) -> Option<serde_json::Value> {
            None
        }
        pub fn end(&mut self) {}
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
use overlay::Asking;

#[derive(Debug, PartialEq)]
struct Opts {
    /// The AI or ACP harness ID asked for. None runs the one picked with `waldo use`.
    with: Option<String>,
    model: Option<String>,
    thinking: Option<Thinking>,
    bypass: Option<bool>,
    exhaust: Option<bool>,
    task: Option<String>,
    /// With a task: run it in Waldo's box, then keep the box for follow-ups.
    keep_box: bool,
    /// Open the box with the history and workflows showing.
    library: bool,
}

fn target_named(word: &str) -> Result<String, String> {
    if let Some(a) = Agent::parse(word) {
        return Ok(a.id().to_string());
    }
    let clean = word.trim();
    if !clean.is_empty() {
        if let Some(c) = connector::added(clean) {
            return Ok(c.id.to_string());
        }
        if let Some(h) = discovery::harness_by_id(clean, false) {
            return Ok(h.id);
        }
        if discovery::find_binary(&format!("{clean}-acp")).is_some() {
            return Ok(clean.to_string());
        }
    }
    Err(format!(
        "Waldo does not run on {word}. Pick claude, gemini, opencode, or codex (or grok, groq, openrouter, or an ACP harness from `waldo discover`)."
    ))
}

fn thinking_named(word: &str) -> Result<Thinking, String> {
    Thinking::parse(word).ok_or_else(|| format!("Unknown thinking level {word}. Pick off, low, medium, high, or xhigh."))
}

fn parse(args: &[String], env: impl Fn(&str) -> Option<String>) -> Result<Opts, String> {
    let mut with = match env("WALDO_WITH").filter(|w| !w.trim().is_empty()) {
        Some(w) => Some(target_named(&w)?),
        None => None,
    };
    let mut model = env("WALDO_MODEL");
    let mut thinking = match env("WALDO_THINKING").filter(|w| !w.trim().is_empty()) {
        Some(w) => Some(thinking_named(&w)?),
        None => None,
    };
    let mut bypass = match env("WALDO_BYPASS").map(|v| v.trim().to_lowercase()) {
        Some(v) if matches!(v.as_str(), "1" | "on" | "true" | "yes") => Some(true),
        Some(v) if matches!(v.as_str(), "0" | "off" | "false" | "no") => Some(false),
        _ => None,
    };
    let mut exhaust = match env("WALDO_EXHAUST").map(|v| v.trim().to_lowercase()) {
        Some(v) if matches!(v.as_str(), "1" | "on" | "true" | "yes") => Some(true),
        Some(v) if matches!(v.as_str(), "0" | "off" | "false" | "no") => Some(false),
        _ => None,
    };
    let mut keep_box = false;
    let mut library = false;
    let mut words = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--with" => {
                let word = args.get(i + 1).ok_or("--with needs an AI: claude, gemini, opencode, codex, grok, groq, or openrouter")?;
                with = Some(target_named(word)?);
                i += 2;
            }
            "--model" => {
                model = Some(args.get(i + 1).cloned().ok_or("--model needs a model name")?);
                i += 2;
            }
            "--thinking" | "--think" | "--effort" => {
                let word = args.get(i + 1).ok_or("--thinking needs off, low, medium, high, or xhigh")?;
                thinking = Some(thinking_named(word)?);
                i += 2;
            }
            "--bypass" => {
                bypass = Some(true);
                i += 1;
            }
            "--no-bypass" => {
                bypass = Some(false);
                i += 1;
            }
            "--exhaust" => {
                exhaust = Some(true);
                i += 1;
            }
            "--no-exhaust" => {
                exhaust = Some(false);
                i += 1;
            }
            "--box" => {
                keep_box = true;
                i += 1;
            }
            "--library" | "--history" => {
                library = true;
                i += 1;
            }
            word => {
                words.push(word.to_string());
                i += 1;
            }
        }
    }
    let task = Some(words.join(" ")).filter(|t| !t.trim().is_empty());
    Ok(Opts { with, model, thinking, bypass, exhaust, task, keep_box, library })
}

/// How one run ended.
struct Outcome {
    ok: bool,
    /// The stop switch ended it. The session ends with it.
    stopped: bool,
    note: String,
    answer: String,
    session: Option<String>,
    /// Every step, as the trail showed it, for the history.
    steps: Vec<Step>,
    /// The audit of an agreed job.
    report: Option<Value>,
    /// A steering note ended the run, to go on as the next user turn.
    steered: bool,
}

fn outcome() -> Outcome {
    Outcome { ok: false, stopped: false, note: String::new(), answer: String::new(), session: None, steps: Vec::new(), report: None, steered: false }
}

fn keep_step(out: &mut Outcome, kind: &str, text: &str) {
    if out.steps.len() < 400 {
        out.steps.push(Step { kind: kind.into(), text: harness::cut(text, 400) });
    }
}

/// A run that ends while Waldo has been paused past the limit ended because
/// the AI gave up on waiting, not because the task is done.
fn gave_up_waiting(out: &mut Outcome, paused: Option<Duration>) {
    if out.ok && !out.steered && paused.is_some_and(|t| t >= state::PAUSE_LIMIT) {
        out.ok = false;
        out.note = "Not finished. Waldo was paused for more than ten minutes, so the AI stopped waiting. \
Ask it to carry on when you are ready."
            .into();
        println!("{}", out.note);
    }
}

/// Writes what the agent said where the overlay reads it. One rename, so
/// the overlay never reads half of it.
fn tell(say: &Path, text: &str) {
    let tmp = say.with_extension("writing");
    let body = json!({ "text": harness::cut(text, 220) }).to_string();
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, say);
    }
}

/// Prints one event, puts the agent's words and steps by Waldo, and keeps
/// what the run's end needs.
fn told(ev: Ev, out: &mut Outcome, say: &Path, live: &mut Option<overlay::Live>) {
    match ev {
        Ev::Session(id) => out.session = Some(id),
        Ev::Say(text) => {
            keep_step(out, "say", &text);
            println!("{text}");
            tell(say, &text);
            if let Some(l) = live.as_mut() {
                l.step("say", &harness::cut(&text, 220));
            }
        }
        Ev::Tool(line) => {
            keep_step(out, "tool", &line);
            println!("  · {line}");
            if let Some(l) = live.as_mut() {
                l.step("tool", &line);
            }
        }
        Ev::ToolError(text) => {
            keep_step(out, "error", &text);
            println!("  ! {text}");
            if let Some(l) = live.as_mut() {
                l.step("error", &text);
            }
        }
        Ev::Report(report) => out.report = Some(report),
        Ev::Done { ok, note, answer } => {
            if out.report.is_some() {
                println!("{answer}");
            }
            println!("{note}");
            out.ok = ok;
            out.note = note;
            out.answer = answer;
        }
    }
}

/// The person, for a run on Google: on Waldo's screen when it is up, at the
/// terminal when it is not. A loop runs on its own, so it asks no one.
struct Person<'a> {
    out: &'a mut Outcome,
    say: &'a Path,
    live: &'a mut Option<overlay::Live>,
    alone: bool,
}

impl direct::Host for Person<'_> {
    fn event(&mut self, ev: Ev) {
        told(ev, self.out, self.say, self.live);
    }

    fn card(&mut self, card: &Value, wait: Duration) -> Heard {
        if self.alone {
            return Heard::Nobody;
        }
        let heard = match self.live.as_mut() {
            Some(l) => l.card(card, wait).map_or(Heard::Silence, Heard::Said),
            None => card_here(card),
        };
        state::audit(json!({ "event": "card", "kind": card["kind"], "answered": matches!(heard, Heard::Said(_)) }));
        trace::event("human.card", json!({ "card": card, "answer": if let Heard::Said(v) = &heard { v.clone() } else { Value::Null } }));
        heard
    }
}

/// A card at the terminal, when Waldo's screen is off.
fn card_here(card: &Value) -> Heard {
    if !std::io::stdin().is_terminal() {
        return Heard::Nobody;
    }
    let read = |prompt: &str| -> String {
        print!("{prompt} ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        line.trim().to_string()
    };
    let words = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect() };
    // A number picks an answer. Anything else is the answer.
    let choose = |question: &str, options: &[String], best: usize| -> String {
        println!("\n{question}");
        for (i, o) in options.iter().enumerate() {
            println!("  {}. {o}{}", i + 1, if i == best { " (Return picks this)" } else { "" });
        }
        let said = read(">");
        match said.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| options.get(i)) {
            Some(o) => o.clone(),
            None if said.is_empty() => options[best].clone(),
            None => said,
        }
    };
    match card["kind"].as_str().unwrap_or("") {
        "questions" => {
            let answers: Vec<String> = card["questions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|q| choose(q["question"].as_str().unwrap_or(""), &words(&q["options"]), q["best"].as_u64().unwrap_or(0) as usize))
                .collect();
            Heard::Said(json!({ "answers": answers }))
        }
        "goal" => {
            println!("\nThe goal: {}", card["title"].as_str().unwrap_or(""));
            for w in words(&card["done_when"]) {
                println!("  Done when: {w}");
            }
            for w in words(&card["off_limits"]) {
                println!("  Off limits: {w}");
            }
            let said = read("Return agrees and starts. Type a change, or no to call it off.");
            Heard::Said(match said.to_lowercase().as_str() {
                "" | "y" | "yes" => json!({ "agree": true }),
                "n" | "no" => json!({ "cancel": true }),
                _ => json!({ "change": said }),
            })
        }
        _ => {
            let options = words(&card["options"]);
            let said = choose(card["question"].as_str().unwrap_or(""), &options, card["safe"].as_u64().unwrap_or(0) as usize);
            Heard::Said(match options.iter().position(|o| *o == said) {
                Some(i) => json!({ "pick": i }),
                None => json!({ "say": said }),
            })
        }
    }
}

/// Waldo's own settings, handed on to the MCP server the agent starts:
/// where to put what the agent says, which overlay socket to join, and which
/// session it serves, so the server goes when the session does. Codex hands
/// a server only what it is given, so they go by name.
/// `steer_owner`: this session hands steering to the agent as a user turn,
/// so the server leaves the queue alone.
fn server_env(say: &Path, sock: Option<&Path>, bypass: Option<bool>, exhaust: Option<bool>, steer_owner: bool) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            k.starts_with("WALDO_")
                && !matches!(
                    k.as_str(),
                    "WALDO_WITH"
                        | "WALDO_MODEL"
                        | "WALDO_THINKING"
                        | "WALDO_BYPASS"
                        | "WALDO_EXHAUST"
                        | "WALDO_SAY"
                        | "WALDO_OWNER"
                        | "WALDO_OVERLAY_SOCK"
                        | "WALDO_STEER"
                )
        })
        .collect();
    if let Some(b) = bypass {
        env.push(("WALDO_BYPASS".into(), if b { "1" } else { "0" }.into()));
    }
    if let Some(ex) = exhaust {
        env.push(("WALDO_EXHAUST".into(), if ex { "1" } else { "0" }.into()));
    }
    env.push(("WALDO_SAY".into(), say.display().to_string()));
    if let Some(s) = sock {
        env.push(("WALDO_OVERLAY_SOCK".into(), s.display().to_string()));
    }
    env.push(("WALDO_OWNER".into(), session::me().to_string()));
    if steer_owner {
        env.push(("WALDO_STEER".into(), "owner".into()));
    }
    env.sort();
    env
}

/// What the session's watcher and its main loop share.
#[derive(Default)]
struct Shared {
    /// The agent's process group while a run is in flight.
    group: Mutex<Option<i32>>,
    /// Waldo's box while it is open.
    box_pid: Mutex<Option<i32>>,
    /// The stop switch ended the run in flight.
    stopped: AtomicBool,
    /// A steering note ended the run in flight, to go on as a user turn.
    steered: AtomicBool,
}

fn get(slot: &Mutex<Option<i32>>) -> Option<i32> {
    *slot.lock().unwrap_or_else(|e| e.into_inner())
}

fn put(slot: &Mutex<Option<i32>>, value: Option<i32>) {
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = value;
}

/// Watches over the session from beside it. The stop switch ends the run in
/// flight at once: the agent, Waldo's server under it, and Waldo on screen.
/// ctrl-C, a closed terminal, Waldo.app quitting, or Waldo.app gone ends
/// all of that, then the box, then the session itself.
fn watch(shared: Arc<Shared>, say: PathBuf, sock: PathBuf) {
    std::thread::spawn(move || {
        // What the person does while a run is traced: pause, play, and stop.
        let mut was_paused = state::paused();
        let mut was_stopped = state::stopped();
        loop {
        std::thread::sleep(Duration::from_millis(100));
        let (paused, stopped) = (state::paused(), state::stopped());
        if paused != was_paused {
            let reason = if paused { state::pause_reason() } else { String::new() };
            trace::event("human", json!({ "action": if paused { "pause" } else { "play" }, "reason": reason }));
            was_paused = paused;
        }
        if stopped != was_stopped {
            let reason = if stopped { state::stop_reason() } else { String::new() };
            trace::event("human", json!({ "action": if stopped { "stop" } else { "play" }, "reason": reason }));
            was_stopped = stopped;
        }
        let group = get(&shared.group);
        if session::asked_to_end() || session::orphaned() {
            if let Some(g) = group {
                session::end_group(g, Duration::from_millis(800));
            }
            if let Some(b) = get(&shared.box_pid) {
                session::end_process(b, Duration::from_millis(300));
            }
            let _ = std::fs::remove_file(&say);
            let _ = std::fs::remove_file(&sock);
            let _ = std::fs::remove_file(session::task_path());
            std::process::exit(130);
        }
        if let Some(g) = group {
            if state::stopped() && !shared.stopped.swap(true, Ordering::SeqCst) {
                session::end_group(g, Duration::from_millis(1500));
            } else if state::steer_waiting() && !state::stopped() && !shared.steered.swap(true, Ordering::SeqCst) {
                // The person steered. The agent's run ends here and its thread
                // goes on with their note as the next thing they said.
                state::audit(json!({ "event": "steer", "action": "interrupt run" }));
                trace::event("human", json!({ "action": "steer", "reason": "the run ends here and goes on with the note" }));
                session::end_group(g, Duration::from_millis(1500));
            }
        }
        }
    });
}

/// Where the run is: the agent, its command, Waldo as its server, and the
/// folder it starts in.
struct Run<'a> {
    target: &'a Target,
    connector: &'static Connector,
    bin: &'a Path,
    server: Server<'a>,
    dir: &'a Path,
    say: &'a Path,
}

/// One run of the agent, start to finish, told as it goes. The agent runs in
/// a process group of its own, so a stop ends it and all it started at once.
fn once(
    run: &Run,
    task: &Task,
    thinking: Thinking,
    shared: &Shared,
    session: &Session,
    live: &mut Option<overlay::Live>,
) -> Outcome {
    println!("\n> {}", task.text);
    let plan = run.target.active_plan();
    if let Some(l) = live.as_mut() {
        l.begin(task.text, run.connector.name, &plan);
    }
    let mut cmd = run.connector.run(run.bin, &Turn { task, thinking: Some(thinking), server: &run.server, dir: run.dir });
    // The whole command, prompts included, so the run can be replayed.
    trace::event(
        "cli.command",
        json!({
            "program": cmd.get_program().to_string_lossy(),
            "args": cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>(),
            "dir": run.dir.display().to_string(),
        }),
    );
    cmd.process_group(0);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    shared.stopped.store(false, Ordering::SeqCst);
    shared.steered.store(false, Ordering::SeqCst);
    let mut out = outcome();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            out.note = format!("Could not start {}: {e}", run.connector.name);
            return out;
        }
    };
    let group = child.id() as i32;
    put(&shared.group, Some(group));
    session.tell("running", run.connector.id, Some(group), live.as_ref().map(|l| l.pid() as i32));
    let errors = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = e.read_to_string(&mut text);
            text
        })
    });
    let mut reader = Reader::of(run.connector);
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            // Every line the agent prints, whole: its messages, its thinking,
            // its tool calls and their results, and its usage.
            trace::cli_line(&line);
            for ev in reader.line(&line) {
                told(ev, &mut out, run.say, live);
            }
        }
    }
    for ev in reader.end() {
        told(ev, &mut out, run.say, live);
    }
    let status = child.wait();
    put(&shared.group, None);
    // Anything the run left in its group goes with it.
    session::end_group(group, Duration::from_millis(500));
    let stderr = errors.and_then(|t| t.join().ok()).unwrap_or_default();
    if !stderr.trim().is_empty() {
        trace::event("cli.stderr", json!({ "text": stderr }));
    }
    if let Ok(s) = &status {
        trace::event("cli.exit", json!({ "code": s.code(), "success": s.success() }));
    }
    if shared.stopped.load(Ordering::SeqCst) {
        out.stopped = true;
        out.ok = false;
        out.note = "Stopped. The task ended there, and Waldo did nothing more.".into();
        println!("{}", out.note);
    } else if shared.steered.swap(false, Ordering::SeqCst) {
        out.steered = true;
        out.ok = true;
        out.note = "Steered mid task. The same thread carries on with your note.".into();
        println!("{}", out.note);
    } else if !reader.done() {
        let clean = status.map(|s| s.success()).unwrap_or(false);
        out.note = if clean {
            "The run ended without an answer.".into()
        } else {
            let tail = harness::cut(&stderr, 300);
            if tail.is_empty() { "The run was stopped.".into() } else { format!("The run failed: {tail}") }
        };
        println!("{}", out.note);
    }
    if !out.ok && !out.stopped {
        if let Some(why) = (run.connector.trouble)(&format!("{}\n{}\n{stderr}", out.note, out.answer)) {
            out.note = why.into();
            out.answer.clear();
            println!("{why}");
        }
    }
    gave_up_waiting(&mut out, state::paused_for());
    out
}

/// One in-process direct API run, start to finish, told as it goes.
#[allow(clippy::too_many_arguments)]
fn once_direct(
    agent: Agent,
    api_key: &str,
    model: &str,
    thinking: Thinking,
    task_text: &str,
    say: &Path,
    shared: &Shared,
    session: &Session,
    live: &mut Option<overlay::Live>,
    history: &mut Vec<(String, String)>,
    alone: bool,
) -> Outcome {
    println!("\n> {task_text}");
    let plan = agent.active_plan();
    if let Some(l) = live.as_mut() {
        l.begin(task_text, agent.active_name(), &plan);
    }
    shared.stopped.store(false, Ordering::SeqCst);
    let mut out = outcome();
    session.tell("running", agent.id(), None, live.as_ref().map(|l| l.pid() as i32));
    direct::run(agent, api_key, model, thinking, task_text, history, &mut Person { out: &mut out, say, live, alone });
    if shared.stopped.load(Ordering::SeqCst) || state::stopped() {
        out.stopped = true;
        out.ok = false;
        out.note = "Stopped. The task ended there, and Waldo did nothing more.".into();
        println!("{}", out.note);
    }
    gave_up_waiting(&mut out, state::paused_for());
    out
}

/// One ACP stdio harness run, start to finish, told as it goes.
#[allow(clippy::too_many_arguments)]
fn once_acp(
    target: &Target,
    spec: &AcpSpec,
    task_text: &str,
    resume: Option<&str>,
    model: Option<&str>,
    thinking: Thinking,
    server: &Server,
    say: &Path,
    shared: &Shared,
    session: &Session,
    live: &mut Option<overlay::Live>,
) -> Outcome {
    println!("\n> {task_text}");
    let plan = target.active_plan();
    if let Some(l) = live.as_mut() {
        l.begin(task_text, target.active_name(), &plan);
    }
    shared.stopped.store(false, Ordering::SeqCst);
    shared.steered.store(false, Ordering::SeqCst);
    let mut out = outcome();
    let mut spawned_group: Option<i32> = None;
    let instructions = harness::acp_instructions();
    let run = AcpRun {
        spec,
        task: task_text,
        instructions: &instructions,
        resume,
        model,
        thinking: Some(thinking),
        server,
    };
    let live_pid = live.as_ref().map(|l| l.pid() as i32);
    let res = acp::run_prompt(
        &run,
        |pgid| {
            spawned_group = Some(pgid);
            put(&shared.group, Some(pgid));
            session.tell("running", target.id(), Some(pgid), live_pid);
        },
        |ev| told(ev, &mut out, say, live),
    );
    put(&shared.group, None);
    if let Some(g) = spawned_group {
        session::end_group(g, Duration::from_millis(500));
    }
    if shared.stopped.load(Ordering::SeqCst) {
        out.stopped = true;
        out.ok = false;
        out.note = "Stopped. The task ended there, and Waldo did nothing more.".into();
        println!("{}", out.note);
    } else if shared.steered.swap(false, Ordering::SeqCst) {
        out.steered = true;
        out.ok = true;
        out.note = "Steered mid task. The same thread carries on with your note.".into();
        println!("{}", out.note);
    } else if let Err(why) = res {
        out.ok = false;
        out.note = format!("The run failed: {}", harness::cut(&why, 300));
        println!("{}", out.note);
    }
    gave_up_waiting(&mut out, state::paused_for());
    out
}

/// Asks at the terminal, when Waldo's box cannot open.
fn ask_here() -> Option<String> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    print!("What should Waldo do? ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok()?;
    Some(line.trim().to_string()).filter(|t| !t.is_empty())
}

fn overlay_sock_path() -> PathBuf {
    let candidate = state::tmp_dir().join(format!("ov-{}.sock", std::process::id()));
    if candidate.as_os_str().len() < 96 {
        candidate
    } else {
        PathBuf::from(format!("/tmp/waldo-ov-{}.sock", std::process::id()))
    }
}

/// `waldo do [TASK]`. With a task, it runs it, prints what happens, and ends.
/// With none, Waldo's box asks, and after each answer it asks again, so a
/// follow-up carries on the same thread. Esc ends it.
///
/// There is one session at a time. Each task runs on the AI asked for, or
/// else on the person's pick at that moment, so a new pick counts from the
/// next task, and a new AI starts a new thread. A stop ends the task and the
/// session at once.
pub fn run(args: &[String]) -> ExitCode {
    let opts = match parse(args, |k| std::env::var(k).ok()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    discovery::look_once();
    // Waldo's box opens with no task, and with --box or --library.
    let asking = opts.task.is_none() || opts.keep_box || opts.library;
    // One session at a time. The kernel holds the lock, so two cannot both
    // start, and a session that dies lets go of it at once.
    let Some(session) = Session::take() else {
        if let Some(b) = session::current().and_then(|v| v["box"].as_i64()) {
            session::bring_forward(b as i32);
        }
        if asking {
            return ExitCode::SUCCESS;
        }
        eprintln!("Waldo is already working on a task. Wait for it to finish, or stop it with `waldo stop`.");
        return ExitCode::from(1);
    };
    if !asking && state::stopped() {
        eprintln!("Waldo is stopped: {}. Run `waldo play`, then ask again.", state::stop_reason());
        return ExitCode::from(1);
    }
    if !asking && state::paused() {
        eprintln!("Waldo is paused. Run `waldo play`, then ask again.");
        return ExitCode::from(1);
    }
    session::lead_group();
    session::catch_ends();
    let waldo = match std::env::current_exe() {
        Ok(p) => p.canonicalize().unwrap_or(p),
        Err(e) => {
            eprintln!("Could not find this waldo: {e}");
            return ExitCode::from(1);
        }
    };
    let say = state::tmp_dir().join(format!("say-{}.json", std::process::id()));
    let sock = overlay_sock_path();
    if let Some(b) = opts.bypass {
        std::env::set_var("WALDO_BYPASS", if b { "1" } else { "0" });
    }
    if let Some(ex) = opts.exhaust {
        std::env::set_var("WALDO_EXHAUST", if ex { "1" } else { "0" });
    }
    std::env::set_var("WALDO_SAY", &say);
    let mut live = if cfg!(any(target_os = "macos", target_os = "linux")) && (asking || overlay::settings().show) {
        match overlay::Live::start_with(sock.clone(), opts.bypass) {
            Ok(l) => {
                std::env::set_var("WALDO_OVERLAY_SOCK", &sock);
                Some(l)
            }
            Err(e) => {
                if asking {
                    eprintln!("{e}");
                }
                None
            }
        }
    } else {
        None
    };
    let env = server_env(&say, live.as_ref().map(|_| sock.as_path()), opts.bypass, opts.exhaust, true);
    let shared = Arc::new(Shared::default());
    if let Some(l) = live.as_ref() {
        put(&shared.box_pid, Some(l.pid() as i32));
    }
    watch(shared.clone(), say.clone(), sock.clone());

    // The box names the AI the next task goes to, and follows the person's
    // pick while it is open, unless this session was told which AI to use.
    let pick = opts.with.is_none().then(harness::choice_file);
    // --library opens the first box with the history and workflows showing.
    let open_library = std::cell::Cell::new(opts.library);
    let ask = |live: &mut Option<overlay::Live>, answer: Option<&str>, via: &str, note: &str, report: Option<&Value>| -> Option<String> {
        let next = harness::resolve_target(opts.with.as_deref(), opts.model.as_deref(), opts.thinking).ok().map(|(t, _)| t);
        let mut plan_strings: Vec<(String, String)> = Agent::ALL
            .iter()
            .map(|a| (a.id().to_string(), a.active_plan()))
            .collect();
        for extra in discovery::extra_runnable_acp_harnesses(false) {
            let t = Target::Acp(extra);
            plan_strings.push((t.id().to_string(), t.active_plan()));
        }
        let plans_ref: Vec<(&str, &str)> = plan_strings.iter().map(|(id, p)| (id.as_str(), p.as_str())).collect();
        let current_plan = next.as_ref().map(Target::active_plan).unwrap_or_default();
        let asking = Asking {
            answer,
            via,
            note,
            plan: &current_plan,
            pick: pick.clone(),
            plans: plans_ref,
            open_library: open_library.replace(false),
            report,
        };
        if let Some(l) = live.as_mut() {
            let pid = l.pid() as i32;
            put(&shared.box_pid, Some(pid));
            session.tell("asking", next.as_ref().map(Target::id).unwrap_or(""), None, Some(pid));
            match l.ask(&asking) {
                Ok(t) => return t,
                Err(e) => eprintln!("{e}"),
            }
        }
        *live = None;
        put(&shared.box_pid, None);
        ask_here()
    };

    let mut text = match opts.task.clone() {
        Some(t) => t,
        None => match ask(&mut live, None, "", "", None) {
            Some(t) => t,
            None => return ExitCode::SUCCESS,
        },
    };
    // The AI this thread runs on, its command, and its folder.
    let mut thread: Option<(String, PathBuf, PathBuf)> = None;
    let mut last_acp_target: Option<String> = None;
    let mut resume: Option<String> = None;
    let mut direct_history: Vec<(String, String)> = Vec::new();
    let mut last_direct_agent: Option<Agent> = None;
    // The run before this one in the session, and what started this one, for the trace.
    let mut prev_trace: Option<String> = None;
    let mut trigger: Option<Value> = None;
    let origin = if asking { "box" } else { "command" };
    // This session's folder in ~/.waldo/sessions. It is made with the first run.
    let mut folder = store::SessionFolder::new(origin, json!({ "with": opts.with.clone(), "model": opts.model.clone() }));
    loop {
        let resolved = harness::resolve_target(opts.with.as_deref(), opts.model.as_deref(), opts.thinking);
        let (target, backend) = match resolved {
            Ok(r) => r,
            Err(why) => {
                eprintln!("{why}");
                if !asking {
                    return ExitCode::from(1);
                }
                match ask(&mut live, Some(&why), "", "", None) {
                    Some(next) => {
                        text = next;
                        continue;
                    }
                    None => return ExitCode::SUCCESS,
                }
            }
        };

        if asking && (state::stopped() || state::paused()) {
            state::play("a new task typed into Waldo's box");
        }
        // A note queued for a task that is over would land in the wrong one.
        let _ = state::take_steers();
        let began = state::unix_seconds();
        let clock = Instant::now();
        let trace_id = history::new_id(began, &text);
        let mut meta = run_meta(&target, &backend, &text, origin);
        meta["session"] = json!(folder.id);
        let traced;
        let run_dir;

        let (out, via_name): (Outcome, String) = match backend {
            Backend::DirectApi { key, model, thinking } => {
                let agent = target.as_agent().unwrap_or(Agent::Claude);
                last_acp_target = None;
                if last_direct_agent != Some(agent) {
                    direct_history.clear();
                    last_direct_agent = Some(agent);
                    thread = None;
                    resume = None;
                    println!(
                        "Waldo runs this on {} ({model}, thinking: {}) with your API key.",
                        agent.active_name(),
                        thinking.id()
                    );
                }
                let continues = !direct_history.is_empty();
                run_dir = folder.run_dir(&trace_id);
                traced = trace::begin(&trace_id, &run_dir, with_links(meta, None, continues, prev_trace.as_deref(), trigger.take()));
                let o = once_direct(
                    agent,
                    &key,
                    &model,
                    thinking,
                    &text,
                    &say,
                    &shared,
                    &session,
                    &mut live,
                    &mut direct_history,
                    false,
                );
                (o, agent.active_name().to_string())
            }
            Backend::Cli { bin, model, thinking } => {
                let connector = target.connector().unwrap_or(Agent::Claude.connector());
                last_direct_agent = None;
                last_acp_target = None;
                direct_history.clear();
                let dir = match &thread {
                    Some((id, _, d)) if id == connector.id => d.clone(),
                    _ => match (connector.prepare)(&bin, &Server { waldo: &waldo, env: &env }) {
                        Ok(d) => d,
                        Err(why) => {
                            eprintln!("{why}");
                            if !asking {
                                return ExitCode::from(1);
                            }
                            match ask(&mut live, Some(&why), "", "", None) {
                                Some(next) => {
                                    text = next;
                                    continue;
                                }
                                None => return ExitCode::SUCCESS,
                            }
                        }
                    },
                };
                if thread.as_ref().map(|t| t.0.as_str()) != Some(connector.id) {
                    resume = None;
                    println!("Waldo runs this on {}, on your {} plan.", connector.name, connector.plan);
                }
                thread = Some((connector.id.to_string(), bin.clone(), dir.clone()));
                run_dir = folder.run_dir(&trace_id);
                traced = trace::begin(
                    &trace_id,
                    &run_dir,
                    with_links(meta, resume.as_deref(), resume.is_some(), prev_trace.as_deref(), trigger.take()),
                );
                let run = Run { target: &target, connector, bin: &bin, server: Server { waldo: &waldo, env: &env }, dir: &dir, say: &say };
                let task = Task { text: &text, resume: resume.as_deref(), model: model.as_deref() };
                let o = once(&run, &task, thinking, &shared, &session, &mut live);
                resume = o.session.clone().or(resume);
                (o, connector.name.to_string())
            }
            Backend::Acp { spec, model, thinking } => {
                last_direct_agent = None;
                direct_history.clear();
                thread = None;
                if last_acp_target.as_deref() != Some(target.id()) {
                    resume = None;
                    last_acp_target = Some(target.id().to_string());
                    let model_note = model.as_deref().map(|m| format!(" ({m})")).unwrap_or_default();
                    println!("Waldo runs this on {}{model_note} over ACP.", target.name());
                }
                run_dir = folder.run_dir(&trace_id);
                traced = trace::begin(
                    &trace_id,
                    &run_dir,
                    with_links(meta, resume.as_deref(), resume.is_some(), prev_trace.as_deref(), trigger.take()),
                );
                let srv = Server { waldo: &waldo, env: &env };
                let o = once_acp(
                    &target,
                    &spec,
                    &text,
                    resume.as_deref(),
                    model.as_deref(),
                    thinking,
                    &srv,
                    &say,
                    &shared,
                    &session,
                    &mut live,
                );
                resume = o.session.clone().or(resume);
                (o, target.name().to_string())
            }
        };

        let _ = std::fs::remove_file(&say);
        // Steering the agent never read in this run goes on as the next user
        // turn on the same thread. A stop ends the task, and the notes with it.
        let late = state::take_steers();
        let late = if out.stopped { Vec::new() } else { late };
        if !late.is_empty() {
            trace::event("human.steer", json!({ "notes": late, "delivery": "user turn" }));
        }
        // The trace's summary first, so the transcript can say what the run used.
        if traced {
            trace::finish(outcome_json(&out, !late.is_empty()));
        }
        remember(&trace_id, &folder.id, &text, target.id(), &via_name, began, clock, &out);
        folder.add_run(store::run_entry(&trace_id, &store::read_json(&run_dir.join("run.json")).unwrap_or_default()));
        prev_trace = Some(trace_id);
        if out.stopped {
            // A stop ends the task and the session with it. Nothing more opens.
            return ExitCode::SUCCESS;
        }
        if !late.is_empty() {
            text = late_steer(&late);
            trigger = Some(json!({ "kind": "steer", "notes": late }));
            println!("Steering: the same thread carries on with your note.");
            continue;
        }
        if !asking {
            return if out.ok { ExitCode::SUCCESS } else { ExitCode::from(1) };
        }
        let shown = if out.answer.is_empty() { out.note.clone() } else { out.answer };
        match ask(&mut live, Some(&shown), &via_name, &out.note, out.report.as_ref()) {
            Some(next) => text = next,
            None => return ExitCode::SUCCESS,
        }
    }
}

/// The next user turn, from steering: the person's own words, said mid task.
fn late_steer(notes: &[String]) -> String {
    let mut s = String::from(
        "I'm steering you mid task. Your last run was cut short so you get this now. Carry on with the task, with this change:",
    );
    for n in notes {
        s.push(' ');
        s.push_str(n.trim());
    }
    s
}

/// What a run's trace starts with: the task and what it runs on.
fn run_meta(target: &Target, backend: &Backend, task: &str, origin: &str) -> Value {
    let fallback_model = || -> String {
        target
            .as_agent()
            .map(|a| a.resolve_model(None, false))
            .unwrap_or_default()
    };
    let (mode, model, thinking) = match backend {
        Backend::DirectApi { model, thinking, .. } => ("api", model.clone(), *thinking),
        Backend::Cli { model, thinking, .. } => ("cli", model.clone().unwrap_or_else(fallback_model), *thinking),
        Backend::Acp { model, thinking, .. } => ("acp", model.clone().unwrap_or_else(fallback_model), *thinking),
    };
    json!({
        "task": task,
        "agent": target.id(),
        "runner": if mode == "api" { target.active_name() } else { target.name() },
        "plan": if mode == "api" { target.active_plan() } else { target.plan().to_string() },
        "mode": mode,
        "model": model,
        "thinking": thinking.id(),
        "origin": origin,
    })
}

/// Links a run to its thread: the agent's session it resumes, whether it
/// carries on a conversation, the run before it, and what started it.
fn with_links(mut meta: Value, thread: Option<&str>, continues: bool, prev: Option<&str>, trigger: Option<Value>) -> Value {
    meta["thread"] = json!(thread);
    meta["continues"] = json!(continues);
    meta["prev"] = json!(prev);
    meta["trigger"] = trigger.unwrap_or(Value::Null);
    meta
}

/// How a run ended, for its trace.
fn outcome_json(out: &Outcome, steered_late: bool) -> Value {
    json!({
        "ok": out.ok,
        "stopped": out.stopped,
        "steered": out.steered || steered_late,
        "note": out.note,
        "answer": out.answer,
        "report": out.report,
        "session": out.session,
        "steps": out.steps.iter().filter(|s| s.kind == "tool").count(),
        "tool_errors": out.steps.iter().filter(|s| s.kind == "error").count(),
    })
}

/// Puts one finished task in the history, with the steering typed during it:
/// a line in history.jsonl, and its record and transcript in its run's folder.
/// Its id is its run's id.
#[allow(clippy::too_many_arguments)]
fn remember(id: &str, session: &str, task: &str, agent_id: &str, via: &str, began: u64, clock: Instant, out: &Outcome) {
    if task.trim().is_empty() {
        return;
    }
    let steers: Vec<String> = state::steers_since(began).into_iter().map(|(_, t)| t).collect();
    let mut steps = out.steps.clone();
    for n in &steers {
        steps.push(Step { kind: "steer".into(), text: n.clone() });
    }
    history::record(&Entry {
        id: id.to_string(),
        session: session.to_string(),
        started: began,
        ms: clock.elapsed().as_millis() as u64,
        task: task.to_string(),
        agent: agent_id.to_string(),
        via: via.to_string(),
        ok: out.ok,
        stopped: out.stopped,
        note: out.note.clone(),
        answer: out.answer.clone(),
        steps,
        step_count: 0,
        steers,
        again: out.report.as_ref().and_then(|r| r["again"].as_str()).unwrap_or("").to_string(),
    });
}

// ---- `waldo loop`: one primitive runtime loop -----------------------------

#[derive(Debug, PartialEq)]
struct LoopOpts {
    base: Opts,
    every: Duration,
    times: Option<usize>,
    on_change: bool,
    watch_app: Option<String>,
    until: Option<String>,
    from: Option<PathBuf>,
    checkpoint: Option<PathBuf>,
    resume_thread: bool,
}

fn parse_duration(raw: &str) -> Result<Duration, String> {
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return Err("duration cannot be empty (examples: 5s, 2m, 500ms)".into());
    }
    if let Some(ms) = s.strip_suffix("ms") {
        let n: u64 = ms.trim().parse().map_err(|_| format!("invalid duration \"{raw}\""))?;
        return Ok(Duration::from_millis(n));
    }
    if let Some(h) = s.strip_suffix('h') {
        let n: u64 = h.trim().parse().map_err(|_| format!("invalid duration \"{raw}\""))?;
        return Ok(Duration::from_secs(n.saturating_mul(3600)));
    }
    if let Some(m) = s.strip_suffix('m') {
        let n: u64 = m.trim().parse().map_err(|_| format!("invalid duration \"{raw}\""))?;
        return Ok(Duration::from_secs(n.saturating_mul(60)));
    }
    let secs = s.strip_suffix('s').unwrap_or(&s);
    let n: u64 = secs.trim().parse().map_err(|_| format!("invalid duration \"{raw}\""))?;
    Ok(Duration::from_secs(n))
}

fn parse_loop(args: &[String], env: impl Fn(&str) -> Option<String>) -> Result<LoopOpts, String> {
    let mut every: Option<Duration> = None;
    let mut times: Option<usize> = None;
    let mut on_change = false;
    let mut watch_app: Option<String> = None;
    let mut until: Option<String> = None;
    let mut from: Option<PathBuf> = None;
    let mut checkpoint: Option<PathBuf> = None;
    let mut resume_thread = false;
    let mut rest: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--every" => {
                let v = args.get(i + 1).ok_or("--every needs a duration like 5s or 2m")?;
                every = Some(parse_duration(v)?);
                i += 2;
            }
            "--times" | "-n" => {
                let v = args.get(i + 1).ok_or("--times needs a positive integer")?;
                let n: usize = v.trim().parse().map_err(|_| format!("invalid --times \"{v}\""))?;
                if n == 0 {
                    return Err("--times must be at least 1".into());
                }
                times = Some(n);
                i += 2;
            }
            "--on-change" | "--watch" => {
                on_change = true;
                i += 1;
            }
            "--app" => {
                let v = args.get(i + 1).ok_or("--app needs an application name")?;
                watch_app = Some(v.clone());
                on_change = true;
                i += 2;
            }
            "--until" => {
                let v = args.get(i + 1).ok_or("--until needs a match string")?;
                until = Some(v.clone());
                i += 2;
            }
            "--from" => {
                let v = args.get(i + 1).ok_or("--from needs a file path")?;
                from = Some(PathBuf::from(v));
                i += 2;
            }
            "--checkpoint" => {
                let v = args.get(i + 1).ok_or("--checkpoint needs a file path")?;
                checkpoint = Some(PathBuf::from(v));
                i += 2;
            }
            "--resume-thread" => {
                resume_thread = true;
                i += 1;
            }
            other => {
                rest.push(other.to_string());
                i += 1;
            }
        }
    }

    let base = parse(&rest, env)?;
    if base.task.is_none() {
        return Err(
            "usage: waldo loop [--every 5s] [--times N] [--on-change [--app APP]] [--until TEXT] [--from FILE] [--checkpoint FILE] TASK"
                .into(),
        );
    }
    let default_every = if from.is_some() { Duration::from_secs(0) } else { Duration::from_secs(5) };
    Ok(LoopOpts {
        base,
        every: every.unwrap_or(default_every),
        times,
        on_change,
        watch_app,
        until,
        from,
        checkpoint,
        resume_thread,
    })
}

fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn expand_task(template: &str, item: Option<&str>, index: usize) -> String {
    let mut s = template.replace("{{i}}", &index.to_string());
    if let Some(it) = item {
        if s.contains("{{item}}") {
            s = s.replace("{{item}}", it);
        } else {
            s.push_str(": ");
            s.push_str(it);
        }
    }
    s
}

fn load_lines(path: &Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect())
}

fn load_checkpoint(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

fn append_checkpoint(path: &Path, item: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{item}");
    }
}

fn sleep_interruptible(dur: Duration) -> bool {
    if dur.is_zero() {
        return !state::stopped() && !session::asked_to_end();
    }
    let end = Instant::now() + dur;
    while Instant::now() < end {
        if state::stopped() || session::asked_to_end() {
            return false;
        }
        let left = end.saturating_duration_since(Instant::now());
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
    !state::stopped() && !session::asked_to_end()
}

/// `waldo loop`: one primitive runtime loop for watchers, checkpointed batches,
/// and assertion-driven QA runs. Reuses one session lock, one live hand overlay,
/// and zero-token AT-SPI perception when `--on-change` is set.
pub fn run_loop(args: &[String]) -> ExitCode {
    let opts = match parse_loop(args, |k| std::env::var(k).ok()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    discovery::look_once();
    let template = opts.base.task.clone().unwrap_or_default();

    let items: Option<Vec<String>> = match &opts.from {
        Some(p) => match load_lines(p) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(2);
            }
        },
        None => None,
    };

    let mut done_set = opts.checkpoint.as_deref().map(load_checkpoint).unwrap_or_default();
    let pending_items: Option<Vec<String>> = items.map(|all| {
        let total = all.len();
        let rem: Vec<String> = all.into_iter().filter(|it| !done_set.contains(it)).collect();
        let already = total.saturating_sub(rem.len());
        if already > 0 {
            println!("[loop] skipped {already} already-completed item(s) from checkpoint.");
        }
        rem
    });
    if let Some(ref rem) = pending_items {
        if rem.is_empty() {
            println!("[loop] all items already completed in checkpoint.");
            return ExitCode::SUCCESS;
        }
    }

    let Some(session) = Session::take() else {
        eprintln!("Waldo is already working on a task. Wait for it to finish, or stop it with `waldo stop`.");
        return ExitCode::from(1);
    };
    if state::stopped() {
        eprintln!("Waldo is stopped: {}. Run `waldo play`, then try again.", state::stop_reason());
        return ExitCode::from(1);
    }

    session::lead_group();
    session::catch_ends();
    let waldo = match std::env::current_exe() {
        Ok(p) => p.canonicalize().unwrap_or(p),
        Err(e) => {
            eprintln!("Could not find this waldo: {e}");
            return ExitCode::from(1);
        }
    };
    let say = state::tmp_dir().join(format!("say-{}.json", std::process::id()));
    let sock = overlay_sock_path();
    if let Some(b) = opts.base.bypass {
        std::env::set_var("WALDO_BYPASS", if b { "1" } else { "0" });
    }
    if let Some(ex) = opts.base.exhaust {
        std::env::set_var("WALDO_EXHAUST", if ex { "1" } else { "0" });
    }
    std::env::set_var("WALDO_SAY", &say);

    let mut live = if cfg!(any(target_os = "macos", target_os = "linux")) && overlay::settings().show {
        match overlay::Live::start_with(sock.clone(), opts.base.bypass) {
            Ok(l) => {
                std::env::set_var("WALDO_OVERLAY_SOCK", &sock);
                Some(l)
            }
            Err(_) => None,
        }
    } else {
        None
    };
    let env = server_env(&say, live.as_ref().map(|_| sock.as_path()), opts.base.bypass, opts.base.exhaust, false);
    let shared = Arc::new(Shared::default());
    if let Some(l) = live.as_ref() {
        put(&shared.box_pid, Some(l.pid() as i32));
    }
    watch(shared.clone(), say.clone(), sock.clone());

    let started = Instant::now();
    // The loop's folder in ~/.waldo/sessions: one run per tick that ran.
    let mut folder = store::SessionFolder::new("loop", json!({ "task": template, "every_ms": opts.every.as_millis() as u64 }));
    let mut watcher: Option<Executor> = opts.on_change.then(Executor::new);
    let mut last_hash: Option<u64> = None;
    let mut thread: Option<(String, PathBuf, PathBuf)> = None;
    let mut last_acp_target: Option<String> = None;
    let mut resume: Option<String> = None;
    let mut direct_history: Vec<(String, String)> = Vec::new();
    let mut last_direct_agent: Option<Agent> = None;

    let mut tick: usize = 0;
    let mut item_idx: usize = 0;
    let mut ran: usize = 0;
    let mut skipped: usize = 0;
    let mut failed: usize = 0;

    loop {
        if state::stopped() || session::asked_to_end() {
            break;
        }
        while state::paused() {
            if state::stopped() || session::asked_to_end() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if state::stopped() || session::asked_to_end() {
            break;
        }
        if let Some(max_ticks) = opts.times {
            if tick >= max_ticks {
                break;
            }
        }
        let current_item: Option<String> = match &pending_items {
            Some(list) => {
                if item_idx >= list.len() {
                    break;
                }
                let it = list[item_idx].clone();
                item_idx += 1;
                Some(it)
            }
            None => None,
        };
        tick += 1;

        // Zero-token AT-SPI perception guard when `--on-change` is set.
        if let Some(exec) = watcher.as_mut() {
            let mut see_args = json!({ "screenshot": false });
            if let Some(ref app) = opts.watch_app {
                see_args["app"] = json!(app);
            }
            let snap = exec.call("see", &see_args);
            let h = fnv1a64(&snap.text);
            match last_hash {
                None => {
                    last_hash = Some(h);
                    skipped += 1;
                    println!("[loop tick {tick}] baseline captured (0 tokens)");
                    state::audit(json!({ "event": "loop_tick", "tick": tick, "action": "baseline", "hash": format!("{h:016x}") }));
                    if opts.times.is_some_and(|m| tick >= m) {
                        break;
                    }
                    if !sleep_interruptible(opts.every) {
                        break;
                    }
                    continue;
                }
                Some(prev) if prev == h => {
                    skipped += 1;
                    println!("[loop tick {tick}] unchanged, skipped (0 tokens)");
                    state::audit(json!({ "event": "loop_tick", "tick": tick, "action": "skipped", "hash": format!("{h:016x}") }));
                    if opts.times.is_some_and(|m| tick >= m) {
                        break;
                    }
                    if !sleep_interruptible(opts.every) {
                        break;
                    }
                    continue;
                }
                Some(_) => {
                    last_hash = Some(h);
                    println!("[loop tick {tick}] change detected, waking agent");
                }
            }
        }

        let resolved = harness::resolve_target(opts.base.with.as_deref(), opts.base.model.as_deref(), opts.base.thinking);
        let (target, backend) = match resolved {
            Ok(r) => r,
            Err(why) => {
                eprintln!("{why}");
                failed += 1;
                break;
            }
        };

        let text = expand_task(&template, current_item.as_deref(), tick);
        let tick_t0 = Instant::now();
        println!("[loop tick {tick}] running");
        let trace_id = history::new_id(state::unix_seconds(), &text);
        let mut meta = run_meta(&target, &backend, &text, "loop");
        meta["session"] = json!(folder.id);
        let tick_trigger = json!({ "kind": "loop", "tick": tick, "item": current_item });
        let traced;
        let run_dir;
        let out = match backend {
            Backend::DirectApi { key, model, thinking } => {
                let agent = target.as_agent().unwrap_or(Agent::Claude);
                last_acp_target = None;
                if !opts.resume_thread || last_direct_agent != Some(agent) {
                    direct_history.clear();
                    last_direct_agent = Some(agent);
                }
                run_dir = folder.run_dir(&trace_id);
                traced = trace::begin(&trace_id, &run_dir, with_links(meta, None, !direct_history.is_empty(), None, Some(tick_trigger.clone())));
                once_direct(
                    agent,
                    &key,
                    &model,
                    thinking,
                    &text,
                    &say,
                    &shared,
                    &session,
                    &mut live,
                    &mut direct_history,
                    true,
                )
            }
            Backend::Cli { bin, model, thinking } => {
                let connector = target.connector().unwrap_or(Agent::Claude.connector());
                last_acp_target = None;
                let dir = match &thread {
                    Some((id, _, d)) if id == connector.id => d.clone(),
                    _ => match (connector.prepare)(&bin, &Server { waldo: &waldo, env: &env }) {
                        Ok(d) => d,
                        Err(why) => {
                            eprintln!("{why}");
                            failed += 1;
                            break;
                        }
                    },
                };
                if thread.as_ref().map(|t| t.0.as_str()) != Some(connector.id) {
                    resume = None;
                    println!("Waldo loops on {}, on your {} plan.", connector.name, connector.plan);
                }
                thread = Some((connector.id.to_string(), bin.clone(), dir.clone()));
                let run = Run { target: &target, connector, bin: &bin, server: Server { waldo: &waldo, env: &env }, dir: &dir, say: &say };
                let use_resume = if opts.resume_thread { resume.as_deref() } else { None };
                run_dir = folder.run_dir(&trace_id);
                traced = trace::begin(&trace_id, &run_dir, with_links(meta, use_resume, use_resume.is_some(), None, Some(tick_trigger.clone())));
                let task = Task { text: &text, resume: use_resume, model: model.as_deref() };
                let o = once(&run, &task, thinking, &shared, &session, &mut live);
                if opts.resume_thread {
                    resume = o.session.clone().or(resume);
                }
                o
            }
            Backend::Acp { spec, model, thinking } => {
                last_direct_agent = None;
                direct_history.clear();
                thread = None;
                if last_acp_target.as_deref() != Some(target.id()) {
                    resume = None;
                    last_acp_target = Some(target.id().to_string());
                    println!("Waldo loops on {} over ACP.", target.name());
                }
                let use_resume = if opts.resume_thread { resume.as_deref() } else { None };
                run_dir = folder.run_dir(&trace_id);
                traced = trace::begin(&trace_id, &run_dir, with_links(meta, use_resume, use_resume.is_some(), None, Some(tick_trigger.clone())));
                let srv = Server { waldo: &waldo, env: &env };
                let o = once_acp(
                    &target,
                    &spec,
                    &text,
                    use_resume,
                    model.as_deref(),
                    thinking,
                    &srv,
                    &say,
                    &shared,
                    &session,
                    &mut live,
                );
                if opts.resume_thread {
                    resume = o.session.clone().or(resume);
                }
                o
            }
        };
        let _ = std::fs::remove_file(&say);
        if traced {
            trace::finish(outcome_json(&out, false));
        }
        // A tick's run keeps its record in its folder, traced or not.
        store::merge_json(
            &run_dir.join("run.json"),
            &json!({
                "id": trace_id,
                "session": folder.id,
                "task": text,
                "trigger": tick_trigger,
                "ok": out.ok,
                "stopped": out.stopped,
                "note": out.note,
                "answer": out.answer,
            }),
        );
        folder.add_run(store::run_entry(&trace_id, &store::read_json(&run_dir.join("run.json")).unwrap_or_default()));

        ran += 1;
        if !out.ok {
            failed += 1;
        }
        // Re-baseline after our own act so Waldo does not re-trigger on his own changes.
        if let Some(exec) = watcher.as_mut() {
            let mut see_args = json!({ "screenshot": false });
            if let Some(ref app) = opts.watch_app {
                see_args["app"] = json!(app);
            }
            let after = exec.call("see", &see_args);
            last_hash = Some(fnv1a64(&after.text));
        }
        state::audit(json!({
            "event": "loop_tick",
            "tick": tick,
            "action": "ran",
            "ok": out.ok,
            "stopped": out.stopped,
            "ms": tick_t0.elapsed().as_millis() as u64,
            "item": current_item,
        }));

        if out.ok {
            if let (Some(cp), Some(it)) = (opts.checkpoint.as_deref(), current_item.as_deref()) {
                append_checkpoint(cp, it);
                done_set.insert(it.to_string());
            }
        }
        if out.stopped {
            break;
        }
        if let Some(ref needle) = opts.until {
            let hay = if out.answer.is_empty() { &out.note } else { &out.answer };
            if hay.to_lowercase().contains(&needle.to_lowercase()) {
                println!("[loop] matched --until \"{needle}\" on tick {tick}.");
                break;
            }
        }

        // Check whether another tick will actually happen before sleeping.
        if opts.times.is_some_and(|m| tick >= m) {
            break;
        }
        if pending_items.as_ref().is_some_and(|l| item_idx >= l.len()) {
            break;
        }
        if opts.every >= Duration::from_secs(3) {
            if let Some(l) = live.as_mut() {
                l.end();
            }
        }
        if !sleep_interruptible(opts.every) {
            break;
        }
    }

    println!(
        "Loop finished: {ran} ran, {skipped} skipped, {failed} failed ({:.1}s).",
        started.elapsed().as_secs_f64()
    );
    if failed == 0 || state::stopped() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// `waldo listen`: control-option-W anywhere opens Waldo's box. It runs
/// until ctrl-C. Started from a terminal, its tasks use that terminal's grants.
#[cfg(target_os = "macos")]
pub fn listen(_args: &[String]) -> ExitCode {
    // Two listeners would both answer control-option-W, and two boxes would open.
    if waldo_runtime::apps::running().iter().any(|a| a.bundle == "com.justusewaldo.waldo") {
        println!("Waldo.app is running, and it already listens for control-option-W.");
        return ExitCode::SUCCESS;
    }
    let waldo = match std::env::current_exe() {
        Ok(p) => p.canonicalize().unwrap_or(p),
        Err(e) => {
            eprintln!("Could not find this waldo: {e}");
            return ExitCode::from(1);
        }
    };
    println!("Listening. Press control-option-W anywhere to ask Waldo. Press ctrl-C here to stop.");
    match overlay::listen(&waldo) {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| owned.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone())
    }

    #[test]
    fn a_run_that_gave_up_on_a_long_pause_is_not_done() {
        let run = || Outcome { ok: true, note: "Done in 700 seconds, 4 turns.".into(), answer: "I am waiting for you.".into(), ..outcome() };
        let after = |mut out: Outcome, paused: Option<Duration>| {
            gave_up_waiting(&mut out, paused);
            (out.ok, out.note)
        };
        assert!(after(run(), None).0);
        assert!(after(run(), Some(Duration::from_secs(5))).0, "paused as it finished");
        let (ok, note) = after(run(), Some(state::PAUSE_LIMIT));
        assert!(!ok && note.starts_with("Not finished."), "{note}");
        assert!(after(Outcome { steered: true, ..run() }, Some(state::PAUSE_LIMIT)).0, "steering carries the task on");
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_words_are_the_task_and_flags_are_not() {
        let o = parse(&args(&["send", "Dana", "the", "total"]), env(&[])).unwrap();
        assert_eq!(o, Opts { with: None, model: None, thinking: None, bypass: None, exhaust: None, task: Some("send Dana the total".into()), keep_box: false, library: false });
        let o = parse(&args(&["--box", "rename", "the", "files"]), env(&[])).unwrap();
        assert!(o.keep_box && !o.library && o.task.as_deref() == Some("rename the files"));
        assert!(parse(&args(&["--library"]), env(&[])).unwrap().library);
        let o = parse(&args(&["--model", "opus", "open", "Notes", "--with", "Claude"]), env(&[])).unwrap();
        assert_eq!((o.model.as_deref(), o.with.as_deref(), o.task.as_deref()), (Some("opus"), Some("claude"), Some("open Notes")));
        let o = parse(&args(&["--with", "gemini", "find", "a", "car"]), env(&[])).unwrap();
        assert_eq!((o.with.as_deref(), o.task.as_deref()), (Some("gemini"), Some("find a car")));
        let o = parse(&args(&["--with", "opencode", "check", "apps"]), env(&[])).unwrap();
        assert_eq!((o.with.as_deref(), o.task.as_deref()), (Some("opencode"), Some("check apps")));
        let o = parse(&args(&["--thinking", "off", "--with", "groq", "open", "Safari"]), env(&[])).unwrap();
        assert_eq!((o.thinking, o.with.as_deref(), o.task.as_deref()), (Some(Thinking::Off), Some("groq"), Some("open Safari")));
        let o = parse(&args(&["--thinking", "xhigh", "--with", "grok", "check", "Notes"]), env(&[])).unwrap();
        assert_eq!((o.thinking, o.with.as_deref(), o.task.as_deref()), (Some(Thinking::XHigh), Some("grok"), Some("check Notes")));
        let o = parse(&args(&["--bypass", "empty", "trash"]), env(&[])).unwrap();
        assert_eq!((o.bypass, o.task.as_deref()), (Some(true), Some("empty trash")));
        let o = parse(&args(&["--no-bypass", "empty", "trash"]), env(&[("WALDO_BYPASS", "1")])).unwrap();
        assert_eq!((o.bypass, o.task.as_deref()), (Some(false), Some("empty trash")));
        let o = parse(&args(&["--no-exhaust", "open", "mail"]), env(&[])).unwrap();
        assert_eq!((o.exhaust, o.task.as_deref()), (Some(false), Some("open mail")));
        assert_eq!(parse(&args(&["--with", "chatgpt", "x"]), env(&[])).unwrap().with.as_deref(), Some("codex"));
        assert_eq!(parse(&args(&["--with", "openrouter", "x"]), env(&[])).unwrap().with.as_deref(), Some("openrouter"));
        assert!(parse(&args(&["--with", "cursor", "x"]), env(&[])).unwrap_err().contains("claude, gemini, opencode, or codex"));
        assert!(parse(&args(&["--with"]), env(&[])).is_err());
    }

    #[test]
    fn no_words_means_waldo_asks() {
        assert_eq!(parse(&args(&[]), env(&[])).unwrap().task, None);
        assert_eq!(parse(&args(&["  "]), env(&[])).unwrap().task, None);
    }

    #[test]
    fn the_environment_sets_the_defaults() {
        let o = parse(&args(&["x"]), env(&[("WALDO_MODEL", "sonnet"), ("WALDO_WITH", "claude-code"), ("WALDO_BYPASS", "on")])).unwrap();
        assert_eq!((o.model.as_deref(), o.with.as_deref(), o.bypass), (Some("sonnet"), Some("claude"), Some(true)));
        let o = parse(&args(&["--with", "codex", "x"]), env(&[("WALDO_WITH", "agy")])).unwrap();
        assert_eq!(o.with.as_deref(), Some("codex"), "the flag wins over the environment");
        assert_eq!(parse(&args(&["x"]), env(&[("WALDO_WITH", "agy")])).unwrap().with.as_deref(), Some("gemini"));
        assert!(parse(&args(&["--model"]), env(&[])).is_err());
    }

    #[test]
    fn the_server_hears_where_to_speak_and_whose_it_is() {
        let env = server_env(Path::new("/tmp/say-1.json"), Some(Path::new("/tmp/ov-1.sock")), Some(true), Some(false), true);
        let get = |k: &str| env.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        assert_eq!(get("WALDO_SAY"), Some("/tmp/say-1.json"));
        assert_eq!(get("WALDO_OVERLAY_SOCK"), Some("/tmp/ov-1.sock"));
        assert_eq!(get("WALDO_BYPASS"), Some("1"));
        assert_eq!(get("WALDO_EXHAUST"), Some("0"));
        assert_eq!(get("WALDO_STEER"), Some("owner"), "waldo do hands steering over as a user turn");
        assert_eq!(get("WALDO_OWNER"), Some(session::me().to_string().as_str()), "the server goes when this session does");
        assert!(get("WALDO_WITH").is_none() && get("WALDO_MODEL").is_none());
        assert_eq!(env.iter().filter(|(k, _)| k == "WALDO_OWNER").count(), 1);
    }

    #[test]
    fn what_the_agent_says_lands_whole() {
        let dir = std::env::temp_dir().join(format!("waldo-say-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let say = dir.join("say.json");
        tell(&say, "Picking the vendor now.");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&say).unwrap()).unwrap();
        assert_eq!(v["text"], "Picking the vendor now.");
        assert!(!dir.join("say.writing").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loop_durations_and_flags_parse_cleanly() {
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("10").unwrap(), Duration::from_secs(10));
        assert_eq!(parse_duration("15s").unwrap(), Duration::from_secs(15));
        assert_eq!(parse_duration("2m").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_duration("1h").unwrap(), Duration::from_secs(3600));
        assert!(parse_duration("soon").is_err());

        let o = parse_loop(
            &args(&["--every", "2m", "-n", "4", "--app", "Zen", "--until", "PASS", "--model", "neon", "check", "site"]),
            env(&[]),
        )
        .unwrap();
        assert_eq!(o.every, Duration::from_secs(120));
        assert_eq!(o.times, Some(4));
        assert!(o.on_change);
        assert_eq!(o.watch_app.as_deref(), Some("Zen"));
        assert_eq!(o.until.as_deref(), Some("PASS"));
        assert_eq!(o.base.model.as_deref(), Some("neon"));
        assert_eq!(o.base.task.as_deref(), Some("check site"));
    }

    #[test]
    fn loop_template_expansion_and_hash_are_deterministic() {
        assert_eq!(expand_task("Run {{i}}: {{item}}", Some("42*7"), 3), "Run 3: 42*7");
        assert_eq!(expand_task("Solve", Some("1+1"), 1), "Solve: 1+1");
        assert_eq!(fnv1a64("same state"), fnv1a64("same state"));
        assert_ne!(fnv1a64("state a"), fnv1a64("state b"));
    }
}
