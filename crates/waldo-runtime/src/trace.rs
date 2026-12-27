//! LLM traces: what every model saw, said, and did, for usage tracking,
//! training data, and measuring what Waldo can do.
//!
//! Recording is off until the person turns it on with `waldo traces on`, or
//! `WALDO_TRACE=on`, because a trace holds pictures of their screen. With it
//! off, a run still leaves its `run.json`, its `transcript.md`, and its line
//! in the usage ledger. It leaves no `events.jsonl` and no screenshot.
//!
//! A trace is one run of one task. It lives in the run's folder in the store,
//! `~/.waldo/sessions/<session>/runs/<run>/` (see [`crate::store`]), beside
//! the run's `run.json` and `transcript.md`. The run's id is the same id the
//! task history uses.
//!
//! - `events.jsonl`: one event per line, in the order they happened. Every
//!   line has `ts` (UTC), `t` (unix milliseconds), `trace`, `kind`, and
//!   `pid`. Durations are `took_ms`. Model
//!   requests and responses with their token usage, every line an agent's
//!   command line printed, every tool call with its full result, and every
//!   time the person stepped in: pause, play, stop, steering, and the answers
//!   to hard stops.
//! - `shots/`: the screenshots the model saw, named for their content, so one
//!   screenshot is kept once. Events point at them as `@shots/<name>`.
//! - `run.json`: how the run went, what it used, and what it did. The task
//!   history adds the task, the answer, and every step.
//!
//! `~/.waldo/usage.jsonl` gets one line per run: tokens, cost, time, and outcome.
//!
//! API keys, private keys, and Waldo's steering mark are scrubbed from every
//! line before it is written. Text typed into a password field is masked.
//!
//! Three kinds of process write traces. `waldo do` starts each run's trace
//! and writes the model side. The MCP servers an agent's command line starts
//! write the tool side into the same trace, which they find through a small
//! pointer file named for the `waldo do` that owns them. An MCP server that
//! another app started gets a session folder of its own.

use crate::{state, store};
use base64::Engine;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// The default cap on all traces together, in megabytes. `WALDO_TRACE_MAX_MB`
/// changes it, and 0 means no cap. Past it, the oldest traces go first.
const DEFAULT_MAX_MB: u64 = 10_240;

// ---- where traces live, and the switch ----------------------------------

/// The store that holds every session, run, and trace: `~/.waldo`.
pub fn root() -> PathBuf {
    store::dir()
}

/// One run's folder, which holds its trace.
pub fn dir_for(id: &str) -> Option<PathBuf> {
    store::find_run(id)
}

/// One line per run: tokens, cost, time, and outcome.
pub fn usage_path() -> PathBuf {
    store::usage_path()
}

fn on_file() -> PathBuf {
    state::dir().join("TRACE_ON")
}

/// True when runs are recorded in full. Off unless turned on.
pub fn enabled() -> bool {
    if let Ok(v) = std::env::var("WALDO_TRACE") {
        match v.trim().to_lowercase().as_str() {
            "0" | "off" | "false" | "no" => return false,
            "1" | "on" | "true" | "yes" => return true,
            _ => {}
        }
    }
    on_file().exists()
}

/// Turns tracing on or off across sessions. Returns true if it changed.
pub fn set_enabled(on: bool, reason: &str) -> bool {
    let was = on_file().exists();
    if on {
        let _ = fs::write(on_file(), format!("{} {reason}\n", state::now()));
    } else {
        let _ = fs::remove_file(on_file());
    }
    if was != on {
        state::audit(json!({ "event": "traces", "state": if on { "on" } else { "off" }, "reason": reason }));
    }
    was != on
}

// ---- time ----------------------------------------------------------------

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// UTC time with milliseconds, as `2026-10-12T05:52:24.123Z`.
pub fn iso_ms(ms: u64) -> String {
    let f = state::format_utc(ms / 1000);
    format!("{}.{:03}Z", &f[..19], ms % 1000)
}

/// UTC time for names, as `20261012-055224`.
pub fn compact(secs: u64) -> String {
    let f = state::format_utc(secs);
    format!("{}{}{}-{}{}{}", &f[0..4], &f[5..7], &f[8..10], &f[11..13], &f[14..16], &f[17..19])
}

// ---- usage ----------------------------------------------------------------

/// Tokens and money, as the providers report them. Providers count a little
/// differently, so each response's own usage is kept beside this in the trace.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
    pub cost_usd: Option<f64>,
    /// Model calls this covers.
    pub calls: u64,
}

impl Usage {
    pub fn is_empty(&self) -> bool {
        self.input == 0 && self.output == 0 && self.cache_read == 0 && self.cache_write == 0 && self.reasoning == 0
    }

    pub fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.reasoning += o.reasoning;
        self.calls += o.calls;
        self.cost_usd = match (self.cost_usd, o.cost_usd) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
    }

    /// One usage object, in any of the shapes the providers and agent command
    /// lines use: Anthropic, OpenAI, Gemini, Codex, and Claude Code.
    pub fn from_value(u: &Value) -> Option<Usage> {
        if !u.is_object() {
            return None;
        }
        let num = |v: &Value, keys: &[&str]| keys.iter().find_map(|k| v.get(*k).and_then(Value::as_u64)).unwrap_or(0);
        let usage = Usage {
            input: num(u, &["input_tokens", "prompt_tokens", "promptTokenCount", "inputTokens"]),
            output: num(u, &["output_tokens", "completion_tokens", "candidatesTokenCount", "outputTokens"]),
            cache_read: num(u, &["cache_read_input_tokens", "cached_input_tokens", "cachedContentTokenCount", "cacheReadInputTokens"])
                + num(&u["prompt_tokens_details"], &["cached_tokens"]),
            cache_write: num(u, &["cache_creation_input_tokens", "cacheCreationInputTokens"]),
            reasoning: num(u, &["reasoning_output_tokens", "thoughtsTokenCount", "reasoning_tokens"])
                + num(&u["completion_tokens_details"], &["reasoning_tokens"]),
            cost_usd: None,
            calls: 0,
        };
        (!usage.is_empty()).then_some(usage)
    }

    /// A model response's usage: Anthropic and OpenAI keep it under `usage`,
    /// Gemini under `usageMetadata`.
    pub fn from_response(resp: &Value) -> Option<Usage> {
        let u = resp.get("usage").or_else(|| resp.get("usageMetadata"))?;
        let mut usage = Usage::from_value(u)?;
        usage.calls = 1;
        if let Some(cost) = u.get("cost").and_then(Value::as_f64) {
            usage.cost_usd = Some(cost);
        }
        Some(usage)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "input": self.input,
            "output": self.output,
            "cache_read": self.cache_read,
            "cache_write": self.cache_write,
            "reasoning": self.reasoning,
            "cost_usd": self.cost_usd,
            "calls": self.calls,
        })
    }

    pub fn from_json(v: &Value) -> Usage {
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        Usage {
            input: n("input"),
            output: n("output"),
            cache_read: n("cache_read"),
            cache_write: n("cache_write"),
            reasoning: n("reasoning"),
            cost_usd: v.get("cost_usd").and_then(Value::as_f64),
            calls: n("calls"),
        }
    }
}

/// Usage from an agent command line's stream. Claude Code reports each model
/// call on its messages, and the whole run on its last line, with the cost.
/// Codex reports each turn. Antigravity CLI reports the run at the end.
#[derive(Default)]
struct CliUsage {
    last: Option<Usage>,
    by_message: HashMap<String, Usage>,
    turns: Usage,
}

impl CliUsage {
    fn observe(&mut self, v: &Value) {
        match v["type"].as_str().unwrap_or("") {
            "result" => {
                if let Some(mut u) = Usage::from_value(&v["usage"]) {
                    u.cost_usd = v["total_cost_usd"].as_f64();
                    u.calls = v["num_turns"].as_u64().unwrap_or(0);
                    self.last = Some(u);
                }
            }
            "assistant" => {
                // One model call can arrive as several lines, one per block,
                // each with the same usage. The message id keeps it once.
                if let (Some(id), Some(mut u)) = (v["message"]["id"].as_str(), Usage::from_value(&v["message"]["usage"])) {
                    u.calls = 1;
                    self.by_message.insert(id.to_string(), u);
                }
            }
            "turn.completed" => {
                if let Some(mut u) = Usage::from_value(&v["usage"]) {
                    u.calls = 1;
                    self.turns.add(&u);
                }
            }
            _ => {}
        }
        if v["event"] == "result" {
            let r = &v["result"];
            for k in ["usage", "usage_metadata", "usageMetadata", "token_usage"] {
                if let Some(u) = Usage::from_value(&r[k]) {
                    self.last = Some(u);
                    break;
                }
            }
        }
    }

    fn total(&self) -> Usage {
        let mut t = self.turns.clone();
        match &self.last {
            Some(last) => {
                let mut last = last.clone();
                if !self.by_message.is_empty() {
                    last.calls = self.by_message.len() as u64;
                }
                t.add(&last);
            }
            None => {
                for u in self.by_message.values() {
                    t.add(u);
                }
            }
        }
        t
    }
}

// ---- the trace this process writes to -----------------------------------

#[derive(Clone, Debug)]
struct Target {
    id: String,
    dir: PathBuf,
}

/// The run `waldo do` has in this process.
struct Active {
    target: Target,
    /// Events and screenshots go to the run's folder. Off, this process only
    /// counts what happens, for the run's summary.
    recording: bool,
    counts: Counts,
    meta: Value,
    started_ms: u64,
    usage: Usage,
    cli: CliUsage,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// An MCP server that another app started: its session gets a folder of its
/// own, with one run that holds the whole session.
struct McpSession {
    client: Value,
    folder: Option<store::SessionFolder>,
    target: Option<Target>,
    counts: Counts,
    started_ms: u64,
}

static SESSION: Mutex<Option<McpSession>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn pointer_path(pid: i64) -> PathBuf {
    state::tmp_dir().join(format!("trace-{pid}.json"))
}

/// Where an event goes: this process's run, the run of the `waldo do` that
/// started this MCP server, or this MCP server's own session.
fn target() -> Option<Target> {
    if !enabled() {
        return None;
    }
    if let Some(a) = lock(&ACTIVE).as_ref() {
        return a.recording.then(|| a.target.clone());
    }
    if let Some(owner) = std::env::var("WALDO_OWNER").ok().and_then(|v| v.trim().parse::<i64>().ok()) {
        let v: Value = serde_json::from_str(&fs::read_to_string(pointer_path(owner)).ok()?).ok()?;
        let id = v["id"].as_str()?.to_string();
        let dir = PathBuf::from(v["dir"].as_str()?);
        return dir.is_dir().then_some(Target { id, dir });
    }
    session_target()
}

/// True while this process records a run of its own.
pub fn active() -> bool {
    enabled() && lock(&ACTIVE).as_ref().is_some_and(|a| a.recording)
}

/// Counts one event toward this process's run, or this MCP server's session.
fn count(kind: &str, data: &Value) {
    if let Some(a) = lock(&ACTIVE).as_mut() {
        a.counts.add(kind, data);
    } else if let Some(s) = lock(&SESSION).as_mut() {
        s.counts.add(kind, data);
    }
}

/// This process's trace id, when it traces a run of its own.
pub fn active_id() -> Option<String> {
    lock(&ACTIVE).as_ref().map(|a| a.target.id.clone())
}

/// Starts one run in this process, in the run's folder. `meta` says what the
/// run is: the task, the AI, the model, and the rest. With recording off it
/// only counts, so [`finish`] can still say what the run used.
pub fn begin(id: &str, dir: &Path, meta: Value) -> bool {
    if !enabled() {
        *lock(&ACTIVE) = Some(Active {
            target: Target { id: id.to_string(), dir: dir.to_path_buf() },
            recording: false,
            counts: Counts::default(),
            meta,
            started_ms: now_ms(),
            usage: Usage::default(),
            cli: CliUsage::default(),
        });
        return true;
    }
    if fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).is_err() {
        return false;
    }
    let dir = dir.to_path_buf();
    prune_to_cap(Some(&dir));
    let target = Target { id: id.to_string(), dir: dir.clone() };
    // The MCP servers this run starts find the trace through this pointer.
    let pointer = json!({ "id": id, "dir": dir.display().to_string() }).to_string();
    let p = pointer_path(i64::from(std::process::id()));
    let tmp = p.with_extension("writing");
    if fs::write(&tmp, pointer).is_ok() {
        let _ = fs::rename(&tmp, &p);
    }
    let started_ms = now_ms();
    *lock(&ACTIVE) = Some(Active {
        target: target.clone(),
        recording: true,
        counts: Counts::default(),
        meta: meta.clone(),
        started_ms,
        usage: Usage::default(),
        cli: CliUsage::default(),
    });
    let mut start = meta;
    if let Some(obj) = start.as_object_mut() {
        obj.insert("waldo".into(), json!(env!("CARGO_PKG_VERSION")));
        obj.insert("os".into(), json!(std::env::consts::OS));
        obj.insert("arch".into(), json!(std::env::consts::ARCH));
        obj.insert("bypass".into(), json!(state::bypassed()));
        obj.insert("stop_zones".into(), json!({ "corner": state::zone_on(state::Zone::Corner), "edge": state::zone_on(state::Zone::Edge) }));
    }
    write_event(&target, "run.start", start);
    true
}

/// Writes one event to wherever this process traces now. Does nothing when
/// nothing is traced.
pub fn event(kind: &str, data: Value) {
    count(kind, &data);
    if let Some(t) = target() {
        write_event(&t, kind, data);
    }
}

/// One line an agent's command line printed. Kept whole, with its
/// screenshots moved to files, and its usage counted.
pub fn cli_line(line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let v: Value = serde_json::from_str(line).unwrap_or_else(|_| Value::String(line.to_string()));
    match lock(&ACTIVE).as_mut() {
        Some(a) => a.cli.observe(&v),
        None => return,
    }
    event("cli", json!({ "line": v }));
}

/// Counts one model call's usage toward this process's run.
pub fn add_usage(u: &Usage) {
    if let Some(a) = lock(&ACTIVE).as_mut() {
        a.usage.add(u);
    }
}

/// One tool call, with its full result and the screenshot it returned. Text
/// typed into a password field is masked here and everywhere in the trace.
#[allow(clippy::too_many_arguments)]
pub fn tool(tool: &str, args: &Value, text: &str, is_error: bool, image: Option<&[u8]>, ms: u64, hidden: bool, steers: &[String]) {
    let mut seen = json!({ "tool": tool, "ok": !is_error, "text": text, "took_ms": ms });
    if image.is_some() {
        seen["image"] = json!(true);
    }
    count("tool", &seen);
    if !steers.is_empty() {
        count("human.steer", &json!({ "notes": steers }));
    }
    let Some(t) = target() else { return };
    let mut args = args.clone();
    if hidden {
        // Known before the call is written, so no line of it holds one.
        hide_typed(&mut args, &mut lock(&SECRETS));
    }
    let mut e = json!({ "tool": tool, "args": args, "ok": !is_error, "text": text, "took_ms": ms });
    if let Some(img) = image {
        e["image"] = json!(save_image(&t.dir, img));
        e["image_bytes"] = json!(img.len());
    }
    if hidden {
        e["hidden"] = json!(true);
    }
    if !steers.is_empty() {
        e["steer"] = json!(steers);
    }
    write_event(&t, "tool", e);
    if !steers.is_empty() {
        write_event(&t, "human.steer", json!({ "notes": steers, "delivery": "tool result" }));
    }
    // The model wrote the secret into its tool call before the tool ran, so it
    // is in the trace already, and it may write it again. Each later call takes
    // out what has come in since.
    let secrets = lock(&SECRETS).clone();
    if !secrets.is_empty() {
        mask(&t.dir, &secrets);
    }
}

/// What this process typed where a password may go, for as long as it runs.
#[derive(Clone, Default)]
struct Secrets {
    texts: Vec<String>,
    /// Lists of keys, as the model gave them.
    keys: Vec<Value>,
}

static SECRETS: Mutex<Secrets> = Mutex::new(Secrets { texts: Vec::new(), keys: Vec::new() });

impl Secrets {
    fn is_empty(&self) -> bool {
        self.texts.is_empty() && self.keys.is_empty()
    }
}

/// Takes typed text and spelled out keys out of a tool's arguments, at any
/// depth, and notes them.
fn hide_typed(args: &mut Value, found: &mut Secrets) {
    match args {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                match (k.as_str(), &*v) {
                    ("text", Value::String(s)) => {
                        // "name<tab>password": each part can turn up alone.
                        for part in std::iter::once(s.as_str()).chain(s.split(['\t', '\n'])) {
                            if part.chars().count() >= 4 && !found.texts.iter().any(|t| t == part) {
                                found.texts.push(part.to_string());
                            }
                        }
                        *v = json!(format!("[hidden: {} characters]", s.chars().count()));
                    }
                    ("keys", _) => {
                        let quiet = state::quiet_keys(v);
                        if quiet != *v {
                            found.keys.push(v.clone());
                            *v = quiet;
                        }
                    }
                    _ => hide_typed(v, found),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|i| hide_typed(i, found)),
        _ => {}
    }
}

/// Ends this process's run: its outcome, a summary, and a line in the usage
/// ledger. Returns the summary.
pub fn finish(outcome: Value) -> Option<Value> {
    let a = lock(&ACTIVE).take()?;
    sweep_shots();
    let _ = fs::remove_file(pointer_path(i64::from(std::process::id())));
    let mut usage = a.usage.clone();
    usage.add(&a.cli.total());
    let mut counts = a.counts;
    if a.recording {
        write_event(&a.target, "run.end", json!({ "outcome": outcome, "usage": usage.to_json() }));
        counts = Counts::read(&a.target);
    } else if counts.by_tool.is_empty() {
        // An agent's command line runs the tools in a process of its own. With
        // recording off, what it printed says how many it called.
        let said = outcome["steps"].as_u64().unwrap_or(0);
        if said > 0 {
            counts.by_tool.insert("all".into(), said);
        }
        counts.errors = outcome["tool_errors"].as_u64().unwrap_or(0);
    }
    let summary = summarize(&a.target, &a.meta, &outcome, &usage, a.started_ms, &counts);
    write_summary(&a.target, &summary);
    Some(summary)
}

// ---- MCP servers that another app started -------------------------------

/// This process is an MCP server. Unless a `waldo do` owns it, its session
/// gets a folder of its own, made at its first tool call.
pub fn mcp_start() {
    sweep_shots();
    if std::env::var_os("WALDO_OWNER").is_some() {
        return;
    }
    *lock(&SESSION) = Some(McpSession { client: Value::Null, folder: None, target: None, counts: Counts::default(), started_ms: now_ms() });
}

/// The app on the other end, from `initialize`.
pub fn mcp_client(info: &Value, protocol: &str) {
    if let Some(s) = lock(&SESSION).as_mut() {
        s.client = json!({ "client": info, "protocol": protocol });
    }
}

fn session_target() -> Option<Target> {
    let (t, client) = {
        let mut g = lock(&SESSION);
        let s = g.as_mut()?;
        if let Some(t) = &s.target {
            return Some(t.clone());
        }
        let mut folder = store::SessionFolder::new("mcp", json!({ "client": s.client["client"], "protocol": s.client["protocol"] }));
        let id = folder.id.clone();
        let dir = folder.run_dir(&id);
        let t = Target { id, dir };
        s.folder = Some(folder);
        s.target = Some(t.clone());
        (t, s.client.clone())
    };
    prune_to_cap(Some(&t.dir));
    write_event(
        &t,
        "run.start",
        json!({
            "mode": "mcp",
            "mcp": client,
            "instructions": crate::tools::instructions(),
            "tools": crate::tools::list(),
            "waldo": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        }),
    );
    Some(t)
}

/// The MCP session is over: its summary, its line in the usage ledger, and
/// its session folder closed.
pub fn mcp_end() {
    let mut g = lock(&SESSION);
    let Some(s) = g.as_mut() else { return };
    let outcome = json!({ "ok": true, "note": "The MCP session ended." });
    let meta = json!({ "mode": "mcp", "runner": s.client["client"]["name"], "task": "" });
    let Some(t) = s.target.clone() else {
        // Not recorded: the session still counts in the usage ledger.
        if !s.counts.by_tool.is_empty() {
            let t = Target { id: store::new_id(s.started_ms / 1000, "mcp"), dir: PathBuf::new() };
            write_ledger(&t.id, &summarize(&t, &meta, &outcome, &Usage::default(), s.started_ms, &s.counts));
        }
        return;
    };
    write_event(&t, "run.end", json!({ "outcome": outcome }));
    let summary = summarize(&t, &meta, &outcome, &Usage::default(), s.started_ms, &Counts::read(&t));
    write_summary(&t, &summary);
    if let Some(folder) = s.folder.as_mut() {
        folder.add_run(store::run_entry(&t.id, &summary));
        folder.close();
    }
}

// ---- writing ------------------------------------------------------------

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}
const LOCK_EX: i32 = 2;
const LOCK_UN: i32 = 8;

/// Appends one line whole. Every process that writes a trace takes the
/// same lock, so lines never mix and a masking pass never loses one.
fn append(path: &Path, line: &str) {
    let opened = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path);
    let Ok(mut f) = opened else { return };
    let fd = f.as_raw_fd();
    unsafe { flock(fd, LOCK_EX) };
    let _ = f.write_all(line.as_bytes());
    unsafe { flock(fd, LOCK_UN) };
}

fn write_event(t: &Target, kind: &str, data: Value) {
    let mut data = data;
    scrub_images(&mut data, &t.dir);
    let ms = now_ms();
    let mut obj = Map::new();
    obj.insert("ts".into(), json!(iso_ms(ms)));
    obj.insert("t".into(), json!(ms));
    obj.insert("trace".into(), json!(t.id));
    obj.insert("kind".into(), json!(kind));
    obj.insert("pid".into(), json!(std::process::id()));
    match data {
        Value::Object(fields) => {
            for (k, v) in fields {
                obj.entry(k).or_insert(v);
            }
        }
        Value::Null => {}
        other => {
            obj.insert("data".into(), other);
        }
    }
    let Ok(line) = serde_json::to_string(&Value::Object(obj)) else { return };
    append(&t.dir.join("events.jsonl"), &(scrub_text(&line) + "\n"));
}

/// The run's folder, two levels below its session's: `sessions/<session>/runs/<run>`.
fn session_of(dir: &Path) -> Value {
    dir.parent().and_then(Path::parent).and_then(Path::file_name).map(|n| json!(n.to_string_lossy())).unwrap_or(Value::Null)
}

fn write_summary(t: &Target, summary: &Value) {
    // The summary joins what the run's `run.json` already holds.
    let scrubbed = serde_json::from_str::<Value>(&scrub_text(&summary.to_string())).unwrap_or_else(|_| summary.clone());
    store::merge_json(&t.dir.join("run.json"), &scrubbed);
    write_ledger(&t.id, summary);
}

fn write_ledger(id: &str, s: &Value) {
    let ledger = json!({
        "ts": s["started"],
        "id": id,
        "session": s["session"],
        "task": crate::harness::cut(s["task"].as_str().unwrap_or(""), 160),
        "agent": s["agent"],
        "runner": s["runner"],
        "mode": s["mode"],
        "model": s["model"],
        "thinking": s["thinking"],
        "ok": s["outcome"]["ok"],
        "stopped": s["outcome"]["stopped"],
        "steered": s["outcome"]["steered"],
        "ms": s["ms"],
        "tool_calls": s["tools"]["calls"],
        "tool_errors": s["tools"]["errors"],
        "verified": s["tools"]["verified"],
        "llm_calls": s["llm"]["calls"],
        "input": s["usage"]["input"],
        "output": s["usage"]["output"],
        "cache_read": s["usage"]["cache_read"],
        "cache_write": s["usage"]["cache_write"],
        "reasoning": s["usage"]["reasoning"],
        "cost_usd": s["usage"]["cost_usd"],
        "steers": s["human"]["steers"],
        "pauses": s["human"]["pauses"],
        "stops": s["human"]["stops"],
    });
    if let Ok(line) = serde_json::to_string(&ledger) {
        append(&usage_path(), &(scrub_text(&line) + "\n"));
    }
}

// ---- screenshots ----------------------------------------------------------

/// A screenshot is a file in the state folder's `tmp` for the moment it takes
/// to read it. A process that is ended in that moment leaves it behind, so the
/// end of every run, and the start of every server, removes such files.
pub fn sweep_shots() {
    let old = SystemTime::now() - std::time::Duration::from_secs(600);
    for e in fs::read_dir(state::tmp_dir()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(pid) = name.strip_prefix("shot-").or(name.strip_prefix("zoom-")).map(|r| r.split('-').next().unwrap_or("").parse::<i32>().unwrap_or(0)) else { continue };
        let stale = e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m < old);
        if stale || !crate::session::alive(pid) {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("png")
    } else if bytes.starts_with(b"GIF8") {
        Some("gif")
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Keeps one screenshot in the trace, named for its content, and returns how
/// events point at it.
fn save_image(dir: &Path, bytes: &[u8]) -> String {
    let ext = image_ext(bytes).unwrap_or("bin");
    let rel = format!("shots/{:016x}.{ext}", fnv(bytes));
    let path = dir.join(&rel);
    if !path.exists() {
        let shots = dir.join("shots");
        let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(&shots);
        let tmp = path.with_extension(format!("writing-{}", std::process::id()));
        let wrote = fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&tmp).and_then(|mut f| f.write_all(bytes));
        if wrote.is_ok() {
            let _ = fs::rename(&tmp, &path);
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
    format!("@{rel}")
}

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(clean.as_bytes()).ok()
}

fn looks_b64(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=' || b == b'\n' || b == b'\r')
}

/// Moves every base64 image in an event to a file in `shots/`: the shapes
/// Anthropic, Gemini, OpenAI, and MCP use, and plain data URLs.
fn scrub_images(v: &mut Value, dir: &Path) {
    match v {
        Value::Object(map) => {
            let holds_image = map.get("data").and_then(Value::as_str).is_some_and(|d| d.len() > 256)
                && (map.contains_key("mimeType")
                    || map.contains_key("media_type")
                    || map.contains_key("mime_type")
                    || matches!(map.get("type").and_then(Value::as_str), Some("base64" | "image")));
            if holds_image {
                let decoded = map.get("data").and_then(Value::as_str).and_then(decode_b64);
                if let Some(bytes) = decoded.filter(|b| image_ext(b).is_some()) {
                    map.insert("data".into(), json!(save_image(dir, &bytes)));
                    map.insert("bytes".into(), json!(bytes.len()));
                }
            }
            for (_, child) in map.iter_mut() {
                scrub_images(child, dir);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                scrub_images(item, dir);
            }
        }
        Value::String(s) => {
            let replaced = if let Some(rest) = s.strip_prefix("data:image/") {
                rest.find(";base64,").and_then(|i| decode_b64(&rest[i + 8..])).filter(|b| image_ext(b).is_some())
            } else if s.len() > 20_000 && looks_b64(s) {
                decode_b64(s).filter(|b| image_ext(b).is_some())
            } else {
                None
            };
            if let Some(bytes) = replaced {
                *s = save_image(dir, &bytes);
            }
        }
        _ => {}
    }
}

// ---- secrets ----------------------------------------------------------------

/// Prefixes of the API keys and tokens people are most likely to have on screen.
const KEY_PREFIXES: &[&str] = &[
    "sk-ant-", "sk-proj-", "sk-or-", "sk-", "AIza", "AQ.", "xai-", "gsk_", "ghp_", "gho_", "ghs_", "github_pat_", "glpat-",
    "xoxb-", "xoxp-", "AKIA", "hf_", "pplx-", "r8_",
];

fn steer_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(state::steer_token)
}

/// Scrubs one line of JSON before it is written: API keys, private keys, and
/// the steering mark. What replaces them has no quote or backslash, so the
/// line stays valid JSON.
pub fn scrub_text(line: &str) -> String {
    let mut out = redact_keys(line);
    out = redact_pem(&out);
    let token = steer_token();
    if token.len() >= 16 && out.contains(token) {
        out = out.replace(token, "[steer mark]");
    }
    out
}

fn redact_keys(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    let mut i = 0;
    while i < bytes.len() {
        // A key starts a word: after a non-letter, or after a JSON escape such as \n.
        let starts_word = i == 0
            || !bytes[i - 1].is_ascii_alphanumeric()
            || (i >= 2 && bytes[i - 2] == b'\\' && matches!(bytes[i - 1], b'n' | b't' | b'r'));
        if starts_word {
            if let Some(p) = KEY_PREFIXES.iter().find(|p| bytes[i..].starts_with(p.as_bytes())) {
                let mut j = i + p.len();
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_') {
                    j += 1;
                }
                if j - (i + p.len()) >= 20 {
                    out.push_str(&s[last..i]);
                    out.push_str("[redacted key]");
                    last = j;
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.push_str(&s[last..]);
    out
}

fn redact_pem(s: &str) -> String {
    let mut out = s.to_string();
    while let Some(start) = out.find("-----BEGIN ") {
        let Some(head_end) = out[start + 11..].find("-----").map(|e| start + 11 + e + 5) else { break };
        if !out[start..head_end].contains("PRIVATE KEY") {
            // Not a private key. Leave it, and look past it.
            let rest = redact_pem(&out[head_end..]);
            return format!("{}{rest}", &out[..head_end]);
        }
        let end = out[head_end..]
            .find("-----END ")
            .and_then(|e| out[head_end + e + 9..].find("-----").map(|f| head_end + e + 9 + f + 5))
            .unwrap_or(out.len());
        out.replace_range(start..end, "[redacted private key]");
    }
    out
}

/// Masks secrets everywhere in a trace's events, inside longer strings too.
fn mask(dir: &Path, secrets: &Secrets) {
    let path = dir.join("events.jsonl");
    let Ok(mut f) = fs::OpenOptions::new().read(true).write(true).open(&path) else { return };
    let fd = f.as_raw_fd();
    unsafe { flock(fd, LOCK_EX) };
    let mut text = String::new();
    if f.read_to_string(&mut text).is_ok() {
        let mut changed = false;
        let lines: Vec<String> = text
            .lines()
            .map(|line| {
                let Ok(mut v) = serde_json::from_str::<Value>(line) else { return line.to_string() };
                if !hide_in(&mut v, secrets) {
                    return line.to_string();
                }
                changed = true;
                v.to_string()
            })
            .collect();
        if changed {
            let body = lines.join("\n") + "\n";
            if f.seek(SeekFrom::Start(0)).is_ok() && f.set_len(0).is_ok() {
                let _ = f.write_all(body.as_bytes());
            }
        }
    }
    unsafe { flock(fd, LOCK_UN) };
}

fn hide_in(v: &mut Value, secret: &Secrets) -> bool {
    if secret.keys.contains(v) {
        *v = json!("[hidden]");
        return true;
    }
    match v {
        Value::String(s) => {
            // Longest first, so a whole text goes before its parts.
            let found: Vec<&String> = secret.texts.iter().filter(|t| s.contains(t.as_str())).collect();
            for t in &found {
                *s = s.replace(t.as_str(), "[hidden]");
            }
            !found.is_empty()
        }
        Value::Array(items) => items.iter_mut().fold(false, |acc, i| hide_in(i, secret) || acc),
        Value::Object(map) => map.iter_mut().fold(false, |acc, (_, i)| hide_in(i, secret) || acc),
        _ => false,
    }
}

// ---- summaries --------------------------------------------------------------

fn dir_size(p: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(p) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// What happened in a run, counted from its events: in memory as they come, or
/// from `events.jsonl`, which also has what the run's MCP servers did.
#[derive(Default)]
struct Counts {
    by_tool: BTreeMap<String, u64>,
    errors: u64,
    verified: u64,
    shots: u64,
    tool_ms: u64,
    llm_calls: u64,
    llm_errors: u64,
    llm_ms: u64,
    messages: HashSet<String>,
    pauses: u64,
    plays: u64,
    stops: u64,
    steers: u64,
    gates: BTreeMap<String, u64>,
    events: u64,
    last_ms: u64,
}

impl Counts {
    fn read(t: &Target) -> Counts {
        let mut c = Counts::default();
        for line in fs::read_to_string(t.dir.join("events.jsonl")).unwrap_or_default().lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            c.add(v["kind"].as_str().unwrap_or(""), &v);
            c.events += 1;
        }
        c
    }

    fn add(&mut self, kind: &str, v: &Value) {
        self.last_ms = self.last_ms.max(v["t"].as_u64().unwrap_or(0));
        match kind {
            "tool" => {
                *self.by_tool.entry(v["tool"].as_str().unwrap_or("?").to_string()).or_insert(0) += 1;
                if v["ok"] == false {
                    self.errors += 1;
                }
                if v["text"].as_str().is_some_and(|t| t.contains("Verified")) {
                    self.verified += 1;
                }
                if v.get("image").is_some() {
                    self.shots += 1;
                }
                self.tool_ms += v["took_ms"].as_u64().unwrap_or(0);
            }
            "llm.response" => {
                self.llm_calls += 1;
                self.llm_ms += v["took_ms"].as_u64().unwrap_or(0);
            }
            "llm.error" => self.llm_errors += 1,
            "cli" if v["line"]["type"] == "assistant" => {
                if let Some(id) = v["line"]["message"]["id"].as_str() {
                    self.messages.insert(id.to_string());
                }
            }
            // Claude Code reports the time its model calls took on its last line.
            "cli" if v["line"]["type"] == "result" => self.llm_ms += v["line"]["duration_api_ms"].as_u64().unwrap_or(0),
            "human" => match v["action"].as_str().unwrap_or("") {
                "pause" => self.pauses += 1,
                "play" => self.plays += 1,
                "stop" => self.stops += 1,
                _ => {}
            },
            "human.steer" => self.steers += v["notes"].as_array().map(|n| n.len() as u64).unwrap_or(1),
            "human.gate" => *self.gates.entry(v["answer"].as_str().unwrap_or("?").to_string()).or_insert(0) += 1,
            _ => {}
        }
    }
}

/// A run's summary: what it did, what it used, and where the person stepped in.
fn summarize(t: &Target, meta: &Value, outcome: &Value, usage: &Usage, started_ms: u64, c: &Counts) -> Value {
    // Only recorded events carry a time. Without them, the run ends now.
    let last_ms = if c.last_ms == 0 { now_ms() } else { c.last_ms };
    json!({
        "id": t.id,
        "session": session_of(&t.dir),
        "task": meta["task"],
        "agent": meta["agent"],
        "runner": meta["runner"],
        "mode": meta["mode"],
        "model": meta["model"],
        "thinking": meta["thinking"],
        "thread": meta["thread"],
        "prev": meta["prev"],
        "trigger": meta["trigger"],
        "started": iso_ms(started_ms),
        "ms": last_ms.saturating_sub(started_ms),
        "outcome": outcome,
        "usage": usage.to_json(),
        "tools": { "calls": c.by_tool.values().sum::<u64>(), "by_tool": c.by_tool, "errors": c.errors, "verified": c.verified, "screenshots": c.shots, "ms": c.tool_ms },
        "llm": { "calls": c.llm_calls.max(c.messages.len() as u64).max(usage.calls), "errors": c.llm_errors, "ms": c.llm_ms },
        "human": { "pauses": c.pauses, "plays": c.plays, "stops": c.stops, "steers": c.steers, "gates": c.gates },
        "recorded": c.events > 0,
        "events": c.events,
        "bytes": dir_size(&t.dir),
    })
}

/// A run's summary: its `run.json`, or one read from its events when the
/// run ended without one.
pub fn summary_of(id: &str) -> Option<Value> {
    let dir = dir_for(id)?;
    if let Some(v) = store::read_json(&dir.join("run.json")).filter(|v| v.get("outcome").is_some() || v.get("task").is_some()) {
        return Some(v);
    }
    if !dir.join("events.jsonl").is_file() {
        return None;
    }
    let text = fs::read_to_string(dir.join("events.jsonl")).unwrap_or_default();
    let first = text.lines().next().and_then(|l| serde_json::from_str::<Value>(l).ok()).unwrap_or(Value::Null);
    let started = first["t"].as_u64().unwrap_or(0);
    let t = Target { id: id.to_string(), dir };
    Some(summarize(&t, &first, &json!({ "ok": null, "note": "The run ended without a summary." }), &Usage::default(), started, &Counts::read(&t)))
}

/// Every run, newest first.
pub fn ids() -> Vec<String> {
    store::run_ids()
}

/// Total size of every session and run, in bytes.
pub fn total_bytes() -> u64 {
    dir_size(&store::sessions_dir())
}

/// Drops a run's trace, its events and screenshots, and keeps its record and
/// transcript. Returns the bytes freed.
fn drop_trace(dir: &Path) -> u64 {
    let events = dir.join("events.jsonl");
    let shots = dir.join("shots");
    let freed = fs::metadata(&events).map(|m| m.len()).unwrap_or(0) + dir_size(&shots);
    if freed == 0 {
        return 0;
    }
    let _ = fs::remove_file(&events);
    let _ = fs::remove_dir_all(&shots);
    store::merge_json(&dir.join("run.json"), &json!({ "trace_dropped": iso_ms(now_ms()) }));
    freed
}

/// Keeps every trace together under the cap: the oldest traces go first.
/// A run's record and transcript always stay. Never the run being written,
/// and never one touched in the last hour.
pub fn prune_to_cap(keep: Option<&Path>) -> usize {
    let max_mb = std::env::var("WALDO_TRACE_MAX_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(DEFAULT_MAX_MB);
    if max_mb == 0 {
        return 0;
    }
    let cap = max_mb * 1024 * 1024;
    let mut total = total_bytes();
    if total <= cap {
        return 0;
    }
    let mut removed = 0;
    let hour_ago = SystemTime::now() - std::time::Duration::from_secs(3600);
    for id in ids().into_iter().rev() {
        if total <= cap / 10 * 9 {
            break;
        }
        let Some(dir) = dir_for(&id) else { continue };
        if keep.is_some_and(|k| k == dir) {
            continue;
        }
        if fs::metadata(dir.join("events.jsonl")).and_then(|m| m.modified()).is_ok_and(|m| m > hour_ago) {
            continue;
        }
        let freed = drop_trace(&dir);
        if freed > 0 {
            total = total.saturating_sub(freed);
            removed += 1;
        }
    }
    if removed > 0 {
        state::audit(json!({ "event": "traces", "state": "pruned", "removed": removed, "cap_mb": max_mb }));
    }
    removed
}

/// Drops the traces of runs older than `days`, and keeps their records and
/// transcripts. Returns how many went.
pub fn prune_older_than(days: u64) -> usize {
    let cutoff = SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
    let mut removed = 0;
    for id in ids() {
        let Some(dir) = dir_for(&id) else { continue };
        let old = fs::metadata(dir.join("events.jsonl")).and_then(|m| m.modified()).is_ok_and(|m| m < cutoff);
        if old && drop_trace(&dir) > 0 {
            removed += 1;
        }
    }
    removed
}

// ---- export -----------------------------------------------------------------

/// Points an event's screenshots at their files by full path.
fn absolute_refs(v: &mut Value, dir: &Path) {
    match v {
        Value::String(s) if s.starts_with("@shots/") => *s = dir.join(&s[1..]).display().to_string(),
        Value::Array(items) => items.iter_mut().for_each(|i| absolute_refs(i, dir)),
        Value::Object(map) => map.iter_mut().for_each(|(_, i)| absolute_refs(i, dir)),
        _ => {}
    }
}

/// Writes every recorded run started on or after `since` (a `YYYY-MM-DD` day, UTC)
/// as one JSON line each: its summary and its events in order, with
/// screenshots by full path. Returns how many traces went in.
pub fn export(since: Option<&str>, out: &Path) -> Result<usize, String> {
    let mut body = String::new();
    let mut count = 0;
    let mut list = ids();
    list.reverse();
    for id in list {
        let Some(dir) = dir_for(&id).filter(|d| d.join("events.jsonl").is_file()) else { continue };
        let Some(summary) = summary_of(&id) else { continue };
        let day = summary["started"].as_str().unwrap_or("").get(..10).unwrap_or("").to_string();
        if since.is_some_and(|s| day.as_str() < s) {
            continue;
        }
        let text = fs::read_to_string(dir.join("events.jsonl")).unwrap_or_default();
        let events: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|mut v| {
                absolute_refs(&mut v, &dir);
                v
            })
            .collect();
        let record = json!({ "id": id, "summary": summary, "events": events });
        body.push_str(&serde_json::to_string(&record).map_err(|e| e.to_string())?);
        body.push('\n');
        count += 1;
    }
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("Could not make {}: {e}", parent.display()))?;
    }
    state::write_private(out, body.as_bytes()).map_err(|e| format!("Could not write {}: {e}", out.display()))?;
    Ok(count)
}

// ---- the usage ledger ---------------------------------------------------------

/// The usage ledger's lines from the last `days` days.
pub fn usage_lines(days: u64) -> Vec<Value> {
    let cutoff = iso_ms(now_ms().saturating_sub(days * 86_400_000));
    let text = fs::read_to_string(usage_path()).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["ts"].as_str().is_some_and(|ts| ts >= cutoff.as_str()))
        .collect()
}

/// Usage over the last `days` days, by AI and model: runs, how many went
/// well, steps, tokens, and cost.
pub fn usage_report(days: u64) -> Value {
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    let mut total = json!({ "runs": 0, "ok": 0, "stopped": 0, "steered": 0, "ms": 0, "tool_calls": 0, "tool_errors": 0, "llm_calls": 0, "input": 0, "output": 0, "cache_read": 0, "cache_write": 0, "reasoning": 0, "cost_usd": 0.0 });
    let add = |g: &mut Value, v: &Value| {
        let inc = |g: &mut Value, k: &str, by: u64| g[k] = json!(g[k].as_u64().unwrap_or(0) + by);
        inc(g, "runs", 1);
        inc(g, "ok", u64::from(v["ok"] == true));
        inc(g, "stopped", u64::from(v["stopped"] == true));
        inc(g, "steered", u64::from(v["steered"] == true));
        for k in ["ms", "tool_calls", "tool_errors", "llm_calls", "input", "output", "cache_read", "cache_write", "reasoning"] {
            inc(g, k, v[k].as_u64().unwrap_or(0));
        }
        g["cost_usd"] = json!(g["cost_usd"].as_f64().unwrap_or(0.0) + v["cost_usd"].as_f64().unwrap_or(0.0));
    };
    for v in usage_lines(days) {
        let key = format!(
            "{} · {}",
            v["runner"].as_str().or(v["agent"].as_str()).unwrap_or("?"),
            v["model"].as_str().filter(|m| !m.is_empty()).unwrap_or("default model")
        );
        let g = groups.entry(key).or_insert_with(|| {
            json!({ "runs": 0, "ok": 0, "stopped": 0, "steered": 0, "ms": 0, "tool_calls": 0, "tool_errors": 0, "llm_calls": 0, "input": 0, "output": 0, "cache_read": 0, "cache_write": 0, "reasoning": 0, "cost_usd": 0.0 })
        });
        add(g, &v);
        add(&mut total, &v);
    }
    json!({ "days": days, "total": total, "by_model": groups })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg() -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xE0];
        b.extend((0..600u32).map(|i| (i % 251) as u8));
        b
    }

    #[test]
    fn keys_and_private_keys_never_reach_a_line() {
        let line = r#"{"text":"key sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZ012345 and\nAIzaSyA1234567890abcdefghijklmnopqrstu end"}"#;
        let out = scrub_text(line);
        assert!(!out.contains("ABCDEFGHIJKLMNOP") && !out.contains("AIzaSy"), "{out}");
        assert_eq!(out.matches("[redacted key]").count(), 2);
        assert!(serde_json::from_str::<Value>(&out).is_ok(), "the line stays JSON");
        assert_eq!(redact_keys("desk-lamp task-abcdefghijklmnopqrstuvwxyz"), "desk-lamp task-abcdefghijklmnopqrstuvwxyz");
        assert_eq!(redact_keys("sk-short"), "sk-short");
        let pem = "a -----BEGIN RSA PRIVATE KEY-----\\nMIIabc\\n-----END RSA PRIVATE KEY----- b -----BEGIN CERTIFICATE-----x";
        let out = redact_pem(pem);
        assert_eq!(out, "a [redacted private key] b -----BEGIN CERTIFICATE-----x");
    }

    #[test]
    fn screenshots_move_to_files_in_every_shape() {
        let dir = std::env::temp_dir().join(format!("waldo-trace-img-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg());
        let mut v = json!({
            "anthropic": { "type": "image", "source": { "type": "base64", "media_type": "image/jpeg", "data": b64 } },
            "mcp": { "type": "image", "data": b64, "mimeType": "image/jpeg" },
            "gemini": { "inlineData": { "mimeType": "image/jpeg", "data": b64 } },
            "openai": { "image_url": { "url": format!("data:image/jpeg;base64,{b64}") } },
            "text": { "data": "short and not an image" },
        });
        scrub_images(&mut v, &dir);
        let name = format!("@shots/{:016x}.jpg", fnv(&jpeg()));
        assert_eq!(v["anthropic"]["source"]["data"], name.as_str());
        assert_eq!(v["mcp"]["data"], name.as_str());
        assert_eq!(v["gemini"]["inlineData"]["data"], name.as_str());
        assert_eq!(v["openai"]["image_url"]["url"], name.as_str());
        assert_eq!(v["text"]["data"], "short and not an image");
        assert_eq!(fs::read(dir.join(&name[1..])).unwrap(), jpeg(), "one file, the same bytes");
        assert_eq!(fs::read_dir(dir.join("shots")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn usage_reads_every_provider_and_counts_a_cli_run_once() {
        let a = Usage::from_response(&json!({ "usage": { "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 7 } })).unwrap();
        assert_eq!((a.input, a.output, a.cache_read, a.cache_write, a.calls), (10, 5, 100, 7, 1));
        let o = Usage::from_response(&json!({ "usage": { "prompt_tokens": 50, "completion_tokens": 9, "prompt_tokens_details": { "cached_tokens": 20 }, "completion_tokens_details": { "reasoning_tokens": 4 } } })).unwrap();
        assert_eq!((o.input, o.output, o.cache_read, o.reasoning), (50, 9, 20, 4));
        let g = Usage::from_response(&json!({ "usageMetadata": { "promptTokenCount": 30, "candidatesTokenCount": 8, "thoughtsTokenCount": 12 } })).unwrap();
        assert_eq!((g.input, g.output, g.reasoning), (30, 8, 12));
        assert!(Usage::from_response(&json!({ "usage": {} })).is_none());

        let mut c = CliUsage::default();
        let block = json!({ "type": "assistant", "message": { "id": "m1", "usage": { "input_tokens": 3, "output_tokens": 2 } } });
        c.observe(&block);
        c.observe(&block);
        assert_eq!(c.total().input, 3, "one model call, told in two lines, counts once");
        c.observe(&json!({ "type": "result", "total_cost_usd": 0.25, "num_turns": 4, "usage": { "input_tokens": 40, "output_tokens": 9 } }));
        let t = c.total();
        assert_eq!((t.input, t.output, t.cost_usd, t.calls), (40, 9, Some(0.25), 1), "the run's own total wins");
        let mut codex = CliUsage::default();
        codex.observe(&json!({ "type": "turn.completed", "usage": { "input_tokens": 10, "cached_input_tokens": 4, "output_tokens": 5 } }));
        codex.observe(&json!({ "type": "turn.completed", "usage": { "input_tokens": 1, "output_tokens": 1 } }));
        let t = codex.total();
        assert_eq!((t.input, t.output, t.cache_read, t.calls), (11, 6, 4, 2));
    }

    #[test]
    fn a_run_traces_start_to_summary_and_masks_what_was_typed_in_secret() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-trace-run-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        std::env::remove_var("WALDO_DATA");
        std::env::remove_var("WALDO_TRACE");
        std::env::remove_var("WALDO_OWNER");
        assert!(set_enabled(true, "a test"));
        assert!(enabled());
        let mut session = store::SessionFolder::new("box", json!({}));
        let run_dir = session.run_dir("20261210-000000-abc123");
        assert!(begin("20261210-000000-abc123", &run_dir, json!({ "task": "log in", "agent": "claude", "runner": "Claude Code", "mode": "cli", "model": "opus" })));
        assert!(active());
        assert!(pointer_path(i64::from(std::process::id())).exists(), "the MCP servers can find the trace");
        cli_line(r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":12,"output_tokens":3},"content":[{"type":"tool_use","name":"mcp__waldo__type","input":{"text":"hunter2-secret"}}]}}"#);
        tool("type", &json!({ "text": "hunter2-secret", "label": "Password" }), "Typed 14 characters.", false, Some(&jpeg()[..]), 40, true, &[]);
        tool("click", &json!({ "label": "Sign in" }), "Clicked. Verified: the window changed.", false, None, 30, false, &["use the work account".to_string()]);
        event("human", json!({ "action": "pause", "reason": "esc" }));
        cli_line(r#"{"type":"result","subtype":"success","total_cost_usd":0.5,"num_turns":2,"usage":{"input_tokens":50,"output_tokens":20}}"#);
        let summary = finish(json!({ "ok": true, "stopped": false, "steered": false })).unwrap();
        assert!(!active());
        assert!(!pointer_path(i64::from(std::process::id())).exists());

        let dir = dir_for("20261210-000000-abc123").unwrap();
        assert_eq!(dir, run_dir, "the trace lives in the run's folder in its session");
        assert_eq!(summary["session"], session.id.as_str());
        let events = fs::read_to_string(dir.join("events.jsonl")).unwrap();
        assert!(!events.contains("hunter2-secret"), "the typed secret is gone from every line");
        assert!(events.contains("[hidden: 14 characters]") && events.contains("\"[hidden]\""));
        assert!(events.lines().all(|l| serde_json::from_str::<Value>(l).is_ok()));
        assert_eq!(summary["tools"]["calls"], 2);
        assert_eq!(summary["tools"]["verified"], 1);
        assert_eq!(summary["tools"]["screenshots"], 1);
        assert_eq!(summary["tools"]["ms"], 70, "tool time is the tools' own, not the clock");
        assert_eq!(summary["human"]["steers"], 1);
        assert_eq!(summary["human"]["pauses"], 1);
        assert_eq!(summary["usage"]["input"], 50);
        assert_eq!(summary["usage"]["cost_usd"], 0.5);
        assert!(store::read_json(&dir.join("run.json")).unwrap()["tools"]["calls"] == 2, "the summary is in run.json");
        let ledger = usage_lines(1);
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0]["model"], "opus");
        let report = usage_report(1);
        assert_eq!(report["total"]["runs"], 1);
        assert_eq!(report["by_model"]["Claude Code · opus"]["input"], 50);

        let out = home.join("export.jsonl");
        assert_eq!(export(None, &out).unwrap(), 1);
        let rec: Value = serde_json::from_str(fs::read_to_string(&out).unwrap().lines().next().unwrap()).unwrap();
        let shot = rec["events"].as_array().unwrap().iter().find(|e| e["kind"] == "tool").unwrap()["image"].as_str().unwrap().to_string();
        assert!(Path::new(&shot).is_file(), "an exported screenshot is a real path: {shot}");

        assert_eq!(drop_trace(&dir) > 0, true);
        assert!(!dir.join("events.jsonl").exists() && dir.join("run.json").exists(), "a dropped trace keeps its record");
        drop(session);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_password_leaves_a_recorded_run_at_any_depth() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-trace-deep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        std::env::remove_var("WALDO_TRACE");
        std::env::remove_var("WALDO_OWNER");
        set_enabled(true, "a test");
        let dir = home.join("run");
        begin("20261210-000002-abcdef", &dir, json!({ "task": "log in" }));
        let steps = json!({ "steps": [
            { "tool": "type", "args": { "text": "dana\tfake-pass-in-run" } },
            { "tool": "key", "args": { "keys": ["q", "z", "j", "return"] } },
        ] });
        cli_line(&json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": "mcp__waldo__run", "input": steps }] } }).to_string());
        tool("run", &steps, "Completed 2 of 2 steps", false, None, 1, true, &[]);
        cli_line(&json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "I typed fake-pass-in-run for you" }] } }).to_string());
        tool("see", &json!({}), "front app: Safari", false, None, 1, false, &[]);
        let kept = fs::read_to_string(dir.join("events.jsonl")).unwrap();
        assert!(!kept.contains("fake-pass-in-run"), "{kept}");
        assert!(!kept.contains(r#"["q","z","j""#), "{kept}");
        assert!(kept.contains("3 characters") && kept.lines().all(|l| serde_json::from_str::<Value>(l).is_ok()));
        *lock(&SECRETS) = Secrets::default();
        finish(json!({ "ok": true }));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn with_recording_off_a_run_keeps_its_counts_and_no_screenshot() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-trace-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        std::env::remove_var("WALDO_DATA");
        std::env::remove_var("WALDO_TRACE");
        std::env::remove_var("WALDO_OWNER");
        assert!(!enabled(), "recording starts off");

        // A screenshot that a process left when it was ended.
        let left = state::tmp_dir().join("shot-999999-0-out.jpg");
        fs::write(&left, jpeg()).unwrap();
        let mut session = store::SessionFolder::new("box", json!({}));
        let id = "20261210-000000-abc123";
        let run_dir = session.run_dir(id);
        begin(id, &run_dir, json!({ "task": "log in", "agent": "claude", "runner": "Claude Code", "model": "opus" }));
        assert!(!pointer_path(i64::from(std::process::id())).exists(), "no MCP server is told to record");
        cli_line(r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":12,"output_tokens":3}}}"#);
        event("human", json!({ "action": "pause", "reason": "esc" }));
        cli_line(r#"{"type":"result","subtype":"success","total_cost_usd":0.5,"num_turns":2,"usage":{"input_tokens":50,"output_tokens":20}}"#);
        let s = finish(json!({ "ok": true, "steps": 7, "tool_errors": 1 })).expect("a run that is not recorded still ends with a summary");
        assert_eq!((s["usage"]["input"].as_u64(), s["usage"]["cost_usd"].as_f64()), (Some(50), Some(0.5)));
        assert_eq!((s["tools"]["calls"].as_u64(), s["tools"]["errors"].as_u64()), (Some(7), Some(1)));
        assert_eq!((s["human"]["pauses"].as_u64(), s["recorded"].as_bool()), (Some(1), Some(false)));
        assert_eq!(usage_report(1)["by_model"]["Claude Code · opus"]["tool_calls"], 7, "`waldo usage` still counts it");
        assert_eq!(summary_of(id).unwrap()["task"], "log in", "`waldo traces show` still finds it");

        // Waldo's own runner calls the tools in this process.
        let id = "20261210-000001-def456";
        begin(id, &session.run_dir(id), json!({ "task": "look", "runner": "Gemini API", "model": "flash" }));
        tool("see", &json!({}), "front app: Notes", false, Some(&jpeg()[..]), 40, false, &[]);
        let s = finish(json!({ "ok": true, "steps": 1 })).unwrap();
        assert_eq!((s["tools"]["by_tool"]["see"].as_u64(), s["tools"]["screenshots"].as_u64()), (Some(1), Some(1)));

        // Another app's AI: no folder, and one line in the ledger.
        mcp_start();
        tool("see", &json!({}), "front app: Notes", false, Some(&jpeg()[..]), 40, false, &[]);
        mcp_end();
        *lock(&SESSION) = None;
        assert_eq!(usage_lines(1).len(), 3);
        assert_eq!(store::session_ids(), vec![session.id.clone()]);

        fn files(dir: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                if e.path().is_dir() { files(&e.path(), out) } else { out.push(e.path()) }
            }
        }
        let mut all = Vec::new();
        files(&home, &mut all);
        assert!(!all.iter().any(|f| f.ends_with("events.jsonl")), "{all:?}");
        assert!(!all.iter().any(|f| image_ext(&fs::read(f).unwrap()).is_some()), "no picture is left anywhere: {all:?}");
        drop(session);
        let _ = fs::remove_dir_all(&home);
    }
}
