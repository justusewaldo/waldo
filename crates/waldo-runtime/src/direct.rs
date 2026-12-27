//! Direct in-process API runner for Bring-Your-Own-Key (BYOK) sessions.
//!
//! This is the option, not the default. Tasks run on the login the person
//! already has in Claude Code or Antigravity, and Waldo ships no key.
//!
//! When a person brings an API key of their own for Anthropic (Claude), Google (Gemini),
//! OpenAI (GPT/Codex), xAI (Grok), Groq (LPU), or OpenRouter, Waldo can run
//! the tool loop directly in this process against [`crate::exec::Executor`].
//! That skips spawning an external CLI and skips starting a child MCP server,
//! cutting 3 to 6 seconds of cold-start latency and pruning older screenshots
//! so every step after the first stays fast.
//!
//! Google is the only one that runs a job from goal to
//! audit. [`crate::google`] talks to it, and [`crate::job`] holds the gates.

use crate::exec::Executor;
use crate::harness::{self, Agent, Ev, Thinking};
pub use crate::job::{Heard, Host};
use crate::job::{self, Job, Step};
use crate::{google, keys, spend, state, tools, trace};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Instant;

fn b64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

const MAX_TURNS: usize = 30;

/// A run that used up its turns did not finish, and says so.
fn out_of_turns(steps: u32) -> String {
    format!("Waldo stopped after {steps} steps, and the job is not finished. Ask him to carry on.")
}

const DIRECT_PROMPT: &str = "\
You are driving the user's Mac through Waldo. The user typed this task into Waldo and watches Waldo do it on screen.
- Strictly use only the provided Waldo tools (see, click, type, key, scroll, drag, app, wait, run, confirm) for every step.
- Short plain sentences you write appear next to Waldo on screen, so do not use Markdown formatting, bullet lists, or bold text.
- Before a step that takes a moment, say in one short plain sentence what you are about to do.
- End with a few plain sentences: what you did and what you saw, not how you did it.";

const FAST_ADDENDUM: &str = "\
- Act as directly and concisely as possible.
- When `see` returns a control list that already shows the target control's id or label, click or type into it immediately without extra exploratory calls.
- Prefer `run` to execute predictable multi-step flows (up to 20 steps, using `wait` across transitions) in a single tool call, or use `click` `ids`/`labels` and `type` `id`/`label`/`x,y` + `clear` + `enter` rather than calling see after every single step.
- Pass screenshot: false to see when the numbered control list is enough.
- Keep spoken status updates to one short sentence.";

fn system_instructions(thinking: Thinking) -> String {
    if matches!(thinking, Thinking::Off | Thinking::Low) {
        format!("{DIRECT_PROMPT}\n{FAST_ADDENDUM}\n\n{}", tools::instructions())
    } else {
        format!("{DIRECT_PROMPT}\n\n{}", tools::instructions())
    }
}

fn escape_curl_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Builds a curl `--config -` payload so headers (including the API key) and
/// the request body travel over stdin and never appear in process arguments.
pub(crate) fn build_curl_config(url: &str, headers: &[(&str, String)], body: &Value) -> String {
    let body_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".into());
    let mut cfg = String::with_capacity(body_str.len() + 512);
    cfg.push_str(&format!("url = \"{}\"\n", escape_curl_quoted(url)));
    cfg.push_str("request = \"POST\"\n");
    cfg.push_str("header = \"Content-Type: application/json\"\n");
    for (k, v) in headers {
        cfg.push_str(&format!("header = \"{}: {}\"\n", escape_curl_quoted(k), escape_curl_quoted(v)));
    }
    cfg.push_str(&format!("data-binary = \"{}\"\n", escape_curl_quoted(&body_str)));
    cfg
}

/// An error in words, without the key. Some providers repeat it when they turn
/// it down, and these words go on screen, in the history, and in the records.
pub(crate) fn without_key(said: &str, key: &str) -> String {
    if key.is_empty() { said.to_string() } else { said.replace(key, "[your key]") }
}

pub(crate) fn curl_bin() -> &'static str {
    for p in ["/usr/bin/curl", "/data/data/com.termux/files/usr/bin/curl", "/system/bin/curl"] {
        if std::path::Path::new(p).exists() {
            return p;
        }
    }
    "curl"
}

#[allow(clippy::disallowed_methods)] // calls system curl with config over stdin
fn post_json(url: &str, headers: &[(&str, String)], body: &Value) -> Result<Value, String> {
    let cfg = build_curl_config(url, headers, body);
    let mut cmd = Command::new(curl_bin());
    cmd.args(["-sS", "--max-time", "120", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::env::sanitize_command(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not run curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(cfg.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("Network call failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("Network request failed: {}", if err.is_empty() { "connection error" } else { &err }));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|_| format!("Provider returned non-JSON response: {}", harness::cut(&text, 180)))?;
    if let Some(err) = parsed.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err.as_str())
            .unwrap_or("API error");
        return Err(msg.to_string());
    }
    Ok(parsed)
}

/// One model call, traced: the request's settings, then the full response
/// with its usage, or the error. The messages themselves go in the trace as
/// they are added, so no turn repeats the ones before it.
fn traced_post(provider: &str, turn: usize, url: &str, headers: &[(&str, String)], body: &Value) -> Result<Value, String> {
    let mut params = serde_json::Map::new();
    if let Some(obj) = body.as_object() {
        for (k, v) in obj {
            if !matches!(k.as_str(), "messages" | "contents" | "system" | "systemInstruction" | "tools") {
                params.insert(k.clone(), v.clone());
            }
        }
    }
    trace::event("llm.request", json!({ "provider": provider, "turn": turn, "params": params }));
    let t0 = Instant::now();
    // The key is the first header, for every provider.
    let key = headers.first().map_or("", |(_, v)| v.strip_prefix("Bearer ").unwrap_or(v));
    let result = post_json(url, headers, body).map_err(|e| without_key(&e, key));
    let ms = t0.elapsed().as_millis() as u64;
    match &result {
        Ok(resp) => {
            let usage = trace::Usage::from_response(resp);
            if let Some(u) = &usage {
                trace::add_usage(u);
            }
            trace::event(
                "llm.response",
                json!({ "provider": provider, "turn": turn, "took_ms": ms, "usage": usage.map(|u| u.to_json()), "body": resp }),
            );
        }
        Err(e) => trace::event("llm.error", json!({ "provider": provider, "turn": turn, "took_ms": ms, "error": e })),
    }
    result
}

#[derive(Clone, Debug, PartialEq)]
struct ToolCall {
    id: String,
    name: String,
    input: Value,
}

/// Executes one turn's tool calls strictly sequentially with fail-fast
/// short-circuiting. Once any call returns `is_error == true`, later calls
/// in the same turn are not executed; instead they receive a skipped error
/// result so provider tool-result pairing stays intact without cascading
/// blind OS actions onto broken state.
fn execute_turn_calls(
    calls: &[ToolCall],
    mut run_one: impl FnMut(&ToolCall) -> Result<crate::exec::Output, String>,
) -> Result<Vec<(ToolCall, crate::exec::Output)>, String> {
    let mut out = Vec::with_capacity(calls.len());
    let mut failed_note: Option<String> = None;
    for call in calls {
        if let Some(why) = &failed_note {
            out.push((
                call.clone(),
                crate::exec::Output {
                    text: format!(
                        "Skipped because an earlier tool call in this turn failed: {why}"
                    ),
                    image: None,
                    is_error: true,
                },
            ));
            continue;
        }
        let res = run_one(call)?;
        if res.is_error {
            failed_note = Some(harness::cut(&res.text, 160));
        }
        out.push((call.clone(), res));
    }
    Ok(out)
}

/// Nobody is billed without having chosen it. A key saved in Waldo was chosen.
/// One that only happens to be in the environment was not, so the person is
/// asked before the first call. A yes holds until this process ends. No answer,
/// or nobody to ask, is a no.
fn may_bill(agent: Agent, key: &str, host: &mut dyn Host) -> Result<(), String> {
    static AGREED: Mutex<Vec<Agent>> = Mutex::new(Vec::new());
    let agreed = || AGREED.lock().unwrap_or_else(|e| e.into_inner());
    if keys::stored_key(agent).as_deref() == Some(key) || agreed().contains(&agent) {
        return Ok(());
    }
    let var = keys::env_key(agent).map_or("an API key", |(_, var)| var);
    let card = json!({
        "kind": "decision",
        "question": format!("Waldo found {var} in your environment. This task would be billed to that key's account. Use it?"),
        "options": ["Use it", "Stop here"],
        "safe": 1,
        "seconds": job::DECIDE_SECONDS * 5,
    });
    match host.card(&card, std::time::Duration::from_secs(job::DECIDE_SECONDS * 5)) {
        Heard::Said(v) if v["pick"] == 0 => {
            agreed().push(agent);
            Ok(())
        }
        _ => Err(format!(
            "Nothing was done and nothing was billed. The only way to run this was {var} from your environment, and Waldo does not use that without your yes. Sign in to Claude Code or Antigravity, or save the key to use it from now on: printenv {var} | waldo key {} -",
            agent.id()
        )),
    }
}

/// Runs one task directly against the provider's HTTP API and Waldo's in-process
/// [`Executor`], emitting [`Ev`] events as it goes.
pub fn run(
    agent: Agent,
    api_key: &str,
    model: &str,
    thinking: Thinking,
    task: &str,
    history: &mut Vec<(String, String)>,
    host: &mut dyn Host,
) {
    let started = Instant::now();
    if let Err(note) = may_bill(agent, api_key, host) {
        host.event(Ev::Done { ok: false, note, answer: String::new() });
        return;
    }
    state::audit(json!({
        "event": "direct_run",
        "agent": agent.id(),
        "model": model,
        "thinking": thinking.id(),
    }));

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    crate::overlay::enable();

    let mut exec = Executor::new();
    let result = match agent {
        Agent::Claude => run_anthropic(api_key, model, thinking, task, history, &mut exec, &mut |ev| host.event(ev)),
        Agent::Gemini => run_google(api_key, model, thinking, task, history, &mut exec, host),
        Agent::OpenCode => Err("OpenCode runs over ACP, not via a direct Waldo API key.".into()),
        Agent::Codex | Agent::Grok | Agent::Groq | Agent::OpenRouter => {
            run_openai_compat(agent, api_key, model, thinking, task, history, &mut exec, &mut |ev| host.event(ev))
        }
    };

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    crate::overlay::shutdown();

    let secs = started.elapsed().as_secs_f64();
    match result {
        Ok((steps, answer)) => {
            if !answer.is_empty() {
                history.push((task.to_string(), answer.clone()));
                if history.len() > 10 {
                    history.remove(0);
                }
            }
            let note = harness::done_note(secs, steps);
            host.event(Ev::Done { ok: true, note, answer });
        }
        Err(why) => {
            let note = format!("The run ended early: {}", harness::cut(&why, 320));
            host.event(Ev::Done { ok: false, note, answer: String::new() });
        }
    }
}

// ---- Anthropic Messages API -----------------------------------------------

fn anthropic_tools() -> Value {
    let raw = tools::list();
    let Some(arr) = raw.as_array() else { return json!([]) };
    let mut out: Vec<Value> = arr
        .iter()
        .map(|t| {
            json!({
                "name": t["name"],
                "description": t["description"],
                "input_schema": t["inputSchema"],
            })
        })
        .collect();
    if let Some(last) = out.last_mut().and_then(Value::as_object_mut) {
        last.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    }
    Value::Array(out)
}

/// Removes base64 image blocks from earlier user turns so only the newest turn
/// carries screenshot bytes.
fn prune_anthropic_images(messages: &mut [Value]) {
    let last_idx = messages.len().saturating_sub(1);
    for (idx, msg) in messages.iter_mut().enumerate() {
        if idx == last_idx {
            continue;
        }
        let Some(items) = msg.get_mut("content").and_then(Value::as_array_mut) else { continue };
        for item in items.iter_mut() {
            if item.get("type").and_then(Value::as_str) == Some("tool_result") {
                if let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) {
                    parts.retain(|p| p.get("type").and_then(Value::as_str) != Some("image"));
                }
            }
        }
    }
}

fn parse_anthropic_turn(resp: &Value) -> (Vec<String>, Vec<ToolCall>) {
    let mut texts = Vec::new();
    let mut calls = Vec::new();
    if let Some(arr) = resp.get("content").and_then(Value::as_array) {
        for item in arr {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    let t = item.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    if !t.is_empty() {
                        texts.push(t.to_string());
                    }
                }
                "tool_use" => {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or("call").to_string();
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("see").to_string();
                    let input = item.get("input").cloned().unwrap_or_else(|| json!({}));
                    calls.push(ToolCall { id, name, input });
                }
                _ => {}
            }
        }
    }
    (texts, calls)
}

fn anthropic_thinking_budget(thinking: Thinking) -> Option<(u32, u32)> {
    match thinking {
        Thinking::Off => None,
        Thinking::Low => Some((4096, 1024)),
        Thinking::Medium => Some((8192, 4096)),
        Thinking::High => Some((20480, 16000)),
        Thinking::XHigh => Some((32768, 24000)),
    }
}

fn run_anthropic(
    api_key: &str,
    model: &str,
    thinking: Thinking,
    task: &str,
    history: &[(String, String)],
    exec: &mut Executor,
    on_event: &mut impl FnMut(Ev),
) -> Result<(u32, String), String> {
    let mut messages: Vec<Value> = Vec::new();
    for (u, a) in history {
        messages.push(json!({ "role": "user", "content": u }));
        messages.push(json!({ "role": "assistant", "content": a }));
    }
    messages.push(json!({ "role": "user", "content": task }));

    let tools_val = anthropic_tools();
    let sys = system_instructions(thinking);
    let headers = [
        ("x-api-key", api_key.to_string()),
        ("anthropic-version", "2023-06-01".to_string()),
    ];
    let mut steps = 0u32;
    let mut last_say = String::new();
    trace::event(
        "llm.setup",
        json!({ "provider": "anthropic", "model": model, "thinking": thinking.id(), "system": sys, "tools": tools_val, "messages": messages }),
    );

    for turn in 1..=MAX_TURNS {
        if state::stopped() {
            return Err("Stopped by user.".into());
        }
        prune_anthropic_images(&mut messages);
        let (max_tokens, budget) = match anthropic_thinking_budget(thinking) {
            Some((max_t, b)) => (max_t, Some(b)),
            None => (2048, None),
        };
        let mut body = json!({
            "model": model,
            "max_tokens": max_tokens,
            "system": [{
                "type": "text",
                "text": sys,
                "cache_control": { "type": "ephemeral" }
            }],
            "tools": tools_val,
            "messages": messages,
        });
        if let Some(budget_tokens) = budget {
            body["thinking"] = json!({
                "type": "enabled",
                "budget_tokens": budget_tokens,
            });
        }
        let resp = traced_post("anthropic", turn, "https://api.anthropic.com/v1/messages", &headers, &body)?;
        let (texts, calls) = parse_anthropic_turn(&resp);
        for t in texts {
            last_say = t.clone();
            on_event(Ev::Say(t));
        }
        if calls.is_empty() {
            return Ok((steps, last_say));
        }
        messages.push(json!({
            "role": "assistant",
            "content": resp.get("content").cloned().unwrap_or_else(|| json!([])),
        }));
        let mut results = Vec::new();
        let executed = execute_turn_calls(&calls, |call| {
            if state::stopped() {
                return Err("Stopped by user.".into());
            }
            steps += 1;
            on_event(Ev::Tool(harness::tool_line(&format!("mcp__waldo__{}", call.name), &call.input)));
            let out = exec.call(&call.name, &call.input);
            if out.is_error {
                on_event(Ev::ToolError(harness::cut(&harness::for_a_person(&out.text), 220)));
            }
            Ok(out)
        })?;
        for (call, out) in executed {
            let mut content = vec![json!({ "type": "text", "text": out.text })];
            if let Some(jpeg) = out.image {
                let b64 = b64_encode(&jpeg);
                content.push(json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": "image/jpeg",
                        "data": b64,
                    }
                }));
            }
            results.push(json!({
                "type": "tool_result",
                "tool_use_id": call.id,
                "is_error": out.is_error,
                "content": content,
            }));
        }
        let reply = json!({ "role": "user", "content": results });
        trace::event("llm.tool_results", json!({ "provider": "anthropic", "turn": turn, "messages": [&reply] }));
        messages.push(reply);
    }
    Err(out_of_turns(steps))
}

// ---- Google: from goal to done -----------------------------------------------

/// Cuts what no longer earns its place: every screenshot but the newest, and,
/// once the conversation is long, the words of screens long gone.
fn prune_google(contents: &mut [Value]) {
    const LONG: usize = 600_000;
    const KEEP: usize = 16;
    let last = contents.len().saturating_sub(1);
    for m in contents.iter_mut().take(last) {
        for p in m["parts"].as_array_mut().into_iter().flatten() {
            if let Some(r) = p.get_mut("functionResponse").and_then(Value::as_object_mut) {
                r.remove("parts");
            }
        }
    }
    let size: usize = contents.iter().map(|m| m.to_string().len()).sum();
    if size < LONG {
        return;
    }
    let old = contents.len().saturating_sub(KEEP);
    for m in contents.iter_mut().take(old) {
        for p in m["parts"].as_array_mut().into_iter().flatten() {
            let Some(text) = p.pointer("/functionResponse/response/result").and_then(Value::as_str) else { continue };
            if text.chars().count() > 1200 {
                let short: String = text.chars().take(400).collect();
                p["functionResponse"]["response"]["result"] = json!(format!("{short}\n[The rest of this old screen was cut.]"));
            }
        }
    }
}

/// Holds the next call when money says so. The month's limit ends the run.
/// The job's asks the person, who can let it go on for as much again.
fn may_spend(used: f64, limit: &mut f64, host: &mut dyn Host) -> Result<(), String> {
    let s = spend::load();
    if s.over() {
        return Err(format!(
            "Waldo stopped at his own limit for your Gemini key: {}. This is Waldo's count, not Google's bill. Raise it with `waldo budget {:.0}`, or switch to Claude Code or Antigravity with the login you already have.",
            s.line(),
            (s.month_limit * 2.0).max(10.0)
        ));
    }
    if *limit <= 0.0 || used < *limit {
        return Ok(());
    }
    let card = json!({
        "kind": "decision",
        "question": format!("This job has used about {} on your Gemini key. Carry on?", spend::dollars(used)),
        "options": ["Carry on", "Stop here"],
        "safe": 1,
        "seconds": job::DECIDE_SECONDS * 5,
    });
    match host.card(&card, std::time::Duration::from_secs(job::DECIDE_SECONDS * 5)) {
        Heard::Said(v) if v["pick"] == 0 => {
            *limit += s.job_limit.max(0.5);
            Ok(())
        }
        _ => Err(format!("This job reached Waldo's limit of {} for one job, so he stopped. The job is not finished. `waldo budget --job N` changes the limit.", spend::dollars(*limit))),
    }
}

/// Runs a task on Google. A small one goes straight to work. A bigger one is
/// agreed first and audited last. See [`crate::job`].
fn run_google(
    key: &str,
    model: &str,
    thinking: Thinking,
    task: &str,
    history: &[(String, String)],
    exec: &mut Executor,
    host: &mut dyn Host,
) -> Result<(u32, String), String> {
    let began = state::unix_seconds();
    let mut contents: Vec<Value> = Vec::new();
    for (u, a) in history {
        contents.push(google::user(u));
        contents.push(json!({ "role": "model", "parts": [{ "text": a }] }));
    }
    contents.push(google::user(task));

    let mut tools = google::waldo_tools();
    tools.extend(job::tools());
    let sys = format!("{}\n\n{}", system_instructions(thinking), job::PROMPT);
    trace::event(
        "llm.setup",
        json!({ "provider": "gemini", "model": model, "thinking": thinking.id(), "system": sys, "tools": tools, "messages": contents }),
    );

    let mut job = Job::new(task);
    let mut steps = 0u32;
    let mut last_say = String::new();
    let (mut used, mut limit) = (0.0, spend::load().job_limit);
    let mut must_call: Option<&str> = None;
    // The last look the AI took, to look again at the same place at the end.
    let mut last_look = json!({});

    let mut turn = 0;
    while turn < job.turns() {
        turn += 1;
        if state::stopped() {
            return Err("Stopped by user.".into());
        }
        may_spend(used, &mut limit, host)?;
        prune_google(&mut contents);
        let t0 = Instant::now();
        let ask = google::Ask { key, model, thinking, system: &sys, tools: &tools, contents: &contents, must_call: must_call.take(), turn };
        let reply = google::send(&ask).map_err(|f| f.for_a_person())?;
        used += reply.usd;
        for t in &reply.texts {
            last_say = t.clone();
            host.event(Ev::Say(t.clone()));
        }
        if reply.calls.is_empty() {
            let Some((nudge, must)) = job.words_only() else { return Ok((steps, last_say)) };
            must_call = must;
            contents.push(reply.content);
            contents.push(google::user(&nudge));
            continue;
        }
        state::audit(json!({ "event": "turn", "calls": reply.calls.len(), "ms": t0.elapsed().as_millis() as u64 }));
        contents.push(reply.content);

        // One call at a time. After one fails, the rest of the turn is not
        // done, but each still gets an answer.
        let mut parts: Vec<Value> = Vec::new();
        let mut failed: Option<String> = None;
        for call in &reply.calls {
            if state::stopped() {
                return Err("Stopped by user.".into());
            }
            if let Some(why) = &failed {
                parts.push(google::answer(call, &format!("Skipped because an earlier tool call in this turn failed: {why}"), true, None));
                continue;
            }
            if job::is_mine(&call.name) {
                match job.handle(call, host) {
                    Step::Tell { text, is_error } => {
                        if is_error {
                            failed = Some(harness::cut(&text, 160));
                        }
                        parts.push(google::answer(call, &text, is_error, None));
                    }
                    Step::Off if state::stopped() => return Err("Stopped by user.".into()),
                    Step::Off => return Ok((steps, "Called off before it began. Nothing was changed.".into())),
                    Step::Close(claims) => {
                        host.event(Ev::Say("Checking the work against the goal.".into()));
                        let look = exec.call("see", &last_look);
                        // The person spoke up at the last moment. That is for
                        // the one doing the work, so the job stays open.
                        if let Some(note) = job::spoken_up(&look.text, &state::steer_mark()) {
                            parts.push(google::answer(call, &note, true, None));
                            continue;
                        }
                        let picture = look.image.as_deref().map(b64_encode);
                        let steers: Vec<String> = state::steers_since(began).into_iter().map(|(_, t)| t).collect();
                        let report = match job.audit(key, model, thinking, claims.clone(), (&look.text, picture.as_deref()), &steers, turn) {
                            Ok(r) => r,
                            // The work is done either way. The report says no one checked it.
                            Err(f) if f.why == google::Why::Stopped => return Err("Stopped by user.".into()),
                            Err(_) => claims,
                        };
                        if let Some(again) = job.send_back(&report) {
                            parts.push(google::answer(call, &again, true, None));
                            continue;
                        }
                        trace::event("job.report", report.to_json());
                        host.event(Ev::Report(report.to_json()));
                        return Ok((steps, report.words()));
                    }
                }
                continue;
            }
            let line = harness::tool_line(&format!("mcp__waldo__{}", call.name), &call.args);
            if let Err(why) = job.may_act(&call.name, &call.args) {
                failed = Some(harness::cut(&why, 160));
                parts.push(google::answer(call, &why, true, None));
                continue;
            }
            steps += 1;
            host.event(Ev::Tool(line.clone()));
            if call.name == "see" {
                last_look = json!({ "app": call.args["app"], "max": 200 });
                if last_look["app"].is_null() {
                    last_look = json!({ "max": 200 });
                }
            }
            let out = exec.call(&call.name, &call.args);
            let picture = out.image.as_deref().map(b64_encode);
            job.note(&line, &out.text, out.is_error, picture.as_deref());
            if out.is_error {
                host.event(Ev::ToolError(harness::cut(&harness::for_a_person(&out.text), 220)));
                failed = Some(harness::cut(&out.text, 160));
            }
            let mut text = out.text;
            if let Some(more) = job.grown() {
                text.push_str(more);
            }
            parts.push(google::answer(call, &text, out.is_error, picture.as_deref()));
        }
        let reply = json!({ "role": "user", "parts": parts });
        trace::event("llm.tool_results", json!({ "provider": "gemini", "turn": turn, "messages": [&reply] }));
        contents.push(reply);
    }
    Err(out_of_turns(steps))
}

// ---- OpenAI-Compatible Chat Completions (OpenAI, xAI Grok, Groq, OpenRouter) ----

fn openai_endpoint(agent: Agent) -> &'static str {
    match agent {
        Agent::Grok => "https://api.x.ai/v1/chat/completions",
        Agent::Groq => "https://api.groq.com/openai/v1/chat/completions",
        Agent::OpenRouter => "https://openrouter.ai/api/v1/chat/completions",
        _ => "https://api.openai.com/v1/chat/completions",
    }
}

fn openai_tools() -> Value {
    let raw = tools::list();
    let Some(arr) = raw.as_array() else { return json!([]) };
    let out: Vec<Value> = arr
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t["name"],
                    "description": t["description"],
                    "parameters": t["inputSchema"],
                }
            })
        })
        .collect();
    Value::Array(out)
}

/// Removes earlier screenshot attachment messages so at most one screenshot is
/// sent in the Chat Completions message list.
fn prune_openai_images(messages: &mut Vec<Value>) {
    messages.retain(|m| m.get("_waldo_shot").is_none());
}

fn clean_openai_messages(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| {
            let mut copy = m.clone();
            if let Some(obj) = copy.as_object_mut() {
                obj.remove("_waldo_shot");
            }
            copy
        })
        .collect()
}

fn parse_openai_turn(resp: &Value) -> Result<(Option<String>, Vec<ToolCall>, Value), String> {
    let Some(choice) = resp.get("choices").and_then(Value::as_array).and_then(|c| c.first()) else {
        return Err("Provider returned no choices.".into());
    };
    let msg = choice.get("message").cloned().unwrap_or_else(|| json!({}));
    let text = msg
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut calls = Vec::new();
    if let Some(tc_arr) = msg.get("tool_calls").and_then(Value::as_array) {
        for tc in tc_arr {
            let id = tc.get("id").and_then(Value::as_str).unwrap_or("call").to_string();
            let func = tc.get("function").unwrap_or(&Value::Null);
            let name = func.get("name").and_then(Value::as_str).unwrap_or("see").to_string();
            let raw_args = func.get("arguments").and_then(Value::as_str).unwrap_or("{}");
            let input = serde_json::from_str::<Value>(raw_args).unwrap_or_else(|_| json!({}));
            calls.push(ToolCall { id, name, input });
        }
    }
    Ok((text, calls, msg))
}

fn supports_reasoning_effort(model: &str) -> bool {
    let m = model.to_lowercase();
    m.starts_with("o1")
        || m.starts_with("o3")
        || m.starts_with("o4")
        || m.contains("/o1")
        || m.contains("/o3")
        || m.contains("/o4")
        || m.contains("gpt-5")
        || m.contains("grok-3-mini")
        || m.contains("deepseek-r1")
}

#[allow(clippy::too_many_arguments)]
fn run_openai_compat(
    agent: Agent,
    api_key: &str,
    model: &str,
    thinking: Thinking,
    task: &str,
    history: &[(String, String)],
    exec: &mut Executor,
    on_event: &mut impl FnMut(Ev),
) -> Result<(u32, String), String> {
    let sys = system_instructions(thinking);
    let mut messages: Vec<Value> = vec![json!({ "role": "system", "content": sys })];
    for (u, a) in history {
        messages.push(json!({ "role": "user", "content": u }));
        messages.push(json!({ "role": "assistant", "content": a }));
    }
    messages.push(json!({ "role": "user", "content": task }));

    let tools_val = openai_tools();
    let url = openai_endpoint(agent);
    let mut headers = vec![("Authorization", format!("Bearer {api_key}"))];
    if agent == Agent::OpenRouter {
        headers.push(("HTTP-Referer", "https://justusewaldo.com".to_string()));
        headers.push(("X-Title", "Waldo".to_string()));
    }
    let mut steps = 0u32;
    let mut last_say = String::new();
    trace::event(
        "llm.setup",
        json!({ "provider": agent.id(), "api": "chat completions", "model": model, "thinking": thinking.id(), "system": sys, "tools": tools_val, "messages": messages }),
    );

    for turn in 1..=MAX_TURNS {
        if state::stopped() {
            return Err("Stopped by user.".into());
        }
        let clean_msgs = clean_openai_messages(&messages);
        let mut body = json!({
            "model": model,
            "messages": clean_msgs,
            "tools": tools_val,
        });
        if supports_reasoning_effort(model) && thinking != Thinking::Off {
            let effort = match thinking {
                Thinking::XHigh => "high",
                other => other.cli_effort(),
            };
            body["reasoning_effort"] = json!(effort);
        }
        let resp = traced_post(agent.id(), turn, url, &headers, &body)?;
        let (text, calls, assistant_msg) = parse_openai_turn(&resp)?;
        if let Some(t) = text {
            last_say = t.clone();
            on_event(Ev::Say(t));
        }
        if calls.is_empty() {
            return Ok((steps, last_say));
        }
        messages.push(assistant_msg);
        let mut added: Vec<Value> = Vec::new();
        let mut latest_image: Option<Vec<u8>> = None;
        let executed = execute_turn_calls(&calls, |call| {
            if state::stopped() {
                return Err("Stopped by user.".into());
            }
            steps += 1;
            on_event(Ev::Tool(harness::tool_line(&format!("mcp__waldo__{}", call.name), &call.input)));
            let out = exec.call(&call.name, &call.input);
            if out.is_error {
                on_event(Ev::ToolError(harness::cut(&harness::for_a_person(&out.text), 220)));
            }
            Ok(out)
        })?;
        for (call, out) in executed {
            if out.image.is_some() {
                latest_image = out.image;
            }
            let reply = json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": out.text,
            });
            added.push(reply.clone());
            messages.push(reply);
        }
        if let Some(jpeg) = latest_image {
            prune_openai_images(&mut messages);
            let b64 = b64_encode(&jpeg);
            let shot = json!({
                "_waldo_shot": true,
                "role": "user",
                "content": [
                    { "type": "text", "text": "Current screenshot from see:" },
                    { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{b64}") } }
                ]
            });
            added.push(shot.clone());
            messages.push(shot);
        }
        trace::event("llm.tool_results", json!({ "provider": agent.id(), "turn": turn, "messages": added }));
    }
    Err(out_of_turns(steps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_config_escapes_quotes_and_keeps_keys_out_of_args() {
        let headers = [("Authorization", "Bearer sk-\"test\"\\123".to_string())];
        let body = json!({ "text": "hello \"world\"\nnext" });
        let cfg = build_curl_config("https://api.openai.com/v1/chat/completions", &headers, &body);
        assert!(cfg.contains("header = \"Authorization: Bearer sk-\\\"test\\\"\\\\123\""));
        assert_eq!(without_key("Incorrect API key provided: k-123.", "k-123"), "Incorrect API key provided: [your key].");
        assert!(cfg.contains("data-binary = \"{\\\"text\\\":\\\"hello \\\\\\\"world\\\\\\\"\\\\nnext\\\"}\""));
    }

    #[test]
    fn anthropic_pruning_keeps_only_the_latest_screenshot() {
        let mut msgs = vec![
            json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "1",
                    "content": [
                        { "type": "text", "text": "first see" },
                        { "type": "image", "source": { "data": "old_b64" } }
                    ]
                }]
            }),
            json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "2",
                    "content": [
                        { "type": "text", "text": "second see" },
                        { "type": "image", "source": { "data": "new_b64" } }
                    ]
                }]
            }),
        ];
        prune_anthropic_images(&mut msgs);
        let first_parts = msgs[0]["content"][0]["content"].as_array().unwrap();
        let second_parts = msgs[1]["content"][0]["content"].as_array().unwrap();
        assert_eq!(first_parts.len(), 1, "older screenshot was pruned");
        assert_eq!(second_parts.len(), 2, "newest screenshot stays");
    }

    #[test]
    fn google_keeps_one_screenshot_and_cuts_old_screens_only_when_long() {
        let look = |n: usize, chars: usize| json!({ "role": "user", "parts": [{ "functionResponse": {
            "name": "see", "id": format!("c{n}"), "response": { "result": "x".repeat(chars) }, "parts": [{ "inlineData": { "data": "b64" } }] } }] });
        let mut short: Vec<Value> = (0..3).map(|n| look(n, 5000)).collect();
        prune_google(&mut short);
        let shots = short.iter().filter(|m| m.pointer("/parts/0/functionResponse/parts").is_some()).count();
        assert_eq!(shots, 1, "only the newest look keeps its picture");
        assert!(short.iter().all(|m| m.pointer("/parts/0/functionResponse/response/result").unwrap().as_str().unwrap().len() == 5000));
        let mut long: Vec<Value> = (0..40).map(|n| look(n, 20_000)).collect();
        prune_google(&mut long);
        let size = |m: &Value| m.pointer("/parts/0/functionResponse/response/result").unwrap().as_str().unwrap().len();
        assert!(size(&long[0]) < 600 && size(&long[39]) == 20_000, "old screens are cut, new ones are whole");
        assert_eq!(long[0].pointer("/parts/0/functionResponse/id").unwrap(), "c0", "every answer still names its call");
    }

    #[test]
    fn a_job_at_its_limit_asks_and_a_no_stops_it() {
        struct Says(Heard);
        impl Host for Says {
            fn event(&mut self, _: Ev) {}
            fn card(&mut self, _: &Value, _: std::time::Duration) -> Heard {
                self.0.clone()
            }
        }
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-may-spend-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        let _ = std::fs::create_dir_all(&home);
        let mut limit = 3.0;
        assert!(may_spend(2.9, &mut limit, &mut Says(Heard::Silence)).is_ok(), "under the limit nobody is asked");
        assert!(may_spend(3.1, &mut limit, &mut Says(Heard::Silence)).unwrap_err().contains("not finished"));
        assert!(may_spend(3.1, &mut limit, &mut Says(Heard::Said(json!({ "pick": 0 })))).is_ok() && limit > 3.1);
        spend::add(1000.0);
        assert!(may_spend(0.0, &mut limit, &mut Says(Heard::Said(json!({ "pick": 0 })))).unwrap_err().contains("waldo budget 20"));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// No login, and only a stray key in the shell: the person hears about it
    /// before the first call. `run` ends here before it has a network to reach.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_stray_key_in_the_environment_is_not_billed_without_a_yes() {
        use crate::harness::{resolve_backend, Backend};
        use std::os::unix::fs::PermissionsExt;
        struct Person {
            answer: Heard,
            asked: Vec<Value>,
            ended: Option<(bool, String)>,
        }
        impl Host for Person {
            fn event(&mut self, ev: Ev) {
                if let Ev::Done { ok, note, .. } = ev {
                    self.ended = Some((ok, note));
                }
            }
            fn card(&mut self, card: &Value, _: std::time::Duration) -> Heard {
                self.asked.push(card.clone());
                self.answer.clone()
            }
        }
        let person = |answer: Heard| Person { answer, asked: Vec::new(), ended: None };

        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-stray-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // Every AI Waldo could find on this Mac is one that is signed out.
        let bin = home.join("signed-out");
        std::fs::write(&bin, "#!/bin/sh\necho '{\"loggedIn\":false}'\necho 'Error: not signed in' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let commands = ["WALDO_CLAUDE", "WALDO_AGY", "WALDO_CODEX", "WALDO_OPENCODE"];
        let cleared: Vec<&str> = Agent::ALL.iter().flat_map(|a| a.key_env_vars()).copied().chain(["WALDO_FORCE_CLI", "WALDO_HOME"]).chain(commands).collect();
        let was: Vec<_> = cleared.iter().map(|k| (*k, std::env::var_os(k))).collect();
        cleared.iter().for_each(|k| std::env::remove_var(k));
        std::env::set_var("WALDO_HOME", &home);
        commands.iter().for_each(|k| std::env::set_var(k, &bin));
        let look: Vec<Value> = Agent::ALL
            .iter()
            .filter(|a| a.has_cli())
            .map(|a| json!({ "id": a.id(), "brand": a.brand(), "name": a.name(), "interface": "cli_stream", "discovery_source": "t", "ready": false, "signed_in": false, "status_error": "signed out" }))
            .collect();
        let snap = json!({ "version": 2, "fetched_at": 1, "fingerprint": "", "degraded": false, "harnesses": look });
        std::fs::write(crate::discovery::cache_file(), snap.to_string()).unwrap();

        assert!(resolve_backend(None, None, None).is_err(), "no login and no key: nothing runs");
        std::env::set_var("GROQ_API_KEY", "made-up-groq-key");
        let Ok((Agent::Groq, Backend::DirectApi { key, model, thinking })) = resolve_backend(None, None, None) else { panic!("the stray key is all there is") };
        for answer in [Heard::Nobody, Heard::Silence, Heard::Said(json!({ "pick": 1 }))] {
            let mut p = person(answer);
            run(Agent::Groq, &key, &model, thinking, "x", &mut Vec::new(), &mut p);
            assert!(p.asked[0]["question"].as_str().unwrap().contains("GROQ_API_KEY"), "told which key, and asked");
            let (ok, note) = p.ended.unwrap();
            assert!(!ok && note.contains("nothing was billed") && note.contains("printenv GROQ_API_KEY | waldo key groq -"), "{note}");
            assert!(!note.contains(&key) && !p.asked[0].to_string().contains(&key), "the key itself is never shown");
        }
        let log = std::fs::read_to_string(state::audit_path()).unwrap_or_default();
        assert!(!log.contains("direct_run"), "no run began: {log}");

        // A yes holds for this process. A key saved in Waldo needs no question.
        assert!(may_bill(Agent::Groq, &key, &mut person(Heard::Said(json!({ "pick": 0 })))).is_ok());
        assert!(may_bill(Agent::Groq, &key, &mut person(Heard::Nobody)).is_ok());
        assert!(may_bill(Agent::Grok, "k", &mut person(Heard::Nobody)).is_err(), "and only for that one");
        keys::set_key(Agent::Grok, "made-up-grok-key").unwrap();
        let mut p = person(Heard::Nobody);
        assert!(may_bill(Agent::Grok, "made-up-grok-key", &mut p).is_ok() && p.asked.is_empty());

        for (k, v) in was {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn openai_turn_parses_text_and_tool_calls_and_prunes_old_shots() {
        let resp = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Checking Calculator.",
                    "tool_calls": [{
                        "id": "call_9",
                        "type": "function",
                        "function": {
                            "name": "see",
                            "arguments": "{\"app\":\"Calculator\"}"
                        }
                    }]
                }
            }]
        });
        let (text, calls, _) = parse_openai_turn(&resp).unwrap();
        assert_eq!(text.as_deref(), Some("Checking Calculator."));
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "see");
        assert_eq!(calls[0].input["app"], "Calculator");

        let mut msgs = vec![
            json!({ "role": "user", "content": "hi" }),
            json!({ "_waldo_shot": true, "role": "user", "content": "old shot" }),
        ];
        prune_openai_images(&mut msgs);
        assert_eq!(msgs.len(), 1);
    }

    #[test]
    fn multi_call_turn_short_circuits_after_first_error() {
        let calls = vec![
            ToolCall { id: "c1".into(), name: "click".into(), input: json!({ "id": 1 }) },
            ToolCall { id: "c2".into(), name: "click".into(), input: json!({ "id": 2 }) },
            ToolCall { id: "c3".into(), name: "type".into(), input: json!({ "text": "hi" }) },
        ];
        let mut ran = Vec::new();
        let results = execute_turn_calls(&calls, |call| {
            ran.push(call.id.clone());
            if call.id == "c2" {
                Ok(crate::exec::Output {
                    text: "element 2 no longer exists".into(),
                    image: None,
                    is_error: true,
                })
            } else {
                Ok(crate::exec::Output { text: "ok".into(), image: None, is_error: false })
            }
        })
        .unwrap();
        assert_eq!(ran, vec!["c1", "c2"], "c3 must never execute after c2 fails");
        assert_eq!(results.len(), 3, "every tool_call_id still gets a paired reply");
        assert!(!results[0].1.is_error);
        assert!(results[1].1.is_error);
        assert!(results[2].1.is_error);
        assert!(results[2].1.text.contains("Skipped because an earlier tool call in this turn failed"));
        assert!(results[2].1.text.contains("element 2 no longer exists"));
    }
}
