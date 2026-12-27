//! The one place Waldo talks to Google's Gemini API.
//!
//! It is used only with a Gemini API key the person brought themselves, and
//! that key's account pays for it. Waldo ships no key, and needs none: with no
//! key, tasks run on the person's own Claude Code or Antigravity login.
//!
//! Everything about the API lives here: the model every call uses unless the
//! person picks another, how a request is built, how its stream is read back,
//! what a failure means, and what a call costs. The rest of Waldo sees a
//! [`Reply`] or a [`Fault`].
//!
//! Rules this file depends on, checked against the live API on 27 December
//! 2026:
//!   - Thinking is set with `thinkingLevel`. Gemini 4 Neon takes low, medium,
//!     high, and xhigh. It refuses off and minimal, so Waldo's Off is low.
//!   - A tool's schema goes in `parametersJsonSchema`, whole, as JSON Schema.
//!   - A `functionCall` comes with an `id`, and its `functionResponse` must
//!     carry the same one. A `thoughtSignature` goes back in the part it came
//!     in. Echoing the model's parts untouched does both.
//!   - A tool's screenshot goes inside its `functionResponse`, in `parts`.
//!   - `toolConfig` can make the model call a tool, so a step that must end in
//!     a tool call never ends in plain words.

use crate::keys::Thinking;
use crate::{spend, state, trace};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The model a call with the person's own Gemini key runs on, unless they pick
/// another.
pub const MODEL: &str = "gemini-4-neon";

/// The models Waldo offers on Google, best fit first: id, name, and a note.
pub const MODELS: &[(&str, &str, &str)] = &[
    (MODEL, "Gemini 4 Neon", "Best for Waldo. Fast and sharp"),
    ("gemini-helium", "Gemini Helium", "Half the price. Good for everyday jobs"),
    ("gemini-4-carbon", "Gemini 4 Carbon", "The deepest thinker. Slower and dearer"),
    ("gemini-4-hydrogen", "Gemini 4 Hydrogen", "Quick and light"),
];

const BASE: &str = "https://generativelanguage.googleapis.com/v1beta/models";

/// Written by curl after the last line of a reply, with the HTTP status.
const END: &str = "WALDO-END";

/// Waits between tries when Google is busy or the network drops.
const WAITS: [Duration; 4] = [
    Duration::from_millis(1500),
    Duration::from_secs(4),
    Duration::from_secs(10),
    Duration::from_secs(20),
];

// ---- what it costs ----------------------------------------------------------

/// US dollars for a million tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub input: f64,
    pub cached: f64,
    pub output: f64,
}

/// Google's list price on 27 December 2026. A model not listed counts at the
/// dearest one's price, so the guard errs on the safe side.
pub fn price(model: &str) -> Price {
    let m = model.to_ascii_lowercase();
    if m.contains("neon") {
        Price { input: 3.0, cached: 0.15, output: 15.0 }
    } else if m.contains("helium") || m.contains("hydrogen") {
        Price { input: 1.5, cached: 0.075, output: 7.5 }
    } else {
        Price { input: 4.0, cached: 0.20, output: 20.0 }
    }
}

/// What one call cost, in US dollars. Google counts cached tokens inside the
/// input, and thinking apart from the output but at the output's price.
pub fn cost_usd(model: &str, u: &trace::Usage) -> f64 {
    let p = price(model);
    let fresh = u.input.saturating_sub(u.cache_read) as f64;
    (fresh * p.input + u.cache_read as f64 * p.cached + (u.output + u.reasoning) as f64 * p.output) / 1_000_000.0
}

/// The thinking level as Google names it, for a model that takes it.
pub fn level(model: &str, thinking: Thinking) -> &'static str {
    match thinking {
        Thinking::Off | Thinking::Low => "low",
        Thinking::Medium => "medium",
        Thinking::High => "high",
        Thinking::XHigh if model.contains("carbon") => "high",
        Thinking::XHigh => "xhigh",
    }
}

// ---- what goes out, and what comes back ---------------------------------------

/// One call to the model.
pub struct Ask<'a> {
    pub key: &'a str,
    pub model: &'a str,
    pub thinking: Thinking,
    pub system: &'a str,
    /// Tool declarations, from [`declare`].
    pub tools: &'a [Value],
    pub contents: &'a [Value],
    /// The tool the model must call. None lets it choose, or just talk.
    pub must_call: Option<&'a str>,
    /// Which turn of the run this is, for the trace.
    pub turn: usize,
}

/// One tool call the model made.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: Option<String>,
    pub name: String,
    pub args: Value,
}

/// The model's whole reply.
#[derive(Clone, Debug, Default)]
pub struct Reply {
    /// The model's own message, to send back untouched on the next turn.
    pub content: Value,
    pub texts: Vec<String>,
    pub calls: Vec<Call>,
    pub usage: trace::Usage,
    pub usd: f64,
}

/// Why a call failed, which decides what Waldo does about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The key is missing, wrong, or not allowed.
    Key,
    /// The key's own account is out of credit, or at a limit its owner set.
    Cap,
    /// Too many calls for now. A short wait helps.
    Busy,
    /// The conversation no longer fits.
    Full,
    /// Google will not take this request. Trying again will not help.
    Refused,
    /// The network or Google's servers failed. Trying again may help.
    Passing,
    /// The person pressed stop.
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub why: Why,
    pub message: String,
    /// How long Google asked Waldo to wait.
    pub wait: Option<Duration>,
}

impl Fault {
    fn new(why: Why, message: impl Into<String>) -> Fault {
        Fault { why, message: message.into(), wait: None }
    }

    /// What happened and what to do, in words for the person.
    pub fn for_a_person(&self) -> String {
        let said = crate::harness::cut(&self.message, 160);
        match self.why {
            Why::Key => format!("Google did not accept your key. Set it again in Waldo's menu under Settings, Runs On, or with `waldo key gemini -`. ({said})"),
            Why::Cap => format!(
                "Google says the account behind your Gemini key is out of credit or at a limit set on it. Check it in Google AI Studio, or switch to Claude Code or Antigravity with the login you already have. ({said})"
            ),
            Why::Busy => format!("Google is busy right now. Try again in a minute. ({said})"),
            Why::Full => "This job has grown too long for one conversation. Start a new one for what is left.".into(),
            Why::Refused => format!("Google would not take that request. ({said})"),
            Why::Passing => format!("Waldo could not reach Google. ({said})"),
            Why::Stopped => "Stopped by user.".into(),
        }
    }
}

/// One tool as Google wants it. The schema goes across whole.
pub fn declare(name: &str, description: &str, schema: &Value) -> Value {
    json!({ "name": name, "description": description, "parametersJsonSchema": schema })
}

/// Waldo's own tools, declared for Google.
pub fn waldo_tools() -> Vec<Value> {
    crate::tools::list()
        .as_array()
        .map(|list| {
            list.iter()
                .map(|t| declare(t["name"].as_str().unwrap_or(""), t["description"].as_str().unwrap_or(""), &t["inputSchema"]))
                .collect()
        })
        .unwrap_or_default()
}

/// What the person said, as a message.
pub fn user(text: &str) -> Value {
    json!({ "role": "user", "parts": [{ "text": text }] })
}

/// A tool's answer, with its screenshot inside when it took one.
pub fn answer(call: &Call, text: &str, is_error: bool, jpeg_b64: Option<&str>) -> Value {
    let mut r = json!({ "name": call.name, "response": { "result": text, "is_error": is_error } });
    if let Some(id) = &call.id {
        r["id"] = json!(id);
    }
    if let Some(data) = jpeg_b64 {
        r["parts"] = json!([{ "inlineData": { "mimeType": "image/jpeg", "data": data } }]);
    }
    json!({ "functionResponse": r })
}

fn body(ask: &Ask) -> Value {
    let mut b = json!({
        "systemInstruction": { "parts": [{ "text": ask.system }] },
        "contents": ask.contents,
        "generationConfig": { "thinkingConfig": { "thinkingLevel": level(ask.model, ask.thinking) } },
    });
    if !ask.tools.is_empty() {
        b["tools"] = json!([{ "functionDeclarations": ask.tools }]);
    }
    if let Some(name) = ask.must_call {
        b["toolConfig"] = json!({ "functionCallingConfig": { "mode": "ANY", "allowedFunctionNames": [name] } });
    }
    b
}

// ---- one call -----------------------------------------------------------------

/// Sends one call and reads its whole reply. A busy or broken line is tried
/// again, a few times, further apart each time. A stop ends it at once.
pub fn send(ask: &Ask) -> Result<Reply, Fault> {
    let body = body(ask);
    trace::event(
        "llm.request",
        json!({ "provider": "gemini", "turn": ask.turn, "params": { "model": ask.model, "generationConfig": body["generationConfig"], "toolConfig": body["toolConfig"] } }),
    );
    let mut tries = 0;
    loop {
        let t0 = Instant::now();
        match post(ask, &body) {
            Ok((mut reply, raw)) => {
                reply.usd = cost_usd(ask.model, &reply.usage);
                reply.usage.cost_usd = Some(reply.usd);
                trace::add_usage(&reply.usage);
                spend::add(reply.usd);
                trace::event(
                    "llm.response",
                    json!({ "provider": "gemini", "turn": ask.turn, "took_ms": t0.elapsed().as_millis() as u64, "usage": reply.usage.to_json(), "body": raw }),
                );
                return Ok(reply);
            }
            Err(fault) => {
                trace::event(
                    "llm.error",
                    json!({ "provider": "gemini", "turn": ask.turn, "try": tries + 1, "took_ms": t0.elapsed().as_millis() as u64, "why": format!("{:?}", fault.why), "error": fault.message }),
                );
                let again = matches!(fault.why, Why::Busy | Why::Passing) && tries < WAITS.len();
                if !again {
                    return Err(fault);
                }
                let wait = fault.wait.unwrap_or(WAITS[tries]).min(Duration::from_secs(60));
                tries += 1;
                if !rest(wait) {
                    return Err(Fault::new(Why::Stopped, "stopped"));
                }
            }
        }
    }
}

/// Waits, unless the person stops Waldo first. False when they did.
fn rest(wait: Duration) -> bool {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if state::stopped() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !state::stopped()
}

/// One request over the system's curl. The key and the body go in on stdin,
/// so neither is ever in a process's arguments.
#[allow(clippy::disallowed_methods)] // calls system curl with its config over stdin
fn post(ask: &Ask, body: &Value) -> Result<(Reply, Value), Fault> {
    let url = format!("{BASE}/{}:streamGenerateContent?alt=sse", ask.model);
    let config = crate::direct::build_curl_config(&url, &[("x-goog-api-key", ask.key.to_string())], body);
    let mut cmd = Command::new(crate::direct::curl_bin());
    cmd.args(["-sS", "-N", "--connect-timeout", "15", "--max-time", "600", "--speed-limit", "1", "--speed-time", "150"])
        .arg("-w")
        .arg(format!("\n{END} %{{http_code}} %header{{retry-after}}\n"))
        .args(["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::env::sanitize_command(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| Fault::new(Why::Passing, format!("could not run curl: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.as_bytes());
    }
    let (tx, lines) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let mut text = String::new();
    let mut status = 0u16;
    let mut wait = None;
    loop {
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => match line.strip_prefix(END) {
                Some(end) => {
                    let mut words = end.split_whitespace();
                    status = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                    wait = words.next().and_then(|w| w.parse().ok()).map(Duration::from_secs);
                }
                None => {
                    text.push_str(&line);
                    text.push('\n');
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if state::stopped() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Fault::new(Why::Stopped, "stopped"));
        }
    }
    let mut said = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut said);
    }
    let _ = child.wait();
    if status == 0 {
        let said = said.trim();
        return Err(Fault::new(Why::Passing, if said.is_empty() { "no connection" } else { said }));
    }
    read(status, wait, &text).map_err(|f| Fault { message: crate::direct::without_key(&f.message, ask.key), ..f })
}

/// Reads a reply: `data:` lines when it went well, plain JSON when it did not.
fn read(status: u16, wait: Option<Duration>, text: &str) -> Result<(Reply, Value), Fault> {
    let chunks: Vec<Value> = if text.lines().any(|l| l.starts_with("data:")) {
        text.lines().filter_map(|l| l.strip_prefix("data:")).filter_map(|l| serde_json::from_str(l).ok()).collect()
    } else {
        match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(list)) => list,
            Ok(v) => vec![v],
            Err(_) => Vec::new(),
        }
    };
    if let Some(err) = chunks.iter().find_map(|c| c.get("error")) {
        return Err(classify(status, wait, err["message"].as_str().unwrap_or("")));
    }
    if status != 200 {
        return Err(classify(status, wait, &format!("HTTP {status}")));
    }
    let (content, finish, usage) = fold(&chunks);
    let parts = content["parts"].as_array().cloned().unwrap_or_default();
    let mut reply = Reply { usage: trace::Usage::from_value(&usage).unwrap_or_default(), ..Reply::default() };
    reply.usage.calls = 1;
    for p in &parts {
        if let Some(f) = p.get("functionCall") {
            reply.calls.push(Call {
                id: f["id"].as_str().map(str::to_string),
                name: f["name"].as_str().unwrap_or("").to_string(),
                args: f.get("args").cloned().unwrap_or_else(|| json!({})),
            });
        } else if p["thought"] != true {
            let t = p["text"].as_str().unwrap_or("").trim();
            if !t.is_empty() {
                reply.texts.push(t.to_string());
            }
        }
    }
    if reply.calls.is_empty() && reply.texts.is_empty() {
        // Nothing to go on. A garbled tool call is worth another try. A refusal is not.
        return Err(match finish.as_str() {
            "MALFORMED_FUNCTION_CALL" | "MALFORMED_RESPONSE" | "OTHER" | "" => Fault::new(Why::Passing, "the reply came back empty"),
            "STOP" => Fault::new(Why::Passing, "the reply came back empty"),
            why => Fault::new(Why::Refused, format!("Gemini stopped with {why}")),
        });
    }
    if finish.is_empty() {
        return Err(Fault::new(Why::Passing, "the reply was cut off"));
    }
    let raw = json!({ "content": content, "finishReason": finish, "usageMetadata": usage });
    reply.content = content;
    Ok((reply, raw))
}

/// Puts a stream's pieces back into one message. The parts keep their order
/// and their signatures. Only runs of plain words are joined.
fn fold(chunks: &[Value]) -> (Value, String, Value) {
    let plain = |p: &Value| p.as_object().is_some_and(|o| o.len() == 1 && o.contains_key("text"));
    let mut parts: Vec<Value> = Vec::new();
    let mut finish = String::new();
    let mut usage = Value::Null;
    for c in chunks {
        if c["usageMetadata"].is_object() {
            usage = c["usageMetadata"].clone();
        }
        let candidate = &c["candidates"][0];
        if let Some(f) = candidate["finishReason"].as_str() {
            finish = f.to_string();
        }
        for p in candidate["content"]["parts"].as_array().into_iter().flatten() {
            match parts.last_mut() {
                Some(last) if plain(last) && plain(p) => {
                    let joined = format!("{}{}", last["text"].as_str().unwrap_or(""), p["text"].as_str().unwrap_or(""));
                    last["text"] = json!(joined);
                }
                _ => parts.push(p.clone()),
            }
        }
    }
    (json!({ "role": "model", "parts": parts }), finish, usage)
}

fn classify(status: u16, wait: Option<Duration>, message: &str) -> Fault {
    let low = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    let money = has(&["spend cap", "spending cap", "spend limit", "billing", "prepay", "credits are depleted", "budget"]);
    let why = match status {
        402 => Why::Cap,
        401 | 403 | 429 if money => Why::Cap,
        401 | 403 => Why::Key,
        429 => Why::Busy,
        400 if has(&["api key not valid", "api key expired", "api_key_invalid"]) => Why::Key,
        400 | 413 if has(&["token count", "too long", "token limit", "maximum number of tokens"]) => Why::Full,
        413 => Why::Full,
        400..=499 => Why::Refused,
        _ => Why::Passing,
    };
    Fault { why, message: message.to_string(), wait }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_folds_into_one_reply_with_its_signature_and_ids() {
        // The shape Gemini 4 Neon sent on 27 December 2026.
        let text = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Opening \"}],\"role\":\"model\"}}],\"usageMetadata\":{\"promptTokenCount\":90}}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Notes.\"}],\"role\":\"model\"}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"app\",\"args\":{\"action\":\"open\"},\"id\":\"call_7\"},\"thoughtSignature\":\"Eo==\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":100,\"cachedContentTokenCount\":40,\"candidatesTokenCount\":10,\"thoughtsTokenCount\":5}}\n\n",
        );
        let (r, _) = read(200, None, text).unwrap();
        assert_eq!(r.texts, ["Opening Notes."]);
        assert_eq!(r.calls, [Call { id: Some("call_7".into()), name: "app".into(), args: json!({ "action": "open" }) }]);
        assert_eq!(r.content["parts"][1]["thoughtSignature"], "Eo==", "the signature goes back where it came from");
        assert_eq!((r.usage.input, r.usage.cache_read, r.usage.output, r.usage.reasoning), (100, 40, 10, 5));
        let back = answer(&r.calls[0], "opened", false, Some("QUJD"));
        assert_eq!(back["functionResponse"]["id"], "call_7");
        assert_eq!(back["functionResponse"]["parts"][0]["inlineData"]["data"], "QUJD");
    }

    #[test]
    fn a_cut_off_or_empty_reply_is_never_taken_for_a_finished_one() {
        let cut = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"I have\"}]}}]}\n";
        assert_eq!(read(200, None, cut).unwrap_err().why, Why::Passing);
        let empty = "data: {\"candidates\":[{\"content\":{\"parts\":[]},\"finishReason\":\"STOP\"}]}\n";
        assert_eq!(read(200, None, empty).unwrap_err().why, Why::Passing);
        let refused = "data: {\"candidates\":[{\"content\":{\"parts\":[]},\"finishReason\":\"SAFETY\"}]}\n";
        assert_eq!(read(200, None, refused).unwrap_err().why, Why::Refused);
    }

    #[test]
    fn each_failure_says_what_to_do() {
        let of = |status, msg: &str| read(status, None, &json!({ "error": { "message": msg } }).to_string()).unwrap_err().why;
        assert_eq!(of(400, "API key not valid. Please pass a valid API key."), Why::Key);
        assert_eq!(of(403, "Permission denied"), Why::Key);
        assert_eq!(of(429, "Resource has been exhausted"), Why::Busy);
        assert_eq!(of(429, "Your project has exceeded its monthly spending cap."), Why::Cap);
        assert_eq!(of(402, "Payment required"), Why::Cap);
        assert_eq!(of(400, "The input token count exceeds the maximum"), Why::Full);
        assert_eq!(of(400, "Thinking level MINIMAL is not supported for this model."), Why::Refused);
        assert_eq!(of(503, "The model is overloaded"), Why::Passing);
        assert_eq!(read(502, None, "<html>bad gateway</html>").unwrap_err().why, Why::Passing);
        // The account is the person's own, whatever Google calls it.
        let cap = read(429, None, &json!({ "error": { "message": "Your project has exceeded its monthly spending cap." } }).to_string()).unwrap_err().for_a_person();
        assert!(cap.contains("your Gemini key") && cap.contains("the login you already have"), "{cap}");
    }

    #[test]
    fn a_call_costs_what_google_charges() {
        let u = trace::Usage { input: 1_000_000, cache_read: 900_000, output: 10_000, reasoning: 10_000, ..Default::default() };
        let usd = cost_usd(MODEL, &u);
        assert!((usd - (0.1 * 3.0 + 0.9 * 0.15 + 0.02 * 15.0)).abs() < 1e-9, "{usd}");
        assert!(cost_usd("gemini-helium", &u) < usd);
        assert_eq!(price("something-new"), price("gemini-4-carbon"), "an unknown model counts as the dearest");
    }

    #[test]
    fn requests_follow_googles_rules() {
        let tools = waldo_tools();
        assert_eq!(tools.len(), 10);
        assert!(tools.iter().all(|t| t["parametersJsonSchema"]["type"] == "object" && t.get("parameters").is_none()));
        let contents = [user("hi")];
        let ask = Ask { key: "k", model: MODEL, thinking: Thinking::Off, system: "s", tools: &tools, contents: &contents, must_call: Some("finish"), turn: 1 };
        let b = body(&ask);
        assert_eq!(b["generationConfig"]["thinkingConfig"], json!({ "thinkingLevel": "low" }), "off is low, and no budget is sent");
        assert_eq!(b["toolConfig"]["functionCallingConfig"]["allowedFunctionNames"][0], "finish");
        assert_eq!(level("gemini-4-carbon", Thinking::XHigh), "high");
        assert_eq!(level(MODEL, Thinking::XHigh), "xhigh");
    }
}
