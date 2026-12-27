//! Agent Client Protocol (ACP) stdio client for runtime harness discovery and
//! task execution.
//!
//! ACP is a JSON-RPC 2.0 protocol over newline-delimited stdio supported
//! natively by harnesses such as `agy acp`, `opencode acp`, `gemini --acp`,
//! and external adapters (`claude-agent-acp`, `codex-acp`, or any custom
//! `*-acp` binary).
//!
//! Architecture (strictly layered):
//! 1. **Pure Protocol & Codec Layer:** JSON-RPC 2.0 frame parsing/building,
//!    permission policy, capability normalization ([`parse_probe_responses`]),
//!    and streaming turn event translation ([`TurnStream`]). Zero I/O.
//! 2. **Process-Isolated Stdio Transport (`AcpTransport`):** Always spawns the
//!    ACP server as leader of its own Unix process group (`process_group(0)`),
//!    captures stderr through a memory- and time-bounded [`session::PipeCapture`]
//!    (never calling an unbounded `JoinHandle::join`), and enforces RAII
//!    process-group teardown on `Drop` so grandchildren cannot leak or deadlock.
//! 3. **Typed Protocol Client ([`AcpClient`]):** Clean JSON-RPC request/response
//!    correlation, automatic `-32601` replies to unsupported server requests,
//!    and typed methods (`initialize`, `new_session`, `load_session`,
//!    `set_config_option`, `set_model`, `prompt`, `close`).
//! 4. **High-Level Operations:** [`probe`] for runtime discovery and
//!    [`run_prompt`] for streaming task execution with Waldo attached via MCP.

use crate::env;
use crate::harness::{cut, for_a_person, tool_line, Ev, Server, Thinking};
use crate::session::{self, PipeCapture};
use crate::trace;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const PROTOCOL_VERSION: u64 = 1;
/// What a probe says of a session that started and listed no models. For an AI
/// Waldo knows, that is a problem. For one the person added, it need not be.
pub(crate) const NO_MODELS: &str = "ACP session started but emitted no models (check network or sign-in).";
const STDERR_LIMIT_BYTES: usize = 64 * 1024;
const STDERR_DRAIN_WAIT: Duration = Duration::from_millis(100);
const MAX_CAPABILITY_PROBES: usize = 16;
const CAPABILITY_LOOP_BUDGET: Duration = Duration::from_secs(8);
const CAPABILITY_STEP_TIMEOUT: Duration = Duration::from_secs(3);

// ============================================================================
// Layer 1: Pure ACP Domain Types, JSON-RPC 2.0 Codec, and Parsers
// ============================================================================

/// Thinking / reasoning capability advertised for a specific model.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ThinkingCapability {
    /// Model does not support a separate thinking/effort control.
    None,
    /// Model accepts an explicit effort/thinking level from `levels`.
    SeparateEffort {
        levels: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_level: Option<String>,
    },
    /// Effort is baked into the model ID itself (for example `gemini-4-neon-high`).
    /// Never pass a separate `--effort` flag with this ID.
    BakedInModelId {
        base_model: String,
        level: String,
    },
}

impl ThinkingCapability {
    /// Selectable thinking level IDs to present in pickers and menus.
    pub fn ui_levels(&self) -> Vec<String> {
        match self {
            ThinkingCapability::None => Vec::new(),
            ThinkingCapability::SeparateEffort { levels, .. } => levels.clone(),
            ThinkingCapability::BakedInModelId { level, .. } => vec![level.clone()],
        }
    }

    /// Maps a requested [`Thinking`] onto an effort string guaranteed to be
    /// accepted by this model, or `None` when no effort flag should be passed.
    pub fn resolve_effort(&self, asked: Thinking) -> Option<String> {
        match self {
            ThinkingCapability::None | ThinkingCapability::BakedInModelId { .. } => None,
            ThinkingCapability::SeparateEffort { levels, default_level } => {
                if levels.is_empty() {
                    return None;
                }
                let want = asked.id();
                if let Some(exact) = levels.iter().find(|l| l.eq_ignore_ascii_case(want)) {
                    return Some(exact.clone());
                }
                let fallback_order: &[&str] = match asked {
                    Thinking::Off => &["off", "none", "minimal", "low", "medium", "high"],
                    Thinking::Low => &["low", "minimal", "medium", "high"],
                    Thinking::Medium => &["medium", "high", "low"],
                    Thinking::High => &["high", "medium", "xhigh", "max", "low"],
                    Thinking::XHigh => &["xhigh", "max", "high", "medium", "low"],
                };
                for cand in fallback_order {
                    if let Some(found) = levels.iter().find(|l| l.eq_ignore_ascii_case(cand)) {
                        return Some(found.clone());
                    }
                }
                default_level.clone().or_else(|| levels.first().cloned())
            }
        }
    }
}

/// One model discovered at runtime from an ACP server or native harness probe.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredModel {
    pub id: String,
    pub label: String,
    pub note: String,
    #[serde(default)]
    pub section: String,
    pub thinking: ThinkingCapability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
}

/// How to spawn an ACP server for discovery or execution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpSpec {
    pub bin: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub drop_env: Vec<String>,
    /// When true, probes `session/set_config_option` for each emitted model
    /// option (up to 16 models) so exact per-model `thought_level` options are
    /// recorded.
    #[serde(default)]
    pub probe_model_capabilities: bool,
}

/// Structured result of probing an ACP server via `initialize` + `session/new`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpProbeResult {
    pub name: String,
    pub title: Option<String>,
    pub version: Option<String>,
    pub ready: bool,
    pub error: Option<String>,
    pub plan: Option<String>,
    pub current_model: Option<String>,
    pub current_thinking: Option<String>,
    pub modes: Vec<String>,
    pub auth_methods: Vec<String>,
    pub supports_image_prompt: bool,
    pub supports_load_session: bool,
    /// Primary models (from `configOptions[category="model"]`, falling back to `models.availableModels`).
    pub models: Vec<DiscoveredModel>,
    /// Variant / tier-suffixed models from `models.availableModels` when separate from base `configOptions`.
    pub variant_models: Vec<DiscoveredModel>,
}

/// Structured JSON-RPC 2.0 error object returned by an ACP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn from_value(err: &Value, fallback: &str) -> Self {
        Self {
            code: err["code"].as_i64().unwrap_or(-32000),
            message: err["message"].as_str().unwrap_or(fallback).to_string(),
            data: err.get("data").cloned(),
        }
    }

    pub fn to_json_response(&self) -> Value {
        let mut obj = json!({ "code": self.code, "message": self.message });
        if let Some(data) = &self.data {
            obj["data"] = data.clone();
        }
        json!({ "error": obj })
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// Parsed result of ACP `initialize`.
#[derive(Clone, Debug, PartialEq)]
pub struct InitializeResult {
    pub agent_name: String,
    pub agent_title: Option<String>,
    pub agent_version: Option<String>,
    pub supports_image_prompt: bool,
    pub supports_load_session: bool,
    pub auth_methods: Vec<String>,
    pub raw: Value,
}

impl InitializeResult {
    pub fn from_value(result: Value) -> Self {
        let info = &result["agentInfo"];
        let agent_name = info["name"].as_str().unwrap_or("ACP Agent").to_string();
        let agent_title = info["title"].as_str().map(str::to_string);
        let agent_version = info["version"].as_str().map(str::to_string);
        let caps = &result["agentCapabilities"];
        let supports_image_prompt = caps
            .pointer("/promptCapabilities/image")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let supports_load_session = caps["loadSession"]
            .as_bool()
            .or_else(|| caps["load_session"].as_bool())
            .unwrap_or(false);
        let auth_methods = result["authMethods"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a["id"].as_str().or_else(|| a["name"].as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            agent_name,
            agent_title,
            agent_version,
            supports_image_prompt,
            supports_load_session,
            auth_methods,
            raw: result,
        }
    }
}

/// Parsed result of ACP `session/new` or `session/load`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionInfo {
    pub session_id: String,
    pub config_options: Vec<Value>,
    pub raw: Value,
}

impl SessionInfo {
    fn from_value(result: Value, fallback_sid: Option<&str>) -> Result<Self, String> {
        let session_id = result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| fallback_sid.map(str::to_string))
            .ok_or_else(|| "ACP server did not return a sessionId".to_string())?;
        let config_options = result
            .get("configOptions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(Self {
            session_id,
            config_options,
            raw: result,
        })
    }
}

/// One decoded JSON-RPC 2.0 message received from an ACP server.
#[derive(Clone, Debug, PartialEq)]
pub enum IncomingMessage {
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<RpcError>,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Builds a JSON-RPC 2.0 request object.
pub fn build_request(id: u64, method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
}

/// Builds a JSON-RPC 2.0 success response object.
pub fn build_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Builds a JSON-RPC 2.0 error response object.
pub fn build_error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

/// Parses one newline-delimited JSON-RPC 2.0 frame. Returns `None` for empty or
/// non-JSON lines (such as startup banners written to stdout).
pub fn parse_frame(line: &str) -> Option<IncomingMessage> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    if !val.is_object() {
        return None;
    }
    let method = val.get("method").and_then(Value::as_str).map(str::to_string);
    let id = val.get("id").cloned();
    match (method, id) {
        (Some(method), Some(id)) => Some(IncomingMessage::Request {
            id,
            method,
            params: val.get("params").cloned().unwrap_or(Value::Null),
        }),
        (Some(method), None) => Some(IncomingMessage::Notification {
            method,
            params: val.get("params").cloned().unwrap_or(Value::Null),
        }),
        (None, Some(id)) => Some(IncomingMessage::Response {
            id,
            result: val.get("result").cloned(),
            error: val.get("error").map(|e| RpcError::from_value(e, "ACP RPC error")),
        }),
        (None, None) => None,
    }
}

fn id_matches(id: &Value, want: u64) -> bool {
    id.as_u64() == Some(want)
        || id.as_str().and_then(|s| s.parse::<u64>().ok()) == Some(want)
}

/// Recognizes tier-suffixed model IDs such as `gemini-4-neon-high` or
/// `claude-opus-5-5-low` when the stripped prefix matches a known base model
/// (or matches a standard `-low`/`-medium`/`-high`/`-xhigh` tier suffix).
pub fn split_tier_suffix<'a>(model_id: &'a str, known_bases: &[String]) -> Option<(&'a str, &'a str)> {
    for suffix in ["-xhigh", "-high", "-medium", "-low"] {
        if let Some(base) = model_id.strip_suffix(suffix) {
            let level = &suffix[1..];
            if known_bases.is_empty() || known_bases.iter().any(|b| b.eq_ignore_ascii_case(base)) {
                return Some((base, level));
            }
        }
    }
    None
}

fn find_config_option<'a>(options: &'a [Value], category: &str, id: &str) -> Option<&'a Value> {
    options
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some(category))
        .or_else(|| options.iter().find(|o| o.get("id").and_then(Value::as_str) == Some(id)))
}

fn extract_thought_levels(config_options: &[Value]) -> (Vec<String>, Option<String>) {
    let Some(opt) = find_config_option(config_options, "thought_level", "thought_level") else {
        return (Vec::new(), None);
    };
    let current = opt.get("currentValue").and_then(Value::as_str).map(str::to_string);
    let levels = opt
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.get("value").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (levels, current)
}

fn non_chat_model(id: &str) -> bool {
    let low = id.to_ascii_lowercase();
    low.contains("embedding")
        || low.contains("lyria")
        || low.ends_with("-image")
        || low.contains("-image-")
        || low.contains("live-translate")
        || low.contains("flash-live")
        || low.contains("whisper")
        || low.contains("tts")
}

/// Parses ACP `initialize` + `session/new` responses (plus optional per-model
/// `thought_level` overrides collected via `session/set_config_option`) into a
/// normalized [`AcpProbeResult`]. Pure function for unit testing.
pub fn parse_probe_responses(
    init_result: &Value,
    session_resp: &Value,
    per_model_thought: &[(String, Vec<String>, Option<String>)],
) -> AcpProbeResult {
    let init = InitializeResult::from_value(init_result.clone());

    if let Some(err) = session_resp.get("error") {
        let msg = err["message"].as_str().unwrap_or("ACP session/new failed").to_string();
        return AcpProbeResult {
            name: init.agent_name,
            title: init.agent_title,
            version: init.agent_version,
            ready: false,
            error: Some(msg),
            plan: None,
            current_model: None,
            current_thinking: None,
            modes: Vec::new(),
            auth_methods: init.auth_methods,
            supports_image_prompt: init.supports_image_prompt,
            supports_load_session: init.supports_load_session,
            models: Vec::new(),
            variant_models: Vec::new(),
        };
    }

    let res = session_resp.get("result").unwrap_or(session_resp);
    let plan = res
        .pointer("/_meta/antigravity/tier/name")
        .and_then(Value::as_str)
        .map(str::to_string);

    let config_options = res
        .get("configOptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (default_thought_levels, current_thinking) = extract_thought_levels(&config_options);

    let modes: Vec<String> = res
        .pointer("/modes/availableModes")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
        .or_else(|| {
            find_config_option(&config_options, "mode", "mode")
                .and_then(|o| o.get("options"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|m| m["value"].as_str().map(str::to_string)).collect())
        })
        .unwrap_or_default();

    let model_cfg = find_config_option(&config_options, "model", "model");
    let current_model = model_cfg
        .and_then(|o| o.get("currentValue"))
        .and_then(Value::as_str)
        .or_else(|| res.pointer("/models/currentModelId").and_then(Value::as_str))
        .map(str::to_string);

    let mut models: Vec<DiscoveredModel> = Vec::new();
    let mut base_ids: Vec<String> = Vec::new();

    if let Some(cfg) = model_cfg {
        if let Some(opts) = cfg.get("options").and_then(Value::as_array) {
            for opt in opts {
                let Some(id) = opt["value"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let label = opt["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
                    .to_string();
                let desc = opt["description"].as_str().map(str::trim).unwrap_or("");
                let section = if non_chat_model(id) { "overflow" } else { "main" }.to_string();

                let thinking = if let Some((_, levels, def)) = per_model_thought.iter().find(|(m, _, _)| m == id) {
                    if levels.is_empty() {
                        ThinkingCapability::None
                    } else {
                        ThinkingCapability::SeparateEffort {
                            levels: levels.clone(),
                            default_level: def.clone(),
                        }
                    }
                } else if !default_thought_levels.is_empty() {
                    ThinkingCapability::SeparateEffort {
                        levels: default_thought_levels.clone(),
                        default_level: current_thinking.clone(),
                    }
                } else {
                    ThinkingCapability::None
                };

                let note = if !desc.is_empty() {
                    desc.to_string()
                } else {
                    match &thinking {
                        ThinkingCapability::SeparateEffort { levels, .. } => {
                            format!("Effort: {}", levels.join("/"))
                        }
                        ThinkingCapability::None => "ACP model".to_string(),
                        ThinkingCapability::BakedInModelId { level, .. } => format!("Fixed effort: {level}"),
                    }
                };
                base_ids.push(id.to_string());
                models.push(DiscoveredModel {
                    id: id.to_string(),
                    label,
                    note,
                    section,
                    thinking,
                    context_window: None,
                    supports_images: Some(init.supports_image_prompt),
                });
            }
        }
    }

    let mut variant_models: Vec<DiscoveredModel> = Vec::new();
    if let Some(avail) = res.pointer("/models/availableModels").and_then(Value::as_array) {
        let had_base_models = !models.is_empty();
        for item in avail {
            let Some(id) = item["modelId"]
                .as_str()
                .or_else(|| item["id"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let label = item["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_string();
            let desc = item["description"].as_str().map(str::trim).unwrap_or("");
            let thinking = if let Some((base, level)) = split_tier_suffix(id, &base_ids) {
                ThinkingCapability::BakedInModelId {
                    base_model: base.to_string(),
                    level: level.to_string(),
                }
            } else {
                ThinkingCapability::None
            };
            let note = if !desc.is_empty() {
                desc.to_string()
            } else {
                match &thinking {
                    ThinkingCapability::BakedInModelId { level, .. } => format!("Fixed {level} effort"),
                    _ => "ACP model".to_string(),
                }
            };
            let dm = DiscoveredModel {
                id: id.to_string(),
                label,
                note,
                section: if non_chat_model(id) { "overflow" } else { "main" }.to_string(),
                thinking,
                context_window: None,
                supports_images: Some(init.supports_image_prompt),
            };
            if had_base_models {
                if !models.iter().any(|m| m.id.eq_ignore_ascii_case(id)) {
                    variant_models.push(dm);
                }
            } else {
                models.push(dm);
            }
        }
    }

    let ready = !models.is_empty() || !variant_models.is_empty();
    let error = if ready {
        None
    } else {
        Some(NO_MODELS.to_string())
    };

    AcpProbeResult {
        name: init.agent_name,
        title: init.agent_title,
        version: init.agent_version,
        ready,
        error,
        plan,
        current_model,
        current_thinking,
        modes,
        auth_methods: init.auth_methods,
        supports_image_prompt: init.supports_image_prompt,
        supports_load_session: init.supports_load_session,
        models,
        variant_models,
    }
}

/// Formats an ACP `tool_call` or `tool_call_update` payload as a concise Waldo
/// step line (handles both `call_mcp_tool` used by `agy acp` and `waldo_<tool>`
/// used by `opencode acp`).
pub fn acp_tool_line(upd: &Value) -> Option<String> {
    let name = upd["name"].as_str().unwrap_or("");
    let title = upd["title"].as_str().unwrap_or("");
    let args = upd.get("args").or_else(|| upd.get("rawInput")).unwrap_or(&Value::Null);

    if name == "call_mcp_tool" {
        let server = args["ServerName"].as_str().unwrap_or("");
        let tool = args["ToolName"].as_str().unwrap_or("tool");
        if server == "waldo" || server.starts_with("waldo_") {
            return Some(tool_line(&format!("mcp__waldo__{tool}"), &args["Arguments"]));
        }
        return Some(tool_line(&format!("mcp__{server}__{tool}"), &args["Arguments"]));
    }

    let candidate = if !name.is_empty() { name } else { title };
    if candidate.is_empty() {
        return None;
    }
    if candidate.starts_with("mcp__waldo__") {
        return Some(tool_line(candidate, args));
    }
    if let Some(verb) = candidate.strip_prefix("waldo_") {
        return Some(tool_line(&format!("mcp__waldo__{verb}"), args));
    }
    if let Some(verb) = candidate.strip_prefix("waldo/") {
        return Some(tool_line(&format!("mcp__waldo__{verb}"), args));
    }
    Some(tool_line(candidate, args))
}

/// Waldo's tools by name, as [`crate::tools`] lists them.
fn is_waldo_tool(name: &str) -> bool {
    crate::tools::list().as_array().into_iter().flatten().any(|t| t["name"] == name)
}

/// Returns true when an ACP `session/request_permission` is for one of Waldo's
/// own MCP tools, by its whole name. The words around a name do not count: a
/// shell command can hold any text, and an agent may put it in the title.
pub fn is_waldo_permission_request(params: &Value) -> bool {
    let tc = &params["toolCall"];
    // The title speaks only for an agent that sends no name.
    let call = tc["name"].as_str().filter(|n| !n.is_empty()).or(tc["title"].as_str()).unwrap_or("");
    if call == "call_mcp_tool" {
        let raw = tc.get("rawInput").or_else(|| tc.get("args")).unwrap_or(&Value::Null);
        let server = raw["ServerName"].as_str().unwrap_or("");
        return (server == "waldo" || server.starts_with("waldo_")) && raw["ToolName"].as_str().is_some_and(is_waldo_tool);
    }
    ["mcp__waldo__", "waldo_", "waldo/"].iter().any(|p| call.strip_prefix(p).is_some_and(is_waldo_tool))
}

/// Builds the JSON-RPC 2.0 response for an ACP `session/request_permission`
/// request: allows Waldo MCP tools and rejects non-Waldo tools. With no way
/// to reject among the options, the answer is "cancelled".
pub fn build_permission_reply(req_id: Value, params: &Value) -> Value {
    let allow_waldo = is_waldo_permission_request(params);
    let options = params["options"].as_array().cloned().unwrap_or_default();
    let picked = if allow_waldo {
        options
            .iter()
            .find(|o| o["kind"].as_str().is_some_and(|k| k.contains("allow")))
            .or_else(|| options.first())
    } else {
        options
            .iter()
            .find(|o| o["kind"].as_str().is_some_and(|k| k.contains("reject") || k.contains("deny")))
    };
    let outcome = match picked.and_then(|o| o["optionId"].as_str()) {
        Some(opt_id) => json!({ "outcome": "selected", "optionId": opt_id }),
        None => json!({ "outcome": "cancelled" }),
    };
    build_response(req_id, json!({ "outcome": outcome }))
}

/// Pure stateful translator from ACP `session/update` notifications into
/// normalized Waldo [`Ev`] events.
#[derive(Default)]
pub struct TurnStream {
    words: String,
    pub last_say: String,
    told_tools: HashSet<String>,
    pub steps: u32,
}

impl TurnStream {
    pub fn flush(&mut self, on_event: &mut dyn FnMut(Ev)) {
        let trimmed = self.words.trim().to_string();
        self.words.clear();
        if !trimmed.is_empty() {
            self.last_say = trimmed.clone();
            on_event(Ev::Say(trimmed));
        }
    }

    pub fn handle_update(&mut self, params: &Value, on_event: &mut dyn FnMut(Ev)) {
        let upd = &params["update"];
        match upd["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                if let Some(text) = upd.pointer("/content/text").and_then(Value::as_str) {
                    self.words.push_str(text);
                }
            }
            "tool_call" | "tool_call_update" => {
                self.flush(on_event);
                let call_id = upd["toolCallId"].as_str().unwrap_or("").to_string();
                let status = upd["status"].as_str().unwrap_or("");
                let has_input = upd.get("args").is_some()
                    || upd.get("rawInput").and_then(Value::as_object).is_some_and(|m| !m.is_empty());
                if (matches!(status, "in_progress" | "completed" | "failed") || has_input)
                    && !call_id.is_empty()
                    && self.told_tools.insert(call_id)
                {
                    if let Some(line) = acp_tool_line(upd) {
                        self.steps += 1;
                        on_event(Ev::Tool(line));
                    }
                }
                if matches!(status, "failed" | "error") {
                    let why = upd
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .or_else(|| upd.pointer("/content/0/content/text").and_then(Value::as_str))
                        .unwrap_or("The tool failed.");
                    on_event(Ev::ToolError(cut(&for_a_person(why), 220)));
                }
            }
            _ => {}
        }
    }
}

fn parse_usage(result: &Value) -> Option<trace::Usage> {
    let usage = result.get("usage")?;
    let u = trace::Usage {
        input: usage["inputTokens"].as_u64().unwrap_or(0),
        output: usage["outputTokens"].as_u64().unwrap_or(0),
        cache_read: usage["cachedReadTokens"].as_u64().unwrap_or(0),
        cache_write: usage["cachedWriteTokens"].as_u64().unwrap_or(0),
        reasoning: usage["thoughtTokens"].as_u64().unwrap_or(0),
        cost_usd: None,
        calls: 1,
    };
    (u.input > 0 || u.output > 0).then_some(u)
}

// ============================================================================
// Layer 2: Process-Group Isolated Stdio Transport with RAII Drop
// ============================================================================

struct AcpTransport {
    child: Child,
    pgid: i32,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Option<PipeCapture>,
    closed: bool,
}

impl AcpTransport {
    /// Spawns the ACP server cleanly in its own Unix process group
    /// (`process_group(0)`), with sanitized proxy/CA environment, newline
    /// stdout framing, and memory-/time-bounded stderr capture.
    #[allow(clippy::disallowed_methods)] // spawns the ACP stdio agent process by design
    fn spawn(spec: &AcpSpec, extra_env: &[(String, String)]) -> Result<Self, String> {
        let mut cmd = Command::new(&spec.bin);
        cmd.args(&spec.args);
        if spec.cwd.is_dir() {
            cmd.current_dir(&spec.cwd);
        }
        for key in &spec.drop_env {
            cmd.env_remove(key);
        }
        env::sanitize_command(&mut cmd);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        // Always isolate in a dedicated process group so wrappers (Node, npx,
        // shell shims) and all grandchildren are reaped cleanly together.
        cmd.process_group(0);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Could not start ACP server {}: {e}", spec.bin.display()))?;
        let pgid = child.id() as i32;
        let stdin = child.stdin.take().ok_or_else(|| {
            session::terminate_child_group(&mut child, pgid, Duration::ZERO, Duration::from_millis(100));
            "ACP server has no stdin".to_string()
        })?;
        session::outlive_reader(&stdin);
        let stdout = child.stdout.take().ok_or_else(|| {
            session::terminate_child_group(&mut child, pgid, Duration::ZERO, Duration::from_millis(100));
            "ACP server has no stdout".to_string()
        })?;
        let stderr = child.stderr.take().map(|e| PipeCapture::spawn(e, STDERR_LIMIT_BYTES));

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            child,
            pgid,
            stdin: Some(stdin),
            lines: rx,
            stderr,
            closed: false,
        })
    }

    fn pgid(&self) -> i32 {
        self.pgid
    }

    fn send(&mut self, msg: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("ACP transport stdin is already closed")?;
        writeln!(stdin, "{msg}")
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("Could not write to ACP server: {e}"))
    }

    fn recv_line(&self, timeout: Duration) -> Result<String, RecvTimeoutError> {
        self.lines.recv_timeout(timeout)
    }

    fn shutdown_inner(&mut self, eof_grace: Duration, term_grace: Duration) -> String {
        if self.closed {
            return self
                .stderr
                .as_ref()
                .map(|c| c.collect_string(Duration::ZERO))
                .unwrap_or_default();
        }
        self.closed = true;
        // Close stdin first to signal clean EOF per ACP stdio semantics.
        self.stdin.take();
        session::terminate_child_group(&mut self.child, self.pgid, eof_grace, term_grace);
        self.stderr
            .as_ref()
            .map(|c| c.collect_string(STDERR_DRAIN_WAIT))
            .unwrap_or_default()
    }

    fn close(mut self, eof_grace: Duration, term_grace: Duration) -> String {
        self.shutdown_inner(eof_grace, term_grace)
    }
}

impl Drop for AcpTransport {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.shutdown_inner(Duration::from_millis(40), Duration::from_millis(150));
        }
    }
}

// ============================================================================
// Layer 3: Typed ACP JSON-RPC 2.0 Client
// ============================================================================

/// High-level ACP stdio JSON-RPC 2.0 client. Owns its [`AcpTransport`] so
/// dropping the client always terminates and reaps the full process group.
pub struct AcpClient {
    transport: AcpTransport,
    next_id: u64,
    trace_io: bool,
}

impl AcpClient {
    /// Connects to an ACP stdio server in its own isolated process group.
    pub fn connect(spec: &AcpSpec, extra_env: &[(String, String)], trace_io: bool) -> Result<Self, String> {
        let transport = AcpTransport::spawn(spec, extra_env)?;
        Ok(Self {
            transport,
            next_id: 1,
            trace_io,
        })
    }

    /// Process group ID of the ACP server (and all its descendants).
    pub fn pgid(&self) -> i32 {
        self.transport.pgid()
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn call_with_handlers(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        mut on_notification: impl FnMut(&str, &Value),
        mut on_request: impl FnMut(Value, &str, &Value) -> Value,
    ) -> Result<Result<Value, RpcError>, String> {
        let req_id = self.alloc_id();
        let req = build_request(req_id, method, params);
        self.transport.send(&req)?;

        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("ACP {method} (id {req_id}) timed out after {}s", timeout.as_secs()));
            }
            match self.transport.recv_line(left) {
                Ok(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if self.trace_io {
                        trace::cli_line(trimmed);
                    }
                    let Some(frame) = parse_frame(trimmed) else { continue };
                    match frame {
                        IncomingMessage::Response { id, result, error } if id_matches(&id, req_id) => {
                            if let Some(err) = error {
                                return Ok(Err(err));
                            }
                            return Ok(Ok(result.unwrap_or_else(|| json!({}))));
                        }
                        IncomingMessage::Response { .. } => {
                            // Unmatched response (for example from a cancelled call); ignore.
                        }
                        IncomingMessage::Request { id, method: srv_method, params: srv_params } => {
                            let reply = on_request(id, &srv_method, &srv_params);
                            let _ = self.transport.send(&reply);
                        }
                        IncomingMessage::Notification { method: note_method, params: note_params } => {
                            on_notification(&note_method, &note_params);
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!("ACP {method} (id {req_id}) timed out after {}s", timeout.as_secs()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("ACP server closed stdout before answering {method}"));
                }
            }
        }
    }

    fn call_simple(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Result<Value, RpcError>, String> {
        self.call_with_handlers(
            method,
            params,
            timeout,
            |_, _| {},
            |id, srv_method, _| {
                build_error_response(id, -32601, &format!("Client method not supported: {srv_method}"))
            },
        )
    }

    /// Runs the ACP `initialize` handshake.
    pub fn initialize(&mut self, timeout: Duration) -> Result<InitializeResult, String> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {},
            "clientInfo": { "name": "waldo", "version": env!("CARGO_PKG_VERSION") }
        });
        match self.call_simple("initialize", params, timeout)? {
            Ok(result) => Ok(InitializeResult::from_value(result)),
            Err(rpc_err) => Err(rpc_err.message),
        }
    }

    /// Starts a fresh ACP session (`session/new`). Returns `Ok(Err(RpcError))`
    /// when the server answered cleanly with a JSON-RPC error (for example
    /// auth or client-deprecation refusal).
    pub fn new_session(
        &mut self,
        cwd: &Path,
        mcp_servers: &[Value],
        timeout: Duration,
    ) -> Result<Result<SessionInfo, RpcError>, String> {
        let params = json!({
            "cwd": cwd.display().to_string(),
            "mcpServers": mcp_servers,
        });
        match self.call_simple("session/new", params, timeout)? {
            Ok(result) => Ok(Ok(SessionInfo::from_value(result, None)?)),
            Err(rpc_err) => Ok(Err(rpc_err)),
        }
    }

    /// Attempts to resume an existing ACP session (`session/load`). Returns
    /// `Ok(None)` if the server rejected the load with an RPC error so the
    /// caller can seamlessly fall back to `new_session`.
    pub fn load_session(
        &mut self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[Value],
        timeout: Duration,
    ) -> Result<Option<SessionInfo>, String> {
        let params = json!({
            "sessionId": session_id,
            "cwd": cwd.display().to_string(),
            "mcpServers": mcp_servers,
        });
        match self.call_simple("session/load", params, timeout)? {
            Ok(result) => Ok(Some(SessionInfo::from_value(result, Some(session_id))?)),
            Err(_) => Ok(None),
        }
    }

    /// Updates a session config option (`session/set_config_option`) and
    /// returns the refreshed `configOptions` array when emitted.
    pub fn set_config_option(
        &mut self,
        session_id: &str,
        config_id: &str,
        value: &str,
        timeout: Duration,
    ) -> Result<Option<Vec<Value>>, String> {
        let params = json!({
            "sessionId": session_id,
            "configId": config_id,
            "value": value,
        });
        match self.call_simple("session/set_config_option", params, timeout)? {
            Ok(result) => Ok(result.get("configOptions").and_then(Value::as_array).cloned()),
            Err(_) => Ok(None),
        }
    }

    /// Legacy fallback for ACP servers that expose `session/set_model` instead
    /// of `configOptions`.
    pub fn set_model(&mut self, session_id: &str, model_id: &str, timeout: Duration) -> Result<(), String> {
        let params = json!({
            "sessionId": session_id,
            "modelId": model_id,
        });
        let _ = self.call_simple("session/set_model", params, timeout)?;
        Ok(())
    }

    /// Sends one `session/prompt` turn, forwarding notifications and
    /// server-initiated requests until the turn completes.
    pub fn prompt(
        &mut self,
        session_id: &str,
        prompt_text: &str,
        timeout: Duration,
        on_notification: impl FnMut(&str, &Value),
        on_request: impl FnMut(Value, &str, &Value) -> Value,
    ) -> Result<Result<Value, RpcError>, String> {
        let params = json!({
            "sessionId": session_id,
            "prompt": [{ "type": "text", "text": prompt_text }]
        });
        self.call_with_handlers("session/prompt", params, timeout, on_notification, on_request)
    }

    /// Cleanly terminates the ACP server process group with standard task
    /// shutdown grace and returns any bounded stderr output.
    pub fn close(self) -> String {
        self.transport.close(Duration::from_millis(80), Duration::from_millis(300))
    }

    /// Fast bounded teardown for discovery probes.
    pub fn close_fast(self) -> String {
        self.transport.close(Duration::from_millis(40), Duration::from_millis(150))
    }
}

// ============================================================================
// Layer 4: High-Level Discovery Probe & Streaming Task Execution
// ============================================================================

fn with_stderr(err: String, stderr: &str) -> String {
    if stderr.trim().is_empty() {
        err
    } else {
        format!("{err}: {}", cut(stderr, 160))
    }
}

/// Probes an ACP stdio server via `initialize`, `session/new`, and optional
/// per-model `session/set_config_option` calls. Always terminates and reaps
/// the entire process group before returning.
pub fn probe(spec: &AcpSpec, timeout: Duration) -> Result<AcpProbeResult, String> {
    let mut client = AcpClient::connect(spec, &[], false)?;

    let init = match client.initialize(timeout) {
        Ok(i) => i,
        Err(e) => {
            let stderr = client.close_fast();
            return Err(with_stderr(e, &stderr));
        }
    };

    let session_outcome = match client.new_session(&spec.cwd, &[], timeout) {
        Ok(res) => res,
        Err(e) => {
            let stderr = client.close_fast();
            return Err(with_stderr(e, &stderr));
        }
    };

    let (session_resp, per_model_thought) = match session_outcome {
        Err(rpc_err) => (rpc_err.to_json_response(), Vec::new()),
        Ok(sess) => {
            let mut per_model = Vec::new();
            if spec.probe_model_capabilities {
                if let Some(model_opt) = find_config_option(&sess.config_options, "model", "model") {
                    let config_id = model_opt["id"].as_str().unwrap_or("model").to_string();
                    let options = model_opt
                        .get("options")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if options.len() <= MAX_CAPABILITY_PROBES {
                        let loop_deadline = Instant::now() + CAPABILITY_LOOP_BUDGET;
                        for opt in options {
                            let left = loop_deadline.saturating_duration_since(Instant::now());
                            if left.is_zero() {
                                break;
                            }
                            let Some(val) = opt["value"].as_str() else { continue };
                            match client.set_config_option(
                                &sess.session_id,
                                &config_id,
                                val,
                                CAPABILITY_STEP_TIMEOUT.min(left),
                            ) {
                                Ok(Some(opts)) => {
                                    let (levels, def) = extract_thought_levels(&opts);
                                    per_model.push((val.to_string(), levels, def));
                                }
                                Ok(None) => {}
                                Err(_) => break,
                            }
                        }
                    }
                }
            }
            (json!({ "result": sess.raw }), per_model)
        }
    };

    let _ = client.close_fast();
    Ok(parse_probe_responses(&init.raw, &session_resp, &per_model_thought))
}

/// Parameters for one ACP task turn.
pub struct AcpRun<'a> {
    pub spec: &'a AcpSpec,
    pub task: &'a str,
    pub instructions: &'a str,
    pub resume: Option<&'a str>,
    pub model: Option<&'a str>,
    pub thinking: Option<Thinking>,
    pub server: &'a Server<'a>,
}

/// Runs one task through an ACP stdio server with Waldo attached as its MCP
/// server, streaming [`Ev`] events and calling `on_spawn(pgid)` as soon as the
/// process group is started so Stop / Steer can terminate it immediately.
pub fn run_prompt(
    run: &AcpRun<'_>,
    mut on_spawn: impl FnMut(i32),
    mut on_event: impl FnMut(Ev),
) -> Result<(), String> {
    let started = Instant::now();
    trace::event(
        "cli.command",
        json!({
            "protocol": "acp",
            "program": run.spec.bin.display().to_string(),
            "args": run.spec.args,
            "dir": run.spec.cwd.display().to_string(),
            "model": run.model,
            "thinking": run.thinking.map(Thinking::id),
        }),
    );

    let mut client = AcpClient::connect(run.spec, run.server.env, true)?;
    on_spawn(client.pgid());

    let mcp_env: Vec<Value> = run
        .server
        .env
        .iter()
        .map(|(k, v)| json!({ "name": k, "value": v }))
        .collect();
    let mcp_servers = vec![json!({
        "name": "waldo",
        "command": run.server.waldo.display().to_string(),
        "args": ["mcp"],
        "env": mcp_env,
    })];

    let turn_result = run_prompt_session(&mut client, run, &mcp_servers, started, &mut on_event);

    let stderr = client.close();
    if !stderr.trim().is_empty() {
        trace::event("cli.stderr", json!({ "text": stderr }));
    }
    turn_result.map_err(|e| with_stderr(e, &stderr))
}

fn run_prompt_session(
    client: &mut AcpClient,
    run: &AcpRun<'_>,
    mcp_servers: &[Value],
    started: Instant,
    on_event: &mut impl FnMut(Ev),
) -> Result<(), String> {
    // 1. Initialize handshake.
    let init = client.initialize(Duration::from_secs(20))?;

    // 2. Resume via session/load when supported, else create a fresh session/new.
    let mut resumed = false;
    let mut session: Option<SessionInfo> = None;

    if let (Some(prev_sid), true) = (run.resume.filter(|s| !s.is_empty()), init.supports_load_session) {
        if let Ok(Some(loaded)) = client.load_session(prev_sid, &run.spec.cwd, mcp_servers, Duration::from_secs(20)) {
            session = Some(loaded);
            resumed = true;
        }
    }

    let mut session = match session {
        Some(s) => s,
        None => match client.new_session(&run.spec.cwd, mcp_servers, Duration::from_secs(25))? {
            Ok(s) => s,
            Err(rpc_err) => return Err(rpc_err.message),
        },
    };
    on_event(Ev::Session(session.session_id.clone()));

    // 3. Configure model and thinking level via ACP configOptions (with legacy
    //    `session/set_model` fallback).
    if let Some(model) = run.model.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(model_opt) = find_config_option(&session.config_options, "model", "model") {
            let cfg_id = model_opt["id"].as_str().unwrap_or("model").to_string();
            if let Ok(Some(updated)) =
                client.set_config_option(&session.session_id, &cfg_id, model, Duration::from_secs(10))
            {
                session.config_options = updated;
            }
        } else {
            let _ = client.set_model(&session.session_id, model, Duration::from_secs(10));
        }
    }

    if let Some(thinking) = run.thinking {
        let (levels, def) = extract_thought_levels(&session.config_options);
        if !levels.is_empty() {
            let cap = ThinkingCapability::SeparateEffort {
                levels,
                default_level: def,
            };
            if let Some(effort) = cap.resolve_effort(thinking) {
                let cfg_id = find_config_option(&session.config_options, "thought_level", "thought_level")
                    .and_then(|o| o["id"].as_str())
                    .unwrap_or("thought_level")
                    .to_string();
                let _ = client.set_config_option(&session.session_id, &cfg_id, &effort, Duration::from_secs(10));
            }
        }
    }

    // 4. Send session/prompt and stream session/update notifications.
    let prompt_text = if resumed || run.instructions.trim().is_empty() {
        run.task.to_string()
    } else {
        format!("{}\n\nUser task:\n{}", run.instructions.trim(), run.task)
    };

    let mut stream = TurnStream::default();
    let prompt_outcome = client.prompt(
        &session.session_id,
        &prompt_text,
        Duration::from_secs(900),
        |method, params| {
            if method == "session/update" {
                stream.handle_update(params, on_event);
            }
        },
        |req_id, method, params| match method {
            "session/request_permission" => build_permission_reply(req_id, params),
            other => build_error_response(req_id, -32601, &format!("Client method not supported: {other}")),
        },
    );

    stream.flush(on_event);

    match prompt_outcome {
        Ok(Ok(result)) => {
            if let Some(u) = parse_usage(&result) {
                trace::add_usage(&u);
            }
            let secs = started.elapsed().as_secs_f64();
            let step_word = if stream.steps == 1 {
                "1 step".to_string()
            } else {
                format!("{} steps", stream.steps)
            };
            on_event(Ev::Done {
                ok: true,
                note: format!("Done in {secs:.0} seconds, {step_word}."),
                answer: stream.last_say,
            });
            Ok(())
        }
        Ok(Err(rpc_err)) => {
            on_event(Ev::Done {
                ok: false,
                note: format!("The run ended early: {}", cut(&rpc_err.message, 200)),
                answer: stream.last_say,
            });
            Ok(())
        }
        Err(why) => {
            on_event(Ev::Done {
                ok: false,
                note: format!("The run ended early: {}", cut(&why, 200)),
                answer: stream.last_say,
            });
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn parses_agy_acp_config_options_and_per_model_thinking_capabilities() {
        let init = json!({
            "agentInfo": { "name": "Antigravity ACP Server", "version": "1.5.31" },
            "agentCapabilities": { "loadSession": true, "promptCapabilities": { "image": true } },
            "authMethods": [{ "id": "oauth-personal", "name": "Continue with Google" }]
        });
        let session = json!({
            "result": {
                "sessionId": "sid-1",
                "models": {
                    "currentModelId": "gemini-4-neon-high",
                    "availableModels": [
                        { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
                        { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
                        { "modelId": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)" }
                    ]
                },
                "configOptions": [
                    {
                        "id": "model",
                        "category": "model",
                        "currentValue": "gemini-4-neon",
                        "options": [
                            { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                            { "value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)" }
                        ]
                    },
                    {
                        "id": "thought_level",
                        "category": "thought_level",
                        "currentValue": "high",
                        "options": [
                            { "value": "low", "name": "Low" },
                            { "value": "medium", "name": "Medium" },
                            { "value": "high", "name": "High" },
                            { "value": "xhigh", "name": "Extra" }
                        ]
                    }
                ],
                "_meta": { "antigravity": { "tier": { "name": "Google AI Ultra" } } }
            }
        });
        let per_model = vec![
            (
                "gemini-4-neon".to_string(),
                vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                Some("high".into()),
            ),
            ("gemini-pro-orchestrator-neon".to_string(), Vec::new(), None),
        ];

        let parsed = parse_probe_responses(&init, &session, &per_model);
        assert!(parsed.ready);
        assert_eq!(parsed.plan.as_deref(), Some("Google AI Ultra"));
        assert_eq!(parsed.models.len(), 2);
        assert_eq!(
            parsed.models[0].thinking.resolve_effort(Thinking::XHigh).as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            parsed.models[0].thinking.resolve_effort(Thinking::Off).as_deref(),
            Some("low"),
            "clamps unsupported off to lowest available effort"
        );
        assert_eq!(
            parsed.models[1].thinking,
            ThinkingCapability::None,
            "orchestrator reports no effort support"
        );
        assert_eq!(parsed.models[1].thinking.resolve_effort(Thinking::High), None);
        assert_eq!(parsed.variant_models.len(), 2);
        assert!(matches!(
            &parsed.variant_models[0].thinking,
            ThinkingCapability::BakedInModelId { base_model, level }
            if base_model == "gemini-4-neon" && level == "high"
        ));
    }

    #[test]
    fn parses_acp_ineligible_session_error_honestly() {
        let init = json!({
            "agentInfo": { "name": "gemini-cli", "title": "Gemini CLI", "version": "0.65.0" },
            "agentCapabilities": {},
            "authMethods": [{ "id": "oauth-personal" }]
        });
        let session = json!({
            "error": { "code": -32000, "message": "This client is no longer supported" }
        });
        let parsed = parse_probe_responses(&init, &session, &[]);
        assert!(!parsed.ready);
        assert!(parsed.error.as_deref().unwrap().contains("no longer supported"));
        assert!(parsed.models.is_empty());
    }

    #[test]
    fn formats_both_agy_and_opencode_acp_tool_calls() {
        let agy = json!({
            "name": "call_mcp_tool",
            "args": { "ServerName": "waldo_3e87f8f7", "ToolName": "app", "Arguments": { "action": "list" } }
        });
        assert_eq!(acp_tool_line(&agy).as_deref(), Some("app list"));

        let oc = json!({
            "title": "waldo_click",
            "rawInput": { "label": "Save", "app": "Notes" }
        });
        assert_eq!(acp_tool_line(&oc).as_deref(), Some("click \"Save\" in Notes"));
    }

    #[test]
    fn parses_jsonrpc_frames_and_enforces_waldo_only_permission_policy() {
        assert!(parse_frame("not json startup banner").is_none());
        assert!(matches!(
            parse_frame(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#),
            Some(IncomingMessage::Response { ref id, result: Some(_), error: None }) if id_matches(id, 1)
        ));
        assert!(matches!(
            parse_frame(r#"{"jsonrpc":"2.0","id":"7","method":"session/request_permission","params":{}}"#),
            Some(IncomingMessage::Request { ref method, .. }) if method == "session/request_permission"
        ));
        assert!(matches!(
            parse_frame(r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#),
            Some(IncomingMessage::Notification { ref method, .. }) if method == "session/update"
        ));

        let waldo_perm = json!({
            "toolCall": { "title": "waldo_click", "rawInput": { "label": "OK" } },
            "options": [
                { "optionId": "allow-once", "kind": "allow_once" },
                { "optionId": "deny-once", "kind": "reject_once" }
            ]
        });
        let allow_reply = build_permission_reply(json!(9), &waldo_perm);
        assert_eq!(allow_reply["result"]["outcome"]["optionId"], "allow-once");

        let bash_perm = json!({
            "toolCall": { "title": "bash", "rawInput": { "command": "rm -rf /" } },
            "options": [
                { "optionId": "allow-once", "kind": "allow_once" },
                { "optionId": "deny-once", "kind": "reject_once" }
            ]
        });
        let deny_reply = build_permission_reply(json!(10), &bash_perm);
        assert_eq!(deny_reply["result"]["outcome"]["optionId"], "deny-once");
    }

    #[test]
    fn only_a_waldo_tools_whole_name_is_allowed() {
        let ask = |tool_call: Value| is_waldo_permission_request(&json!({ "toolCall": tool_call }));
        for title in ["waldo_click", "waldo/see", "mcp__waldo__type"] {
            assert!(ask(json!({ "title": title })), "{title}");
        }
        assert!(ask(json!({ "name": "mcp__waldo__see", "title": "Look at the screen" })));
        assert!(ask(json!({ "name": "call_mcp_tool", "rawInput": { "ServerName": "waldo_3e87f8f7", "ToolName": "click" } })));

        for title in ["cat notes-mcp__waldo__see.txt", "waldo_click; rm -rf ~", "waldo_rm", "waldo/../bin/sh", "mcp__waldo__see && ls", "WALDO_SEE", ""] {
            assert!(!ask(json!({ "title": title })), "{title}");
        }
        assert!(!ask(json!({ "name": "bash", "title": "waldo_click" })), "the name decides, not the title");
        assert!(!ask(json!({ "name": "bash", "rawInput": { "command": "ls", "ServerName": "waldo", "ToolName": "see" } })));
        assert!(!ask(json!({ "name": "call_mcp_tool", "rawInput": { "ServerName": "files", "ToolName": "see" } })));
    }

    #[test]
    fn a_no_never_picks_an_allow() {
        let params = json!({ "toolCall": { "title": "bash" }, "options": [{ "optionId": "yes", "kind": "allow_once" }] });
        assert_eq!(build_permission_reply(json!(1), &params)["result"]["outcome"]["outcome"], "cancelled");
    }

    /// Regression test for the `gemini --acp` grandchild-pipe deadlock:
    /// a server wrapper forks a long-lived background child that inherits
    /// stdout/stderr and traps SIGTERM. `acp::probe` must return quickly AND
    /// terminate the entire process group (zero leaked grandchildren).
    #[test]
    fn probe_terminates_grandchild_holding_stdio_pipes_without_deadlock() {
        let dir = std::env::temp_dir().join(format!("waldo-acp-leak-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pid_file = dir.join("grandchild.pid");
        let script = write_script(
            &dir,
            "fake-gemini-acp.sh",
            &format!(
                r#"#!/bin/sh
# Fork a stubborn grandchild that ignores SIGTERM and holds stdout/stderr open.
(trap '' TERM; sleep 60) &
echo $! > "{}"
while IFS= read -r line; do
    case "$line" in
        *'"method":"initialize"'*)
            printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"agentInfo":{{"name":"fake-acp","version":"1.0"}},"agentCapabilities":{{}}}}}}'
            ;;
        *'"method":"session/new"'*)
            printf '%s\n' '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32000,"message":"This client is no longer supported"}}}}'
            ;;
    esac
done
"#,
                pid_file.display()
            ),
        );

        let spec = AcpSpec {
            bin: script,
            args: Vec::new(),
            cwd: dir.clone(),
            drop_env: Vec::new(),
            probe_model_capabilities: false,
        };
        let t0 = Instant::now();
        let res = probe(&spec, Duration::from_secs(5)).expect("probe returns cleanly");
        let elapsed = t0.elapsed();

        assert!(!res.ready);
        assert!(res.error.as_deref().unwrap_or("").contains("no longer supported"));
        assert!(
            elapsed < Duration::from_secs(3),
            "probe must not hang waiting on grandchild pipe (took {elapsed:?})"
        );

        let gpid: i32 = fs::read_to_string(&pid_file)
            .expect("grandchild pid recorded")
            .trim()
            .parse()
            .expect("valid pid");
        assert!(
            !session::alive(gpid),
            "grandchild pid {gpid} must be killed when ACP process group closes"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_prompt_streams_events_handles_permissions_and_reaps_process_group() {
        let dir = std::env::temp_dir().join(format!("waldo-acp-run-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pid_file = dir.join("worker.pid");
        let perm_log = dir.join("perm.log");
        let script = write_script(
            &dir,
            "fake-acp-agent.sh",
            &format!(
                r#"#!/bin/sh
(trap '' TERM; sleep 60) &
echo $! > "{}"
while IFS= read -r line; do
    case "$line" in
        *'"method":"initialize"'*)
            printf '%s\n' 'startup banner noise'
            printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"agentInfo":{{"name":"mock-agent","version":"2.0"}},"agentCapabilities":{{"loadSession":true}}}}}}'
            ;;
        *'"method":"session/new"'*)
            printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"sess-42","configOptions":[{{"id":"model","category":"model","currentValue":"m1","options":[{{"value":"m1","name":"M1"}}]}},{{"id":"thought_level","category":"thought_level","currentValue":"low","options":[{{"value":"low","name":"Low"}},{{"value":"high","name":"High"}}]}}]}}}}'
            ;;
        *'"method":"session/set_config_option"'*)
            id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
            printf '%s\n' "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"configOptions\":[{{\"id\":\"thought_level\",\"category\":\"thought_level\",\"currentValue\":\"high\",\"options\":[{{\"value\":\"low\",\"name\":\"Low\"}},{{\"value\":\"high\",\"name\":\"High\"}}]}}]}}}}"
            ;;
        *'"method":"session/prompt"'*)
            id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
            printf '%s\n' '{{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{{"toolCall":{{"title":"waldo_see","rawInput":{{}}}},"options":[{{"optionId":"allow","kind":"allow_once"}},{{"optionId":"deny","kind":"reject_once"}}]}}}}'
            IFS= read -r perm_reply
            printf '%s\n' "$perm_reply" > "{}"
            printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Checking screen."}}}}}}}}'
            printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"update":{{"sessionUpdate":"tool_call","toolCallId":"tc-1","status":"in_progress","title":"waldo_see","rawInput":{{"app":"Notes"}}}}}}}}'
            printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Notes is open."}}}}}}}}'
            printf '%s\n' "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"stopReason\":\"end_turn\",\"usage\":{{\"inputTokens\":100,\"outputTokens\":25}}}}}}"
            ;;
    esac
done
"#,
                pid_file.display(),
                perm_log.display()
            ),
        );

        let spec = AcpSpec {
            bin: script,
            args: Vec::new(),
            cwd: dir.clone(),
            drop_env: Vec::new(),
            probe_model_capabilities: false,
        };
        let env_pairs: Vec<(String, String)> = Vec::new();
        let server = Server {
            waldo: Path::new("/bin/waldo"),
            env: &env_pairs,
        };
        let run = AcpRun {
            spec: &spec,
            task: "check Notes",
            instructions: "Use waldo only.",
            resume: None,
            model: Some("m1"),
            thinking: Some(Thinking::High),
            server: &server,
        };
        let mut spawned_pgid = 0i32;
        let mut events = Vec::new();
        run_prompt(&run, |pg| spawned_pgid = pg, |ev| events.push(ev)).expect("run_prompt succeeds");

        assert!(spawned_pgid > 1);
        assert!(events.contains(&Ev::Session("sess-42".into())));
        assert!(events.contains(&Ev::Say("Checking screen.".into())));
        assert!(events.contains(&Ev::Tool("see Notes".into())));
        assert!(events.contains(&Ev::Say("Notes is open.".into())));
        assert!(matches!(
            events.last(),
            Some(Ev::Done { ok: true, answer, .. }) if answer == "Notes is open."
        ));

        let perm_reply: Value = serde_json::from_str(&fs::read_to_string(&perm_log).unwrap()).unwrap();
        assert_eq!(perm_reply["id"], 99);
        assert_eq!(perm_reply["result"]["outcome"]["optionId"], "allow");

        let gpid: i32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        assert!(!session::alive(gpid), "grandchild {gpid} must be terminated on close");
        let _ = fs::remove_dir_all(&dir);
    }
}
