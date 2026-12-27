//! Bring-Your-Own-Key (BYOK) storage and per-provider model and thinking settings.
//!
//! A key is an option. Tasks run on the login the person already has.
//!
//! API keys set with `waldo key` or in `Waldo.app` live in `keys.json` inside
//! Waldo's state folder with mode `0600`. Saving one is a choice to use it. A
//! key found in the environment (`ANTHROPIC_API_KEY`, `GEMINI_API_KEY`,
//! `OPENAI_API_KEY`, `XAI_API_KEY`, `GROQ_API_KEY`, `OPENROUTER_API_KEY`) is
//! not: it comes last, and [`crate::direct`] asks before it bills one.
//!
//! Per-provider model and thinking choices live in `providers.json` keyed by
//! provider or harness id (`claude`, `gemini`, `opencode`, `codex`, `grok`,
//! `groq`, `openrouter`, or any custom ACP harness id), so each provider
//! remembers its own model and thinking level across sessions.
//!
//! Model lists and per-model thinking capabilities come from runtime discovery
//! first ([`crate::discovery`]: ACP `configOptions` / `availableModels`,
//! Claude Code's live catalog cache, and direct HTTP `/v1/models`), with the
//! static tables below kept only as offline fallbacks.

use crate::acp::{self, DiscoveredModel, ThinkingCapability};
use crate::discovery;
use crate::harness::{Agent, AGY_MODEL};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

/// Thinking / reasoning effort for a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Thinking {
    /// No extended thinking (0 thinking budget where supported; fastest response).
    Off,
    /// Light thinking budget (~1k tokens or `--effort low`).
    Low,
    /// Medium thinking budget (~4k tokens or `--effort medium`).
    Medium,
    /// Deep thinking budget (~16k tokens or `--effort high`).
    High,
    /// Extra-deep thinking budget (`--effort xhigh` / ACP `thought_level: xhigh`).
    XHigh,
}

impl Thinking {
    pub const ALL: [Thinking; 5] = [
        Thinking::Off,
        Thinking::Low,
        Thinking::Medium,
        Thinking::High,
        Thinking::XHigh,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Thinking::Off => "off",
            Thinking::Low => "low",
            Thinking::Medium => "medium",
            Thinking::High => "high",
            Thinking::XHigh => "xhigh",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Thinking::Off => "Off",
            Thinking::Low => "Low",
            Thinking::Medium => "Medium",
            Thinking::High => "High",
            Thinking::XHigh => "Extra",
        }
    }

    pub fn cli_effort(self) -> &'static str {
        match self {
            Thinking::Off | Thinking::Low => "low",
            Thinking::Medium => "medium",
            Thinking::High => "high",
            Thinking::XHigh => "xhigh",
        }
    }

    pub fn parse(word: &str) -> Option<Thinking> {
        match word.trim().to_lowercase().as_str() {
            "off" | "none" | "0" | "false" | "disabled" | "no" => Some(Thinking::Off),
            "low" | "light" | "min" | "minimal" => Some(Thinking::Low),
            "medium" | "med" | "normal" | "balanced" | "standard" => Some(Thinking::Medium),
            "high" | "deep" | "think" | "full" => Some(Thinking::High),
            "xhigh" | "extra" | "max" => Some(Thinking::XHigh),
            _ => None,
        }
    }
}

/// A selectable model in a provider's catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    /// Model identifier sent to the API, ACP server, or CLI.
    pub id: String,
    /// Human-readable display name.
    pub label: String,
    /// Short note describing speed or capability.
    pub note: String,
}

impl ModelSpec {
    pub fn new(id: impl Into<String>, label: impl Into<String>, note: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), note: note.into() }
    }
}

/// Rich live catalog parsed from Claude Code's `~/.claude/cache/model-catalog`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeRichCatalog {
    pub fetched_at: u64,
    pub models: Vec<DiscoveredModel>,
    pub aliases: BTreeMap<String, String>,
    pub current_model: Option<String>,
    pub current_thinking: Option<String>,
}

const CLAUDE_FALLBACK_MODELS: &[(&str, &str, &str)] = &[
    ("claude-opus-5-5", "Claude Opus 5.5", "For complex work and everyday tasks"),
    ("claude-fable-5-2", "Claude Fable 5.2", "For your toughest challenges"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5", "Most efficient for simpler tasks"),
    ("claude-haiku-5-5", "Claude Haiku 5.5", "Fastest for quick answers"),
];

const CLAUDE_OVERFLOW_MODELS: &[(&str, &str, &str)] = &[
    ("claude-fable-5-1", "Claude Fable 5.1", "Previous Fable 5.1"),
    ("claude-sonnet-5", "Claude Sonnet 5", "Previous Sonnet 5"),
    ("claude-opus-5", "Claude Opus 5", "Previous Opus 5"),
    ("claude-fable-5", "Claude Fable 5", "Previous Fable 5"),
    ("claude-opus-4-8", "Claude Opus 4.8", "Previous Opus 4.8"),
    ("claude-opus-4-7", "Claude Opus 4.7", "Previous Opus 4.7"),
    ("claude-opus-4-6", "Claude Opus 4.6", "Previous Opus 4.6"),
    ("claude-sonnet-4-6", "Claude Sonnet 4.6", "Previous Sonnet 4.6"),
    ("claude-haiku-4-5-20251001", "Claude Haiku 4.5", "Previous Haiku 4.5"),
    ("claude-haiku-4-5", "Claude Haiku 4.5", "Previous Haiku 4.5"),
];

/// Google's models come from one place, [`crate::google`].
const GEMINI_API_MODELS: &[(&str, &str, &str)] = crate::google::MODELS;

/// Offline fallback for Antigravity CLI when ACP discovery cannot run.
const GEMINI_CLI_FALLBACK_MODELS: &[(&str, &str, &str)] = &[
    ("gemini-4-neon", "Gemini 4 Neon", "Effort: low/medium/high/xhigh"),
    ("gemini-4-carbon", "Gemini 4 Carbon", "Effort: low/medium/high"),
    ("gemini-4-hydrogen", "Gemini 4 Hydrogen", "Effort: low/medium/high/xhigh"),
    ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", "ACP model"),
    ("claude-opus-5-5", "Claude Opus 5.5", "Effort: low/medium/high"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5", "Effort: low/medium/high"),
];

const OPENCODE_FALLBACK_MODELS: &[(&str, &str, &str)] = &[
    ("opencode/big-pickle", "OpenCode/Big Pickle", "OpenCode ACP"),
    ("google/gemini-4-neon", "Google/Gemini 4 Neon", "OpenCode ACP"),
];

/// Codex on a ChatGPT plan, until Codex has said what it has.
const CODEX_PLAN_MODELS: &[(&str, &str, &str)] = &[
    ("gpt-6.3-astra", "GPT-6.3-Astra", "Most capable"),
    ("gpt-6.2-sol", "GPT-6.2-Sol", "Fast, for everyday work"),
    ("gpt-6.1-terra", "GPT-6.1 Terra", "Efficient, good at computer use"),
    ("gpt-6-luna", "GPT-6-Luna", "Fast, for easier tasks"),
];

/// OpenAI's API, with a key.
const CODEX_MODELS: &[(&str, &str, &str)] = &[
    ("gpt-4.1", "GPT-4.1", "Fast and accurate"),
    ("gpt-4.1-mini", "GPT-4.1 Mini", "Lowest latency"),
    ("o4-mini", "o4-mini", "Fast reasoning"),
    ("o3", "o3", "Deep reasoning"),
];

const GROK_MODELS: &[(&str, &str, &str)] = &[
    ("grok-3-fast", "Grok 3 Fast", "Fast vision and tool use"),
    ("grok-3-mini-fast", "Grok 3 Mini Fast", "Lowest latency reasoning"),
    ("grok-3", "Grok 3", "Full flagship model"),
];

const GROQ_MODELS: &[(&str, &str, &str)] = &[
    (
        "meta-llama/llama-4-scout-17b-16e-instruct",
        "Llama 4 Scout 17B",
        "Ultra-fast multimodal LPU",
    ),
    (
        "meta-llama/llama-4-maverick-17b-128e-instruct",
        "Llama 4 Maverick 17B",
        "128-expert multimodal LPU",
    ),
    (
        "moonshotai/kimi-k2-instruct",
        "Kimi K2 Instruct",
        "High-precision agentic tool use",
    ),
    (
        "llama-3.3-70b-versatile",
        "Llama 3.3 70B",
        "Versatile 70B on LPU",
    ),
];

const OPENROUTER_MODELS: &[(&str, &str, &str)] = &[
    ("anthropic/claude-sonnet-5.5", "Claude Sonnet 5.5", "Anthropic via OpenRouter"),
    ("anthropic/claude-opus-5.5", "Claude Opus 5.5", "Anthropic Opus via OpenRouter"),
    ("google/gemini-2.5-flash", "Gemini 2.5 Flash", "Google via OpenRouter"),
    ("openai/gpt-4.1-mini", "GPT-4.1 Mini", "Fast OpenAI via OpenRouter"),
    ("anthropic/claude-haiku-4.5", "Claude Haiku 4.5", "Fastest Claude via OpenRouter"),
];

fn specs_from(list: &[(&str, &str, &str)]) -> Vec<ModelSpec> {
    list.iter().map(|(id, label, note)| ModelSpec::new(*id, *label, *note)).collect()
}

pub fn claude_catalog_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/".into())
        .join(".claude/cache/model-catalog")
}

/// Parses a single Claude Code model-catalog cache file (`*-cc.json`,
/// `*-ccd.json`, or `published-*.json`) including thinking capabilities,
/// effort levels, and `provider_alias_targets`.
fn parse_claude_rich_catalog(v: &Value) -> Option<ClaudeRichCatalog> {
    let fetched_at = v.get("fetchedAt").and_then(Value::as_u64).unwrap_or(0);
    let config = if let Some(c) = v.pointer("/catalog/config") {
        Some(c.clone())
    } else if let Some(doc_raw) = v.get("document") {
        let doc_owned: Option<Value> = match doc_raw {
            Value::String(s) => serde_json::from_str(s).ok(),
            Value::Object(_) => Some(doc_raw.clone()),
            _ => None,
        };
        doc_owned
            .as_ref()
            .and_then(|d| d.pointer("/surfaces/cc/model_selector_config/0"))
            .cloned()
    } else {
        None
    }?;

    let models_val = config.get("models").and_then(Value::as_array)?;
    let mut models = Vec::new();
    for m in models_val {
        let Some(id) = m.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let raw_name = m.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
        let label = if raw_name.starts_with("Claude ") {
            raw_name.to_string()
        } else {
            format!("Claude {raw_name}")
        };
        let desc = m.get("description").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let note = if desc.is_empty() {
            format!("Claude {raw_name}")
        } else {
            desc.to_string()
        };
        let is_main = m.get("section").and_then(Value::as_str) == Some("main")
            || m.get("quick_select").and_then(Value::as_bool) == Some(true);
        let section = if is_main { "main" } else { "overflow" }.to_string();

        let thinking_type = m.pointer("/thinking/type").and_then(Value::as_str).unwrap_or("");
        let thinking = if thinking_type == "none" {
            ThinkingCapability::None
        } else {
            let mut levels: Vec<String> = m
                .pointer("/runtime/effort_levels")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|l| matches!(*l, "low" | "medium" | "high" | "xhigh"))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if levels.is_empty() && thinking_type == "effort" {
                levels = vec!["low".into(), "medium".into(), "high".into()];
            }
            if levels.is_empty() {
                ThinkingCapability::SeparateEffort {
                    levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
                    default_level: Some("off".into()),
                }
            } else {
                let mut ui = vec!["off".to_string()];
                ui.extend(levels);
                let default_level = m
                    .pointer("/runtime/default_effort")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                ThinkingCapability::SeparateEffort { levels: ui, default_level }
            }
        };

        let context_window = m.pointer("/runtime/max_input_tokens").and_then(Value::as_u64);
        let supports_images = m.pointer("/capabilities/mm_images").and_then(Value::as_bool);

        models.push(DiscoveredModel {
            id: id.to_string(),
            label,
            note,
            section,
            thinking,
            context_window,
            supports_images,
        });
    }
    if models.is_empty() {
        return None;
    }

    let mut aliases = BTreeMap::new();
    if let Some(map) = config.get("provider_alias_targets").and_then(Value::as_object) {
        for (alias, target) in map {
            if let Some(def) = target.get("default").and_then(Value::as_str) {
                aliases.insert(alias.to_ascii_lowercase(), def.to_string());
            }
        }
    }

    let current_model = v.pointer("/catalog/state/model").and_then(Value::as_str).map(str::to_string);
    let current_thinking = v
        .pointer("/catalog/state/thinking/effort")
        .and_then(Value::as_str)
        .map(str::to_string);

    Some(ClaudeRichCatalog {
        fetched_at,
        models,
        aliases,
        current_model,
        current_thinking,
    })
}

/// Reads the rich live model catalog from Claude Code's local cache directory.
pub fn claude_rich_catalog_from_dir(dir: &Path) -> Option<ClaudeRichCatalog> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(u8, u64, ClaudeRichCatalog)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".json") || name == "published-floor.json" || name.ends_with(".headless-failed.json") {
            continue;
        }
        let rank: u8 = if name.ends_with("-cc.json") {
            3
        } else if name.ends_with("-ccd.json") {
            2
        } else if name.starts_with("published-") {
            1
        } else {
            0
        };
        if rank == 0 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        let Ok(val) = serde_json::from_str::<Value>(&text) else { continue };
        let Some(cat) = parse_claude_rich_catalog(&val) else { continue };
        let fetched = cat.fetched_at;
        let replace = match &best {
            None => true,
            Some((best_rank, best_fetched, _)) => (rank, fetched) > (*best_rank, *best_fetched),
        };
        if replace {
            best = Some((rank, fetched, cat));
        }
    }
    best.map(|(_, _, cat)| cat)
}

/// Reads the live model catalog from Claude Code's local cache directory
/// (`~/.claude/cache/model-catalog`) as `(ModelSpec, is_main)` pairs.
pub fn claude_catalog_from_dir(dir: &Path) -> Option<Vec<(ModelSpec, bool)>> {
    let cat = claude_rich_catalog_from_dir(dir)?;
    Some(
        cat.models
            .into_iter()
            .map(|m| (ModelSpec::new(m.id, m.label, m.note), m.section == "main"))
            .collect(),
    )
}

/// Discovered rich models for `agent` in its active mode (`direct_api` vs CLI/ACP),
/// using an already-loaded [`discovery::DiscoverySnapshot`] without spawning any
/// subprocess probes.
pub fn discovered_models_from_snapshot(
    snap: Option<&discovery::DiscoverySnapshot>,
    agent: Agent,
    direct_api: bool,
) -> Vec<DiscoveredModel> {
    // Google's API lists every model it has, from music to robots. Waldo
    // offers the few that suit him.
    if agent == Agent::Gemini && direct_api {
        return fallback_models_for(agent, true);
    }
    let lookup_id = if direct_api {
        format!("{}-api", agent.id())
    } else {
        agent.id().to_string()
    };
    if let Some(h) = snap.and_then(|s| s.harnesses.iter().find(|h| h.id.eq_ignore_ascii_case(&lookup_id))) {
        let list = h.picker_models();
        if !list.is_empty() {
            return list;
        }
    }

    if agent == Agent::Claude {
        if let Some(cat) = claude_rich_catalog_from_dir(&claude_catalog_dir()) {
            let main: Vec<DiscoveredModel> = cat
                .models
                .iter()
                .filter(|m| m.section == "main")
                .cloned()
                .collect();
            if !main.is_empty() {
                return main;
            }
            return cat.models;
        }
    }

    fallback_models_for(agent, direct_api)
}

/// Discovered rich models for `agent` in its active mode (`direct_api` vs CLI/ACP).
pub fn discovered_models_for(agent: Agent, direct_api: bool) -> Vec<DiscoveredModel> {
    let snap = discovery::discover_fast();
    discovered_models_from_snapshot(Some(&snap), agent, direct_api)
}

fn fallback_models_for(agent: Agent, direct_api: bool) -> Vec<DiscoveredModel> {
    let raw = match (agent, direct_api) {
        (Agent::Claude, _) => CLAUDE_FALLBACK_MODELS,
        (Agent::Gemini, true) => GEMINI_API_MODELS,
        (Agent::Gemini, false) => GEMINI_CLI_FALLBACK_MODELS,
        (Agent::OpenCode, _) => OPENCODE_FALLBACK_MODELS,
        (Agent::Codex, true) => CODEX_MODELS,
        (Agent::Codex, false) => CODEX_PLAN_MODELS,
        (Agent::Grok, _) => GROK_MODELS,
        (Agent::Groq, _) => GROQ_MODELS,
        (Agent::OpenRouter, _) => OPENROUTER_MODELS,
    };
    raw.iter()
        .map(|(id, label, note)| DiscoveredModel {
            id: (*id).to_string(),
            label: (*label).to_string(),
            note: (*note).to_string(),
            section: "main".to_string(),
            thinking: fallback_thinking_capability(agent, id, direct_api),
            context_window: None,
            supports_images: Some(true),
        })
        .collect()
}

fn fallback_thinking_capability(agent: Agent, model_id: &str, direct_api: bool) -> ThinkingCapability {
    let low = model_id.to_ascii_lowercase();
    if agent == Agent::Gemini && direct_api {
        let mut levels: Vec<String> = vec!["low".into(), "medium".into(), "high".into()];
        if !low.contains("carbon") {
            levels.push("xhigh".into());
        }
        return ThinkingCapability::SeparateEffort { levels, default_level: Some("low".into()) };
    }
    if agent == Agent::Gemini && !direct_api {
        if let Some((base, level)) = acp::split_tier_suffix(model_id, &[]) {
            return ThinkingCapability::BakedInModelId {
                base_model: base.to_string(),
                level: level.to_string(),
            };
        }
        if low.contains("orchestrator") {
            return ThinkingCapability::None;
        }
        if low.contains("neon") || low.contains("hydrogen") {
            return ThinkingCapability::SeparateEffort {
                levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                default_level: Some("low".into()),
            };
        }
        return ThinkingCapability::SeparateEffort {
            levels: vec!["low".into(), "medium".into(), "high".into()],
            default_level: Some("low".into()),
        };
    }
    if agent == Agent::Claude {
        if low.contains("haiku-4-5") {
            return ThinkingCapability::None;
        }
        return ThinkingCapability::SeparateEffort {
            levels: vec!["off".into(), "low".into(), "medium".into(), "high".into(), "xhigh".into()],
            default_level: Some("off".into()),
        };
    }
    if agent == Agent::OpenCode {
        return ThinkingCapability::None;
    }
    ThinkingCapability::SeparateEffort {
        levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
        default_level: Some(default_thinking(agent).id().to_string()),
    }
}

/// Returns the exact [`ThinkingCapability`] for `(agent, model, direct_api)`
/// using ACP-discovered or catalog-discovered metadata first, falling back to
/// safe structural rules when offline.
pub fn thinking_capability_for(agent: Agent, model: &str, direct_api: bool) -> ThinkingCapability {
    if agent == Agent::Gemini && direct_api {
        return fallback_thinking_capability(agent, model, true);
    }
    if direct_api {
        let api_id = format!("{}-api", agent.id());
        if let Some(h) = discovery::harness_by_id(&api_id, false) {
            if let Some(cap) = h.thinking_for_model(model) {
                return cap;
            }
        }
    } else if let Some(h) = discovery::harness_by_id(agent.id(), false) {
        if let Some(cap) = h.thinking_for_model(model) {
            return cap;
        }
    }

    if agent == Agent::Claude {
        if let Some(cat) = claude_rich_catalog_from_dir(&claude_catalog_dir()) {
            if let Some(m) = cat.models.iter().find(|m| m.id.eq_ignore_ascii_case(model)) {
                return m.thinking.clone();
            }
        }
    }

    fallback_thinking_capability(agent, model, direct_api)
}

/// Selectable thinking level IDs (`"off"`, `"low"`, `"medium"`, `"high"`,
/// `"xhigh"`) supported by `(agent, model, direct_api)`.
pub fn thinking_levels_for(agent: Agent, model: &str, direct_api: bool) -> Vec<String> {
    thinking_capability_for(agent, model, direct_api).ui_levels()
}

/// Curated selectable models for `agent` in its active mode (`direct_api` vs CLI/ACP).
pub fn models_for(agent: Agent, direct_api: bool) -> Vec<ModelSpec> {
    discovered_models_for(agent, direct_api)
        .into_iter()
        .map(|m| ModelSpec::new(m.id, m.label, m.note))
        .collect()
}

/// Default model for a given provider and execution mode (`direct_api` vs CLI).
pub fn default_model(agent: Agent, direct_api: bool) -> &'static str {
    match (agent, direct_api) {
        (Agent::Claude, _) => "claude-sonnet-5-5",
        (Agent::Gemini, true) => crate::google::MODEL,
        (Agent::Gemini, false) => AGY_MODEL,
        // OpenCode's own model. It needs no key from another company.
        (Agent::OpenCode, _) => "opencode/big-pickle",
        (Agent::Codex, true) => "gpt-4.1",
        (Agent::Codex, false) => "gpt-6.3-astra",
        (Agent::Grok, _) => "grok-3-fast",
        (Agent::Groq, _) => "meta-llama/llama-4-scout-17b-16e-instruct",
        (Agent::OpenRouter, _) => "anthropic/claude-sonnet-5.5",
    }
}

/// Default model resolved dynamically from ACP / catalog discovery when available.
pub fn dynamic_default_model(agent: Agent, direct_api: bool) -> String {
    if !direct_api {
        if let Some(h) = discovery::harness_by_id(agent.id(), false) {
            if let Some(cur) = h.current_model.as_deref().filter(|s| !s.is_empty()) {
                // Prefer a chat model over non-chat default if any.
                if h.find_model(cur).is_some() {
                    return cur.to_string();
                }
            }
            if let Some(first) = h.picker_models().first() {
                return first.id.clone();
            }
        }
    }
    default_model(agent, direct_api).to_string()
}

/// Default thinking level for a provider.
pub fn default_thinking(agent: Agent) -> Thinking {
    match agent {
        Agent::Gemini | Agent::Codex => Thinking::Low,
        Agent::Claude | Agent::OpenCode | Agent::Grok | Agent::Groq | Agent::OpenRouter => Thinking::Off,
    }
}

/// Human-friendly label for a model on `agent`.
pub fn model_label(agent: Agent, model: &str) -> String {
    for id in [agent.id().to_string(), format!("{}-api", agent.id())] {
        if let Some(h) = discovery::harness_by_id(&id, false) {
            if let Some(m) = h.find_model(model) {
                return m.label.clone();
            }
        }
    }
    if agent == Agent::Claude {
        if let Some(catalog) = claude_catalog_from_dir(&claude_catalog_dir()) {
            if let Some((spec, _)) = catalog.into_iter().find(|(m, _)| m.id.eq_ignore_ascii_case(model)) {
                return spec.label;
            }
        }
        for (id, label, _) in CLAUDE_FALLBACK_MODELS.iter().chain(CLAUDE_OVERFLOW_MODELS.iter()) {
            if id.eq_ignore_ascii_case(model) {
                return (*label).to_string();
            }
        }
    }
    for direct in [true, false] {
        if let Some(spec) = specs_from_fallback(agent, direct)
            .into_iter()
            .find(|m| m.id.eq_ignore_ascii_case(model))
        {
            return spec.label;
        }
    }
    model.rsplit('/').next().unwrap_or(model).to_string()
}

fn specs_from_fallback(agent: Agent, direct_api: bool) -> Vec<ModelSpec> {
    match (agent, direct_api) {
        (Agent::Claude, _) => specs_from(CLAUDE_FALLBACK_MODELS),
        (Agent::Gemini, true) => specs_from(GEMINI_API_MODELS),
        (Agent::Gemini, false) => specs_from(GEMINI_CLI_FALLBACK_MODELS),
        (Agent::OpenCode, _) => specs_from(OPENCODE_FALLBACK_MODELS),
        (Agent::Codex, true) => specs_from(CODEX_MODELS),
        (Agent::Codex, false) => specs_from(CODEX_PLAN_MODELS),
        (Agent::Grok, _) => specs_from(GROK_MODELS),
        (Agent::Groq, _) => specs_from(GROQ_MODELS),
        (Agent::OpenRouter, _) => specs_from(OPENROUTER_MODELS),
    }
}

/// Compact label for a model without repeating the provider's brand prefix
/// (e.g. `"Sonnet 5.5"` instead of `"Claude Sonnet 5.5"` under Claude).
pub fn short_model_label(agent: Agent, model: &str) -> String {
    let full = model_label(agent, model);
    let prefix = match agent {
        Agent::Claude => "Claude ",
        Agent::Gemini => "Gemini ",
        Agent::OpenCode => "OpenCode/",
        Agent::Grok => "Grok ",
        Agent::Codex | Agent::Groq | Agent::OpenRouter => "",
    };
    if !prefix.is_empty() {
        if let Some(rest) = full.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    full
}

/// Resolves a model alias or saved per-provider model for `agent`.
pub fn resolve_model(agent: Agent, asked: Option<&str>, direct_api: bool) -> String {
    let explicit = asked.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let from_saved = explicit.is_none();
    let raw = explicit.or_else(|| chosen_model_for(agent));
    let Some(m) = raw else {
        return dynamic_default_model(agent, direct_api);
    };

    let low = m.to_lowercase();

    // A model saved for Antigravity CLI may be one Google's API does not serve.
    if agent == Agent::Gemini && direct_api && from_saved && (!low.starts_with("gemini-") || low.contains("orchestrator")) {
        return crate::google::MODEL.into();
    }

    // 1. Live alias targets from discovered harnesses (ACP or Claude's live `provider_alias_targets`).
    if let Some(h) = discovery::harness_by_id(agent.id(), false) {
        if let Some(target) = h.aliases.get(&low) {
            return target.clone();
        }
        // Waldo 1.0.0 offered models that a ChatGPT plan does not have. One
        // saved from there would fail every run.
        if agent == Agent::Codex && !direct_api && from_saved && !h.models.is_empty() && h.find_model(&m).is_none() {
            return dynamic_default_model(agent, direct_api);
        }
    }
    if agent == Agent::Claude {
        if let Some(cat) = claude_rich_catalog_from_dir(&claude_catalog_dir()) {
            if let Some(target) = cat.aliases.get(&low) {
                return target.clone();
            }
        }
    }

    // 2. For Antigravity CLI, normalize legacy saved tier-suffixed model IDs
    // (such as `gemini-4-neon-high` in an older `providers.json`) onto the
    // ACP base model (`gemini-4-neon`) so the Thinking picker works cleanly
    // without causing `--model ... conflicts with --effort=...`.
    // Explicit CLI overrides (`--model gemini-4-neon-xhigh`) are preserved verbatim
    // and handled by `ThinkingCapability::BakedInModelId` omitting `--effort`.
    if agent == Agent::Gemini && !direct_api && from_saved {
        if let Some((base, _level)) = acp::split_tier_suffix(&m, &[]) {
            return base.to_string();
        }
    }

    match (agent, low.as_str(), direct_api) {
        // Claude fallback aliases when Claude's live catalog cache is absent.
        (Agent::Claude, "haiku" | "claude-haiku-5-5", _) => "claude-haiku-5-5".into(),
        (Agent::Claude, "sonnet" | "claude-sonnet-5-5", _) => "claude-sonnet-5-5".into(),
        (Agent::Claude, "opus" | "claude-opus-5-5", _) => "claude-opus-5-5".into(),
        (Agent::Claude, "fable" | "claude-fable-5-2", _) => "claude-fable-5-2".into(),
        (Agent::Claude, "haiku-4-5" | "claude-haiku-4-5", _) => "claude-haiku-4-5-20251001".into(),
        (Agent::Claude, "sonnet-4-6" | "claude-sonnet-4-6", _) => "claude-sonnet-4-6".into(),
        (Agent::Claude, "opus-4-7" | "claude-opus-4-7", _) => "claude-opus-4-7".into(),

        // Gemini aliases and CLI <-> API normalization.
        (
            Agent::Gemini,
            "neon" | "gemini-4-neon" | "gemini-4-neon-low" | "gemini-4-neon-medium" | "gemini-4-neon-high" | "gemini-4-neon-xhigh",
            true,
        ) => "gemini-4-neon".into(),
        (Agent::Gemini, "neon" | "gemini-4-neon", false) => "gemini-4-neon".into(),
        (Agent::Gemini, "neon-low", false) => "gemini-4-neon-low".into(),
        (Agent::Gemini, "neon-medium", false) => "gemini-4-neon-medium".into(),
        (Agent::Gemini, "neon-high", false) => "gemini-4-neon-high".into(),
        (Agent::Gemini, "neon-xhigh", false) => "gemini-4-neon-xhigh".into(),
        (Agent::Gemini, "carbon", _) => "gemini-4-carbon".into(),
        (Agent::Gemini, "hydrogen", _) => "gemini-4-hydrogen".into(),
        (Agent::Gemini, "orchestrator", false) => "gemini-pro-orchestrator-neon".into(),
        (
            Agent::Gemini,
            "helium" | "flash" | "gemini-2.5-flash" | "gemini-4-argon-low" | "gemini-4-argon-medium" | "gemini-3.8-flash-low" | "gemini-3.8-flash-medium" | "gemini-3.8-flash-high",
            true,
        ) => "gemini-helium".into(),
        (Agent::Gemini, "flash" | "gemini-2.5-flash", false) => "gemini-4-hydrogen".into(),
        (Agent::Gemini, "lite" | "flash-lite" | "gemini-2.5-flash-lite", true) => "gemini-4-hydrogen".into(),
        (Agent::Gemini, "pro" | "gemini-2.5-pro" | "gemini-4-argon-high", true) => "gemini-4-carbon".into(),
        (Agent::Gemini, "pro" | "gemini-2.5-pro", false) => "gemini-4-neon".into(),
        (Agent::Gemini, "argon", false) => "gemini-4-carbon".into(),
        (Agent::Gemini, "argon", true) => "gemini-4-neon".into(),

        // OpenAI / Codex aliases
        (Agent::Codex, "mini" | "nano", true) => "gpt-4.1-mini".into(),

        // Grok aliases
        (Agent::Grok, "mini", _) => "grok-3-mini-fast".into(),
        (Agent::Grok, "fast", _) => "grok-3-fast".into(),

        // Groq aliases
        (Agent::Groq, "scout" | "llama4", _) => "meta-llama/llama-4-scout-17b-16e-instruct".into(),
        (Agent::Groq, "maverick", _) => "meta-llama/llama-4-maverick-17b-128e-instruct".into(),
        (Agent::Groq, "kimi" | "k2", _) => "moonshotai/kimi-k2-instruct".into(),
        (Agent::Groq, "llama3" | "70b", _) => "llama-3.3-70b-versatile".into(),

        _ => m,
    }
}

/// Resolves the active thinking level for `agent` (`asked` override -> `WALDO_THINKING` -> saved per-provider setting -> provider default).
pub fn resolve_thinking(agent: Agent, asked: Option<Thinking>) -> Thinking {
    asked.unwrap_or_else(|| chosen_thinking_for(agent))
}

// ---- API Key Store (keys.json) --------------------------------------------

/// Where Waldo stores user-configured API keys (mode 0600).
pub fn keys_file() -> PathBuf {
    crate::state::dir().join("keys.json")
}

fn load_json_map(path: &Path) -> serde_json::Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn save_json_map(path: &Path, map: &serde_json::Map<String, Value>, secret: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("writing");
    let text = serde_json::to_string_pretty(&Value::Object(map.clone())).unwrap_or_else(|_| "{}".into());
    let mut how = std::fs::OpenOptions::new();
    how.write(true).create(true).truncate(true);
    if secret {
        // Private from the first byte: made new, by this process, as 0600.
        let _ = std::fs::remove_file(&tmp);
        how.create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    }
    how.open(&tmp)
        .and_then(|mut f| f.write_all(format!("{text}\n").as_bytes()))
        .map_err(|e| format!("Could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("Could not save {}: {e}", path.display()))
}

/// Reads a key saved via `waldo key` or `Waldo.app`.
pub fn stored_key(agent: Agent) -> Option<String> {
    let map = load_json_map(&keys_file());
    map.get(agent.id())
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Reads a key from standard environment variables (`ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, etc.).
pub fn env_key(agent: Agent) -> Option<(String, &'static str)> {
    for &var in agent.key_env_vars() {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some((trimmed.to_string(), var));
            }
        }
    }
    None
}

/// Returns the API key a run on `agent` bills: the one saved in Waldo, or
/// else one in the environment when the person's own login cannot run. A
/// stray `ANTHROPIC_API_KEY` in a shell never wins over a plan.
pub fn api_key(agent: Agent) -> Option<String> {
    stored_key(agent).or_else(|| env_key(agent).filter(|_| !agent.login_ready()).map(|(k, _)| k))
}

/// Describes where the active API key comes from (`"saved key"` or `"env VAR"`).
pub fn key_source(agent: Agent) -> Option<String> {
    if stored_key(agent).is_some() {
        Some("saved key".into())
    } else {
        env_key(agent).map(|(_, var)| format!("env {var}"))
    }
}

/// Saves an API key for `agent` in `keys.json` with 0600 permissions.
pub fn set_key(agent: Agent, key: &str) -> Result<(), String> {
    let clean = key.trim();
    if clean.is_empty() {
        return Err("API key cannot be empty.".into());
    }
    if clean.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("That does not look like an API key: it has a space or a line break in it. Nothing was saved.".into());
    }
    let path = keys_file();
    let mut map = load_json_map(&path);
    map.insert(agent.id().to_string(), json!(clean));
    save_json_map(&path, &map, true)?;
    Ok(())
}

/// Removes a saved API key for `agent` from `keys.json`.
pub fn clear_key(agent: Agent) -> Result<bool, String> {
    let path = keys_file();
    let mut map = load_json_map(&path);
    let existed = map.remove(agent.id()).is_some();
    if existed {
        save_json_map(&path, &map, true)?;
    }
    Ok(existed)
}

/// Masks an API key so only its first 4 and last 4 characters show.
pub fn mask_key(key: &str) -> String {
    let trimmed = key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "****".into();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}...{suffix}")
}

// ---- waldo key ----------------------------------------------------------------

const KEY_USAGE: &str = "\
Add a key:    waldo key gemini -            asks for it, and does not show it
              pbpaste | waldo key gemini -  reads it from another command
Remove a key: waldo key gemini --clear
Providers:    claude, gemini, openai, grok, groq, openrouter";

/// `waldo key [PROVIDER] [-|--clear]`. Returns what to print. A key is read
/// from stdin and never from an argument: any program on the computer can see
/// a process's arguments, and a shell keeps them in its history.
pub fn command(args: &[String]) -> Result<String, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(name) = words.first() else {
        let mut s = format!("API keys are optional. Waldo runs on the login you already have in Claude Code or Antigravity.\nSaved keys are in {}, which only you can read.\n", keys_file().display());
        for a in Agent::ALL.into_iter().filter(|a| !a.key_env_vars().is_empty()) {
            s.push_str(&format!("\n  {:<11} {:<11} {}", a.id(), a.brand(), key_status(a)));
        }
        return Ok(format!("{s}\n\n{KEY_USAGE}"));
    };
    let agent = Agent::parse(name).ok_or_else(|| format!("Unknown provider {name}.\n{KEY_USAGE}"))?;
    if agent.key_env_vars().is_empty() {
        return Err(format!("{} looks after its own logins and keys. {}", agent.name(), agent.sign_in()));
    }
    match words[1..] {
        [] => Ok(format!("{}: {}\nGet a key at {}\n\n{KEY_USAGE}", agent.brand(), key_status(agent), agent.key_url())),
        ["--clear" | "clear" | "remove" | "delete" | "off" | "none"] => Ok(if clear_key(agent)? {
            format!("Removed the saved {} key.", agent.brand())
        } else {
            format!("There was no saved {} key.", agent.brand())
        }),
        ["-"] => {
            let key = read_key(agent)?;
            set_key(agent, &key)?;
            Ok(format!(
                "Saved your {} key ({}). Tasks that run on {} now use it, and that key's account is billed. `waldo use {}` picks it for every task.",
                agent.brand(),
                mask_key(&key),
                agent.brand(),
                agent.id()
            ))
        }
        _ => Err(format!(
            "Nothing was saved. A key given as an argument can be seen by other programs, and it stays in your shell's history, so remove that line. Run `waldo key {} -` and paste the key when asked.",
            agent.id()
        )),
    }
}

/// Where a provider's key stands, with no more of it than its two ends.
fn key_status(agent: Agent) -> String {
    match (stored_key(agent), env_key(agent)) {
        (Some(k), _) => format!("{} (saved)", mask_key(&k)),
        (None, Some((_, var))) => format!("{var} is in your environment. Waldo asks before he uses it."),
        (None, None) => "none".into(),
    }
}

/// The key, from whatever stdin is: a prompt that does not echo at a
/// terminal, or the first line another program writes.
fn read_key(agent: Agent) -> Result<String, String> {
    if std::io::stdin().is_terminal() {
        return ask_for_key(&format!("Paste your {} key and press Return (it does not show): ", agent.brand()));
    }
    first_line(std::io::stdin().lock())
}

fn first_line(mut from: impl BufRead) -> Result<String, String> {
    let mut line = String::new();
    from.read_line(&mut line).map_err(|e| format!("Could not read the key: {e}"))?;
    let key = line.trim();
    if key.is_empty() {
        return Err("No key came in, so nothing was saved.".into());
    }
    Ok(key.to_string())
}

/// Reads a line from the terminal without showing it, and puts the terminal
/// back however the prompt ends, ctrl-C included.
#[cfg(target_os = "macos")]
fn ask_for_key(prompt: &str) -> Result<String, String> {
    use std::ffi::{c_char, c_int, CString};
    extern "C" {
        fn readpassphrase(prompt: *const c_char, buf: *mut c_char, size: usize, flags: c_int) -> *mut c_char;
    }
    let prompt = CString::new(prompt).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 1024];
    // SAFETY: the prompt ends in a zero, and the call writes at most
    // `buf.len()` bytes, the closing zero included.
    let ok = unsafe { !readpassphrase(prompt.as_ptr(), buf.as_mut_ptr().cast(), buf.len(), 0).is_null() };
    if !ok {
        return Err("No key was read, so nothing was saved.".into());
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(0);
    first_line(&buf[..end])
}

/// Elsewhere the terminal shows what is pasted, and the prompt says so.
#[cfg(not(target_os = "macos"))]
fn ask_for_key(prompt: &str) -> Result<String, String> {
    eprint!("{}", prompt.replace("it does not show", "it will show here"));
    let _ = std::io::stderr().flush();
    first_line(std::io::stdin().lock())
}

// ---- Per-Provider Model & Thinking Store (providers.json) -----------------

/// Where per-provider model and thinking preferences are stored.
pub fn providers_file() -> PathBuf {
    crate::state::dir().join("providers.json")
}

/// Reads the user's saved model for any provider or harness ID.
pub fn chosen_model_for_id(id: &str) -> Option<String> {
    let map = load_json_map(&providers_file());
    map.get(id)
        .and_then(|v| v.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Saves or clears the user's chosen model for any provider or harness ID.
pub fn choose_model_for_id(id: &str, model: Option<&str>) -> Result<(), String> {
    let path = providers_file();
    let mut map = load_json_map(&path);
    let mut entry = map
        .remove(id)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    match model.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => {
            entry.insert("model".into(), json!(m));
        }
        None => {
            entry.remove("model");
        }
    }
    if !entry.is_empty() {
        map.insert(id.to_string(), Value::Object(entry));
    }
    save_json_map(&path, &map, false)
}

/// Reads the user's saved thinking level for any provider or harness ID.
pub fn chosen_thinking_for_id(id: &str, default: Thinking) -> Thinking {
    if let Ok(env_val) = std::env::var("WALDO_THINKING") {
        if let Some(t) = Thinking::parse(&env_val) {
            return t;
        }
    }
    let map = load_json_map(&providers_file());
    map.get(id)
        .and_then(|v| v.get("thinking"))
        .and_then(Value::as_str)
        .and_then(Thinking::parse)
        .unwrap_or(default)
}

/// Saves or resets the thinking level for any provider or harness ID.
pub fn choose_thinking_for_id(id: &str, thinking: Option<Thinking>) -> Result<(), String> {
    let path = providers_file();
    let mut map = load_json_map(&path);
    let mut entry = map
        .remove(id)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    match thinking {
        Some(t) => {
            entry.insert("thinking".into(), json!(t.id()));
        }
        None => {
            entry.remove("thinking");
        }
    }
    if !entry.is_empty() {
        map.insert(id.to_string(), Value::Object(entry));
    }
    save_json_map(&path, &map, false)
}

/// Reads the user's saved model for `agent`, if any.
pub fn chosen_model_for(agent: Agent) -> Option<String> {
    chosen_model_for_id(agent.id())
}

/// Saves or clears the user's chosen model for `agent`.
pub fn choose_model_for(agent: Agent, model: Option<&str>) -> Result<(), String> {
    choose_model_for_id(agent.id(), model)
}

/// Reads the user's saved thinking level for `agent` (or `WALDO_THINKING` env var, else `default_thinking(agent)`).
pub fn chosen_thinking_for(agent: Agent) -> Thinking {
    chosen_thinking_for_id(agent.id(), default_thinking(agent))
}

/// Saves or resets the thinking level for `agent`.
pub fn choose_thinking_for(agent: Agent, thinking: Option<Thinking>) -> Result<(), String> {
    choose_thinking_for_id(agent.id(), thinking)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_levels_and_per_provider_models_resolve_cleanly() {
        // It reads the store, so it takes its turn with the tests that move it.
        let _turn = crate::state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(Thinking::parse("off"), Some(Thinking::Off));
        assert_eq!(Thinking::parse("none"), Some(Thinking::Off));
        assert_eq!(Thinking::parse("low"), Some(Thinking::Low));
        assert_eq!(Thinking::parse("medium"), Some(Thinking::Medium));
        assert_eq!(Thinking::parse("high"), Some(Thinking::High));
        assert_eq!(Thinking::parse("xhigh"), Some(Thinking::XHigh));
        assert_eq!(Thinking::parse("extra"), Some(Thinking::XHigh));

        assert_eq!(default_model(Agent::Claude, true), "claude-sonnet-5-5");
        assert_eq!(default_model(Agent::Claude, false), "claude-sonnet-5-5");
        assert_eq!(default_model(Agent::Gemini, true), "gemini-4-neon");
        assert_eq!(default_model(Agent::Gemini, false), AGY_MODEL);
        assert_eq!(default_thinking(Agent::Gemini), Thinking::Low);
        for (model, direct) in [("gemini-4-neon", true), ("gemini-4-neon", false), ("gemini-4-carbon", true), ("gemini-4-carbon", false)] {
            match fallback_thinking_capability(Agent::Gemini, model, direct) {
                ThinkingCapability::SeparateEffort { default_level, .. } => {
                    assert_eq!(default_level.as_deref(), Some("low"), "{model} starts at low")
                }
                other => panic!("{model}: {other:?}"),
            }
        }
        assert_eq!(default_model(Agent::OpenCode, false), "opencode/big-pickle", "no key of another company's is assumed");
        assert_eq!(default_model(Agent::Codex, true), "gpt-4.1");
        assert_eq!(default_model(Agent::Grok, true), "grok-3-fast");
        assert_eq!(default_model(Agent::Groq, true), "meta-llama/llama-4-scout-17b-16e-instruct");
        assert_eq!(default_model(Agent::OpenRouter, true), "anthropic/claude-sonnet-5.5");

        // A short name goes where Claude Code's own list on this Mac sends it,
        // and to the fallback when there is no list.
        let live = claude_rich_catalog_from_dir(&claude_catalog_dir()).map(|c| c.aliases).unwrap_or_default();
        for (short, fallback) in [("haiku", "claude-haiku-5-5"), ("sonnet", "claude-sonnet-5-5"), ("opus", "claude-opus-5-5"), ("fable", "claude-fable-5-2")] {
            let want = live.get(short).cloned().unwrap_or_else(|| fallback.to_string());
            assert_eq!(resolve_model(Agent::Claude, Some(short), false), want);
        }
        assert_eq!(resolve_model(Agent::Gemini, Some("neon"), true), "gemini-4-neon");
        assert_eq!(resolve_model(Agent::Gemini, Some("neon"), false), "gemini-4-neon");
        assert_eq!(resolve_model(Agent::Gemini, Some("neon-xhigh"), false), "gemini-4-neon-xhigh");
        assert_eq!(resolve_model(Agent::Gemini, Some("pro"), true), "gemini-4-carbon");
        assert_eq!(resolve_model(Agent::Gemini, Some("gemini-4-argon-low"), true), "gemini-helium");
        assert_eq!(models_for(Agent::Gemini, true)[0].id, crate::google::MODEL, "Google's best fit leads the list");
        assert_eq!(thinking_levels_for(Agent::Gemini, crate::google::MODEL, true), ["low", "medium", "high", "xhigh"], "no off: Google refuses it");
        assert_eq!(resolve_model(Agent::Groq, Some("kimi"), true), "moonshotai/kimi-k2-instruct");

        for agent in Agent::ALL {
            assert!(!fallback_models_for(agent, true).is_empty());
            assert!(!fallback_models_for(agent, false).is_empty());
        }
    }

    #[test]
    fn claude_catalog_parses_served_aliases_and_thinking_capabilities() {
        let dir = std::env::temp_dir().join(format!("waldo-claude-catalog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sample = json!({
            "version": 3,
            "fetchedAt": 1797192152051u64,
            "catalog": {
                "surface": "cc",
                "config": {
                    "id": "cc",
                    "provider_alias_targets": {
                        "fable": { "default": "claude-fable-5-2" },
                        "opus": { "default": "claude-opus-5-5" }
                    },
                    "models": [
                        {
                            "id": "claude-opus-5-5",
                            "name": "Opus 5.5",
                            "description": "For complex work and everyday tasks",
                            "section": "main",
                            "thinking": { "type": "effort" },
                            "runtime": { "max_input_tokens": 1000000, "effort_levels": ["low", "medium", "high", "xhigh", "max"], "default_effort": "medium" },
                            "capabilities": { "mm_images": true }
                        },
                        {
                            "id": "claude-fable-5-2",
                            "name": "Fable 5.2",
                            "description": "For your toughest challenges",
                            "section": "main",
                            "thinking": { "type": "effort" },
                            "runtime": { "effort_levels": ["low", "medium", "high", "xhigh"] }
                        },
                        {
                            "id": "claude-haiku-4-5-20251001",
                            "name": "Haiku 4.5",
                            "section": "overflow",
                            "thinking": { "type": "none" }
                        }
                    ]
                },
                "state": { "model": "claude-fable-5-2", "thinking": { "effort": "medium" } }
            }
        });
        std::fs::write(dir.join("test-cc.json"), sample.to_string()).unwrap();
        let cat = claude_rich_catalog_from_dir(&dir).expect("parses rich catalog");
        assert_eq!(cat.models.len(), 3);
        assert_eq!(cat.aliases.get("fable").map(String::as_str), Some("claude-fable-5-2"));
        assert_eq!(cat.current_model.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(cat.models[0].context_window, Some(1_000_000));
        assert!(cat.models[0].thinking.ui_levels().contains(&"xhigh".to_string()));
        assert_eq!(cat.models[2].thinking, ThinkingCapability::None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_are_masked_safely() {
        assert_eq!(mask_key("sk-ant-api03-abcdef1234569x2a"), "sk-a...9x2a");
        assert_eq!(mask_key("short"), "****");
    }

    #[test]
    fn a_key_comes_in_on_stdin_and_is_kept_private() {
        let _turn = crate::state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::env::set_var("WALDO_HOME", &home);
        let made_up = "made-up-key-0123456789";

        assert_eq!(first_line(&b"  made-up-key-0123456789 \r\nsecond line\n"[..]).unwrap(), made_up);
        assert!(first_line(&b"\n"[..]).is_err() && first_line(&b""[..]).is_err());

        // As an argument it is turned down, and not repeated back.
        let say = |words: &[&str]| command(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        let why = say(&["gemini", made_up]).unwrap_err();
        assert!(why.contains("waldo key gemini -") && !why.contains(made_up), "{why}");
        assert!(stored_key(Agent::Gemini).is_none() && !keys_file().exists());
        assert!(set_key(Agent::Gemini, "two\nlines").is_err(), "a line break would end the header it is sent in");

        // A file left open to others by an older run does not lend its mode.
        let loose = keys_file().with_extension("writing");
        std::fs::write(&loose, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();
            set_key(Agent::Gemini, made_up).unwrap();
            assert_eq!(std::fs::metadata(keys_file()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(!loose.exists());
        assert_eq!(stored_key(Agent::Gemini).as_deref(), Some(made_up));
        for said in [say(&[]).unwrap(), say(&["gemini"]).unwrap()] {
            assert!(said.contains("made...6789"), "{said}");
            assert!(!said.contains(made_up), "{said}");
        }
        for e in std::fs::read_dir(&home).unwrap().flatten().filter(|e| e.path() != keys_file()) {
            assert!(!std::fs::read_to_string(e.path()).unwrap_or_default().contains("0123456789"), "{:?}", e.path());
        }
        assert_eq!(say(&["gemini", "--clear"]).unwrap(), "Removed the saved Gemini key.");
        assert!(stored_key(Agent::Gemini).is_none());
        let _ = std::fs::remove_dir_all(&home);
    }
}
